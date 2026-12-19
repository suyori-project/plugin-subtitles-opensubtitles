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
/// Optional login name mounted as a secret.
pub const ENV_OPENSUBTITLES_USERNAME_FILE: &str = "OPENSUBTITLES_USERNAME_FILE";
/// Optional login password mounted as a secret.
pub const ENV_OPENSUBTITLES_PASSWORD_FILE: &str = "OPENSUBTITLES_PASSWORD_FILE";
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
    pub(crate) api_key: Option<SecretString>,
    pub(crate) login: Option<(SecretString, SecretString)>,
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
            login: None,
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

    /// Load the OpenSubtitles API key from a mounted secret.
    pub fn with_api_key_file(mut self, uri: &str) -> Result<Self, OpenSubtitlesConfigError> {
        self.api_key = Some(secret(ENV_OPENSUBTITLES_API_KEY_FILE, uri)?);
        Ok(self)
    }

    /// Configure a single operator account. Both values must be mounted files.
    pub fn with_login_files(
        mut self,
        username_uri: &str,
        password_uri: &str,
    ) -> Result<Self, OpenSubtitlesConfigError> {
        self.login = Some((
            secret(ENV_OPENSUBTITLES_USERNAME_FILE, username_uri)?,
            secret(ENV_OPENSUBTITLES_PASSWORD_FILE, password_uri)?,
        ));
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
        match (
            non_empty_env(ENV_OPENSUBTITLES_USERNAME_FILE),
            non_empty_env(ENV_OPENSUBTITLES_PASSWORD_FILE),
        ) {
            (Some(name), Some(password)) => cfg = cfg.with_login_files(&name, &password)?,
            (None, None) => {}
            _ => {
                return Err(OpenSubtitlesConfigError::InvalidValue {
                    field: ENV_OPENSUBTITLES_USERNAME_FILE,
                    reason: "both username and password files are required for login".into(),
                });
            }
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
        if self.login.is_some() && self.api_key.is_none() {
            return Err(OpenSubtitlesConfigError::InvalidValue {
                field: ENV_OPENSUBTITLES_API_KEY_FILE,
                reason: "an API key is required for login".into(),
            });
        }
        if !(Duration::from_millis(1)..=Duration::from_secs(120)).contains(&self.request_timeout) {
            return Err(OpenSubtitlesConfigError::InvalidInteger {
                field: ENV_OPENSUBTITLES_TIMEOUT_MS,
                reason: "must be between 1 and 120000 milliseconds".into(),
            });
        }
        if self.user_agent.trim().is_empty()
            || reqwest::header::HeaderValue::from_str(&self.user_agent).is_err()
        {
            return Err(OpenSubtitlesConfigError::InvalidValue {
                field: ENV_OPENSUBTITLES_USER_AGENT,
                reason: "must be a valid, nonempty User-Agent".into(),
            });
        }
        if !(1..=64 * 1024 * 1024).contains(&self.max_payload_bytes) {
            return Err(OpenSubtitlesConfigError::InvalidInteger {
                field: ENV_OPENSUBTITLES_MAX_PAYLOAD_BYTES,
                reason: "must be between 1 and 67108864 bytes".into(),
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

pub(crate) fn validate_http_url(
    raw: &str,
    field: &'static str,
) -> Result<Url, OpenSubtitlesConfigError> {
    let invalid = || OpenSubtitlesConfigError::InvalidUrl {
        field,
        reason: "expected an HTTPS API origin and path without credentials, query or fragment"
            .into(),
    };
    let parsed = Url::parse(raw).map_err(|_| invalid())?;
    let host = parsed.host().ok_or_else(invalid)?;
    // Allow explicit loopback endpoints and internal service names for local mirrors.
    let local = match host {
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
        url::Host::Domain(name) => !name.contains('.'),
    };
    if !(parsed.scheme() == "https" || parsed.scheme() == "http" && local)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(parsed)
}

fn secret(field: &'static str, uri: &str) -> Result<SecretString, OpenSubtitlesConfigError> {
    if !uri.starts_with("file:///") {
        return Err(OpenSubtitlesConfigError::InvalidValue {
            field,
            reason: "expected file:/// followed by an absolute path".into(),
        });
    }
    read_secret_file(uri).map_err(|source| OpenSubtitlesConfigError::SecretRead { field, source })
}

fn non_empty_env(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}
