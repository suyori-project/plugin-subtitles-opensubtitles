//! OpenSubtitles API transport. Temporary subtitle links use a separate unauthenticated client.
use reqwest::{
    Client, Response, StatusCode,
    header::{ACCEPT, HeaderValue},
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};
use thiserror::Error;
use tokio::sync::Mutex;
use url::Url;

use crate::{
    OpenSubtitlesConfig,
    auth::Sessions,
    rate::{Limits, check_backoff, record_rate_limit_headers},
};

pub use crate::{rate::RateLimitSnapshot, search::SearchQuery};
const API_KEY_HEADER: &str = "Api-Key";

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
        OpenSubtitlesError::InvalidArgument("invalid OpenSubtitles track_id".into())
    })?;
    if file_id == 0 {
        return Err(OpenSubtitlesError::InvalidArgument(
            "OpenSubtitles file_id must be greater than zero".into(),
        ));
    }
    Ok(file_id)
}

pub(crate) fn status_to_error(status: StatusCode, detail: &str) -> OpenSubtitlesError {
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

pub(crate) struct Provider {
    pub(crate) http: Client,
    pub(crate) config: Arc<OpenSubtitlesConfig>,
    pub(crate) api: Url,
    pub(crate) limits: Limits,
    pub(crate) sessions: Mutex<Sessions>,
}

pub(crate) fn upstream(message: &'static str) -> OpenSubtitlesError {
    OpenSubtitlesError::Upstream(message.into())
}

pub(crate) fn http_builder(
    config: &OpenSubtitlesConfig,
) -> Result<reqwest::ClientBuilder, OpenSubtitlesError> {
    let tls = suyori_plugin_sdk::default_tls_client_config()
        .map_err(|_| upstream("could not configure HTTPS"))?;
    Ok(Client::builder()
        .use_preconfigured_tls((*tls).clone())
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(config.request_timeout)
        .user_agent(&config.user_agent))
}

impl Provider {
    pub(crate) fn new(config: Arc<OpenSubtitlesConfig>) -> Result<Self, OpenSubtitlesError> {
        let mut api = config.validate().map_err(|_| {
            OpenSubtitlesError::MissingConfig("invalid provider configuration".into())
        })?;
        if !api.path().ends_with('/') {
            api.path_segments_mut()
                .map_err(|_| upstream("invalid API base"))?
                .push("");
        }
        Ok(Self {
            http: http_builder(&config)?
                .build()
                .map_err(|_| upstream("HTTP client initialization failed"))?,
            config,
            api,
            limits: Limits::default(),
            sessions: Mutex::default(),
        })
    }

    pub(crate) fn api_key(&self) -> Result<HeaderValue, OpenSubtitlesError> {
        let secret = self.config.api_key.as_ref().ok_or_else(|| {
            OpenSubtitlesError::MissingConfig("OPENSUBTITLES_API_KEY_FILE is not configured".into())
        })?;
        let mut header = HeaderValue::from_str(secret.expose())
            .map_err(|_| OpenSubtitlesError::MissingConfig("invalid API key".into()))?;
        header.set_sensitive(true);
        Ok(header)
    }

    pub(crate) async fn send(
        &self,
        req: reqwest::RequestBuilder,
    ) -> Result<Response, OpenSubtitlesError> {
        check_backoff(&self.limits).await?;
        let resp = req
            .header(API_KEY_HEADER, self.api_key()?)
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(|_| upstream("API request failed"))?;
        record_rate_limit_headers(resp.status(), resp.headers(), &self.limits).await;
        if !resp.status().is_success() {
            return Err(status_to_error(resp.status(), "API request rejected"));
        }
        Ok(resp)
    }

    pub(crate) async fn api<T: DeserializeOwned>(
        &self,
        path: &str,
        params: Option<&BTreeMap<&str, String>>,
        post: Option<Value>,
    ) -> Result<T, OpenSubtitlesError> {
        let mut session = self.session(None).await?;
        for attempt in 0..2 {
            let origin = session.as_ref().map_or(&self.api, |s| &s.base);
            let url = origin
                .join(path)
                .map_err(|_| upstream("invalid API endpoint"))?;
            let mut req = match &post {
                None => self.http.get(url),
                Some(body) => self.http.post(url).json(body),
            };
            if let Some(query) = params {
                req = req.query(query);
            }
            if let Some(s) = &session {
                req = req.bearer_auth(s.token.expose());
            }
            match self.send(req).await {
                Err(OpenSubtitlesError::Auth { status: 401, .. })
                    if attempt == 0 && session.is_some() =>
                {
                    session = self.session(session.as_ref()).await?;
                }
                other => return json(other?).await,
            }
        }
        Err(upstream("API request failed"))
    }
}

pub(crate) async fn json<T: DeserializeOwned>(resp: Response) -> Result<T, OpenSubtitlesError> {
    let bytes = bounded_body(resp, 2 * 1024 * 1024)
        .await
        .map_err(|_| upstream("could not read bounded API response"))?;
    serde_json::from_slice(&bytes).map_err(|_| upstream("invalid API response"))
}

pub(crate) async fn bounded_body(
    mut resp: Response,
    max_bytes: usize,
) -> Result<Vec<u8>, OpenSubtitlesError> {
    if resp
        .content_length()
        .is_some_and(|len| len > max_bytes as u64)
    {
        return Err(OpenSubtitlesError::PayloadTooLarge { max_bytes });
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|_| upstream("could not read response"))?
    {
        if chunk.len() > max_bytes - body.len() {
            return Err(OpenSubtitlesError::PayloadTooLarge { max_bytes });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
