# Suyori OpenSubtitles Subtitle Plugin

> **Status:** Pre-alpha plugin — paused pending Milestone 1. Verified against loopback mocks only; TV `parent_imdb_id`/`parent_tmdb_id` queries, user `/login` JWT authentication (anonymous API keys are capped at 5 downloads/day), and bounded CDN download validation are tracked for post-Milestone 1. See [issue #1](https://github.com/suyori-project/plugin-subtitles-opensubtitles/issues/1) and the [Suyori Roadmap](https://github.com/orgs/suyori-project/projects/1).

Official OpenSubtitles subtitle provider plugin for [Suyori](https://github.com/suyori-project), licensed under `AGPL-3.0-or-later`.

`suyori-plugin-subtitles-opensubtitles` bridges the OpenSubtitles REST API v1 to Suyori's `SubtitlesPluginService` ConnectRPC contract across `Anime`, `Show`, and `Movie` media domains.

## Capabilities

- **Subtitle Search**: Queries `GET /subtitles` by IMDb ID, TMDB ID, file hash (`moviehash`), season and episode number, and preferred languages, with release-title query fallback when external IDs or hashes are absent.
- **Subtitle Download**: Exchanges selected track IDs via `POST /download` for temporary download links and returns the subtitle bytes, format, and content type without forwarding the API key to CDN hosts.
- **Rate-Limit & Quota Visibility**: Tracks OpenSubtitles HTTP rate-limit headers and daily download quota metadata, reporting live buckets through `GetRateLimitStatus`.
- **File-Backed Credentials**: Loads the OpenSubtitles API key exclusively from a `file://` path without logging secret values.

## Configuration

| Environment Variable | Required | Description |
| --- | --- | --- |
| `SUYORI_LISTEN_ADDR` | No | Listen address (default `0.0.0.0:8081`) |
| `OPENSUBTITLES_API_BASE` | No | OpenSubtitles REST API v1 base URL (default `https://api.opensubtitles.com/api/v1`) |
| `OPENSUBTITLES_API_KEY_FILE` | Yes (for API calls) | `file://` path to an OpenSubtitles API key |
| `OPENSUBTITLES_USER_AGENT` | No | Custom `User-Agent` header sent to OpenSubtitles (default `Suyori v0.1.0`) |
| `OPENSUBTITLES_TIMEOUT_MS` | No | Outbound HTTP request timeout in milliseconds (default `15000`) |
| `OPENSUBTITLES_MAX_PAYLOAD_BYTES` | No | Maximum downloaded subtitle payload size in bytes (default `10485760`) |

## Documentation & Contracts

- Operator setup and deployment guides: [`suyori-project/docs`](https://github.com/suyori-project/docs)
- Wire contracts (`PluginService`, `SubtitlesPluginService`): [`suyori-project/contracts`](https://github.com/suyori-project/contracts)

## Building and Testing

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```
