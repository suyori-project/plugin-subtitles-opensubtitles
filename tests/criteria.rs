//! Keep film, series, and episode identifiers isolated before issuing provider requests.
use std::time::Duration;
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::suyori::common::v1::{CanonicalRef, EpisodeRef, ExternalId, MediaDomain};
use suyori_contracts::suyori::plugin::v1::SearchSubtitlesRequest;
use suyori_plugin_subtitles_opensubtitles::{OpenSubtitlesConfig, client::SearchQuery};

fn entry(domain: MediaDomain) -> SearchSubtitlesRequest {
    SearchSubtitlesRequest {
        media: MessageField::some(CanonicalRef {
            canonical_id: "media".into(),
            domain: EnumValue::from(domain),
            external_ids: vec![
                ExternalId {
                    provider: "imdb".into(),
                    domain: EnumValue::from(domain),
                    value: "tt0000123".into(),
                    ..Default::default()
                },
                ExternalId {
                    provider: "tmdb".into(),
                    domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW),
                    value: "00456".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn episode() -> EpisodeRef {
    EpisodeRef {
        canonical_media_id: "media".into(),
        episode_number: Some(7),
        season_number: Some(0),
        external_ids: vec![ExternalId {
            provider: "imdb".into(),
            value: "tt0000987".into(),
            domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW),
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[test]
fn direct_ids_for_films_and_standalone_anime_never_include_show_ids() {
    for domain in [
        MediaDomain::MEDIA_DOMAIN_MOVIE,
        MediaDomain::MEDIA_DOMAIN_ANIME,
    ] {
        let q = SearchQuery::from_request(&entry(domain)).unwrap();
        assert_eq!(q.imdb_id.as_deref(), Some("123"));
        assert!(q.tmdb_id.is_none());
        assert!(q.parent_imdb_id.is_none() && q.parent_tmdb_id.is_none());
    }
}

#[test]
fn direct_episode_and_series_identifiers_remain_distinct() {
    let mut request = entry(MediaDomain::MEDIA_DOMAIN_SHOW);
    request.episode = MessageField::some(episode());
    let q = SearchQuery::from_request(&request).unwrap();
    assert_eq!(q.parent_imdb_id.as_deref(), Some("123"));
    assert_eq!(q.parent_tmdb_id.as_deref(), Some("456"));
    assert_eq!(q.imdb_id.as_deref(), Some("987"));
    assert!(q.tmdb_id.is_none());
    assert_eq!(q.season_number, Some(0));
    assert_eq!(q.episode_number, Some(7));
}

#[test]
fn incompatible_episode_is_rejected() {
    let mut film = entry(MediaDomain::MEDIA_DOMAIN_MOVIE);
    film.episode = MessageField::some(episode());
    assert!(SearchQuery::from_request(&film).is_err());
    let mut show = entry(MediaDomain::MEDIA_DOMAIN_SHOW);
    show.episode = MessageField::some(EpisodeRef {
        canonical_media_id: "elsewhere".into(),
        ..Default::default()
    });
    assert!(SearchQuery::from_request(&show).is_err());
}

#[test]
fn title_fallback_only_uses_moviehash_when_valid() {
    let mut request = SearchSubtitlesRequest {
        release_title: "Sample Movie".into(),
        file_hash: "invalid".into(),
        languages: vec!["FR".into(), "en".into(), "fr".into()],
        ..Default::default()
    };
    let query = SearchQuery::from_request(&request).unwrap();
    assert_eq!(query.query.as_deref(), Some("sample movie"));
    assert_eq!(query.languages.as_deref(), Some("en,fr"));
    assert!(query.moviehash.is_none());
    request.file_hash = "1234567890abcdef".into();
    let query = SearchQuery::from_request(&request).unwrap();
    assert!(query.query.is_none());
    assert_eq!(query.moviehash.as_deref(), Some("1234567890abcdef"));
}

#[test]
fn file_hashes_map_takes_precedence_over_legacy_file_hash() {
    let mut request = SearchSubtitlesRequest {
        file_hash: "0000000000000000".into(),
        ..Default::default()
    };
    request
        .file_hashes
        .insert("moviehash".into(), "AABBCCDDEEFF0011".into());
    let query = SearchQuery::from_request(&request).unwrap();
    assert_eq!(query.moviehash.as_deref(), Some("aabbccddeeff0011"));

    request
        .file_hashes
        .insert("opensubtitles_moviehash".into(), "1122334455667788".into());
    let query = SearchQuery::from_request(&request).unwrap();
    assert_eq!(query.moviehash.as_deref(), Some("1122334455667788"));

    let mut unsupported = SearchSubtitlesRequest {
        file_hash: "9988776655443322".into(),
        ..Default::default()
    };
    unsupported
        .file_hashes
        .insert("sha256".into(), "deadbeef".into());
    let query = SearchQuery::from_request(&unsupported).unwrap();
    assert_eq!(query.moviehash.as_deref(), Some("9988776655443322"));
}

#[test]
fn file_name_is_a_basename_and_never_an_untrusted_path_or_url() {
    let mut request = SearchSubtitlesRequest {
        file_name: Some("Orbit.S02E04.mkv".into()),
        file_hash: "ABCD1234567890EF".into(),
        release_title: "Fallback".into(),
        ..Default::default()
    };
    let query = SearchQuery::from_request(&request).unwrap();
    assert_eq!(query.query.as_deref(), Some("orbit.s02e04.mkv"));
    assert_eq!(query.moviehash.as_deref(), Some("abcd1234567890ef"));
    for unsafe_name in [
        "../clip.mkv",
        "/data/a.mkv",
        "C:\\x.mkv",
        "https://example.invalid/a",
        "line\nbreak",
    ] {
        request.file_name = Some(unsafe_name.into());
        let error = SearchQuery::from_request(&request).unwrap_err();
        assert!(!error.to_string().contains(unsafe_name));
    }
}

#[test]
fn anidb_numbers_never_become_imdb_or_tmdb_ids() {
    let mut request = entry(MediaDomain::MEDIA_DOMAIN_ANIME);
    let mut media = request.media.into_option().unwrap();
    media.external_ids[0].provider = "anidb".into();
    request.media = MessageField::some(media);
    assert!(SearchQuery::from_request(&request).is_err());
    request.file_name = Some("Orbit.mkv".into());
    request.episode = MessageField::some(EpisodeRef {
        absolute_number: Some(21),
        ..Default::default()
    });
    let query = SearchQuery::from_request(&request).unwrap();
    assert!(query.imdb_id.is_none() && query.tmdb_id.is_none());
    assert!(query.parent_imdb_id.is_none() && query.parent_tmdb_id.is_none());
    assert_eq!(query.episode_number, Some(21));
    assert_eq!(query.query.as_deref(), Some("orbit.mkv"));
}

#[test]
fn episode_zero_is_preserved_distinct_from_unset() {
    let mut zero = entry(MediaDomain::MEDIA_DOMAIN_SHOW);
    zero.episode = MessageField::some(EpisodeRef {
        canonical_media_id: "media".into(),
        season_number: Some(0),
        episode_number: Some(0),
        ..Default::default()
    });
    let zero_query = SearchQuery::from_request(&zero).unwrap();
    assert_eq!(zero_query.season_number, Some(0));
    assert_eq!(zero_query.episode_number, Some(0));

    let mut unset = entry(MediaDomain::MEDIA_DOMAIN_SHOW);
    unset.episode = MessageField::some(EpisodeRef {
        canonical_media_id: "media".into(),
        season_number: Some(1),
        episode_number: None,
        ..Default::default()
    });
    let unset_query = SearchQuery::from_request(&unset).unwrap();
    assert_eq!(unset_query.season_number, Some(1));
    assert_eq!(unset_query.episode_number, None);
}

#[test]
fn credentials_must_be_mounted_files_and_configuration_has_finite_bounds() {
    let config = OpenSubtitlesConfig::default();
    for raw in ["/run/secrets/key", "file://relative", "inline"] {
        assert!(config.clone().with_api_key_file(raw).is_err());
        assert!(config.clone().with_login_files(raw, raw).is_err());
    }
    for endpoint in [
        "https://user:pass@api.example/",
        "http://api.opensubtitles.com",
        "http://127.0.0.1/?key=private",
        "file:///etc/hosts",
    ] {
        let error = config
            .clone()
            .with_api_base_url(endpoint)
            .validate()
            .unwrap_err();
        assert!(!error.to_string().contains(endpoint));
    }
    for bytes in [0, usize::MAX] {
        assert!(
            config
                .clone()
                .with_max_payload_bytes(bytes)
                .validate()
                .is_err()
        );
    }
    assert!(
        config
            .with_request_timeout(Duration::ZERO)
            .validate()
            .is_err()
    );
}
