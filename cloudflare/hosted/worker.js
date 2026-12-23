// only-phil's site while the PC is off (hosted mode).
//
// only-phil uploads this Worker itself ("Set up hosting" in the control
// panel), with the web pages built in below and the D1 database bound as
// `DB`. It runs on the site's address (route `host/*`; `host/api/ws*` goes
// straight to the PC). While the PC answers, every request passes through
// unchanged. While it doesn't, the Worker answers from D1: logging in,
// accounts, gifts, notices, predictions (read-only) and Wrapped. No streams.
//
// The account rules here match the Rust ones (src/game, src/auth);
// test-vectors.json is checked by the tests of both.

const ASSETS = {};
const VERSION = "dev";

const SESSION_COOKIE = "op_session";
const ACCOUNT_COOKIE = "op_account";
/** Logins last 400 days after their last use (the longest a browser keeps a cookie). */
const IDLE_SECS = 400 * 24 * 3600;
const RENEW_SECS = 24 * 3600;
const MIN_PASSWORD_CHARS = 4;
const MIN_NAME = 2;
const MAX_NAME = 24;
const MAX_GIFT_MESSAGE = 60;
const BUY_COST = 1000;
const PBKDF2_ROUNDS = 100000;
const LINK_VALID_SECS = 7 * 24 * 3600;

const MESSAGES = {
  offline: "Phil's PC is off. This works again when it's on.",
  wrongPassword: "Wrong password.",
  noViewerPassword: "Phil hasn't set a password yet.",
  wrongLogin: "Wrong name or password.",
  needsPassword: "This account needs a new password: ask Phil for a password link.",
  linkInvalid: "This link doesn't work (any more). Ask Phil for a new one.",
  shortPassword: `Use at least ${MIN_PASSWORD_CHARS} characters for the password.`,
  logInFirst: "Log in to your account first.",
  hasPassword: "Your account has a password already.",
  wholeNumber: "Enter a whole number of points, 1 or more.",
  giftAtLeastOne: "Gift at least 1 ★.",
  noFriend: "There's no friend with that name.",
  giftSelf: "You can't gift points to yourself.",
};

const PASS_THROUGH_FAILED = [502, 503, 504, 530];

export default {
  async fetch(request, env) {
    // Keep the body for answering here if the PC can't.
    const spare = request.method === "GET" || request.method === "HEAD" ? request : request.clone();
    try {
      const response = await fetch(request);
      // 530: the tunnel is down; 502-504: only-phil isn't answering.
      if (!PASS_THROUGH_FAILED.includes(response.status)) return response;
    } catch {
      // Unreachable: answer here.
    }
    return handle(spare, env);
  },
};

/** Answers as the PC would, from D1. */
async function handle(request, env) {
  const url = new URL(request.url);
  const db = env.DB;
  let site;
  try {
    site = await siteValues(db);
  } catch {
    site = {};
  }
  if (site.active !== "1") return offlineOnly(url);
  const path = url.pathname;
  if (path.startsWith("/api/")) {
    try {
      return await api(request, url, db, site);
    } catch (e) {
      console.error(e);
      return json({ error: `Something went wrong: ${e.message ?? e}` }, 500);
    }
  }
  if (path === "/" || path === "/index.html" || path === "/password") return page("/index.html", url);
  if (path === "/wrapped" || path === "/wrapped/") return page("/wrapped.html", url);
  return asset(path);
}

// ---------- Pages ----------

function page(name, url) {
  const file = ASSETS[name];
  if (!file) return offlineOnly(url);
  const html = new TextDecoder().decode(decode64(file[1])).replaceAll("__SITE__", `${url.protocol}//${url.host}`);
  return new Response(html, { headers: { "content-type": "text/html; charset=utf-8", "cache-control": "no-cache" } });
}

function asset(path) {
  const file = ASSETS[path];
  if (!file) return new Response("Not found", { status: 404 });
  const cache = path.startsWith("/assets/") ? "public, max-age=31536000, immutable" : "no-cache";
  return new Response(decode64(file[1]), { headers: { "content-type": file[0], "cache-control": cache } });
}

/** Hosting is off (or not set up): only a small "PC is off" page. */
function offlineOnly(url) {
  if (url.pathname.startsWith("/api/")) return json({ error: MESSAGES.offline }, 503);
  const site = `${url.protocol}//${url.host}`;
  const description = "Phil is streaming. Come watch. Password required.";
  const html = `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>OnlyPhil</title><meta name="description" content="${description}">
<meta property="og:type" content="website"><meta property="og:site_name" content="OnlyPhil"><meta property="og:title" content="OnlyPhil">
<meta property="og:description" content="${description}"><meta property="og:image" content="${site}/preview.png">
<meta name="twitter:card" content="summary_large_image"><meta http-equiv="refresh" content="30">
<style>body{margin:0;min-height:100vh;display:grid;place-items:center;background:#0b1220;color:#e6edf6;font:16px system-ui,sans-serif;text-align:center}p{color:#9fb0c6}</style>
</head><body><main><h1>OnlyPhil</h1><p>Phil's PC is off – no stream right now.<br>This page checks again every 30 seconds.</p></main></body></html>`;
  return new Response(html, { status: 503, headers: { "content-type": "text/html; charset=utf-8", "cache-control": "no-store" } });
}

// ---------- API ----------

async function api(request, url, db, site) {
  const path = url.pathname;
  const method = request.method;
  const cookies = parseCookies(request.headers.get("cookie") ?? "");
  const ip = request.headers.get("cf-connecting-ip") ?? "unknown";
  const viewer = await validViewer(db, cookies[SESSION_COOKIE]);
  const account = viewer ? await accountOf(db, cookies[ACCOUNT_COOKIE]) : null;
  const body = method === "POST" ? await request.json().catch(() => ({})) : {};

  if (method === "GET" && path === "/api/session") {
    const headers = new Headers();
    if (viewer) headers.append("set-cookie", cookie(SESSION_COOKIE, cookies[SESSION_COOKIE], IDLE_SECS));
    if (account) headers.append("set-cookie", cookie(ACCOUNT_COOKIE, cookies[ACCOUNT_COOKIE], IDLE_SECS));
    return json({ authenticated: !!viewer, wrapped_button: site.wrapped_button === "1", offline: true }, 200, headers);
  }
  if (method === "POST" && path === "/api/login") return viewerLogin(db, site, ip, body);
  if (method === "POST" && path === "/api/password-link") {
    const name = await linkAccount(db, body.token);
    return name ? json({ username: name }) : json({ error: MESSAGES.linkInvalid }, 400);
  }
  if (method === "POST" && path === "/api/password-link/use") return useLink(db, body);
  if (method === "POST" && path === "/api/account/logout") {
    if (cookies[ACCOUNT_COOKIE]) {
      await db.batch([db.prepare("DELETE FROM logins WHERE token_hash = ?1").bind(await sha256Hex(cookies[ACCOUNT_COOKIE])), bump(db)]);
    }
    return json({ ok: true }, 200, cookieHeaders(cookie(ACCOUNT_COOKIE, "", 0)));
  }

  if (!viewer) return new Response(null, { status: 401 });
  if (method === "GET" && path === "/api/account") return json({ account: account && view(account) });
  if (method === "POST" && path === "/api/account/create") return createAccount(db, ip, body);
  if (method === "POST" && path === "/api/account/login") return accountLogin(db, ip, body);
  if (method === "GET" && path === "/api/wrapped") return wrapped(db, site, url, account);

  if (!account) return json({ error: MESSAGES.logInFirst }, 401);
  if (method === "POST" && path === "/api/account/password") return setOwnPassword(db, account, body);
  if (method === "POST" && path === "/api/account/gift") return gift(db, site, account, body);
  if (method === "GET" && path === "/api/accounts/names") {
    const { results } = await db.prepare("SELECT username FROM accounts WHERE name_key <> ?1 ORDER BY name_key").bind(account.name_key).all();
    return json({ names: results.map((r) => r.username) });
  }
  if (method === "POST" && path === "/api/account/notices") return takeNotices(db, account);
  if (method === "GET" && path === "/api/predictions") return json({ predictions: await predictionViews(db, account) });
  return json({ error: MESSAGES.offline }, 503);
}

// ---------- Rules (the same as in Rust) ----------

/** Names compare without case. */
function fold(name) {
  return String(name).trim().toLowerCase();
}

/** A username as typed: trimmed, 2–24 letters, digits, spaces, - or _, single spaces. */
function cleanUsername(raw) {
  const name = String(raw ?? "").split(/\s+/u).filter(Boolean).join(" ");
  const count = [...name].length;
  if (count < MIN_NAME || count > MAX_NAME) return { error: `Names have ${MIN_NAME} to ${MAX_NAME} characters.` };
  if (!/^[\p{Alphabetic}\p{N} _-]+$/u.test(name)) return { error: "Use letters, digits, spaces, - or _ only." };
  return { name };
}

/** A gift message: control characters removed, trimmed, at most 60 characters; "" means none. */
function cleanMessage(raw) {
  const text = [...String(raw ?? "")].filter((c) => !/\p{Cc}/u.test(c)).join("").trim();
  return [...text].slice(0, MAX_GIFT_MESSAGE).join("").trimEnd();
}

function giftNotice(giver, amount, message) {
  return message ? `${giver} gave you ${amount} ★: ${message}` : `${giver} gave you ${amount} ★.`;
}

/** Why a gift can't happen, before looking at balances (null: fine). */
function giftProblem(amount) {
  if (typeof amount !== "number" || !Number.isSafeInteger(amount) || amount < 0) return MESSAGES.wholeNumber;
  if (amount === 0) return MESSAGES.giftAtLeastOne;
  return null;
}

function passwordProblem(password) {
  return [...String(password ?? "")].length < MIN_PASSWORD_CHARS ? MESSAGES.shortPassword : null;
}

// ---------- Logins ----------

async function siteValues(db) {
  const { results } = await db.prepare("SELECT key, value FROM site").all();
  return Object.fromEntries(results.map((r) => [r.key, r.value]));
}

function now() {
  return Math.floor(Date.now() / 1000);
}

/** The Worker changed something: the PC reads everything again. */
function bump(db) {
  return db.prepare(
    "INSERT INTO site (key, value) VALUES ('worker_changes', '1') ON CONFLICT (key) DO UPDATE SET value = CAST(value AS INTEGER) + 1",
  );
}

async function validViewer(db, token) {
  if (!token) return false;
  const hash = await sha256Hex(token);
  const row = await db.prepare("SELECT last_used FROM viewer_sessions WHERE token_hash = ?1").bind(hash).first();
  if (!row || now() - row.last_used >= IDLE_SECS) return false;
  if (now() - row.last_used > RENEW_SECS) {
    await db.prepare("UPDATE viewer_sessions SET last_used = MAX(last_used, ?1) WHERE token_hash = ?2").bind(now(), hash).run();
  }
  return true;
}

async function accountOf(db, token) {
  if (!token) return null;
  const hash = await sha256Hex(token);
  const row = await db
    .prepare(
      "SELECT a.*, l.last_used AS login_used, l.token_hash FROM logins l JOIN accounts a ON a.name_key = l.name_key WHERE l.token_hash = ?1",
    )
    .bind(hash)
    .first();
  if (!row || now() - row.login_used >= IDLE_SECS) return null;
  if (now() - row.login_used > RENEW_SECS) {
    await db.prepare("UPDATE logins SET last_used = MAX(last_used, ?1) WHERE token_hash = ?2").bind(now(), hash).run();
  }
  return row;
}

function view(a) {
  return {
    username: a.username,
    needs_password: !a.hash,
    points: a.points,
    opted_out: !!a.opted_out,
    blocked: !!a.blocked,
    // Predictions only run during streams.
    can_buy: false,
    buy_hint: "You can start a prediction while Phil streams.",
    buy_cost: BUY_COST,
  };
}

/** Too many failed logins from this address (or from everywhere)? Seconds to wait. */
async function mustWait(db, ip) {
  const t = now();
  const mine = await db.prepare("SELECT at FROM login_failures WHERE ip = ?1 AND at > ?2 ORDER BY at DESC").bind(ip, t - 600).all();
  if (mine.results.length >= 5) return Math.max(1, mine.results[4].at + 600 - t);
  const all = await db.prepare("SELECT COUNT(*) AS n, MIN(at) AS oldest FROM login_failures WHERE at > ?1").bind(t - 60).first();
  if (all.n >= 30) return Math.max(1, all.oldest + 60 - t);
  return 0;
}

async function failed(db, ip) {
  await db.batch([
    db.prepare("INSERT INTO login_failures (ip, at) VALUES (?1, ?2)").bind(ip, now()),
    db.prepare("DELETE FROM login_failures WHERE at < ?1").bind(now() - 3600),
  ]);
}

function tooMany(wait) {
  return json({ error: `Too many attempts. Try again in ${wait} s.` }, 429);
}

async function viewerLogin(db, site, ip, body) {
  const wait = await mustWait(db, ip);
  if (wait) return tooMany(wait);
  if (!site.viewer_hash) return json({ error: MESSAGES.noViewerPassword }, 503);
  if (!(await verifyPassword(String(body.password ?? ""), site.viewer_hash))) {
    await failed(db, ip);
    return json({ error: MESSAGES.wrongPassword }, 401);
  }
  await db.prepare("DELETE FROM login_failures WHERE ip = ?1").bind(ip).run();
  const token = randomToken();
  await db.batch([
    db.prepare("INSERT INTO viewer_sessions (token_hash, last_used) VALUES (?1, ?2)").bind(await sha256Hex(token), now()),
    bump(db),
  ]);
  return json({ ok: true }, 200, cookieHeaders(cookie(SESSION_COOKIE, token, IDLE_SECS)));
}

/** A new account login; returns the cookie token. */
function newLogin(db, nameKey, token, hash) {
  return db.prepare("INSERT INTO logins (token_hash, name_key, last_used) VALUES (?1, ?2, ?3)").bind(hash, nameKey, now());
}

async function loggedIn(db, row, token) {
  return json({ account: view(row) }, 200, cookieHeaders(cookie(ACCOUNT_COOKIE, token, IDLE_SECS)));
}

async function createAccount(db, ip, body) {
  const wait = await mustWait(db, ip);
  if (wait) return tooMany(wait);
  const { name, error } = cleanUsername(body.username);
  if (error) return json({ error }, 400);
  const problem = passwordProblem(body.password);
  if (problem) return json({ error: problem }, 400);
  const key = fold(name);
  const taken = `"${name}" is taken. Pick another name or log in.`;
  if (await db.prepare("SELECT 1 FROM accounts WHERE name_key = ?1").bind(key).first()) return json({ error: taken }, 400);
  const hash = await hashPassword(String(body.password));
  const token = randomToken();
  const [inserted] = await db.batch([
    db
      .prepare(
        "INSERT INTO accounts (name_key, username, hash, points, blocked, opted_out, created) VALUES (?1, ?2, ?3, 0, 0, 0, ?4) ON CONFLICT (name_key) DO NOTHING RETURNING name_key",
      )
      .bind(key, name, hash, now()),
  ]);
  if (!inserted.results.length) return json({ error: taken }, 400);
  await db.batch([newLogin(db, key, token, await sha256Hex(token)), bump(db)]);
  const row = await db.prepare("SELECT * FROM accounts WHERE name_key = ?1").bind(key).first();
  return loggedIn(db, row, token);
}

async function accountLogin(db, ip, body) {
  const wait = await mustWait(db, ip);
  if (wait) return tooMany(wait);
  const row = await db.prepare("SELECT * FROM accounts WHERE name_key = ?1").bind(fold(body.username ?? "")).first();
  if (row && !row.hash) {
    // Counts as a failed attempt, so nobody can list such accounts faster
    // than they could guess passwords.
    await failed(db, ip);
    return json({ error: MESSAGES.needsPassword }, 401);
  }
  if (!row || !(await verifyPassword(String(body.password ?? ""), row.hash))) {
    await failed(db, ip);
    return json({ error: MESSAGES.wrongLogin }, 401);
  }
  await db.prepare("DELETE FROM login_failures WHERE ip = ?1").bind(ip).run();
  const token = randomToken();
  await db.batch([newLogin(db, row.name_key, token, await sha256Hex(token)), bump(db)]);
  return loggedIn(db, row, token);
}

/** Sets a password, ends the account's other logins and logs it in here. */
async function setPassword(db, nameKey, password, extra = []) {
  const token = randomToken();
  await db.batch([
    db.prepare("UPDATE accounts SET hash = ?1 WHERE name_key = ?2").bind(await hashPassword(password), nameKey),
    db.prepare("DELETE FROM logins WHERE name_key = ?1").bind(nameKey),
    newLogin(db, nameKey, token, await sha256Hex(token)),
    ...extra,
    bump(db),
  ]);
  return token;
}

/** A friend still logged in on an account without a password sets one. */
async function setOwnPassword(db, account, body) {
  if (account.hash) return json({ error: MESSAGES.hasPassword }, 400);
  const problem = passwordProblem(body.password);
  if (problem) return json({ error: problem }, 400);
  const token = await setPassword(db, account.name_key, String(body.password));
  const row = await db.prepare("SELECT * FROM accounts WHERE name_key = ?1").bind(account.name_key).first();
  return loggedIn(db, row, token);
}

async function linkAccount(db, token) {
  if (!token) return null;
  const row = await db
    .prepare(
      "SELECT a.username FROM password_links p JOIN accounts a ON a.name_key = p.name_key WHERE p.token_hash = ?1 AND p.expires >= ?2",
    )
    .bind(await sha256Hex(String(token)), now())
    .first();
  return row?.username ?? null;
}

async function useLink(db, body) {
  const username = await linkAccount(db, body.token);
  if (!username) return json({ error: MESSAGES.linkInvalid }, 400);
  const problem = passwordProblem(body.password);
  if (problem) return json({ error: problem }, 400);
  const key = fold(username);
  const linkHash = await sha256Hex(String(body.token));
  const token = await setPassword(db, key, String(body.password), [db.prepare("DELETE FROM password_links WHERE token_hash = ?1").bind(linkHash)]);
  return json({ username }, 200, cookieHeaders(cookie(ACCOUNT_COOKIE, token, IDLE_SECS)));
}

// ---------- Gifts, notices, predictions, Wrapped ----------

async function gift(db, site, account, body) {
  const problem = giftProblem(body.amount);
  if (problem) return json({ error: problem }, 400);
  const amount = body.amount;
  const receiver = await db.prepare("SELECT username, name_key FROM accounts WHERE name_key = ?1").bind(fold(body.to ?? "")).first();
  if (!receiver) return json({ error: MESSAGES.noFriend }, 400);
  if (receiver.name_key === account.name_key) return json({ error: MESSAGES.giftSelf }, 400);
  // Taken only if there is enough: never below 0, even with the PC writing too.
  const taken = await db
    .prepare("UPDATE accounts SET points = points - ?1 WHERE name_key = ?2 AND points >= ?1 RETURNING points")
    .bind(amount, account.name_key)
    .first();
  if (!taken) {
    const row = await db.prepare("SELECT points FROM accounts WHERE name_key = ?1").bind(account.name_key).first();
    return json({ error: `You have ${row?.points ?? 0} ★.` }, 400);
  }
  const message = cleanMessage(body.message);
  const t = now();
  const record = { from: account.username, to: receiver.username, amount, at: t };
  if (message) record.message = message;
  const statements = [
    db.prepare("UPDATE accounts SET points = points + ?1 WHERE name_key = ?2").bind(amount, receiver.name_key),
    db.prepare("INSERT INTO gifts (at, data) VALUES (?1, ?2)").bind(t, JSON.stringify(record)),
    db.prepare("INSERT INTO notices (name_key, text, at) VALUES (?1, ?2, ?3)").bind(receiver.name_key, giftNotice(account.username, amount, message), t),
    bump(db),
  ];
  if (site.wrapped_collect !== "0") {
    const tz = Number(site.tz ?? 0);
    const line = { k: "gift", ts: t, tz, f: account.username, t: receiver.username, n: amount };
    statements.push(
      db.prepare("INSERT INTO wrapped_lines (year, line, src) VALUES (?1, ?2, 'worker')").bind(localYear(t, tz), JSON.stringify(line)),
    );
  }
  try {
    await db.batch(statements);
  } catch (e) {
    // The batch is one transaction, so none of it happened: give the points
    // back instead of losing them.
    await db.prepare("UPDATE accounts SET points = points + ?1 WHERE name_key = ?2").bind(amount, account.name_key).run();
    throw e;
  }
  return json({ points: taken.points });
}

function localYear(ts, tz) {
  return new Date((ts + tz * 60) * 1000).getUTCFullYear();
}

async function takeNotices(db, account) {
  const { results } = await db.prepare("SELECT id, text FROM notices WHERE name_key = ?1 ORDER BY id").bind(account.name_key).all();
  if (results.length) {
    await db.batch([db.prepare("DELETE FROM notices WHERE name_key = ?1 AND id <= ?2").bind(account.name_key, results.at(-1).id), bump(db)]);
  }
  return json({ notices: results.map((r) => r.text) });
}

/** The running predictions, as the PC shows them (read-only here). */
async function predictionViews(db, account) {
  if (account.opted_out) return [];
  const { results } = await db.prepare("SELECT data FROM predictions ORDER BY id").all();
  return results
    .map((r) => JSON.parse(r.data))
    .filter((p) => p.state === "open" || p.state === "locked")
    .map((p) => {
      const bets = p.bets ?? [];
      const pot = bets.reduce((sum, b) => sum + b.amount, 0);
      const answers = p.answers.map((text, i) => {
        const on = bets.filter((b) => b.answer === i);
        const points = on.reduce((sum, b) => sum + b.amount, 0);
        return { text, points, bettors: on.length, percent: pot ? Math.floor((points * 100) / pot) : 0 };
      });
      const mine = bets.find((b) => b.user === account.username);
      return {
        id: p.id,
        question: p.question,
        creator: p.creator ?? null,
        state: p.state,
        answers,
        pot,
        bettors: bets.length,
        mine: mine ? { answer: mine.answer, amount: mine.amount } : null,
        manage: p.creator === account.username,
      };
    });
}

async function wrapped(db, site, url, account) {
  const tz = Number(site.tz ?? 0);
  const current = localYear(now(), tz);
  const { results } = await db.prepare("SELECT DISTINCT year FROM wrapped_cache WHERE who = '' ORDER BY year DESC").all();
  const years = results.map((r) => r.year);
  if (!years.includes(current)) years.unshift(current);
  const button = site.wrapped_button === "1";
  const cached = (year, who) =>
    db
      .prepare("SELECT data FROM wrapped_cache WHERE year = ?1 AND who = ?2")
      .bind(year, who)
      .first()
      .then((r) => (r ? JSON.parse(r.data) : null));
  if (url.searchParams.get("sample") && url.searchParams.get("sample") !== "0") {
    const sample = await cached(current, "#sample");
    if (sample) return json({ summary: sample.summary, you: sample.you, years, button });
  }
  let year = Number(url.searchParams.get("year")) || current;
  let summary = await cached(year, "");
  if (!summary && results.length) {
    year = results[0].year;
    summary = await cached(year, "");
  }
  if (!summary) return json({ error: "Wrapped isn't ready yet. It is, once Phil's PC was on for a while." }, 404);
  const you = account ? await cached(year, account.name_key) : null;
  return json({ summary, you, years, button });
}

// ---------- Helpers ----------

function json(body, status = 200, headers = new Headers()) {
  headers.set("content-type", "application/json");
  headers.set("cache-control", "no-store");
  return new Response(JSON.stringify(body), { status, headers });
}

function cookieHeaders(...cookies) {
  const headers = new Headers();
  for (const c of cookies) headers.append("set-cookie", c);
  return headers;
}

function cookie(name, value, maxAge) {
  return `${name}=${value}; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=${maxAge}`;
}

function parseCookies(header) {
  const out = {};
  for (const part of header.split(";")) {
    const i = part.indexOf("=");
    if (i > 0) out[part.slice(0, i).trim()] = part.slice(i + 1).trim();
  }
  return out;
}

function hex(bytes) {
  return [...new Uint8Array(bytes)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

async function sha256Hex(text) {
  return hex(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)));
}

function randomToken() {
  return hex(crypto.getRandomValues(new Uint8Array(32)));
}

function encode64(bytes) {
  let s = "";
  for (const b of new Uint8Array(bytes)) s += String.fromCharCode(b);
  return btoa(s).replace(/=+$/, "");
}

function decode64(text) {
  const padded = text + "===".slice((text.length + 3) % 4);
  const s = atob(padded);
  const out = new Uint8Array(s.length);
  for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i);
  return out;
}

async function pbkdf2(password, salt, rounds) {
  const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(password), "PBKDF2", false, ["deriveBits"]);
  return new Uint8Array(await crypto.subtle.deriveBits({ name: "PBKDF2", hash: "SHA-256", salt, iterations: rounds }, key, 256));
}

/** `$pbkdf2-sha256$i=<rounds>$<salt>$<hash>`, as src/auth.rs writes it. */
async function hashPassword(password) {
  const salt = crypto.getRandomValues(new Uint8Array(16));
  const hash = await pbkdf2(password, salt, PBKDF2_ROUNDS);
  return `$pbkdf2-sha256$i=${PBKDF2_ROUNDS}$${encode64(salt)}$${encode64(hash)}`;
}

async function verifyPassword(password, stored) {
  const m = /^\$pbkdf2-sha256\$i=(\d+)\$([A-Za-z0-9+/]+=*)\$([A-Za-z0-9+/]+=*)$/.exec(stored ?? "");
  if (!m) return false;
  const rounds = Number(m[1]);
  if (rounds < 1 || rounds > 100000) return false;
  const expected = decode64(m[3].replace(/=+$/, ""));
  const actual = await pbkdf2(password, decode64(m[2].replace(/=+$/, "")), rounds);
  if (expected.length !== actual.length) return false;
  let diff = 0;
  for (let i = 0; i < actual.length; i++) diff |= actual[i] ^ expected[i];
  return diff === 0;
}


