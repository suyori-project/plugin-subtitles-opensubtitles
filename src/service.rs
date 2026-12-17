//! ConnectRPC `PluginLifecycle` and `SubtitlesPluginService` implementations for OpenSubtitles.

use std::collections::BTreeMap;
use std::sync::Arc;

use suyori_contracts::CONTRACT_VERSION;
use suyori_contracts::buffa::EnumValue;
use suyori_contracts::buffa_types::google::protobuf::{Struct, value};
use suyori_contracts::connectrpc::{
    ConnectError, Encodable, RequestContext, Response, ServiceRequest, ServiceResult,
};
use suyori_contracts::suyori::common::v1::MediaDomain;
use suyori_contracts::suyori::plugin::v1::{
    FetchSubtitleRequest, FetchSubtitleResponse, PluginCategory, PluginManifest, RateLimitBucket,
    SearchSubtitlesRequest, SearchSubtitlesResponse, SubtitlesPluginService,
};
use suyori_plugin_sdk::{ConfigValidation, HealthReport, ManifestBuilder, PluginLifecycle};
use tokio::sync::RwLock;

use crate::client::{self, OpenSubtitlesError, RateLimitSnapshot, SearchQuery};
use crate::config::{OpenSubtitlesConfig, validate_http_url};

/// Plugin manifest identifier registered with Suyori Core.
pub const PLUGIN_ID: &str = "subtitles_opensubtitles";
/// Human-readable display name.
pub const PLUGIN_NAME: &str = "OpenSubtitles Subtitles";
/// SPDX license identifier matching the repository `LICENSE`.
pub const PLUGIN_LICENSE_SPDX: &str = "AGPL-3.0-or-later";

/// Suyori subtitles provider plugin backed by the OpenSubtitles REST API v1.
#[derive(Clone)]
pub struct OpenSubtitlesPlugin {
    inner: Arc<OpenSubtitlesInner>,
}

struct OpenSubtitlesInner {
    manifest: PluginManifest,
    config: OpenSubtitlesConfig,
    http: Result<reqwest::Client, String>,
    rate_limits: RwLock<BTreeMap<String, RateLimitSnapshot>>,
}

impl OpenSubtitlesPlugin {
    /// Construct a new [`OpenSubtitlesPlugin`] from declarative configuration.
    pub fn new(config: OpenSubtitlesConfig) -> Self {
        let manifest = build_manifest(&config);
        let http = reqwest::Client::builder()
            .timeout(config.request_timeout)
            .build()
            .map_err(|err| format!("failed to construct HTTP client: {err}"));

        Self {
            inner: Arc::new(OpenSubtitlesInner {
                manifest,
                config,
                http,
                rate_limits: RwLock::new(BTreeMap::new()),
            }),
        }
    }

    fn http_client(&self) -> Result<&reqwest::Client, ConnectError> {
        self.inner
            .http
            .as_ref()
            .map_err(|msg| ConnectError::internal(msg.clone()))
    }

    fn require_api_key(&self) -> Result<&str, OpenSubtitlesError> {
        self.inner
            .config
            .api_key
            .as_ref()
            .map(|secret| secret.expose())
            .ok_or_else(|| {
                OpenSubtitlesError::MissingConfig(
                    "OPENSUBTITLES_API_KEY_FILE is not configured".into(),
                )
            })
    }
}

impl PluginLifecycle for OpenSubtitlesPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.inner.manifest
    }

    async fn health_check(&self) -> HealthReport {
        let Ok(http) = self.http_client() else {
            return HealthReport::unhealthy("HTTP client initialization failed");
        };

        let Some(api_key) = self.inner.config.api_key.as_ref() else {
            return HealthReport::degraded("OPENSUBTITLES_API_KEY_FILE is not configured")
                .with_detail("api_base_url", self.inner.config.api_base_url.clone());
        };

        match client::check_health(
            http,
            &self.inner.config.api_base_url,
            api_key.expose(),
            &self.inner.config.user_agent,
            &self.inner.rate_limits,
        )
        .await
        {
            Ok(()) => HealthReport::healthy("OpenSubtitles REST API v1 reachable")
                .with_detail("api_base_url", self.inner.config.api_base_url.clone()),
            Err(OpenSubtitlesError::RateLimited(msg)) => HealthReport::degraded(msg)
                .with_detail("api_base_url", self.inner.config.api_base_url.clone()),
            Err(err) => HealthReport::unhealthy(format!("OpenSubtitles API unreachable: {err}"))
                .with_detail("api_base_url", self.inner.config.api_base_url.clone()),
        }
    }

    async fn validate_config(&self, config: Option<&Struct>) -> ConfigValidation {
        let mut validation = ConfigValidation::ok();

        if let Err(err) = self.inner.config.validate() {
            validation = validation.with_error(err.to_string());
        }

        if let Some(cfg) = config {
            if cfg.fields.contains_key("api_key") {
                validation = validation.with_error(
                    "inline `api_key` is forbidden; configure `api_key_file` with a file:// secret path",
                );
            }

            if let Some(raw_url) = string_field(cfg, "api_base_url")
                && let Err(err) = validate_http_url(raw_url, "api_base_url")
            {
                validation = validation.with_error(err.to_string());
            }

            if let Some(raw_key_file) = string_field(cfg, "api_key_file")
                && !raw_key_file.starts_with("file://")
            {
                validation = validation
                    .with_warning("`api_key_file` should use an explicit file:// secret URI");
            }

            if let Some(ua) = string_field(cfg, "user_agent")
                && ua.trim().is_empty()
            {
                validation = validation.with_error("`user_agent` must not be empty");
            }
        }

        if self.inner.config.api_key.is_none()
            && config
                .and_then(|c| string_field(c, "api_key_file"))
                .is_none()
        {
            validation = validation.with_warning(
                "OPENSUBTITLES_API_KEY_FILE is not set; subtitle searches and downloads require an API key",
            );
        }

        validation
    }

    async fn rate_limits(&self) -> Vec<RateLimitBucket> {
        self.inner
            .rate_limits
            .read()
            .await
            .values()
            .map(RateLimitSnapshot::to_proto)
            .collect()
    }
}

impl SubtitlesPluginService for OpenSubtitlesPlugin {
    async fn search_subtitles<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, SearchSubtitlesRequest>,
    ) -> ServiceResult<impl Encodable<SearchSubtitlesResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        let http = self.http_client()?;
        let api_key = self.require_api_key().map_err(map_error)?;
        let query = SearchQuery::from_request(&req).map_err(map_error)?;

        let tracks = client::search_subtitles(
            http,
            &self.inner.config.api_base_url,
            api_key,
            &self.inner.config.user_agent,
            &query,
            &self.inner.rate_limits,
        )
        .await
        .map_err(map_error)?;

        Ok(Response::new(SearchSubtitlesResponse {
            tracks,
            ..Default::default()
        }))
    }

    async fn fetch_subtitle<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, FetchSubtitleRequest>,
    ) -> ServiceResult<impl Encodable<FetchSubtitleResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        let http = self.http_client()?;
        let api_key = self.require_api_key().map_err(map_error)?;
        let file_id = client::parse_track_file_id(&req.track_id).map_err(map_error)?;

        let response = client::fetch_subtitle(
            http,
            &self.inner.config.api_base_url,
            api_key,
            &self.inner.config.user_agent,
            file_id,
            self.inner.config.max_payload_bytes,
            &self.inner.rate_limits,
        )
        .await
        .map_err(map_error)?;

        Ok(Response::new(response))
    }
}

fn build_manifest(config: &OpenSubtitlesConfig) -> PluginManifest {
    let mut builder = ManifestBuilder::new(
        PLUGIN_ID,
        PLUGIN_NAME,
        env!("CARGO_PKG_VERSION"),
        PLUGIN_LICENSE_SPDX,
    )
    .category(PluginCategory::PLUGIN_CATEGORY_SUBTITLES)
    .domain(MediaDomain::MEDIA_DOMAIN_ANIME)
    .domain(MediaDomain::MEDIA_DOMAIN_SHOW)
    .domain(MediaDomain::MEDIA_DOMAIN_MOVIE)
    .supports_batching(false);

    if let Some(host) = config.egress_host_hint() {
        builder = builder.egress_host(host);
    }

    builder.build().unwrap_or_else(|_| PluginManifest {
        id: PLUGIN_ID.to_owned(),
        name: PLUGIN_NAME.to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        contract_version: CONTRACT_VERSION.to_owned(),
        license_spdx: PLUGIN_LICENSE_SPDX.to_owned(),
        categories: vec![EnumValue::from(PluginCategory::PLUGIN_CATEGORY_SUBTITLES)],
        supported_domains: vec![
            EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
            EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW),
            EnumValue::from(MediaDomain::MEDIA_DOMAIN_MOVIE),
        ],
        egress_hosts_hint: config.egress_host_hint().into_iter().collect(),
        supports_batching: false,
        ..Default::default()
    })
}

fn map_error(err: OpenSubtitlesError) -> ConnectError {
    match err {
        OpenSubtitlesError::InvalidArgument(msg) => ConnectError::invalid_argument(msg),
        OpenSubtitlesError::MissingConfig(msg) => ConnectError::failed_precondition(msg),
        OpenSubtitlesError::Auth { status, message } => {
            if status == 401 {
                ConnectError::unauthenticated(message)
            } else {
                ConnectError::permission_denied(message)
            }
        }
        OpenSubtitlesError::RateLimited(msg) => ConnectError::resource_exhausted(msg),
        OpenSubtitlesError::NotFound(msg) => ConnectError::not_found(msg),
        OpenSubtitlesError::PayloadTooLarge { max_bytes } => ConnectError::failed_precondition(
            format!("subtitle payload exceeds configured limit of {max_bytes} bytes"),
        ),
        OpenSubtitlesError::Upstream(msg) => ConnectError::unavailable(msg),
    }
}

fn string_field<'a>(cfg: &'a Struct, key: &str) -> Option<&'a str> {
    match cfg.fields.get(key).and_then(|v| v.kind.as_ref()) {
        Some(value::Kind::StringValue(s)) => Some(s.as_str()),
        _ => None,
    }
}
