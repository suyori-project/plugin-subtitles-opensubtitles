//! Configuration loading for `suyori-plugin-subtitles-opensubtitles`.

use std::env;
use std::time::Duration;

use suyori_plugin_sdk::{SecretString, read_secret_file};
use thiserror::Error;
use url::Url;

/// Default OpenSubtitles REST API v1 base URL.
pub const DEFAULT_API_BASE_URL: &str = "https://api.opensubtitles.com/api/v1";
/// Default HTTP `User-Agent` header sent to OpenSubtitles.
pub const DEFAULT_USER_AGENT: &str = concat!("Suyori v", env!("CARGO_PKG_VERSION"));
/// Default outbound HTTP request timeout in milliseconds.
pub const DEFAULT_TIMEOUT_MS: u64 = 15_000;
/// Default maximum downloaded subtitle payload size in bytes (10 MiB).
pub const DEFAULT_MAX_PAYLOAD_BYTES: usize = 10 * 1024 * 1024;

/// Environment variable overriding the OpenSubtitles REST API v1 base URL.
pub const ENV_OPENSUBTITLES_API_BASE: &str = "OPENSUBTITLES_API_BASE";
/// Environment variable pointing to a `file://` OpenSubtitles API key secret.
pub const ENV_OPENSUBTITLES_API_KEY_FILE: &str = "OPENSUBTITLES_API_KEY_FILE";
/// Environment variable overriding the OpenSubtitles `User-Agent` header.
pub const ENV_OPENSUBTITLES_USER_AGENT: &str = "OPENSUBTITLES_USER_AGENT";
/// Environment variable overriding the outbound HTTP request timeout in milliseconds.
pub const ENV_OPENSUBTITLES_TIMEOUT_MS: &str = "OPENSUBTITLES_TIMEOUT_MS";
/// Environment variable overriding the maximum subtitle download payload size in bytes.
pub const ENV_OPENSUBTITLES_MAX_PAYLOAD_BYTES: &str = "OPENSUBTITLES_MAX_PAYLOAD_BYTES";

/// Errors raised while loading or validating [`OpenSubtitlesConfig`].
#[derive(Debug, Error)]
pub enum OpenSubtitlesConfigError {
    /// Configured URL is invalid or uses an unsupported scheme.
    #[error("invalid URL for `{field}`: {reason}")]
    InvalidUrl {
        /// Configuration field name.
        field: &'static str,
        /// Safe diagnostic description.
        reason: String,
    },

    /// Failed to read a secret file via `suyori_plugin_sdk::read_secret_file`.
    #[error("secret load failure for `{field}`: {source}")]
    SecretRead {
        /// Configuration field name.
        field: &'static str,
        /// Underlying redacted SDK error.
        #[source]
        source: suyori_plugin_sdk::SdkError,
    },

    /// Integer configuration field could not be parsed or was out of range.
    #[error("invalid integer for `{field}`: {reason}")]
    InvalidInteger {
        /// Configuration field name.
        field: &'static str,
        /// Parse or range failure reason.
        reason: String,
    },

    /// Configuration string value is invalid.
    #[error("invalid value for `{field}`: {reason}")]
    InvalidValue {
        /// Configuration field name.
        field: &'static str,
        /// Validation failure reason.
        reason: String,
    },
}

/// Runtime configuration for `suyori-plugin-subtitles-opensubtitles`.
#[derive(Debug, Clone)]
pub struct OpenSubtitlesConfig {
    /// OpenSubtitles REST API v1 base URL (without trailing slash required).
    pub api_base_url: String,
    /// OpenSubtitles API key loaded strictly from a `file://` secret path.
    pub api_key: Option<SecretString>,
    /// `User-Agent` header sent on OpenSubtitles API requests.
    pub user_agent: String,
    /// Outbound HTTP request timeout.
    pub request_timeout: Duration,
    /// Upper bound on downloaded subtitle payload size in bytes.
    pub max_payload_bytes: usize,
}

impl Default for OpenSubtitlesConfig {
    fn default() -> Self {
        Self {
            api_base_url: DEFAULT_API_BASE_URL.to_owned(),
            api_key: None,
            user_agent: DEFAULT_USER_AGENT.to_owned(),
            request_timeout: Duration::from_millis(DEFAULT_TIMEOUT_MS),
            max_payload_bytes: DEFAULT_MAX_PAYLOAD_BYTES,
        }
    }
}

impl OpenSubtitlesConfig {
    /// Override the OpenSubtitles API base URL (useful for tests or mirrors).
    pub fn with_api_base_url(mut self, url: impl Into<String>) -> Self {
        self.api_base_url = url.into();
        self
    }

    /// Load the OpenSubtitles API key from a `file://` URI or local filesystem path.
    pub fn with_api_key_file(
        mut self,
        uri_or_path: &str,
    ) -> Result<Self, OpenSubtitlesConfigError> {
        let key = read_secret_file(uri_or_path).map_err(|source| {
            OpenSubtitlesConfigError::SecretRead {
                field: ENV_OPENSUBTITLES_API_KEY_FILE,
                source,
            }
        })?;
        self.api_key = Some(key);
        Ok(self)
    }

    /// Override the `User-Agent` header sent to OpenSubtitles.
    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = user_agent.into();
        self
    }

    /// Override the outbound HTTP request timeout.
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Override the maximum subtitle download payload size in bytes.
    pub fn with_max_payload_bytes(mut self, max_bytes: usize) -> Self {
        self.max_payload_bytes = max_bytes;
        self
    }

    /// Load configuration from process environment variables and `file://` secret paths.
    pub fn from_env() -> Result<Self, OpenSubtitlesConfigError> {
        let mut cfg = Self::default();

        if let Some(url) = non_empty_env(ENV_OPENSUBTITLES_API_BASE) {
            cfg.api_base_url = url;
        }
        if let Some(key_path) = non_empty_env(ENV_OPENSUBTITLES_API_KEY_FILE) {
            cfg = cfg.with_api_key_file(&key_path)?;
        }
        if let Some(ua) = non_empty_env(ENV_OPENSUBTITLES_USER_AGENT) {
            cfg.user_agent = ua;
        }
        if let Some(raw_timeout) = non_empty_env(ENV_OPENSUBTITLES_TIMEOUT_MS) {
            let ms = raw_timeout.parse::<u64>().map_err(|err| {
                OpenSubtitlesConfigError::InvalidInteger {
                    field: ENV_OPENSUBTITLES_TIMEOUT_MS,
                    reason: err.to_string(),
                }
            })?;
            if ms == 0 {
                return Err(OpenSubtitlesConfigError::InvalidInteger {
                    field: ENV_OPENSUBTITLES_TIMEOUT_MS,
                    reason: "must be greater than zero".into(),
                });
            }
            cfg.request_timeout = Duration::from_millis(ms);
        }
        if let Some(raw_max) = non_empty_env(ENV_OPENSUBTITLES_MAX_PAYLOAD_BYTES) {
            let max_bytes = raw_max.parse::<usize>().map_err(|err| {
                OpenSubtitlesConfigError::InvalidInteger {
                    field: ENV_OPENSUBTITLES_MAX_PAYLOAD_BYTES,
                    reason: err.to_string(),
                }
            })?;
            if max_bytes == 0 {
                return Err(OpenSubtitlesConfigError::InvalidInteger {
                    field: ENV_OPENSUBTITLES_MAX_PAYLOAD_BYTES,
                    reason: "must be greater than zero".into(),
                });
            }
            cfg.max_payload_bytes = max_bytes;
        }

        cfg.validate()?;
        Ok(cfg)
    }

    /// Validate URL syntax, scheme, host, and non-empty `User-Agent`.
    pub fn validate(&self) -> Result<Url, OpenSubtitlesConfigError> {
        let parsed = validate_http_url(&self.api_base_url, ENV_OPENSUBTITLES_API_BASE)?;
        if self.user_agent.trim().is_empty() {
            return Err(OpenSubtitlesConfigError::InvalidValue {
                field: ENV_OPENSUBTITLES_USER_AGENT,
                reason: "User-Agent must not be empty".into(),
            });
        }
        if self.max_payload_bytes == 0 {
            return Err(OpenSubtitlesConfigError::InvalidInteger {
                field: ENV_OPENSUBTITLES_MAX_PAYLOAD_BYTES,
                reason: "must be greater than zero".into(),
            });
        }
        Ok(parsed)
    }

    /// Extract the egress host hint for the plugin manifest.
    pub fn egress_host_hint(&self) -> Option<String> {
        Url::parse(&self.api_base_url)
            .ok()
            .and_then(|u| u.host_str().map(ToOwned::to_owned))
    }
}

/// Validate that a URL uses `http` or `https` and includes a host.
pub(crate) fn validate_http_url(
    raw: &str,
    field: &'static str,
) -> Result<Url, OpenSubtitlesConfigError> {
    let parsed = Url::parse(raw).map_err(|err| OpenSubtitlesConfigError::InvalidUrl {
        field,
        reason: err.to_string(),
    })?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(OpenSubtitlesConfigError::InvalidUrl {
                field,
                reason: format!("unsupported scheme `{other}`"),
            });
        }
    }
    if parsed.host_str().is_none() {
        return Err(OpenSubtitlesConfigError::InvalidUrl {
            field,
            reason: "URL must contain a host".into(),
        });
    }
    Ok(parsed)
}

fn non_empty_env(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}
