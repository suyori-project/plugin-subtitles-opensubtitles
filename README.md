# Suyori OpenSubtitles plugin

This [Suyori](https://github.com/suyori-project) plugin searches OpenSubtitles and returns subtitle files through [SubtitlesPluginService](https://github.com/suyori-project/contracts/blob/main/proto/suyori/plugin/v1/playback.proto). It can run as a standalone service or under a path prefix in a plugin host.

## Matching subtitles

Pass the selected video's OpenSubtitles movie hash in `file_hash` (16 hexadecimal characters) and its base filename in `file_name`. Keep paths and URLs out of the filename. The plugin uses the filename with the hash when no supported external ID is available. An empty result can fall back to the filename and then `release_title`. A provider error or rate limit stops the search. All attempts share a budget of eight pages and 400 distinct files.

Supply movie or episode IMDb and TMDB IDs separately from series IDs. The plugin tries an episode's own IDs before the parent IDs and episode coordinates. For Anime, include any mapped IMDb or TMDB IDs in the Anime domain alongside the AniDB ID. OpenSubtitles has [no direct AniDB search parameter](https://ai.opensubtitles.com/api-docs). An unmapped entry needs a hash, filename or title.

Results follow the requested language order. Within a language, the plugin favors an exact hash or filename match, then styled ASS and SSA tracks for Anime or WebVTT and SRT for other titles. It keeps hearing-impaired, forced and multi-disc variants separate. Trust and download counts break ties between otherwise similar tracks. Fetch a selected track by its returned ID.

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
