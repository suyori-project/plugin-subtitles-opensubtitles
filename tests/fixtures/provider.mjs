// Isolated test fixture. Bodies are projected from the provider's OpenAPI examples.
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { matching, takeRequests } from "./search.mjs";

process.on("SIGTERM", () => process.exit(0));
const schema = JSON.parse(readFileSync(new URL("openapi.json", import.meta.url)));
const counters = { logins: 0, files: 0, leaked: false, searches: 0 };
let unavailable = false;
const subtitle = "1\n00:00:00,000 --> 00:00:01,500\nTest cue\n";
createServer(async (req, res) => {
  const url = new URL(req.url, "http://provider:4000");
  const send = (status, body) => {
    res.writeHead(status, {"content-type":"application/json"});
    res.end(JSON.stringify(body));
  };
  if (url.pathname === "/counters") return send(200, counters);
  if (url.pathname === "/requests") return send(200, takeRequests());
  if (url.pathname === "/outage") {
    unavailable = url.searchParams.get("enabled") === "yes";
    return send(200, {});
  }
  if (url.pathname.startsWith("/cdn/")) {
    counters.files++;
    if (req.headers.authorization || req.headers["api-key"] || req.headers.referer) {
      counters.leaked = true;
      return send(400, {});
    }
    if (url.pathname === "/cdn/reject-redirect") {
      res.writeHead(302, {location: "http://127.0.0.1:8081/healthz?secret-query"});
      return res.end();
    }
    if (url.pathname === "/cdn/large") {
      res.writeHead(200, {"content-type":"text/plain","transfer-encoding":"chunked"});
      res.write("x".repeat(64));
      res.write("y".repeat(65));
      // No EOF. The plugin must abort as soon as the size limit is reached.
      return;
    }
    res.writeHead(200, {"content-type":"text/plain"});
    if (url.pathname === "/cdn/selected.ass") {
      return res.end("[Script Info]\nScriptType: v4.00+\n[Events]\nDialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,{\\i1}Sample\n");
    }
    return res.end(subtitle);
  }
  if (unavailable) return send(503, {message:"outage"});
  if (req.headers["api-key"] !== "fixture-client") return send(403, {});
  let body = "";
  for await (const chunk of req) body += chunk;
  if (url.pathname === "/api/v1/login" && req.method === "POST") {
    const user = JSON.parse(body);
    if (user.username !== "fixture-user" || user.password !== "fixture-password") {
      return send(401, {});
    }
    counters.logins++;
    return send(200, {...schema.login, base_url:"provider", token:"fixture-session-" + counters.logins});
  }
  if (req.headers.authorization !== "Bearer fixture-session-" + counters.logins) return send(401, {});
  if (url.pathname === "/api/v1/infos/formats") return send(200, schema.formats);
  if (url.pathname === "/api/v1/subtitles") {
    const params = url.searchParams;
    if (params.get("parent_imdb_id") !== "4154") return matching(params, res, send);
    if (params.get("parent_tmdb_id") !== "7" ||
        params.get("episode_number") !== "5" || params.has("imdb_id") || params.has("tmdb_id")) {
      return send(400, {});
    }
    counters.searches++;
    const page = Number(params.get("page") ?? 1);
    const response = structuredClone(schema.search);
    response.page = page;
    response.total_pages = 2;
    if (page === 2) {
      const files = response.data[0].attributes.files;
      files.push({...files[0], file_id:9443516, cd_number:2});
    }
    return send(200, response);
  }
  if (url.pathname === "/api/v1/download" && req.method === "POST") {
    const id = JSON.parse(body).file_id;
    if (id === 102) {
      return send(200, {...schema.download, file_name:"selected.ass", link:"http://provider:4000/cdn/selected.ass"});
    }
    const path = {9443515:"sample.srt",9443516:"large",9443517:"reject-redirect"}[id];
    if (!path) return send(404, {message:"secret-query"});
    return send(200, {...schema.download, link:"http://provider:4000/cdn/" + path + "?secret-query"});
  }
  send(404, {});
}).listen(4000);
