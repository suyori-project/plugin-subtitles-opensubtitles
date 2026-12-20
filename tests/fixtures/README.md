# OpenSubtitles provider fixtures

`openapi.json` contains a projection of OpenSubtitles' [published OpenAPI 1.0.1 examples](https://stoplight.io/api/v1/projects/opensubtitles/opensubtitles-api/nodes/open_api.json). Search keeps the first file record and pagination fields from the `GET /subtitles` response schema's `x-examples`. The other sections use the success examples for `POST /login`, `GET /infos/formats` and `POST /download`. Credentials, temporary links and uploader data are excluded.

`search.json` projects records 1–5 and 7 of the same published search example, preserving its pagination metadata. It includes the original language, accessibility flags, `from_trusted`, download counts and file records. These six rows exercise preference order, trust and popularity through the generated client and the container. The [provider reference](https://ai.opensubtitles.com/api-docs) describes accepted search filters, including movie hashes and release filenames.

The container fixture supplies an isolated session, additional pages, language and style variants, original subtitle cues and controlled errors. These cases exercise duplicate files, separate discs, matching by hash or filename, HTTP 429 backoff and recovery. The oversized response stays open after crossing the byte limit. A successful check must reject that response before the client timeout.
