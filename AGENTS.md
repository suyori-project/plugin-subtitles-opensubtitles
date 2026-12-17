# Repository Instructions (`plugin-subtitles-opensubtitles`)

## Scope
Official Suyori subtitles provider plugin (`AGPL-3.0-or-later`) implementing `suyori.plugin.v1.PluginService` and `suyori.plugin.v1.SubtitlesPluginService` over ConnectRPC backed by the OpenSubtitles REST API v1.

## Architectural Rules
- Keep this plugin a thin protocol mediator translating OpenSubtitles REST API v1 search and download endpoints into Suyori v1 contracts; playback orchestration and track ranking remain in `suyori-core`.
- Enforce `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`, and zero `.unwrap()` / `.expect()` in production library and binary code.
- Load API keys strictly via `file://` secret files (`suyori_plugin_sdk::read_secret_file`) wrapped in `SecretString`; never log secret values and never send `Api-Key` headers to third-party download CDN links.
- Use `reqwest` with `rustls-tls` and `time`; avoid OpenSSL and banned crates (`serde_yml`, `chrono`).
- Expose both `pub fn build_router(config: OpenSubtitlesConfig) -> Router` in `src/lib.rs` and a standalone binary in `src/main.rs`.

## Validation
Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --locked`, and `cargo-deny check`, and sign commits (`git commit -S`).
