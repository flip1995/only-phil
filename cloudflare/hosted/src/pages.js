// The web pages built into the Worker.

import { ASSETS } from "./build.js";
import { decode64, json } from "./helpers.js";
import { MESSAGES } from "./rules.js";

export const ADMIN_PAGE = "/admin.html";

export function page(name, url) {
  const file = ASSETS[name];
  if (!file) return offlineOnly(url);
  const html = new TextDecoder().decode(decode64(file[1])).replaceAll("__SITE__", `${url.protocol}//${url.host}`);
  return new Response(html, { headers: { "content-type": "text/html; charset=utf-8", "cache-control": "no-cache" } });
}

export function asset(path) {
  // The admin page is only served at /admin, after its login.
  const file = path === ADMIN_PAGE ? null : ASSETS[path];
  if (!file) return new Response("Not found", { status: 404 });
  const cache = path.startsWith("/assets/") ? "public, max-age=31536000, immutable" : "no-cache";
  return new Response(decode64(file[1]), { headers: { "content-type": file[0], "cache-control": cache } });
}

/** The friends' guide in the only-phil book (docs/). */
const GUIDE = "https://onlyphil.philkrones.com/docs/friends/watching";

/** Hosting is off (or not set up): only a small "PC is off" page. */
export function offlineOnly(url) {
  if (url.pathname.startsWith("/api/")) return json({ error: MESSAGES.offline }, 503);
  const site = `${url.protocol}//${url.host}`;
  const description = "Phil is streaming. Come watch. Password required.";
  const html = `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>OnlyPhil</title><meta name="description" content="${description}">
<meta property="og:type" content="website"><meta property="og:site_name" content="OnlyPhil"><meta property="og:title" content="OnlyPhil">
<meta property="og:description" content="${description}"><meta property="og:image" content="${site}/preview.png">
<meta name="twitter:card" content="summary_large_image"><meta http-equiv="refresh" content="30">
<style>body{margin:0;min-height:100vh;display:grid;place-items:center;background:#0b1220;color:#e6edf6;font:16px system-ui,sans-serif;text-align:center}p{color:#9fb0c6}.help{position:fixed;top:12px;right:12px;width:28px;height:28px;border:1px solid #9fb0c6;border-radius:50%;line-height:28px;color:inherit;text-decoration:none}</style>
</head><body><a class="help" href="${GUIDE}" title="How this page works" aria-label="Help: how this page works">?</a><main><h1>OnlyPhil</h1><p>Phil's PC is off – no stream right now.<br>This page checks again every 30 seconds.</p></main></body></html>`;
  return new Response(html, { status: 503, headers: { "content-type": "text/html; charset=utf-8", "cache-control": "no-store" } });
}
