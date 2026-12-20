// The provider's public examples supply the shape and real popularity data.
// Generated variants cover styles, repeated records, and retry behavior.
import { readFileSync } from "node:fs";

const golden = JSON.parse(readFileSync(new URL("search.json", import.meta.url)));
const requests = [];
let limited = false;

const row = (file, extension, changes = {}) => {
  const entry = structuredClone(golden.data[0]);
  entry.id = String(file);
  Object.assign(entry.attributes, {
    language: "ja",
    release: "Orbit S02E04",
    files: [{file_id: file, file_name: "Orbit.S02E04.ja." + extension, cd_number: 1}],
  }, changes);
  return entry;
};

const styles = [
  row(101, "ass", {download_count: 50000}),
  row(102, "ASS", {release: "orbit.s02e04", from_trusted: true}),
  row(103, "ssa"),
  row(104, "webvtt"),
  row(105, "srt"),
  row(106, "ass", {hearing_impaired: true}),
  row(107, "ass", {foreign_parts_only: true}),
  row(108, "ass", {language: "en"}),
];

export function takeRequests() {
  return requests.splice(0);
}

export function matching(params, res, send) {
  const query = params.get("query");
  requests.push(Object.fromEntries(params));
  const respond = data => send(200, {...golden, data, total_count: data.length});
  if (query === "cooldown.mkv") {
    limited = !limited;
    if (limited) {
      res.setHeader("Retry-After", "1");
      return send(429, {});
    }
    return respond(golden.data);
  }
  if (params.get("moviehash") === "fedcba9876543210" || query === "empty.mkv" ||
      params.get("imdb_id") === "987") {
    return respond([]);
  }
  if (params.has("moviehash")) {
    return respond([
      row(201, "ass", {moviehash_match: false}),
      row(202, "srt", {moviehash_match: true}),
    ]);
  }
  if (query === "orbit.s02e04.mkv") {
    return respond([
      row(301, "srt"),
      row(302, "ass", {release: "Other", files: [{file_id: 302, file_name: "Other.ass"}]}),
    ]);
  }
  if (query === "styles" || params.get("parent_imdb_id") === "122") {
    const page = Number(params.get("page") ?? 1);
    return send(200, {
      ...golden, page, total_pages: 2,
      data: page === 1 ? [styles[0], ...styles.slice(2)] : [styles[0], styles[1]],
    });
  }
  if (query === "large") {
    const page = Number(params.get("page") ?? 1);
    return send(200, {
      ...golden, page, total_pages: 12,
      data: [row(400 + page, "srt", {release: "Part " + page})],
    });
  }
  if (query === "many files") {
    const files = Array.from({length: 405}, (_, i) => ({
      file_id: 500 + i, file_name: "Track." + i + ".srt", cd_number: 1,
    }));
    return send(200, {...golden, total_pages: 2, data: [row(500, "srt", {files})]});
  }
  if (query === "missing") return send(404, {});
  if (query === "bad page") return send(200, {...golden, page: 7});
  return respond(golden.data);
}
