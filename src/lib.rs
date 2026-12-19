//! Official Suyori OpenSubtitles subtitle provider plugin.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod auth;
pub mod client;
pub mod config;
mod download;
mod rate;
mod search;
pub mod service;

use std::sync::Arc;

use suyori_contracts::connectrpc::Router;
use suyori_contracts::suyori::plugin::v1::SubtitlesPluginServiceExt;
use suyori_plugin_sdk::PluginServer;

pub use config::{OpenSubtitlesConfig, OpenSubtitlesConfigError};
pub use service::{OpenSubtitlesPlugin, PLUGIN_ID, PLUGIN_LICENSE_SPDX, PLUGIN_NAME};

fn server(config: OpenSubtitlesConfig) -> PluginServer {
    let plugin = OpenSubtitlesPlugin::new(config);
    let shared = Arc::new(plugin.clone());
    PluginServer::with_lifecycle(plugin)
        .register(|router| SubtitlesPluginServiceExt::register(shared, router))
}

/// Assemble the lifecycle and subtitle ConnectRPC services.
pub fn build_router(config: OpenSubtitlesConfig) -> Router {
    server(config).into_router()
}

/// Mount the same services alongside a live HTTP health probe.
pub fn build_axum_router(config: OpenSubtitlesConfig) -> suyori_plugin_sdk::axum::Router {
    server(config).into_axum_router()
}
