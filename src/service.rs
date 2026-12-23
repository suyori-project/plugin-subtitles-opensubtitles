//! ConnectRPC `PluginLifecycle` and `SubtitlesPluginService` implementations for OpenSubtitles.

use std::sync::Arc;

use suyori_contracts::CONTRACT_VERSION;
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::buffa_types::google::protobuf::{Struct, value};
use suyori_contracts::connectrpc::{
    ConnectError, Encodable, RequestContext, Response, ServiceRequest, ServiceResult,
};
use suyori_contracts::suyori::common::v1::MediaDomain;
use suyori_contracts::suyori::plugin::v1::{
    FetchSubtitleRequest, FetchSubtitleResponse, GetSubtitleCapabilitiesRequest,
    GetSubtitleCapabilitiesResponse, PluginCategory, PluginManifest, RateLimitBucket,
    SearchSubtitlesRequest, SearchSubtitlesResponse, SubtitleCapabilities, SubtitlesPluginService,
};
use suyori_plugin_sdk::{ConfigValidation, HealthReport, ManifestBuilder, PluginLifecycle};

use crate::client::{self, OpenSubtitlesError, Provider, RateLimitSnapshot};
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
    config: Arc<OpenSubtitlesConfig>,
    provider: Result<Provider, OpenSubtitlesError>,
}

impl OpenSubtitlesPlugin {
    /// Construct a new [`OpenSubtitlesPlugin`] from declarative configuration.
    pub fn new(config: OpenSubtitlesConfig) -> Self {
        let manifest = build_manifest(&config);
        let config = Arc::new(config);
        let provider = Provider::new(config.clone());
        Self {
            inner: Arc::new(OpenSubtitlesInner {
                manifest,
                config,
                provider,
            }),
        }
    }

    fn provider(&self) -> Result<&Provider, ConnectError> {
        self.inner
            .provider
            .as_ref()
            .map_err(|_| ConnectError::failed_precondition("OpenSubtitles initialization failed"))
    }
}

impl PluginLifecycle for OpenSubtitlesPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.inner.manifest
    }

    async fn health_check(&self) -> HealthReport {
        let Ok(provider) = self.provider() else {
            return HealthReport::unhealthy("OpenSubtitles initialization failed");
        };
        if provider.config.api_key.is_none() {
            return HealthReport::unhealthy("OPENSUBTITLES_API_KEY_FILE is not configured");
        }
        match provider
            .api::<serde_json::Value>("infos/formats", None, None)
            .await
        {
            Ok(value)
                if value
                    .pointer("/data/output_formats")
                    .and_then(|v| v.as_array())
                    .is_some_and(|formats| {
                        formats
                            .iter()
                            .any(|v| v.as_str().is_some_and(|s| !s.is_empty()))
                    }) =>
            {
                HealthReport::healthy("OpenSubtitles REST API v1 reachable")
            }
            Ok(_) => HealthReport::unhealthy("invalid OpenSubtitles formats response"),
            Err(OpenSubtitlesError::RateLimited(msg)) => HealthReport::degraded(msg),
            Err(err) => HealthReport::unhealthy(format!("OpenSubtitles API unreachable: {err}")),
        }
    }

    async fn validate_config(&self, config: Option<&Struct>) -> ConfigValidation {
        let mut validation = ConfigValidation::ok();

        if let Err(err) = self.inner.config.validate() {
            validation = validation.with_error(err.to_string());
        }

        if let Some(cfg) = config {
            if ["api_key", "username", "password", "token"]
                .iter()
                .any(|key| cfg.fields.contains_key(*key))
            {
                validation = validation
                    .with_error("inline credentials are forbidden; use file:// secret paths");
            }

            if let Some(raw_url) = string_field(cfg, "api_base_url")
                && let Err(err) = validate_http_url(raw_url, "api_base_url")
            {
                validation = validation.with_error(err.to_string());
            }

            for key in ["api_key_file", "username_file", "password_file"] {
                if cfg.fields.contains_key(key)
                    && !string_field(cfg, key).is_some_and(|s| s.starts_with("file:///"))
                {
                    validation =
                        validation.with_error(format!("{key} requires a file:/// secret URI"));
                }
            }
            if cfg.fields.contains_key("username_file") != cfg.fields.contains_key("password_file")
            {
                validation = validation.with_error("configure both login secret files");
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
        let Ok(provider) = self.provider() else {
            return vec![];
        };
        provider
            .limits
            .read()
            .await
            .values()
            .map(RateLimitSnapshot::to_proto)
            .collect()
    }
}

impl SubtitlesPluginService for OpenSubtitlesPlugin {
    async fn get_subtitle_capabilities<'a>(
        &'a self,
        _ctx: RequestContext,
        _request: ServiceRequest<'_, GetSubtitleCapabilitiesRequest>,
    ) -> ServiceResult<impl Encodable<GetSubtitleCapabilitiesResponse> + Send + use<'a>> {
        Ok(Response::new(GetSubtitleCapabilitiesResponse {
            capabilities: MessageField::some(SubtitleCapabilities {
                supported_domains: vec![
                    EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
                    EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW),
                    EnumValue::from(MediaDomain::MEDIA_DOMAIN_MOVIE),
                ],
                supported_formats: vec![
                    "srt".to_owned(),
                    "vtt".to_owned(),
                    "ass".to_owned(),
                    "ssa".to_owned(),
                    "sub".to_owned(),
                    "smi".to_owned(),
                    "mpl".to_owned(),
                    "dfxp".to_owned(),
                    "ttml".to_owned(),
                ],
                supports_file_hash_search: true,
                supports_release_title_search: true,
                supports_hearing_impaired_filter: true,
                supports_forced_filter: true,
                supported_hash_algorithms: vec![
                    "opensubtitles_moviehash".to_owned(),
                    "moviehash".to_owned(),
                ],
                ..Default::default()
            }),
            ..Default::default()
        }))
    }

    async fn search_subtitles<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, SearchSubtitlesRequest>,
    ) -> ServiceResult<impl Encodable<SearchSubtitlesResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        let tracks = self.provider()?.search(&req).await.map_err(map_error)?;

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
        let file_id = client::parse_track_file_id(&req.track_id).map_err(map_error)?;
        let response = self.provider()?.fetch(file_id).await.map_err(map_error)?;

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
