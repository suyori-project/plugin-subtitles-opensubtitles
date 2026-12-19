# OpenSubtitles provider fixtures

`openapi.json` contains a projection of OpenSubtitles' [published OpenAPI 1.0.1 examples](https://stoplight.io/api/v1/projects/opensubtitles/opensubtitles-api/nodes/open_api.json). Search keeps the first file record and pagination fields from the `GET /subtitles` response schema's `x-examples`. The other sections use the success examples for `POST /login`, `GET /infos/formats` and `POST /download`. Credentials, temporary links and uploader data are excluded.

The container fixture replaces the login host and supplies a local session, a second page with a duplicate file, and a short original test cue. The oversized response intentionally stays open after crossing the byte limit. A successful check must reject that response before the client timeout.
