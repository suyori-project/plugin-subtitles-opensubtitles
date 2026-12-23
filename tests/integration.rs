//! Integration tests for `suyori-plugin-subtitles-opensubtitles` against a loopback mock server.

mod support;
use http::Uri;
use std::fs;
use std::sync::atomic::Ordering;
use support::{SAMPLE_SRT, TEST_API_KEY, TEST_USER_AGENT, spawn_mock_opensubtitles};
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::buffa_types::google::protobuf::{Struct, Value as ProtoValue, value};
use suyori_contracts::connectrpc::client::{ClientConfig, ServiceTransport};
use suyori_contracts::connectrpc::{ConnectRpcService, ErrorCode, Protocol};
use suyori_contracts::suyori::common::v1::{
    CanonicalRef, EpisodeKind, EpisodeRef, ExternalId, HealthState, MediaDomain,
};
use suyori_contracts::suyori::plugin::v1::{
    FetchSubtitleRequest, GetManifestRequest, GetRateLimitStatusRequest,
    GetSubtitleCapabilitiesRequest, HealthCheckRequest, PluginCategory, PluginServiceClient,
    SearchSubtitlesRequest, SubtitlesPluginServiceClient, ValidateConfigRequest,
};
use suyori_plugin_sdk::conformance::assert_plugin_conformance;
use suyori_plugin_subtitles_opensubtitles::{OpenSubtitlesConfig, PLUGIN_ID, build_router};
fn test_config(base_url: &str) -> OpenSubtitlesConfig {
    let dir = tempfile::tempdir().unwrap();
    let secret_path = dir.path().join("key");
    fs::write(&secret_path, TEST_API_KEY).unwrap();
    OpenSubtitlesConfig::default()
        .with_api_base_url(base_url)
        .with_api_key_file(&format!("file://{}", secret_path.display()))
        .unwrap()
        .with_user_agent(TEST_USER_AGENT)
}

fn make_client_config() -> ClientConfig {
    let uri: Uri = "http://localhost".parse().expect("valid localhost URI");
    ClientConfig::new(uri).with_protocol(Protocol::Connect)
}

#[tokio::test]
async fn conformance_manifest_and_health() {
    let (mock, handle) = spawn_mock_opensubtitles().await;
    let cfg = test_config(&mock.base_url);

    assert_plugin_conformance(build_router(cfg.clone()))
        .await
        .expect("OpenSubtitles plugin must satisfy base conformance");

    let transport = ServiceTransport::new(ConnectRpcService::new(build_router(cfg)));
    let client = PluginServiceClient::new(transport.clone(), make_client_config());
    let sub_client = SubtitlesPluginServiceClient::new(transport, make_client_config());

    let manifest = client
        .get_manifest(GetManifestRequest::default())
        .await
        .expect("get_manifest")
        .into_view()
        .to_owned_message()
        .manifest
        .into_option()
        .expect("manifest set");
    assert_eq!(manifest.id, PLUGIN_ID);
    assert_eq!(manifest.license_spdx, "AGPL-3.0-or-later");
    assert_eq!(
        manifest.categories,
        vec![EnumValue::from(PluginCategory::PLUGIN_CATEGORY_SUBTITLES)]
    );
    assert_eq!(
        manifest.supported_domains,
        vec![
            EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
            EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW),
            EnumValue::from(MediaDomain::MEDIA_DOMAIN_MOVIE),
        ]
    );

    let caps = sub_client
        .get_subtitle_capabilities(GetSubtitleCapabilitiesRequest::default())
        .await
        .expect("get_subtitle_capabilities")
        .into_view()
        .to_owned_message()
        .capabilities
        .into_option()
        .expect("subtitle capabilities set");
    assert_eq!(
        caps.supported_domains,
        vec![
            EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
            EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW),
            EnumValue::from(MediaDomain::MEDIA_DOMAIN_MOVIE),
        ]
    );
    assert_eq!(
        caps.supported_formats,
        vec![
            "srt", "vtt", "ass", "ssa", "sub", "smi", "mpl", "dfxp", "ttml"
        ]
    );
    assert!(caps.supports_file_hash_search);
    assert!(caps.supports_release_title_search);
    assert!(caps.supports_hearing_impaired_filter);
    assert!(caps.supports_forced_filter);
    assert_eq!(
        caps.supported_hash_algorithms,
        vec!["opensubtitles_moviehash", "moviehash"]
    );

    let health = client
        .health_check(HealthCheckRequest::default())
        .await
        .expect("health_check")
        .into_view()
        .to_owned_message();
    assert_eq!(
        health.state,
        EnumValue::from(HealthState::HEALTH_STATE_HEALTHY)
    );

    // Inline api_key in ValidateConfig must be rejected.
    let mut fields = std::collections::HashMap::new();
    fields.insert(
        "api_key".to_owned(),
        ProtoValue {
            kind: Some(value::Kind::StringValue("inline-forbidden".into())),
            ..Default::default()
        },
    );
    let validation = client
        .validate_config(ValidateConfigRequest {
            config: MessageField::some(Struct {
                fields: fields.into_iter().collect(),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .expect("validate_config")
        .into_view()
        .to_owned_message();
    assert!(!validation.valid);
    assert!(validation.errors.iter().any(|e| e.contains("file://")));

    handle.abort();
}

#[tokio::test]
async fn search_by_ids_hash_fetch_and_rate_limits() {
    let (mock, handle) = spawn_mock_opensubtitles().await;
    let cfg = test_config(&mock.base_url);

    let router = build_router(cfg);
    let transport = ServiceTransport::new(ConnectRpcService::new(router));
    let sub_client = SubtitlesPluginServiceClient::new(transport.clone(), make_client_config());
    let plugin_client = PluginServiceClient::new(transport, make_client_config());

    let search_resp = sub_client
        .search_subtitles(SearchSubtitlesRequest {
            media: MessageField::some(CanonicalRef {
                canonical_id: "01950000-0000-7000-8000-000000000001".into(),
                domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW),
                external_ids: vec![
                    ExternalId {
                        provider: "imdb".into(),
                        domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW),
                        value: "tt0944947".into(),
                        confidence: 1.0,
                        source_plugin_id: "mapping_ids".into(),
                        ..Default::default()
                    },
                    ExternalId {
                        provider: "tmdb".into(),
                        domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW),
                        value: "1399".into(),
                        confidence: 1.0,
                        source_plugin_id: "mapping_ids".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
            episode: MessageField::some(EpisodeRef {
                canonical_episode_id: "01950000-0000-7000-8000-000000000002".into(),
                canonical_media_id: "01950000-0000-7000-8000-000000000001".into(),
                kind: EnumValue::from(EpisodeKind::EPISODE_KIND_REGULAR),
                season_number: Some(2),
                episode_number: Some(5),
                ..Default::default()
            }),
            languages: vec!["EN".into(), "ja".into()],
            file_hash: "8E245D9679D31E12".into(),
            release_title: "Ignored.When.Strong.Ids.Exist".into(),
            ..Default::default()
        })
        .await
        .expect("search_subtitles")
        .into_view()
        .to_owned_message();

    let captured = mock.last_search_query.lock().await.clone();
    assert_eq!(
        captured.get("parent_imdb_id").map(String::as_str),
        Some("944947")
    );
    assert_eq!(
        captured.get("parent_tmdb_id").map(String::as_str),
        Some("1399")
    );
    assert_eq!(
        captured.get("moviehash").map(String::as_str),
        Some("8e245d9679d31e12")
    );
    assert_eq!(captured.get("languages").map(String::as_str), Some("en,ja"));
    assert_eq!(captured.get("season_number").map(String::as_str), Some("2"));
    assert_eq!(
        captured.get("episode_number").map(String::as_str),
        Some("5")
    );
    assert!(!captured.contains_key("query"));
    assert!(!captured.contains_key("imdb_id"));
    assert!(!captured.contains_key("tmdb_id"));

    assert_eq!(search_resp.tracks.len(), 2);
    let first = &search_resp.tracks[0];
    assert_eq!(first.track_id, "os:987654");
    assert_eq!(first.language, "en");
    assert_eq!(first.format, "srt");
    assert!(!first.hearing_impaired);
    assert!(!first.forced);
    assert_eq!(first.source_plugin_id, PLUGIN_ID);
    assert_eq!(first.match_confidence, Some(1.0));

    let second = &search_resp.tracks[1];
    assert_eq!(second.track_id, "os:987655");
    assert_eq!(second.language, "ja");
    assert_eq!(second.format, "ass");
    assert!(second.hearing_impaired);
    assert!(second.forced);

    // Fetch subtitle bytes via POST /download + temporary CDN URL.
    let fetched = sub_client
        .fetch_subtitle(FetchSubtitleRequest {
            track_id: first.track_id.clone(),
            ..Default::default()
        })
        .await
        .expect("fetch_subtitle")
        .into_view()
        .to_owned_message();

    assert_eq!(fetched.format, "srt");
    assert_eq!(fetched.content_type, "application/x-subrip");
    assert_eq!(fetched.payload, SAMPLE_SRT.as_bytes());
    assert!(
        !mock.cdn_saw_api_key.load(Ordering::SeqCst),
        "Api-Key must never be forwarded to temporary download CDN URLs"
    );

    // Verify tracked rate limits and download quota via GetRateLimitStatus.
    let limits = plugin_client
        .get_rate_limit_status(GetRateLimitStatusRequest::default())
        .await
        .expect("get_rate_limit_status")
        .into_view()
        .to_owned_message();

    let sec_bucket = limits
        .buckets
        .iter()
        .find(|b| b.bucket_name == "opensubtitles_api_second")
        .expect("per-second rate limit bucket");
    assert_eq!(sec_bucket.limit, 5);
    assert_eq!(sec_bucket.remaining, 2);

    let dl_bucket = limits
        .buckets
        .iter()
        .find(|b| b.bucket_name == "opensubtitles_downloads")
        .expect("download quota bucket");
    assert_eq!(dl_bucket.limit, 100);
    assert_eq!(dl_bucket.remaining, 97);
    assert!(dl_bucket.reset_at.is_set());

    handle.abort();
}

#[tokio::test]
async fn missing_api_key_reports_unhealthy_and_rejects_calls() {
    let cfg = OpenSubtitlesConfig::default();
    assert_plugin_conformance(build_router(cfg.clone()))
        .await
        .unwrap();

    let transport = ServiceTransport::new(ConnectRpcService::new(build_router(cfg)));
    let plugin_client = PluginServiceClient::new(transport.clone(), make_client_config());
    let sub_client = SubtitlesPluginServiceClient::new(transport, make_client_config());

    let health = plugin_client
        .health_check(HealthCheckRequest::default())
        .await
        .expect("health_check")
        .into_view()
        .to_owned_message();
    assert_eq!(
        health.state,
        EnumValue::from(HealthState::HEALTH_STATE_UNHEALTHY)
    );

    let err = sub_client
        .fetch_subtitle(FetchSubtitleRequest {
            track_id: "os:987654".into(),
            ..Default::default()
        })
        .await
        .expect_err("missing API key must fail precondition");
    assert_eq!(err.code, ErrorCode::FailedPrecondition);
}
