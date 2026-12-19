# Suyori OpenSubtitles plugin

This [Suyori](https://github.com/suyori-project) plugin searches OpenSubtitles and returns subtitle files through [SubtitlesPluginService](https://github.com/suyori-project/contracts/blob/main/proto/suyori/plugin/v1/playback.proto). It can run as a standalone service or under a path prefix in a plugin host.

Search accepts IMDb and TMDB IDs, an OpenSubtitles movie hash, language preferences and episode numbers. Series IDs are sent separately from episode IDs. When IDs and a valid hash are unavailable, search uses the release title. Results include up to eight pages or 400 distinct files.

## Configuration

Mount an OpenSubtitles API key as a file and set `OPENSUBTITLES_API_KEY_FILE` to its URI, such as `file:///run/secrets/opensubtitles_key`. An optional OpenSubtitles account lets downloads use that account's quota. To enable it, mount both login files. All three secret settings accept absolute `file://` URIs only.

| Variable | Default or purpose |
| --- | --- |
| `OPENSUBTITLES_API_KEY_FILE` | Required for API requests |
| `OPENSUBTITLES_USERNAME_FILE` | Optional login name file |
| `OPENSUBTITLES_PASSWORD_FILE` | Optional password file |
| `OPENSUBTITLES_USER_AGENT` | `Suyori v0.1.0` |
| `OPENSUBTITLES_API_BASE` | `https://api.opensubtitles.com/api/v1` |
| `OPENSUBTITLES_TIMEOUT_MS` | 15000 milliseconds, up to 120000 |
| `OPENSUBTITLES_MAX_PAYLOAD_BYTES` | 10485760 bytes per file, up to 64 MiB |
| `SUYORI_LISTEN_ADDR` | `0.0.0.0:8081` in standalone mode |

The plugin caches the account session in memory and retries an unauthorized request once after refreshing the session. If OpenSubtitles rejects the login, correct the mounted credentials and restart the plugin. A missing API key or a failed provider check makes `GET /healthz` unhealthy. Use `GetRateLimitStatus` to inspect observed request budgets, retry delays and the download quota.

Temporary links receive no API key or account token. Downloads require HTTPS on an OpenSubtitles domain with public addresses. For an explicitly configured loopback or single-label service mirror, the exact configured origin may also serve files. Use HTTP mirrors only on isolated networks.

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
cargo deny check
./tests/container.sh
```

Set `CONTAINER_ENGINE=podman` to use Podman instead of Docker. The tests run the plugin against an isolated provider fixture using [published response examples](tests/fixtures/README.md). They do not access a live account or spend its quota. Follow [issue #1](https://github.com/suyori-project/plugin-subtitles-opensubtitles/issues/1) for integration status.
