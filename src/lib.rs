//! Official Suyori OpenSubtitles subtitle provider plugin.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod client;
pub mod config;
pub mod service;

use std::sync::Arc;

use suyori_contracts::connectrpc::Router;
use suyori_contracts::suyori::plugin::v1::SubtitlesPluginServiceExt;
use suyori_plugin_sdk::PluginServer;

pub use config::{OpenSubtitlesConfig, OpenSubtitlesConfigError};
pub use service::{OpenSubtitlesPlugin, PLUGIN_ID, PLUGIN_LICENSE_SPDX, PLUGIN_NAME};

/// Assemble a ConnectRPC [`Router`] exposing `PluginService` and `SubtitlesPluginService`.
///
/// Suitable for mounting in-process inside `plugin-runner` or testing in memory.
pub fn build_router(config: OpenSubtitlesConfig) -> Router {
    let plugin = OpenSubtitlesPlugin::new(config);
    let shared = Arc::new(plugin.clone());
    PluginServer::with_lifecycle(plugin)
        .register(|router| SubtitlesPluginServiceExt::register(shared, router))
        .into_router()
}
