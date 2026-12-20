import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";

const anime = {domain: "MEDIA_DOMAIN_ANIME"};
const movie = {domain: "MEDIA_DOMAIN_MOVIE"};
const trackIds = ({tracks}) => tracks.map(track => Number(track.trackId.slice(3)));

export async function checkMatching(rpc, fixture) {
  const history = async () => (await fetch(fixture + "/requests")).json();
  const search = (request, code) => rpc("SearchSubtitles", request, code);

  const french = await search({media: movie, languages: ["FR", "en", "fr"], releaseTitle: "Golden"});
  assert.deepEqual(trackIds(french), [1348525, 1348886, 9443515, 1349324, 7703193, 1349583]);
  assert.deepEqual(await history(), [{type:"movie", query:"golden", languages:"en,fr"}]);

  const fileName = "Orbit.S02E04.mkv";
  const match = {media: anime, fileName, releaseTitle:"Other Title"};
  const hash = await search({...match, fileHash: "1234567890ABCDEF"});
  assert.deepEqual(trackIds(hash), [202, 201]);
  assert.equal(hash.tracks[0].matchConfidence, 1);
  assert.deepEqual(await history(), [{query:"orbit.s02e04.mkv", moviehash:"1234567890abcdef"}]);

  const name = await search({...match, fileHash:"FEDCBA9876543210"});
  assert.deepEqual(trackIds(name), [301, 302]);
  assert.ok(name.tracks[0].matchConfidence > name.tracks[1].matchConfidence);
  assert.deepEqual(await history(), [
    {moviehash:"fedcba9876543210", query:"orbit.s02e04.mkv"},
    {query:"orbit.s02e04.mkv"},
  ]);
  await search({...match, fileName:"Empty.mkv", fileHash:"invalid"});
  assert.deepEqual(await history(), [{query:"empty.mkv"}, {query:"other title"}]);
  for (const unsafe of ["/local/video.mkv", "dir\\video.mkv", "https://example.invalid/file"]) {
    await search({...match, fileName:unsafe}, "invalid_argument");
  }
  assert.deepEqual(await history(), []);
  console.log("PASS language order, trust, download count, hash, basename and title fallback");

  const id = (provider, value, domain = anime.domain) => ({provider, value, domain});
  const unmapped = {...anime, externalIds:[id("anidb", "12345")]};
  await search({media:unmapped}, "invalid_argument");
  await search({media:unmapped, fileName, episode:{absoluteNumber:4}});
  assert.deepEqual(await history(), [{query:"orbit.s02e04.mkv", type:"episode", episode_number:"4"}]);

  const mapped = await search({
    media:{...anime, externalIds:[
      id("anidb", "12345"), id("tmdb", "555", "MEDIA_DOMAIN_SHOW"),
      id("imdb", "tt0000122"), id("tmdb", "00456"),
    ]},
    episode:{episodeNumber:4, seasonNumber:2, externalIds:[id("imdb","tt00987"),id("tmdb","0789")]},
    languages:["ja","en"],
  });
  const parent = {parent_imdb_id:"122", parent_tmdb_id:"456", season_number:"2", episode_number:"4",
                  languages:"en,ja"};
  assert.deepEqual(await history(), [
    {imdb_id:"987", tmdb_id:"789", languages:"en,ja"}, parent, {...parent, page:"2"},
  ]);
  assert.deepEqual(trackIds(mapped), [102, 107, 106, 103, 104, 105, 108]);
  assert.equal(mapped.tracks[1].forced, true);
  assert.equal(mapped.tracks[2].hearingImpaired, true);
  const selected = await rpc("FetchSubtitle", {trackId:mapped.tracks[0].trackId});
  assert.equal(selected.format, "ass");
  assert.ok(Buffer.from(selected.payload, "base64").toString().includes("{\\i1}Sample"));
  const compatible = await search({media:movie, releaseTitle:"Styles", languages:["ja","en"]});
  assert.deepEqual(trackIds(compatible), [104, 105, 102, 107, 106, 103, 108]);
  assert.deepEqual(compatible.tracks.slice(0,2).map(t => t.format), ["vtt","srt"]);
  assert.equal((await history()).length, 2);
  console.log("PASS mapped episode and series IDs, format order, ASS styling, duplicate and accessibility variants");

  const large = await search({fileName:"Empty.mkv", releaseTitle:"Large"});
  assert.equal(large.tracks.length, 7);
  assert.equal((await history()).length, 8);
  const many = await search({releaseTitle:"Many files"});
  assert.equal(many.tracks.length, 400);
  assert.deepEqual(await history(), [{query:"many files"}]);
  await search({releaseTitle:"Bad page"}, "unavailable");
  await search({releaseTitle:"Missing"}, "not_found");
  assert.equal((await history()).length, 2);
  const limited = {fileName:"Cooldown.mkv", releaseTitle:"Other Title"};
  await search(limited, "resource_exhausted");
  await search(limited, "resource_exhausted");
  assert.deepEqual(await history(), [{query:"cooldown.mkv"}]);
  const retry = (await rpc("GetRateLimitStatus")).buckets.find(b => b.bucketName === "opensubtitles_retry");
  assert.ok(Date.parse(retry.resetAt) > Date.now());
  await delay(2100);
  assert.equal((await search(limited)).tracks.length, 6);
  assert.deepEqual(await history(), [{query:"cooldown.mkv"}]);
  console.log("PASS shared page and file limits, malformed pages, missing results, Retry-After and recovery");
}
