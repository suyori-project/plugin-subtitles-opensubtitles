# Third-Party Notices

`suyori-project/plugin-subtitles-opensubtitles` is licensed under `AGPL-3.0-or-later`.

Key direct dependencies (audited via `deny.toml` and `cargo-deny` in CI):
- `suyori-contracts`, `suyori-plugin-sdk` (`MIT OR Apache-2.0`) — Generated Suyori v1 ConnectRPC contracts and plugin runtime SDK
- `reqwest`, `url` (`MIT OR Apache-2.0`) — Async HTTP/TLS client (using `rustls`) and URL parsing
- `tokio`, `tracing`, `tracing-subscriber` (`MIT`) — Async runtime and structured logging
- `serde`, `serde_json`, `httpdate`, `time`, `thiserror` (`MIT OR Apache-2.0`) — Serialization, HTTP date and RFC 3339 timestamp parsing, and error types
- `axum` (`MIT`) and `http` (`MIT OR Apache-2.0`) — Test dependencies for the local HTTP provider
- `tempfile` (`MIT OR Apache-2.0`, dev-dependency) — Isolated files for test credentials

The [OpenSubtitles API examples](tests/fixtures/README.md) supply nonsecret response fields for test fixtures only.
