//! OpenSubtitles REST API v1 client, response mapping, and rate-limit header tracking.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, USER_AGENT};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use suyori_contracts::buffa::MessageField;
use suyori_contracts::buffa_types::google::protobuf::Timestamp;
use suyori_contracts::suyori::common::v1::ExternalId;
use suyori_contracts::suyori::plugin::v1::{
    FetchSubtitleResponse, RateLimitBucket, SearchSubtitlesRequest, SubtitleTrack,
};
use thiserror::Error;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::sync::RwLock;
use url::Url;

use crate::config::validate_http_url;
use crate::service::PLUGIN_ID;

const API_KEY_HEADER: &str = "Api-Key";

/// Tracked snapshot for a single upstream rate-limit or download quota bucket.
#[derive(Debug, Clone)]
pub struct RateLimitSnapshot {
    /// Logical bucket identifier reported in `GetRateLimitStatus`.
    pub bucket_name: String,
    /// Maximum budget for the window.
    pub limit: u32,
    /// Remaining budget for the window.
    pub remaining: u32,
    /// Optional reset timestamp (UTC Unix epoch seconds).
    pub reset_at_unix: Option<i64>,
}

impl RateLimitSnapshot {
    /// Convert this snapshot into a Protobuf [`RateLimitBucket`].
    pub fn to_proto(&self) -> RateLimitBucket {
        RateLimitBucket {
            bucket_name: self.bucket_name.clone(),
            limit: self.limit,
            remaining: self.remaining,
            reset_at: match self.reset_at_unix {
                Some(secs) => MessageField::some(Timestamp {
                    seconds: secs,
                    nanos: 0,
                    ..Default::default()
                }),
                None => MessageField::none(),
            },
            ..Default::default()
        }
    }
}

/// Errors produced when communicating with the OpenSubtitles REST API v1.
#[derive(Debug, Error)]
pub enum OpenSubtitlesError {
    /// Request parameters were invalid or incomplete.
    #[error("invalid request: {0}")]
    InvalidArgument(String),

    /// Required API key was not configured.
    #[error("missing configuration: {0}")]
    MissingConfig(String),

    /// Upstream rejected credentials or authorization.
    #[error("OpenSubtitles authentication error ({status}): {message}")]
    Auth {
        /// HTTP status code.
        status: u16,
        /// Safe error message.
        message: String,
    },

    /// Upstream rate limit or daily download quota exceeded.
    #[error("OpenSubtitles rate limit exceeded: {0}")]
    RateLimited(String),

    /// Requested subtitle track or file was not found.
    #[error("subtitle not found: {0}")]
    NotFound(String),

    /// Upstream returned an unexpected HTTP or decode error.
    #[error("OpenSubtitles upstream error: {0}")]
    Upstream(String),

    /// Downloaded subtitle payload exceeded configured maximum size.
    #[error("subtitle payload exceeds maximum size of {max_bytes} bytes")]
    PayloadTooLarge {
        /// Configured byte limit.
        max_bytes: usize,
    },
}

/// Query criteria extracted from a [`SearchSubtitlesRequest`].
#[derive(Debug, Default, Clone)]
pub struct SearchQuery {
    /// IMDb numeric identifier (leading `tt` stripped when numeric).
    pub imdb_id: Option<String>,
    /// TMDB identifier.
    pub tmdb_id: Option<String>,
    /// OpenSubtitles 64-bit file hash (`moviehash`).
    pub moviehash: Option<String>,
    /// Fallback text query from `release_title` when no strong IDs or hash exist.
    pub query: Option<String>,
    /// Comma-separated lowercase language codes.
    pub languages: Option<String>,
    /// Optional season number.
    pub season_number: Option<u32>,
    /// Optional episode number.
    pub episode_number: Option<u32>,
}

impl SearchQuery {
    /// Extract OpenSubtitles query parameters from a Suyori [`SearchSubtitlesRequest`].
    pub fn from_request(req: &SearchSubtitlesRequest) -> Result<Self, OpenSubtitlesError> {
        let mut q = Self::default();

        if let Some(media) = req.media.as_option() {
            q.imdb_id = find_external_id(&media.external_ids, &["imdb"]).map(normalize_imdb_id);
            q.tmdb_id = find_external_id(&media.external_ids, &["tmdb"]);
        }

        if let Some(ep) = req.episode.as_option() {
            if q.imdb_id.is_none() {
                q.imdb_id = find_external_id(&ep.external_ids, &["imdb"]).map(normalize_imdb_id);
            }
            if q.tmdb_id.is_none() {
                q.tmdb_id = find_external_id(&ep.external_ids, &["tmdb"]);
            }
            if let Some(season) = ep.season_number {
                q.season_number = Some(season);
            }
            if ep.episode_number > 0 {
                q.episode_number = Some(ep.episode_number);
            }
        }

        let hash = req.file_hash.trim();
        if !hash.is_empty() {
            q.moviehash = Some(hash.to_ascii_lowercase());
        }

        let title = req.release_title.trim();
        if !title.is_empty() && q.imdb_id.is_none() && q.tmdb_id.is_none() && q.moviehash.is_none()
        {
            q.query = Some(title.to_owned());
        }

        let langs: BTreeSet<String> = req
            .languages
            .iter()
            .map(|l| l.trim().to_ascii_lowercase())
            .filter(|l| !l.is_empty())
            .collect();
        if !langs.is_empty() {
            q.languages = Some(langs.into_iter().collect::<Vec<_>>().join(","));
        }

        if q.imdb_id.is_none() && q.tmdb_id.is_none() && q.moviehash.is_none() && q.query.is_none()
        {
            return Err(OpenSubtitlesError::InvalidArgument(
                "at least one of imdb_id, tmdb_id, file_hash, or release_title is required".into(),
            ));
        }

        Ok(q)
    }

    fn has_strong_id(&self) -> bool {
        self.imdb_id.is_some() || self.tmdb_id.is_some()
    }
}

/// Parse an OpenSubtitles numeric `file_id` from a Suyori `track_id`.
///
/// Accepts plain numeric IDs (e.g. `"987654"`) as well as prefixed track IDs
/// emitted by this plugin (e.g. `"os:987654"` or `"os:987654:srt"`).
pub fn parse_track_file_id(track_id: &str) -> Result<u64, OpenSubtitlesError> {
    let trimmed = track_id.trim();
    if trimmed.is_empty() {
        return Err(OpenSubtitlesError::InvalidArgument(
            "track_id must not be empty".into(),
        ));
    }

    let candidate = if let Some(rest) = trimmed.strip_prefix("os:") {
        rest.split(':').next().unwrap_or_default()
    } else {
        trimmed
    };

    let file_id = candidate.parse::<u64>().map_err(|_| {
        OpenSubtitlesError::InvalidArgument(format!("invalid OpenSubtitles track_id `{trimmed}`"))
    })?;
    if file_id == 0 {
        return Err(OpenSubtitlesError::InvalidArgument(
            "OpenSubtitles file_id must be greater than zero".into(),
        ));
    }
    Ok(file_id)
}

/// Check upstream API reachability via `GET /infos/formats`.
pub async fn check_health(
    http: &Client,
    api_base_url: &str,
    api_key: &str,
    user_agent: &str,
    rate_limits: &RwLock<BTreeMap<String, RateLimitSnapshot>>,
) -> Result<(), OpenSubtitlesError> {
    let url = build_endpoint_url(api_base_url, "infos/formats")?;
    let resp = http
        .get(url)
        .header(API_KEY_HEADER, api_key)
        .header(USER_AGENT, user_agent)
        .header(ACCEPT, "application/json")
        .send()
        .await
        .map_err(|err| OpenSubtitlesError::Upstream(format!("health probe failed: {err}")))?;

    record_rate_limit_headers(resp.headers(), rate_limits).await;
    map_http_status(resp.status(), "health check").await?;
    Ok(())
}

/// Query OpenSubtitles `GET /subtitles` and map tracks into Suyori [`SubtitleTrack`] records.
pub async fn search_subtitles(
    http: &Client,
    api_base_url: &str,
    api_key: &str,
    user_agent: &str,
    query: &SearchQuery,
    rate_limits: &RwLock<BTreeMap<String, RateLimitSnapshot>>,
) -> Result<Vec<SubtitleTrack>, OpenSubtitlesError> {
    let mut url = build_endpoint_url(api_base_url, "subtitles")?;
    {
        let mut pairs = url.query_pairs_mut();
        if let Some(imdb_id) = &query.imdb_id {
            pairs.append_pair("imdb_id", imdb_id);
        }
        if let Some(tmdb_id) = &query.tmdb_id {
            pairs.append_pair("tmdb_id", tmdb_id);
        }
        if let Some(moviehash) = &query.moviehash {
            pairs.append_pair("moviehash", moviehash);
        }
        if let Some(text) = &query.query {
            pairs.append_pair("query", text);
        }
        if let Some(languages) = &query.languages {
            pairs.append_pair("languages", languages);
        }
        if let Some(season) = query.season_number {
            pairs.append_pair("season_number", &season.to_string());
        }
        if let Some(episode) = query.episode_number {
            pairs.append_pair("episode_number", &episode.to_string());
        }
    }

    let resp = http
        .get(url)
        .header(API_KEY_HEADER, api_key)
        .header(USER_AGENT, user_agent)
        .header(ACCEPT, "application/json")
        .send()
        .await
        .map_err(|err| OpenSubtitlesError::Upstream(format!("search request failed: {err}")))?;

    record_rate_limit_headers(resp.headers(), rate_limits).await;
    let status = resp.status();
    if !status.is_success() {
        let body_msg = extract_error_message(resp).await;
        return Err(status_to_error(status, &body_msg));
    }

    let parsed: SearchResponseDto = resp.json().await.map_err(|err| {
        OpenSubtitlesError::Upstream(format!("failed to decode search JSON: {err}"))
    })?;

    let mut tracks = Vec::new();
    for item in parsed.data {
        let attrs = item.attributes;
        let language = attrs
            .language
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let hearing_impaired = attrs.hearing_impaired.unwrap_or(false);
        let forced = attrs.foreign_parts_only.unwrap_or(false);
        let confidence = if attrs.moviehash_match == Some(true) {
            1.0
        } else if query.has_strong_id() {
            0.85
        } else {
            0.6
        };

        for file in attrs.files {
            if file.file_id == 0 {
                continue;
            }
            let format = file
                .file_name
                .as_deref()
                .and_then(infer_format_from_filename)
                .unwrap_or_else(|| "srt".to_owned());
            let label = attrs
                .release
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    file.file_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("OpenSubtitles #{}", file.file_id));

            tracks.push(SubtitleTrack {
                track_id: format!("os:{}", file.file_id),
                language: language.clone(),
                label,
                format,
                hearing_impaired,
                forced,
                source_plugin_id: PLUGIN_ID.to_owned(),
                match_confidence: Some(confidence),
                ..Default::default()
            });
        }
    }

    Ok(tracks)
}

/// Request a temporary download link via `POST /download` and fetch subtitle bytes.
pub async fn fetch_subtitle(
    http: &Client,
    api_base_url: &str,
    api_key: &str,
    user_agent: &str,
    file_id: u64,
    max_payload_bytes: usize,
    rate_limits: &RwLock<BTreeMap<String, RateLimitSnapshot>>,
) -> Result<FetchSubtitleResponse, OpenSubtitlesError> {
    let url = build_endpoint_url(api_base_url, "download")?;
    let req_body = DownloadRequestDto { file_id };

    let resp = http
        .post(url)
        .header(API_KEY_HEADER, api_key)
        .header(USER_AGENT, user_agent)
        .header(ACCEPT, "application/json")
        .header(CONTENT_TYPE, "application/json")
        .json(&req_body)
        .send()
        .await
        .map_err(|err| {
            OpenSubtitlesError::Upstream(format!("download link request failed: {err}"))
        })?;

    record_rate_limit_headers(resp.headers(), rate_limits).await;
    let status = resp.status();
    if !status.is_success() {
        let body_msg = extract_error_message(resp).await;
        return Err(status_to_error(status, &body_msg));
    }

    let dl: DownloadResponseDto = resp.json().await.map_err(|err| {
        OpenSubtitlesError::Upstream(format!("failed to decode download JSON: {err}"))
    })?;

    record_download_quota(&dl, rate_limits).await;

    let download_url = validate_http_url(&dl.link, "download.link").map_err(|err| {
        OpenSubtitlesError::Upstream(format!("invalid download link from OpenSubtitles: {err}"))
    })?;

    // Fetch raw subtitle payload from temporary link WITHOUT forwarding Api-Key.
    let file_resp = http
        .get(download_url.clone())
        .header(USER_AGENT, user_agent)
        .send()
        .await
        .map_err(|err| {
            OpenSubtitlesError::Upstream(format!("subtitle file download failed: {err}"))
        })?;

    let file_status = file_resp.status();
    if !file_status.is_success() {
        return Err(status_to_error(file_status, "subtitle payload download"));
    }

    if let Some(len) = file_resp.content_length()
        && len > max_payload_bytes as u64
    {
        return Err(OpenSubtitlesError::PayloadTooLarge {
            max_bytes: max_payload_bytes,
        });
    }

    let resp_content_type = file_resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let payload = file_resp
        .bytes()
        .await
        .map_err(|err| {
            OpenSubtitlesError::Upstream(format!("failed reading subtitle bytes: {err}"))
        })?
        .to_vec();

    if payload.len() > max_payload_bytes {
        return Err(OpenSubtitlesError::PayloadTooLarge {
            max_bytes: max_payload_bytes,
        });
    }

    let format = dl
        .file_name
        .as_deref()
        .and_then(infer_format_from_filename)
        .or_else(|| infer_format_from_filename(download_url.path()))
        .unwrap_or_else(|| "srt".to_owned());

    let content_type = content_type_for_format(&format)
        .map(ToOwned::to_owned)
        .or(resp_content_type)
        .unwrap_or_else(|| "application/octet-stream".to_owned());

    Ok(FetchSubtitleResponse {
        format,
        content_type,
        payload,
        ..Default::default()
    })
}

fn build_endpoint_url(base: &str, relative_path: &str) -> Result<Url, OpenSubtitlesError> {
    let trimmed = base.trim_end_matches('/');
    let rel = relative_path.trim_start_matches('/');
    let full = format!("{trimmed}/{rel}");
    validate_http_url(&full, "OPENSUBTITLES_API_BASE")
        .map_err(|err| OpenSubtitlesError::Upstream(err.to_string()))
}

fn find_external_id(ids: &[ExternalId], providers: &[&str]) -> Option<String> {
    ids.iter().find_map(|ext| {
        let prov = ext.provider.trim();
        let val = ext.value.trim();
        if !val.is_empty() && providers.iter().any(|p| prov.eq_ignore_ascii_case(p)) {
            Some(val.to_owned())
        } else {
            None
        }
    })
}

fn normalize_imdb_id(raw: String) -> String {
    let trimmed = raw.trim();
    if let Some(stripped) = trimmed
        .strip_prefix("tt")
        .or_else(|| trimmed.strip_prefix("TT"))
        && !stripped.is_empty()
        && stripped.chars().all(|c| c.is_ascii_digit())
    {
        return stripped.to_owned();
    }
    trimmed.to_owned()
}

fn infer_format_from_filename(name: &str) -> Option<String> {
    let ext = name
        .rsplit('.')
        .next()
        .filter(|e| *e != name)
        .map(|e| e.trim().to_ascii_lowercase())?;
    match ext.as_str() {
        "srt" | "ass" | "ssa" | "vtt" | "sub" | "smi" | "mpl" | "dfxp" | "ttml" => Some(ext),
        _ => None,
    }
}

fn content_type_for_format(format: &str) -> Option<&'static str> {
    match format {
        "srt" => Some("application/x-subrip"),
        "vtt" => Some("text/vtt; charset=utf-8"),
        "ass" | "ssa" => Some("text/x-ssa; charset=utf-8"),
        "sub" | "smi" | "mpl" => Some("text/plain; charset=utf-8"),
        "ttml" | "dfxp" => Some("application/ttml+xml"),
        _ => None,
    }
}

async fn map_http_status(status: StatusCode, context: &str) -> Result<(), OpenSubtitlesError> {
    if status.is_success() {
        Ok(())
    } else {
        Err(status_to_error(status, context))
    }
}

fn status_to_error(status: StatusCode, detail: &str) -> OpenSubtitlesError {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => OpenSubtitlesError::Auth {
            status: status.as_u16(),
            message: detail.to_owned(),
        },
        StatusCode::NOT_FOUND => OpenSubtitlesError::NotFound(detail.to_owned()),
        StatusCode::TOO_MANY_REQUESTS | StatusCode::NOT_ACCEPTABLE => {
            OpenSubtitlesError::RateLimited(detail.to_owned())
        }
        other => OpenSubtitlesError::Upstream(format!("HTTP {}: {detail}", other.as_u16())),
    }
}

async fn extract_error_message(resp: reqwest::Response) -> String {
    let status = resp.status();
    if let Ok(text) = resp.text().await {
        if let Ok(parsed) = serde_json::from_str::<ApiErrorDto>(&text)
            && let Some(msg) = parsed.message
            && !msg.trim().is_empty()
        {
            return msg;
        }
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return trimmed.chars().take(200).collect();
        }
    }
    status
        .canonical_reason()
        .unwrap_or("request failed")
        .to_owned()
}

async fn record_rate_limit_headers(
    headers: &HeaderMap,
    store: &RwLock<BTreeMap<String, RateLimitSnapshot>>,
) {
    let mut updates = Vec::new();

    if let Some(snap) = parse_header_bucket(
        headers,
        "opensubtitles_api",
        &["x-ratelimit-limit", "ratelimit-limit"],
        &["x-ratelimit-remaining", "ratelimit-remaining"],
        &["x-ratelimit-reset", "ratelimit-reset", "retry-after"],
    ) {
        updates.push(snap);
    }

    if let Some(snap) = parse_header_bucket(
        headers,
        "opensubtitles_api_second",
        &["x-ratelimit-limit-second"],
        &["x-ratelimit-remaining-second"],
        &["x-ratelimit-reset-second", "retry-after"],
    ) {
        updates.push(snap);
    }

    if let Some(snap) = parse_header_bucket(
        headers,
        "opensubtitles_api_day",
        &["x-ratelimit-limit-day"],
        &["x-ratelimit-remaining-day"],
        &["x-ratelimit-reset-day"],
    ) {
        updates.push(snap);
    }

    if !updates.is_empty() {
        let mut guard = store.write().await;
        for snap in updates {
            guard.insert(snap.bucket_name.clone(), snap);
        }
    }
}

async fn record_download_quota(
    dl: &DownloadResponseDto,
    store: &RwLock<BTreeMap<String, RateLimitSnapshot>>,
) {
    let Some(remaining) = dl.remaining else {
        return;
    };
    let requests = dl.requests.unwrap_or(0);
    let limit = remaining.saturating_add(requests);
    let reset_at_unix = dl
        .reset_time_utc
        .as_deref()
        .and_then(|s| OffsetDateTime::parse(s.trim(), &Rfc3339).ok())
        .map(OffsetDateTime::unix_timestamp);

    let snap = RateLimitSnapshot {
        bucket_name: "opensubtitles_downloads".to_owned(),
        limit,
        remaining,
        reset_at_unix,
    };
    store.write().await.insert(snap.bucket_name.clone(), snap);
}

fn parse_header_bucket(
    headers: &HeaderMap,
    bucket_name: &str,
    limit_keys: &[&str],
    remaining_keys: &[&str],
    reset_keys: &[&str],
) -> Option<RateLimitSnapshot> {
    let limit = first_u32_header(headers, limit_keys)?;
    let remaining = first_u32_header(headers, remaining_keys).unwrap_or(0);
    let reset_at_unix = first_reset_header(headers, reset_keys);

    Some(RateLimitSnapshot {
        bucket_name: bucket_name.to_owned(),
        limit,
        remaining,
        reset_at_unix,
    })
}

fn first_u32_header(headers: &HeaderMap, names: &[&str]) -> Option<u32> {
    names.iter().find_map(|name| {
        headers
            .get(*name)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u32>().ok())
    })
}

fn first_reset_header(headers: &HeaderMap, names: &[&str]) -> Option<i64> {
    names.iter().find_map(|name| {
        let raw = headers.get(*name)?.to_str().ok()?.trim();
        if let Ok(parsed) = raw.parse::<i64>() {
            // Treat large numbers as Unix epoch seconds and small positive values as delta seconds.
            if parsed > 1_000_000_000 {
                return Some(parsed);
            }
            if parsed >= 0 {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
                    .unwrap_or(0);
                return Some(now.saturating_add(parsed));
            }
        }
        OffsetDateTime::parse(raw, &Rfc3339)
            .ok()
            .map(OffsetDateTime::unix_timestamp)
    })
}

#[derive(Debug, Deserialize)]
struct ApiErrorDto {
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SearchResponseDto {
    #[serde(default)]
    data: Vec<SubtitleItemDto>,
}

#[derive(Debug, Deserialize)]
struct SubtitleItemDto {
    attributes: SubtitleAttributesDto,
}

#[derive(Debug, Deserialize)]
struct SubtitleAttributesDto {
    language: Option<String>,
    hearing_impaired: Option<bool>,
    foreign_parts_only: Option<bool>,
    moviehash_match: Option<bool>,
    release: Option<String>,
    #[serde(default)]
    files: Vec<SubtitleFileDto>,
}

#[derive(Debug, Deserialize)]
struct SubtitleFileDto {
    file_id: u64,
    file_name: Option<String>,
}

#[derive(Debug, Serialize)]
struct DownloadRequestDto {
    file_id: u64,
}

#[derive(Debug, Deserialize)]
struct DownloadResponseDto {
    link: String,
    file_name: Option<String>,
    requests: Option<u32>,
    remaining: Option<u32>,
    reset_time_utc: Option<String>,
}
