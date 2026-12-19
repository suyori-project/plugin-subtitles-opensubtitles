//! Observed request budgets, download quota and provider backoff.
use crate::client::OpenSubtitlesError;
use crate::download::DownloadResponseDto;
use reqwest::{StatusCode, header::HeaderMap};
use std::collections::BTreeMap;
use std::time::UNIX_EPOCH;
use suyori_contracts::buffa::MessageField;
use suyori_contracts::buffa_types::google::protobuf::Timestamp;
use suyori_contracts::suyori::plugin::v1::RateLimitBucket;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::sync::RwLock;

pub(crate) type Limits = RwLock<BTreeMap<String, RateLimitSnapshot>>;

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

pub(crate) async fn check_backoff(store: &Limits) -> Result<(), OpenSubtitlesError> {
    if let Some(reset) = store
        .read()
        .await
        .get("opensubtitles_retry")
        .and_then(|s| s.reset_at_unix)
        && reset > OffsetDateTime::now_utc().unix_timestamp()
    {
        return Err(OpenSubtitlesError::RateLimited(
            "waiting for Retry-After".into(),
        ));
    }
    Ok(())
}

pub(crate) async fn record_rate_limit_headers(
    status: StatusCode,
    headers: &HeaderMap,
    store: &RwLock<BTreeMap<String, RateLimitSnapshot>>,
) {
    let mut updates = Vec::new();
    if matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
    ) && let Some(reset) = first_reset_header(headers, &["retry-after"])
    {
        updates.push(RateLimitSnapshot {
            bucket_name: "opensubtitles_retry".into(),
            limit: 0,
            remaining: 0,
            reset_at_unix: Some(reset),
        });
    }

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

pub(crate) async fn record_download_quota(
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
            if *name != "retry-after" && parsed > 1_000_000_000 {
                return (parsed <= 253_402_300_799).then_some(parsed);
            }
            if parsed >= 0 {
                let now = OffsetDateTime::now_utc();
                // Do not resume a fractional second early when the provider specifies
                // a relative delay. Keep the reported Timestamp representable.
                let rounded = i64::from(now.nanosecond() != 0 && parsed != 0);
                let at = now
                    .unix_timestamp()
                    .checked_add(parsed)?
                    .checked_add(rounded)?;
                return (at <= 253_402_300_799).then_some(at);
            }
        }
        if let Ok(date) = httpdate::parse_http_date(raw) {
            return date
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_secs()
                .try_into()
                .ok();
        }
        OffsetDateTime::parse(raw, &Rfc3339)
            .ok()
            .map(OffsetDateTime::unix_timestamp)
    })
}
