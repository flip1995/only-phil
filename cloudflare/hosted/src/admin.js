// `/admin`: Phil's page for accounts, points, the calendar and the viewer
// password, with the PC on or off. Its login is Cloudflare Access; the Worker
// checks Access's signature itself on every request.

import { ASSETS } from "./build.js";
import { calendarApi } from "./calendar.js";
import { bump, decode64, hashPassword, json, now, randomToken, sha256Hex, siteValues } from "./helpers.js";
import { ADMIN_PAGE } from "./pages.js";
import { ADMIN_GIFTS, fold, LINK_VALID_SECS, MAX_GIVEN, MESSAGES, passwordProblem } from "./rules.js";

export async function admin(request, env, ctx) {
  const url = new URL(request.url);
  const isPage = url.pathname === "/admin" || url.pathname === "/admin/";
  const refuse = (status, text) => (isPage ? adminNote(status, text) : json({ error: text }, status));
  const db = env.DB;
  let site;
  try {
    site = await siteValues(db);
  } catch (e) {
    console.error(e);
    return refuse(503, "The database doesn't answer. Try again in a moment.");
  }
  const access = accessSettings(site);
  if (!access) return refuse(503, "The admin page isn't set up yet. The documentation explains how (Admin page on the web).");
  let who;
  try {
    who = await accessIdentity(request.headers.get("cf-access-jwt-assertion"), access);
  } catch (e) {
    console.error(e);
    return refuse(503, "Couldn't check your login with Cloudflare Access. Try again in a moment.");
  }
  if (!who) return refuse(403, "Not logged in with Cloudflare Access.");
  if (site.active !== "1") return refuse(503, "Hosting is off: use the control panel on the PC.");

  if (isPage) {
    if (request.method !== "GET" && request.method !== "HEAD") return refuse(405, "Not allowed.");
    const file = ASSETS[ADMIN_PAGE];
    return file ? adminHtml(decode64(file[1])) : refuse(503, "This Worker was built without the admin page.");
  }
  if (request.method !== "GET") {
    // Access's cookie comes along with requests from other websites too:
    // only this page may change anything.
    if (request.headers.get("origin") !== url.origin) return refuse(403, "Wrong Origin header.");
    if (!/^application\/json\b/i.test(request.headers.get("content-type") ?? "")) return refuse(415, "Expected a JSON request.");
  }
  try {
    return await adminApi(request, url, db, site, who, ctx);
  } catch (e) {
    console.error(e);
    return refuse(500, `Something went wrong: ${e.message ?? e}`);
  }
}

function adminHtml(body, status = 200) {
  return new Response(body, {
    status,
    headers: {
      "content-type": "text/html; charset=utf-8",
      "cache-control": "no-store",
      "content-security-policy": "default-src 'self'; style-src 'self' 'unsafe-inline'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
      "x-frame-options": "DENY",
      "x-content-type-options": "nosniff",
      "referrer-policy": "same-origin",
    },
  });
}

/** A plain page with one of our own texts. */
function adminNote(status, text) {
  return adminHtml(
    `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>OnlyPhil admin</title>
<style>body{margin:0;min-height:100vh;display:grid;place-items:center;background:#0f1115;color:#e7e9ee;font:16px system-ui,sans-serif;text-align:center}p{padding:0 16px}</style>
</head><body><p>${text}</p></body></html>`,
    status,
  );
}

/** Whose logins count: `access_team` and `access_aud` in `site` (null: not set up). */
function accessSettings(site) {
  const team = String(site.access_team ?? "")
    .trim()
    .toLowerCase()
    .replace(/^https:\/\//, "")
    .replace(/\.cloudflareaccess\.com\/?$/, "");
  const aud = String(site.access_aud ?? "").trim();
  if (!/^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/.test(team) || !/^[0-9a-f]{64}$/.test(aud)) return null;
  return { issuer: `https://${team}.cloudflareaccess.com`, aud };
}

const CERTS_FRESH_MS = 3600 * 1000;
/** Without an answer from Access, known keys count for a day at most. */
const CERTS_KEPT_MS = 24 * 3600 * 1000;
const CERTS_RETRY_MS = 30 * 1000;
/** Access's public keys, by key id. */
let certs = { issuer: "", keys: new Map(), at: 0, tried: 0 };

/** The key `kid`; asks Access when it is unknown or the keys are old, but not too often. */
async function accessKey(issuer, kid) {
  if (certs.issuer !== issuer) certs = { issuer, keys: new Map(), at: 0, tried: 0 };
  const cache = certs;
  const t = Date.now();
  const wanted = !cache.keys.has(kid) || t - cache.at > CERTS_FRESH_MS;
  if (wanted && t - cache.tried > CERTS_RETRY_MS) {
    try {
      const response = await fetch(`${issuer}/cdn-cgi/access/certs`, { redirect: "manual" });
      if (response.status !== 200) throw new Error(`Access's keys: HTTP ${response.status}`);
      const keys = new Map();
      for (const jwk of (await response.json()).keys ?? []) {
        if (jwk.kty !== "RSA" || typeof jwk.kid !== "string") continue;
        const { kty, n, e } = jwk;
        const algorithm = { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" };
        keys.set(jwk.kid, await crypto.subtle.importKey("jwk", { kty, n, e }, algorithm, false, ["verify"]));
      }
      cache.keys = keys;
      cache.at = Date.now();
    } catch (e) {
      if (t - cache.at > CERTS_KEPT_MS) throw e;
      console.error(e);
    } finally {
      cache.tried = Date.now();
    }
  }
  if (Date.now() - cache.at > CERTS_KEPT_MS) throw new Error("no current keys from Access");
  return cache.keys.get(kid) ?? null;
}

/** Checks the token Access adds to each request; null: not a valid login for this page. */
async function accessIdentity(token, { issuer, aud }) {
  if (!token || token.length > 16384) return null;
  const parts = token.split(".");
  if (parts.length !== 3 || !parts.every((p) => /^[A-Za-z0-9_-]+$/.test(p))) return null;
  const bytes = (part) => decode64(part.replaceAll("-", "+").replaceAll("_", "/"));
  let header;
  let claims;
  let signature;
  try {
    const read = (part) => JSON.parse(new TextDecoder().decode(bytes(part)));
    [header, claims, signature] = [read(parts[0]), read(parts[1]), bytes(parts[2])];
  } catch {
    return null;
  }
  if (header?.alg !== "RS256" || typeof header.kid !== "string" || !claims) return null;
  // The claims first: no request to Access for tokens that can't count.
  const t = Date.now() / 1000;
  const audiences = Array.isArray(claims.aud) ? claims.aud : [claims.aud];
  if (claims.iss !== issuer || !audiences.includes(aud) || claims.type !== "app") return null;
  if (typeof claims.exp !== "number" || claims.exp <= t) return null;
  // 30 s: clocks differ a little right after logging in.
  if (claims.nbf !== undefined && !(typeof claims.nbf === "number" && claims.nbf <= t + 30)) return null;
  const key = await accessKey(issuer, header.kid);
  if (!key) return null;
  const signed = new TextEncoder().encode(`${parts[0]}.${parts[1]}`);
  if (!(await crypto.subtle.verify("RSASSA-PKCS1-v1_5", key, signature, signed))) return null;
  return { email: typeof claims.email === "string" ? claims.email : null };
}

async function adminApi(request, url, db, site, who, ctx) {
  const { method } = request;
  if (method === "GET" && url.pathname === "/admin/api/data") return json(await adminData(db, site, who));
  const body = method === "POST" ? ((await request.json().catch(() => null)) ?? {}) : {};
  if (method === "POST" && url.pathname === "/admin/api/viewer-password") return setViewerPassword(db, body);
  const calendar = /^\/admin\/api\/calendar(\/.*)?$/.exec(url.pathname);
  if (calendar) return calendarApi(method, calendar[1] ?? "", body, db, site, ctx);
  const match = /^\/admin\/api\/users\/([^/]+)(?:\/(blocked|points|password-link))?$/.exec(url.pathname);
  if (match) {
    let key;
    try {
      key = fold(decodeURIComponent(match[1]));
    } catch {
      return json({ error: MESSAGES.noAccount }, 400);
    }
    if (method === "DELETE" && !match[2]) return deleteAccount(db, key);
    if (method === "POST" && match[2] === "blocked") return setBlocked(db, key, body);
    if (method === "POST" && match[2] === "points") return givePoints(db, key, body);
    if (method === "POST" && match[2] === "password-link") return makeLink(db, key, url);
  }
  return json({ error: "Not found." }, 404);
}

/** Everything the page shows. */
async function adminData(db, site, who) {
  const [accounts, gifts, count, predictions] = await db.batch([
    db.prepare("SELECT name_key, username, points, blocked, opted_out, created, hash <> '' AS has_password FROM accounts"),
    db.prepare("SELECT data FROM gifts ORDER BY id DESC LIMIT ?1").bind(ADMIN_GIFTS),
    db.prepare("SELECT COUNT(*) AS n FROM gifts"),
    db.prepare("SELECT data FROM predictions ORDER BY id DESC"),
  ]);
  const byName = (a, b) => (a.name_key < b.name_key ? -1 : 1);
  return {
    email: who.email,
    viewer_password: !!site.viewer_hash,
    users: accounts.results
      .sort((a, b) => b.points - a.points || byName(a, b))
      .map((a) => ({
        username: a.username,
        points: a.points,
        blocked: !!a.blocked,
        opted_out: !!a.opted_out,
        created: a.created,
        has_password: !!a.has_password,
      })),
    gifts: gifts.results.map((r) => JSON.parse(r.data)),
    gift_count: count.results[0].n,
    predictions: predictions.results.map((r) => {
      const p = { creator: null, winner: null, bets: [], payouts: [], shortfalls: [], ended: null, ...JSON.parse(r.data) };
      const pools = p.answers.map((_, i) => {
        const on = p.bets.filter((b) => b.answer === i);
        return [on.reduce((sum, b) => sum + b.amount, 0), on.length];
      });
      return { ...p, pot: p.bets.reduce((sum, b) => sum + b.amount, 0), pools };
    }),
  };
}

/** What a change of one account answers, from its first statement's RETURNING. */
function accountChanged([first], view = () => ({ ok: true })) {
  const row = first.results[0];
  return row ? json(view(row)) : json({ error: MESSAGES.noAccount }, 400);
}

async function setBlocked(db, key, body) {
  if (typeof body.blocked !== "boolean") return json({ error: "Expected blocked: true or false." }, 400);
  return accountChanged(
    await db.batch([
      db.prepare("UPDATE accounts SET blocked = ?1 WHERE name_key = ?2 RETURNING name_key").bind(body.blocked ? 1 : 0, key),
      bump(db),
    ]),
  );
}

/** The points are gone; bets stay in their pots. */
async function deleteAccount(db, key) {
  return accountChanged(
    await db.batch([
      db.prepare("DELETE FROM accounts WHERE name_key = ?1 RETURNING name_key").bind(key),
      db.prepare("DELETE FROM logins WHERE name_key = ?1").bind(key),
      db.prepare("DELETE FROM password_links WHERE name_key = ?1").bind(key),
      db.prepare("DELETE FROM notices WHERE name_key = ?1").bind(key),
      bump(db),
    ]),
  );
}

/** Gives points, or takes them (never below 0); the gift list shows what really moved. */
async function givePoints(db, key, body) {
  const { amount } = body;
  if (!Number.isSafeInteger(amount) || amount === 0 || Math.abs(amount) > MAX_GIVEN) {
    return json({ error: MESSAGES.givenPoints }, 400);
  }
  const t = now();
  // In one transaction, the gift and the notice first: they need the old balance.
  const n = "CAST(?1 AS INTEGER)";
  const moved = `CASE WHEN ${n} > 0 THEN ${n} ELSE MIN(points, -${n}) END`;
  const taken = `(${n} < 0 AND points > 0)`;
  const results = await db.batch([
    db
      .prepare(
        `INSERT INTO gifts (at, data) SELECT CAST(?2 AS INTEGER), json_object('from', '', 'to', username, 'amount', ${moved},
         'at', CAST(?2 AS INTEGER), 'dashboard', json('true'), 'taken', json(CASE WHEN ${taken} THEN 'true' ELSE 'false' END))
         FROM accounts WHERE name_key = ?3`,
      )
      .bind(amount, t, key),
    db
      .prepare(
        `INSERT INTO notices (name_key, text, at) SELECT name_key,
         CASE WHEN ${taken} THEN 'Phil took ' ELSE 'Phil gave you ' END || (${moved}) || ' ★.', CAST(?2 AS INTEGER)
         FROM accounts WHERE name_key = ?3`,
      )
      .bind(amount, t, key),
    db.prepare(`UPDATE accounts SET points = MAX(0, points + ${n}) WHERE name_key = ?2 RETURNING points`).bind(amount, key),
    bump(db),
  ]);
  return accountChanged(results.slice(2), (row) => ({ points: row.points }));
}

/** A one-time link for setting this account's password; replaces an earlier one. */
async function makeLink(db, key, url) {
  const token = randomToken();
  const [, inserted] = await db.batch([
    db.prepare("DELETE FROM password_links WHERE name_key = ?1 OR expires < ?2").bind(key, now()),
    db
      .prepare(
        "INSERT INTO password_links (token_hash, name_key, expires) SELECT ?1, name_key, ?2 FROM accounts WHERE name_key = ?3 RETURNING name_key",
      )
      .bind(await sha256Hex(token), now() + LINK_VALID_SECS, key),
  ]);
  const path = `/password#${token}`;
  return accountChanged([inserted], () => ({ link: `${url.origin}${path}`, path }));
}

/** A new viewer password: everybody has to log in with it. */
async function setViewerPassword(db, body) {
  const password = body.password;
  if (typeof password !== "string" || passwordProblem(password)) return json({ error: MESSAGES.shortViewerPassword }, 400);
  await db.batch([
    db
      .prepare("INSERT INTO site (key, value) VALUES ('viewer_hash', ?1) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
      .bind(await hashPassword(password)),
    db.prepare("DELETE FROM viewer_sessions"),
    bump(db),
  ]);
  return json({ ok: true });
}
