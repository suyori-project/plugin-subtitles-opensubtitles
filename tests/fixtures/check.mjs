import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";
import { checkMatching } from "./matching.mjs";

const api = "http://plugin:8081";
const fixture = "http://127.0.0.1:4000";
async function health(expected) {
  for (let i=0; i<50; i++) {
    const result = await fetch(api + "/healthz").catch(() => null);
    if (result && (await result.json()).state === expected) {
      assert.equal(result.status, expected === "healthy" ? 200 : 503);
      return;
    }
    await delay(200);
  }
  throw new Error("failed health probe for " + expected);
}

async function rpc(method, data = {}, code = undefined) {
  const service = ["GetSubtitleCapabilities","SearchSubtitles","FetchSubtitle"].includes(method) ? "SubtitlesPluginService" : "PluginService";
  const response = await fetch(api + "/suyori.plugin.v1." + service + "/" + method, {
    method:"POST", body:JSON.stringify(data), signal: AbortSignal.timeout(5000),
    headers:{"content-type":"application/json", "connect-protocol-version":"1"}
  });
  const body = await response.text();
  if (/fixture-(client|user|password|session)|secret-query/.test(body)) {
    throw new Error("unexpected credential or link in RPC response");
  }
  const result = JSON.parse(body);
  assert.equal(result.code, code);
  assert.equal(response.ok, code === undefined);
  return result;
}
await health("healthy");
assert.equal((await rpc("GetManifest")).manifest.id, "subtitles_opensubtitles");
assert.equal((await rpc("HealthCheck")).state, "HEALTH_STATE_HEALTHY");
const caps = (await rpc("GetSubtitleCapabilities")).capabilities;
assert.equal(caps.supportsFileHashSearch, true);
assert.equal(caps.supportsReleaseTitleSearch, true);
assert.ok(caps.supportedFormats.includes("srt"));
assert.deepEqual(caps.supportedHashAlgorithms, ["opensubtitles_moviehash", "moviehash"]);
const search = await rpc("SearchSubtitles", {
  media:{domain:"MEDIA_DOMAIN_SHOW", externalIds:[
    {provider:"imdb", value:"tt0004154", domain:"MEDIA_DOMAIN_SHOW"},
    {provider:"tmdb",value:"7",domain:"MEDIA_DOMAIN_SHOW"}
  ]},
  episode:{seasonNumber:1,episodeNumber:5}
});
assert.deepEqual(search.tracks.map(t => t.trackId), ["os:9443515","os:9443516"]);
const file = await rpc("FetchSubtitle", {trackId:search.tracks[0].trackId});
assert.match(Buffer.from(file.payload,"base64").toString(),/Test cue/);
assert.equal(file.format,"srt");
await rpc("FetchSubtitle", {trackId:"os:9443516"},"failed_precondition");
await rpc("FetchSubtitle", {trackId:"os:9443517"},"unavailable");
await rpc("FetchSubtitle", {trackId:"os:99999"},"not_found");
const quota = (await rpc("GetRateLimitStatus")).buckets.find(b => b.bucketName === "opensubtitles_downloads");
assert.equal(quota.remaining,97);
await checkMatching(rpc, fixture);
await fetch(fixture + "/outage?enabled=yes");
await health("unhealthy");
await rpc("SearchSubtitles", {fileName: "Orbit.mkv", releaseTitle: "Orbit Title"}, "unavailable");
await fetch(fixture + "/outage?enabled=no");
await health("healthy");
const recovered = await rpc("SearchSubtitles", {fileName:"Orbit.mkv", releaseTitle:"Orbit Title"});
assert.equal(recovered.tracks.length, 6);
assert.deepEqual(await (await fetch(fixture + "/requests")).json(), [{query:"orbit.mkv"}]);
const runs = process.argv[2] === "restart" ? 2 : 1;
assert.deepEqual(await (await fetch(fixture + "/counters")).json(),
  {logins:runs, files:4*runs, leaked:false, searches:2*runs});
console.log(process.argv[2] + " passed. Login reuse, paging, subtitles, quota, size and redirect rejection, outage and recovery verified.");
