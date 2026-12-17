//! Integration tests for `suyori-plugin-subtitles-opensubtitles` against a loopback mock server.

use std::collections::HashMap;
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router as AxumRouter};
use http::Uri;
use serde_json::{Value, json};
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::buffa_types::google::protobuf::{Struct, Value as ProtoValue, value};
use suyori_contracts::connectrpc::client::{ClientConfig, ServiceTransport};
use suyori_contracts::connectrpc::{ConnectRpcService, ErrorCode, Protocol};
use suyori_contracts::suyori::common::v1::{
    CanonicalRef, EpisodeKind, EpisodeRef, ExternalId, HealthState, MediaDomain,
};
use suyori_contracts::suyori::plugin::v1::{
    FetchSubtitleRequest, GetManifestRequest, GetRateLimitStatusRequest, HealthCheckRequest,
    PluginCategory, PluginServiceClient, SearchSubtitlesRequest, SubtitlesPluginServiceClient,
    ValidateConfigRequest,
};
use suyori_plugin_sdk::conformance::assert_plugin_conformance;
use suyori_plugin_subtitles_opensubtitles::{OpenSubtitlesConfig, PLUGIN_ID, build_router};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

const TEST_API_KEY: &str = "opensubtitles-test-fixture-key";
const TEST_USER_AGENT: &str = "SuyoriTest v1.0";
const SAMPLE_SRT: &str = "1\n00:00:01,000 --> 00:00:04,000\nHello from Suyori subtitles.\n";

#[derive(Clone)]
struct MockState {
    base_url: String,
    last_search_query: Arc<Mutex<HashMap<String, String>>>,
    cdn_saw_api_key: Arc<AtomicBool>,
}

async fn spawn_mock_opensubtitles() -> (MockState, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback mock OpenSubtitles");
    let addr = listener.local_addr().expect("read local addr");
    let base_url = format!("http://{addr}/api/v1");

    let state = MockState {
        base_url: base_url.clone(),
        last_search_query: Arc::new(Mutex::new(HashMap::new())),
        cdn_saw_api_key: Arc::new(AtomicBool::new(false)),
    };

    let app = AxumRouter::new()
        .route("/api/v1/infos/formats", get(mock_formats))
        .route("/api/v1/subtitles", get(mock_search))
        .route("/api/v1/download", post(mock_download))
        .route("/cdn/987654/episode.en.srt", get(mock_cdn_file))
        .with_state(state.clone());

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (state, handle)
}

fn check_auth_headers(headers: &HeaderMap) -> Result<(), (StatusCode, Json<Value>)> {
    let api_key = headers.get("api-key").and_then(|v| v.to_str().ok());
    let ua = headers.get("user-agent").and_then(|v| v.to_str().ok());
    if api_key != Some(TEST_API_KEY) {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "message": "invalid Api-Key" })),
        ));
    }
    if ua != Some(TEST_USER_AGENT) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "message": "missing expected User-Agent" })),
        ));
    }
    Ok(())
}

fn rate_limit_headers(remaining_sec: &str, remaining_day: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-ratelimit-limit-second", HeaderValue::from_static("5"));
    headers.insert(
        "x-ratelimit-remaining-second",
        HeaderValue::from_str(remaining_sec).expect("header value"),
    );
    headers.insert("x-ratelimit-limit-day", HeaderValue::from_static("1000"));
    headers.insert(
        "x-ratelimit-remaining-day",
        HeaderValue::from_str(remaining_day).expect("header value"),
    );
    headers.insert("x-ratelimit-reset-second", HeaderValue::from_static("1"));
    headers
}

async fn mock_formats(
    headers: HeaderMap,
) -> Result<(StatusCode, HeaderMap, Json<Value>), (StatusCode, Json<Value>)> {
    check_auth_headers(&headers)?;
    Ok((
        StatusCode::OK,
        rate_limit_headers("4", "999"),
        Json(json!({ "data": { "output_formats": ["srt", "webvtt", "ass"] } })),
    ))
}

async fn mock_search(
    State(state): State<MockState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Result<(StatusCode, HeaderMap, Json<Value>), (StatusCode, Json<Value>)> {
    check_auth_headers(&headers)?;
    *state.last_search_query.lock().await = params.clone();

    let hash_match = params.contains_key("moviehash");

    Ok((
        StatusCode::OK,
        rate_limit_headers("3", "998"),
        Json(json!({
            "total_count": 2,
            "data": [
                {
                    "id": "101",
                    "type": "subtitle",
                    "attributes": {
                        "language": "en",
                        "hearing_impaired": false,
                        "foreign_parts_only": false,
                        "moviehash_match": hash_match,
                        "release": "Sample.Show.S02E05.1080p.WEB-DL",
                        "files": [
                            {
                                "file_id": 987654,
                                "cd_number": 1,
                                "file_name": "Sample.Show.S02E05.en.srt"
                            }
                        ]
                    }
                },
                {
                    "id": "102",
                    "type": "subtitle",
                    "attributes": {
                        "language": "ja",
                        "hearing_impaired": true,
                        "foreign_parts_only": true,
                        "moviehash_match": false,
                        "release": "Sample.Show.S02E05.JP.ASS",
                        "files": [
                            {
                                "file_id": 987655,
                                "cd_number": 1,
                                "file_name": "Sample.Show.S02E05.ja.ass"
                            }
                        ]
                    }
                }
            ]
        })),
    ))
}

async fn mock_download(
    State(state): State<MockState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(StatusCode, HeaderMap, Json<Value>), (StatusCode, Json<Value>)> {
    check_auth_headers(&headers)?;

    let file_id = body.get("file_id").and_then(Value::as_u64).unwrap_or(0);
    if file_id != 987654 {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "message": "file_id not found" })),
        ));
    }

    let cdn_root = state.base_url.trim_end_matches("/api/v1");
    Ok((
        StatusCode::OK,
        rate_limit_headers("2", "997"),
        Json(json!({
            "link": format!("{cdn_root}/cdn/987654/episode.en.srt"),
            "file_name": "Sample.Show.S02E05.en.srt",
            "requests": 3,
            "remaining": 97,
            "reset_time_utc": "2027-01-01T00:00:00Z"
        })),
    ))
}

async fn mock_cdn_file(
    State(state): State<MockState>,
    headers: HeaderMap,
) -> (StatusCode, HeaderMap, &'static str) {
    if headers.contains_key("api-key") {
        state.cdn_saw_api_key.store(true, Ordering::SeqCst);
    }
    let mut out = HeaderMap::new();
    out.insert(
        "content-type",
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    (StatusCode::OK, out, SAMPLE_SRT)
}

fn write_temp_secret(name: &str, value: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "suyori-opensubtitles-test-{}-{name}.secret",
        std::process::id()
    ));
    fs::write(&path, format!("{value}\n")).expect("write temp secret file");
    path
}

fn make_client_config() -> ClientConfig {
    let uri: Uri = "http://localhost".parse().expect("valid localhost URI");
    ClientConfig::new(uri).with_protocol(Protocol::Connect)
}

#[tokio::test]
async fn conformance_manifest_and_health() {
    let (mock, handle) = spawn_mock_opensubtitles().await;
    let secret_path = write_temp_secret("conformance", TEST_API_KEY);
    let uri_secret = format!("file://{}", secret_path.display());

    let cfg = OpenSubtitlesConfig::default()
        .with_api_base_url(mock.base_url.clone())
        .with_api_key_file(&uri_secret)
        .expect("load secret file")
        .with_user_agent(TEST_USER_AGENT);

    assert_plugin_conformance(build_router(cfg.clone()))
        .await
        .expect("OpenSubtitles plugin must satisfy base conformance");

    let transport = ServiceTransport::new(ConnectRpcService::new(build_router(cfg)));
    let client = PluginServiceClient::new(transport, make_client_config());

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

    let _ = fs::remove_file(&secret_path);
    handle.abort();
}

#[tokio::test]
async fn search_by_ids_hash_fetch_and_rate_limits() {
    let (mock, handle) = spawn_mock_opensubtitles().await;
    let secret_path = write_temp_secret("search", TEST_API_KEY);
    let uri_secret = format!("file://{}", secret_path.display());

    let cfg = OpenSubtitlesConfig::default()
        .with_api_base_url(mock.base_url.clone())
        .with_api_key_file(&uri_secret)
        .expect("load secret file")
        .with_user_agent(TEST_USER_AGENT);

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
                episode_number: 5,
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
    assert_eq!(captured.get("imdb_id").map(String::as_str), Some("0944947"));
    assert_eq!(captured.get("tmdb_id").map(String::as_str), Some("1399"));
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

    let _ = fs::remove_file(&secret_path);
    handle.abort();
}

#[tokio::test]
async fn missing_api_key_reports_degraded_and_rejects_calls() {
    let cfg = OpenSubtitlesConfig::default();
    assert_plugin_conformance(build_router(cfg.clone()))
        .await
        .expect("unconfigured plugin still passes conformance");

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
        EnumValue::from(HealthState::HEALTH_STATE_DEGRADED)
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
