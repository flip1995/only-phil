// only-phil's site while the PC is off (hosted mode).
//
// only-phil uploads this Worker itself ("Set up hosting" in the control
// panel), with the web pages built in below and the D1 database bound as
// `DB`. It runs on the site's address (route `host/*`; `host/api/ws*` goes
// straight to the PC). While the PC answers, every request passes through
// unchanged. While it doesn't, the Worker answers from D1: logging in,
// accounts, gifts, notices, predictions (read-only), the calendar and Wrapped.
// No streams.
//
// `/admin` is always answered here, with the PC on or off: Phil's page for
// accounts, points and the viewer password. Its login is Cloudflare Access;
// the Worker checks Access's signature itself on every request.
//
// The Worker also gets the calendar's games from TheSportsDB, with the PC on
// or off (see "Calendar" below).
//
// The account rules here match the Rust ones (src/game, src/auth);
// test-vectors.json is checked by the tests of both.

const ASSETS = {};
const ADMIN_PAGE = "/admin.html";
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
/** The most Phil can give or take in one go. */
const MAX_GIVEN = 1000000;
/** The admin page lists this many gifts (the newest). */
const ADMIN_GIFTS = 50;

const MESSAGES = {
  offline: "Phil's PC is off. This works again when it's on.",
  wrongPassword: "Wrong password.",
  noViewerPassword: "Phil hasn't set a password yet.",
  wrongLogin: "Wrong name or password.",
  linkInvalid: "This link doesn't work (any more). Ask Phil for a new one.",
  shortPassword: `Use at least ${MIN_PASSWORD_CHARS} characters for the password.`,
  logInFirst: "Log in to your account first.",
  wholeNumber: "Enter a whole number of points, 1 or more.",
  giftAtLeastOne: "Gift at least 1 ★.",
  noFriend: "There's no friend with that name.",
  giftSelf: "You can't gift points to yourself.",
  shortViewerPassword: `The password needs at least ${MIN_PASSWORD_CHARS} characters.`,
  noAccount: "No such account.",
  givenPoints: `Enter a number from -${MAX_GIVEN} to ${MAX_GIVEN}, not 0.`,
};

const PASS_THROUGH_FAILED = [502, 503, 504, 530];

export default {
  async fetch(request, env, ctx) {
    const { pathname } = new URL(request.url);
    if (pathname === "/admin" || pathname.startsWith("/admin/")) return admin(request, env, ctx);
    if (pathname === "/api/calendar/run") return runForPc(request, env, ctx);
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
  async scheduled(controller, env) {
    await nightly(controller.scheduledTime, env);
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
  // The admin page is only served at /admin, after its login.
  const file = path === ADMIN_PAGE ? null : ASSETS[path];
  if (!file) return new Response("Not found", { status: 404 });
  const cache = path.startsWith("/assets/") ? "public, max-age=31536000, immutable" : "no-cache";
  return new Response(decode64(file[1]), { headers: { "content-type": file[0], "cache-control": cache } });
}

/** The friends' guide in the only-phil book (docs/). */
const GUIDE = "https://onlyphil.philkrones.com/docs/friends/watching";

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
<style>body{margin:0;min-height:100vh;display:grid;place-items:center;background:#0b1220;color:#e6edf6;font:16px system-ui,sans-serif;text-align:center}p{color:#9fb0c6}.help{position:fixed;top:12px;right:12px;width:28px;height:28px;border:1px solid #9fb0c6;border-radius:50%;line-height:28px;color:inherit;text-decoration:none}</style>
</head><body><a class="help" href="${GUIDE}" title="How this page works" aria-label="Help: how this page works">?</a><main><h1>OnlyPhil</h1><p>Phil's PC is off – no stream right now.<br>This page checks again every 30 seconds.</p></main></body></html>`;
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
  if (method === "GET" && path === "/api/calendar") return json(await friendsCalendar(db));
  if (method === "GET" && path === "/api/account") return json({ account: account && view(account) });
  if (method === "POST" && path === "/api/account/create") return createAccount(db, ip, body);
  if (method === "POST" && path === "/api/account/login") return accountLogin(db, ip, body);
  if (method === "GET" && path === "/api/wrapped") return wrapped(db, site, url, account);

  if (!account) return json({ error: MESSAGES.logInFirst }, 401);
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

// ---------- Admin page ----------

async function admin(request, env, ctx) {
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

// ---------- Calendar ----------
//
// Games come from TheSportsDB (free v1 API). Only this Worker asks it: at
// night (`scheduled`), and when Phil clicks "Update" on the admin page or
// in the control panel. The PC changes everything else by itself, with the
// same rules (src/calendar.rs).

const SPORTSDB = "https://www.thesportsdb.com/api/v1/json";
const FREE_KEY = "123";
/** `site` key of Phil's own TheSportsDB key; never sent to a browser. */
const KEY_SETTING = "sportsdb_key";
/** Pause between requests. */
const PACE_MS = 500;
/** How long answers count for the next try (seconds). */
const KEPT_SECS = 600;
const FETCH_TIMEOUT_MS = 10000;
const MAX_RESPONSE = 1000000;
/** After "too many requests", wait this long if the answer doesn't say (seconds). */
const BUSY_SECS = 60;
/** A second of the nightly update's own waiting (tests shorten it). */
const NIGHT_SECOND_MS = 1000;
/** How often a nightly run waits; with two minutes each, it ends before RUN_SECS. */
const NIGHT_WAITS = 5;
/** Cloudflare ends a scheduled run after this long. */
const RUN_SECS = 15 * 60;
const DAY_SECS = 24 * 3600;
const MAX_LEAGUE_TEAMS = 200;
const MAX_ROUNDS = 6;
const MAX_LEAGUE_GAMES = 300;
const MAX_LEAGUES = 12;
const MAX_TEAMS = 40;
const MAX_ENTRIES = 200;
const MAX_FREE_DAYS = 1000;
const MAX_DAYS_AT_ONCE = 400;
const MAX_TITLE = 80;
const MAX_NOTE = 200;
const MAX_TEAM = 60;
const KEPT_DAYS = 30;

const CALENDAR = {
  title: "Enter a title.",
  start: "Enter a date and a time.",
  zone: "Unknown time zone.",
  repeat: "Repeat daily, weekly or not at all.",
  until: "The repeat ends before it starts.",
  days: "Pick valid days.",
  teams: `Pick up to ${MAX_TEAMS} teams.`,
  league: "Paste a league's address from thesportsdb.com, or its number.",
  time: "Enter a valid time.",
  noGame: "No such game.",
  noEntry: "No such entry.",
  noLeague: "No such league.",
  entriesFull: "The calendar is full. Delete old entries first.",
  leaguesFull: `That's the most leagues that fit into one night's update (${MAX_LEAGUES}).`,
  key: "That doesn't look like an API key.",
  noTables: "The calendar isn't ready yet: start the new only-phil on the PC once.",
};

/** Control characters removed, single spaces, at most `max` characters. */
function cleanText(raw, max) {
  // Most texts are clean; the rest below takes much longer.
  if (typeof raw === "string" && raw.length <= max && /^[!-~]+(?: [!-~]+)*$/.test(raw)) return raw;
  const text = String(raw ?? "")
    .replace(/\p{White_Space}/gu, " ")
    .replace(/\p{Cc}/gu, "")
    .split(" ")
    .filter(Boolean)
    .join(" ");
  return [...text].slice(0, max).join("").trimEnd();
}

/** `YYYY-MM-DD`, a day that exists, from 2000 to 2099. */
function isDay(s) {
  if (typeof s !== "string" || !/^20\d\d-\d\d-\d\d$/.test(s)) return false;
  const date = new Date(`${s}T00:00:00Z`);
  return !Number.isNaN(date.getTime()) && date.toISOString().slice(0, 10) === s;
}

const isTime = (s) => typeof s === "string" && /^([01]\d|2[0-3]):[0-5]\d$/.test(s);
const isZone = (s) => typeof s === "string" && /^[A-Za-z][A-Za-z0-9_+\-/]{0,63}$/.test(s);
const isId = (s) => typeof s === "string" && /^\d{1,10}$/.test(s);

/** A league's number, from itself or a link to the league or a season; null: neither. */
function leagueId(raw) {
  const s = String(raw ?? "").trim();
  if (isId(s)) return s;
  return /^(?:https?:\/\/)?(?:www\.)?thesportsdb\.com\/(?:league|season)\/(\d{1,10})(?:[-/?#].*)?$/s.exec(s)?.[1] ?? null;
}

/** Team names, cleaned, without doubles; null: not a list, or too many. "" (part of every name) is "All teams"; so is an empty list. */
function cleanTeams(raw) {
  if (!Array.isArray(raw) || !raw.every((t) => typeof t === "string")) return null;
  const teams = new Map();
  for (const team of raw.map((t) => cleanText(t, MAX_TEAM))) {
    const key = team.toLowerCase();
    if (team && !teams.has(key)) teams.set(key, team);
  }
  if (teams.size > MAX_TEAMS) return null;
  return [...(teams.size && raw.includes("") ? [""] : []), ...teams.values()];
}

/** One of Phil's own entries, cleaned, or `{ error }`. */
function cleanEntry(raw) {
  const title = cleanText(raw.title, MAX_TITLE);
  const note = cleanText(raw.note, MAX_NOTE);
  const { day, time, zone, repeat = "" } = raw;
  if (!title) return { error: CALENDAR.title };
  if (!isDay(day) || !isTime(time)) return { error: CALENDAR.start };
  if (!isZone(zone)) return { error: CALENDAR.zone };
  if (!["", "daily", "weekly"].includes(repeat)) return { error: CALENDAR.repeat };
  const until = repeat ? (raw.until ?? "") : "";
  if (until !== "" && (!isDay(until) || until < day)) return { error: CALENDAR.until };
  return { values: [title, note, day, time, zone, repeat, until] };
}

const dayOf = (unix) => new Date(unix * 1000).toISOString().slice(0, 10);

const ENTRIES = "SELECT id, title, note, day, time, zone, repeat, until FROM calendar_entries ORDER BY day, time, id";
const FREE_DAYS = "SELECT day FROM calendar_free_days WHERE day >= ?1 ORDER BY day";

/** Before the new only-phil ran once, D1 has no calendar tables. */
const tablesMissing = (e) => /no such table/i.test(String(e?.message ?? e));

/**
 * 1: shown because of "All teams", not for a picked team. Such games at the
 * same time become one entry, the conference (web/src/calendar-days.ts).
 */
const CONFERENCE = `(SELECT (l.teams = '[]' OR EXISTS (SELECT 1 FROM json_each(l.teams) WHERE value = ''))
  AND NOT EXISTS (SELECT 1 FROM json_each(l.teams) t WHERE t.value <> ''
    AND (instr(lower(g.home), lower(t.value)) > 0 OR instr(lower(g.away), lower(t.value)) > 0))
  FROM calendar_games g JOIN calendar_leagues l ON l.id = g.league_id WHERE g.id = calendar_shown.id) AS conference`;

/** What friends see (as `for_friends` in src/calendar.rs). */
async function friendsCalendar(db) {
  const t = now();
  try {
    const [entries, games, free] = await db.batch([
      db.prepare(ENTRIES),
      db
        .prepare(
          `SELECT id, league, title, start, day, status, ${CONFERENCE} FROM calendar_shown
           WHERE hidden = 0 AND start >= ?1 AND start < ?2 ORDER BY start, title`,
        )
        .bind(t - 9 * DAY_SECS, t + 16 * DAY_SECS),
      db.prepare(FREE_DAYS).bind(dayOf(t - 9 * DAY_SECS)),
    ]);
    return { entries: entries.results, games: games.results, free_days: free.results.map((r) => r.day) };
  } catch (e) {
    if (!tablesMissing(e)) throw e;
    return { entries: [], games: [], free_days: [] };
  }
}

/** Everything, for the admin page (as `for_phil` in src/calendar.rs). */
async function philsCalendar(db, site) {
  const t = now();
  const [entries, games, free, leagues] = await db.batch([
    db.prepare(ENTRIES),
    db
      .prepare(
        `SELECT id, league_id, league, title, start, day, status, hidden, found_title, found_start, found_day,
         ${CONFERENCE} FROM calendar_shown WHERE start >= ?1 AND start < ?2 ORDER BY start, title`,
      )
      .bind(t - 9 * DAY_SECS, t + 16 * DAY_SECS),
    db.prepare(FREE_DAYS).bind(dayOf(t - 9 * DAY_SECS)),
    db.prepare(
      `SELECT id, name, sport, teams, synced, error, (SELECT json_group_array(team) FROM (
         SELECT home AS team FROM calendar_games g WHERE g.league_id = l.id AND home <> ''
         UNION SELECT away FROM calendar_games g WHERE g.league_id = l.id AND away <> '' ORDER BY 1
       )) AS known_teams FROM calendar_leagues l ORDER BY added, id`,
    ),
  ]);
  return {
    hosted: true,
    own_key: !!site[KEY_SETTING],
    entries: entries.results,
    games: games.results,
    free_days: free.results.map((r) => r.day),
    leagues: leagues.results.map((l) => ({ ...l, teams: JSON.parse(l.teams), known_teams: JSON.parse(l.known_teams) })),
  };
}

/** `/admin/api/calendar…`: the same requests as the control panel's `/api/calendar…`. */
async function calendarApi(method, path, body, db, site, ctx) {
  try {
    return (await calendarAction(method, path, body, db, site, ctx)) ?? json({ error: "Not found." }, 404);
  } catch (e) {
    if (tablesMissing(e)) return json({ error: CALENDAR.noTables }, 503);
    throw e;
  }
}

async function calendarAction(method, path, body, db, site, ctx) {
  const post = method === "POST";
  const refuse = (error) => json({ error }, 400);
  /** Runs the statements; without a row from the one at `row`, `missing` is the answer. */
  const write = async (statements, missing, row = 0) => {
    const results = await db.batch([...statements, bump(db)]);
    return missing && !results[row].results.length ? refuse(missing) : json({ ok: true });
  };
  if (method === "GET" && path === "") return json(await philsCalendar(db, site));

  if (post && path === "/entries") {
    const { values, error } = cleanEntry(body);
    if (error) return refuse(error);
    return write(
      [
        db
          .prepare("DELETE FROM calendar_entries WHERE (repeat = '' AND day < ?1) OR (until <> '' AND until < ?1)")
          .bind(dayOf(now() - KEPT_DAYS * DAY_SECS)),
        db
          .prepare(
            `INSERT INTO calendar_entries (id, title, note, day, time, zone, repeat, until)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8 WHERE (SELECT COUNT(*) FROM calendar_entries) < ?9 RETURNING id`,
          )
          .bind(randomToken().slice(0, 16), ...values, MAX_ENTRIES),
      ],
      CALENDAR.entriesFull,
      1,
    );
  }
  if (post && path === "/free-days") {
    const { days, free } = body;
    if (!Array.isArray(days) || !days.length || days.length > MAX_DAYS_AT_ONCE || !days.every(isDay)) return refuse(CALENDAR.days);
    if (typeof free !== "boolean") return refuse("Expected free: true or false.");
    const list = JSON.stringify(days);
    if (!free) return write([db.prepare("DELETE FROM calendar_free_days WHERE day IN (SELECT value FROM json_each(?1))").bind(list)]);
    return write([
      db.prepare("DELETE FROM calendar_free_days WHERE day < ?1").bind(dayOf(now() - KEPT_DAYS * DAY_SECS)),
      db
        .prepare(
          `INSERT INTO calendar_free_days (day) SELECT value FROM json_each(?1)
           WHERE (SELECT COUNT(*) FROM calendar_free_days) < ?2 ON CONFLICT (day) DO NOTHING`,
        )
        .bind(list, MAX_FREE_DAYS),
    ]);
  }
  if (post && path === "/key") {
    const key = String(body.key ?? "").trim();
    if (!key) return write([db.prepare("DELETE FROM site WHERE key = ?1").bind(KEY_SETTING)]);
    if (!/^[A-Za-z0-9_-]{1,64}$/.test(key)) return refuse(CALENDAR.key);
    return write([
      db
        .prepare("INSERT INTO site (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(KEY_SETTING, key),
    ]);
  }
  if (post && path === "/leagues/look-up") {
    const id = leagueId(body.link);
    return id ? askSportsDb(() => lookUpLeague(sportsDb(site), id)) : refuse(CALENDAR.league);
  }
  if (post && path === "/leagues") {
    const id = leagueId(body.link);
    if (!id) return refuse(CALENDAR.league);
    const teams = cleanTeams(body.teams ?? []);
    if (!teams) return refuse(CALENDAR.teams);
    const found = await askSportsDb(() => leagueName(sportsDb(site), id));
    if (!found.ok) return found;
    const { name, sport } = await found.json();
    const added = await write(
      [
        db
          .prepare(
            `INSERT INTO calendar_leagues (id, name, sport, teams, added) SELECT ?1, ?2, ?3, ?4, ?5
             WHERE (SELECT COUNT(*) FROM calendar_leagues WHERE id <> ?1) < ?6
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, sport = excluded.sport, teams = excluded.teams RETURNING id`,
          )
          .bind(id, name, sport, JSON.stringify(teams), now(), MAX_LEAGUES),
      ],
      CALENDAR.leaguesFull,
    );
    return added.ok ? json({ id }) : added;
  }

  const [, kind, id, action] = /^\/(entries|games|leagues)\/([0-9a-f]{1,16})(\/sync|\/teams)?$/.exec(path) ?? [];
  if (!kind || (action && kind !== "leagues")) return null;
  const remove = method === "DELETE" && !action;
  if (kind === "entries" && remove) {
    return write([db.prepare("DELETE FROM calendar_entries WHERE id = ?1 RETURNING id").bind(id)], CALENDAR.noEntry);
  }
  if (kind === "entries" && post) {
    const { values, error } = cleanEntry(body);
    if (error) return refuse(error);
    const update = `UPDATE calendar_entries SET title = ?2, note = ?3, day = ?4, time = ?5, zone = ?6, repeat = ?7, until = ?8
      WHERE id = ?1 RETURNING id`;
    return write([db.prepare(update).bind(id, ...values)], CALENDAR.noEntry);
  }
  if (kind === "games" && (remove || post)) {
    const { hidden = false, start = 0 } = body;
    const title = cleanText(body.title, MAX_TITLE);
    if (typeof hidden !== "boolean") return refuse("Expected hidden: true or false.");
    // 2000-01-01 to 2099-12-31, like the days.
    if (start !== 0 && !(Number.isSafeInteger(start) && start >= 946684800 && start < 4102444800)) return refuse(CALENDAR.time);
    if (remove || (!hidden && !title && !start)) {
      return write([db.prepare("DELETE FROM calendar_edits WHERE game_id = ?1").bind(id)]);
    }
    const change = `INSERT INTO calendar_edits (game_id, hidden, title, start, at)
      SELECT id, ?2, ?3, ?4, ?5 FROM calendar_games WHERE id = ?1
      ON CONFLICT (game_id) DO UPDATE SET hidden = excluded.hidden, title = excluded.title, start = excluded.start,
      at = excluded.at RETURNING game_id`;
    return write([db.prepare(change).bind(id, hidden ? 1 : 0, title, start, now())], CALENDAR.noGame);
  }
  if (kind === "leagues" && remove) {
    return write(
      [
        db.prepare("DELETE FROM calendar_leagues WHERE id = ?1 RETURNING id").bind(id),
        db.prepare("DELETE FROM calendar_games WHERE league_id = ?1").bind(id),
      ],
      CALENDAR.noLeague,
    );
  }
  if (kind === "leagues" && post && action === "/teams") return askSportsDb(() => leagueTeams(sportsDb(site), id));
  if (kind === "leagues" && post && action) return syncNow(db, site, id, ctx);
  if (kind === "leagues" && post) {
    const teams = cleanTeams(body.teams);
    if (!teams) return refuse(CALENDAR.teams);
    const update = "UPDATE calendar_leagues SET teams = ?2 WHERE id = ?1 RETURNING id";
    return write([db.prepare(update).bind(id, JSON.stringify(teams))], CALENDAR.noLeague);
  }
  return null;
}

/**
 * The PC's requests (`/api/calendar/run`): the control panel can't pass
 * Access, so it proves itself with a one-time ticket whose hash it put into
 * D1. Only these things can be done with it.
 */
async function runForPc(request, env, ctx) {
  const ticket = request.headers.get("x-only-phil-ticket") ?? "";
  if (request.method !== "POST" || !/^[0-9a-f]{64}$/.test(ticket)) return json({ error: "Not allowed." }, 403);
  const db = env.DB;
  try {
    const known = await db
      .prepare("DELETE FROM calendar_tickets WHERE token_hash = ?1 AND expires >= ?2 RETURNING token_hash")
      .bind(await sha256Hex(ticket), now())
      .first();
    if (!known) return json({ error: "Not allowed." }, 403);
    const body = (await request.json().catch(() => null)) ?? {};
    if (!isId(body.league)) return json({ error: CALENDAR.noLeague }, 400);
    const site = await siteValues(db);
    if (body.do === "name") return await askSportsDb(() => leagueName(sportsDb(site), body.league));
    if (body.do === "lookup") return await askSportsDb(() => lookUpLeague(sportsDb(site), body.league));
    if (body.do === "teams") return await askSportsDb(() => leagueTeams(sportsDb(site), body.league));
    if (body.do === "sync") return await syncNow(db, site, body.league, ctx);
    return json({ error: "Not found." }, 404);
  } catch (e) {
    console.error(e);
    return json({ error: tablesMissing(e) ? CALENDAR.noTables : "The database doesn't answer. Try again in a moment." }, 503);
  }
}

/** A problem at TheSportsDB, in words that never contain the key. */
class SportsDbError extends Error {
  /** `answers`: how many there are already, for the next try; `total`: of about how many (0: unknown). */
  constructor(message, retryAfter = 0, answers = 0, total = 0) {
    super(message);
    this.retryAfter = retryAfter;
    this.answers = answers;
    this.total = total;
  }
}

/** Runs `work`; its result or TheSportsDB's problem becomes the answer. */
async function askSportsDb(work) {
  try {
    return json(await work());
  } catch (e) {
    if (!(e instanceof SportsDbError)) throw e;
    return e.retryAfter ? json({ error: e.message, retry_after: e.retryAfter, answers: e.answers, total: e.total }, 429) : json({ error: e.message }, 502);
  }
}

/**
 * TheSportsDB's answers, for a few minutes: a try after "too many requests"
 * goes on where the last one stopped, and an update uses what the look-up or
 * the team list just got. In Cloudflare's cache, as a Worker's memory can be
 * gone by the next request. Without the API key. The nightly run goes without:
 * it waits by itself, and has little CPU time for many requests.
 */
const kept = {
  key: (path) => `${SPORTSDB}/${path}`,
  async get(path) {
    try {
      const response = await (await caches.open("sportsdb")).match(kept.key(path));
      return response ? await response.text() : null;
    } catch {
      return null; // Then ask again.
    }
  },
  async set(path, text) {
    try {
      const headers = { "cache-control": `max-age=${KEPT_SECS}`, "content-type": "application/json" };
      await (await caches.open("sportsdb")).put(kept.key(path), new Response(text, { headers }));
    } catch (e) {
      console.error(e);
    }
  },
  async forget(paths) {
    try {
      const cache = await caches.open("sportsdb");
      await Promise.all([...paths].map((path) => cache.delete(kept.key(path))));
    } catch (e) {
      console.error(e);
    }
  },
};

/** Asks TheSportsDB, one request at a time and not too quickly; `waits`: how often it may wait for the limit. */
function sportsDb(site, waits = 0) {
  const keeps = !waits;
  const own = site[KEY_SETTING];
  let last = 0;
  const ask = async (path) => {
    const before = keeps ? await kept.get(path) : null;
    if (before !== null) {
      ask.answered.add(path);
      return JSON.parse(before);
    }
    const wait = last + PACE_MS - Date.now();
    if (wait > 0) await new Promise((done) => setTimeout(done, wait));
    last = Date.now();
    let response;
    let text;
    try {
      response = await fetch(`${SPORTSDB}/${own || FREE_KEY}/${path}`, {
        redirect: "manual",
        headers: { accept: "application/json", "user-agent": "only-phil" },
        signal: AbortSignal.timeout(FETCH_TIMEOUT_MS),
      });
      if (response.status === 200) text = await limitedText(response);
      else await response.body?.cancel();
    } catch (e) {
      if (e instanceof SportsDbError) throw e;
      throw new SportsDbError("TheSportsDB doesn't answer.");
    }
    if (response.status === 429) {
      const said = Number(response.headers.get("retry-after"));
      const secs = said > 0 ? Math.min(600, Math.ceil(said) + 1) : BUSY_SECS;
      if (waits-- > 0) {
        await new Promise((done) => setTimeout(done, secs * NIGHT_SECOND_MS));
        return ask(path);
      }
      throw new SportsDbError("TheSportsDB gets too many requests right now.", secs, ask.answered.size, ask.total());
    }
    if (response.status !== 200) {
      throw new SportsDbError(`TheSportsDB answered with an error (HTTP ${response.status})${own ? "; check your API key" : ""}.`);
    }
    try {
      const data = JSON.parse(text);
      if (data && typeof data === "object") {
        if (keeps) await kept.set(path, text);
        ask.answered.add(path);
        return data;
      }
    } catch {
      // Not JSON.
    }
    throw new SportsDbError(`TheSportsDB sent something unreadable${own ? "; check your API key" : ""}.`);
  };
  /** The paths that have an answer. */
  ask.answered = new Set();
  /** About how many it takes, if whoever asks knows. */
  ask.total = () => 0;
  return ask;
}

async function limitedText(response) {
  const decoder = new TextDecoder();
  let text = "";
  let size = 0;
  for await (const chunk of response.body) {
    size += chunk.byteLength;
    if (size > MAX_RESPONSE) throw new SportsDbError("TheSportsDB sent too much data.");
    text += decoder.decode(chunk, { stream: true });
  }
  return text + decoder.decode();
}

/** The events of an answer that belong to the league and have an id. */
function eventsOf(data, id) {
  if (data.events === null) return [];
  if (!Array.isArray(data.events)) throw new SportsDbError("TheSportsDB sent something unreadable.");
  return data.events.filter((e) => e && isId(String(e.idEvent ?? "")) && String(e.idLeague ?? "") === id);
}

async function leagueName(ask, id) {
  const { leagues } = await ask(`lookupleague.php?id=${id}`);
  const league = Array.isArray(leagues) ? leagues[0] : null;
  const name = cleanText(league?.strLeague, MAX_TITLE);
  if (!name || String(league.idLeague) !== id) throw new SportsDbError("TheSportsDB doesn't know this league.");
  return { id, name, sport: cleanText(league.strSport, MAX_TEAM) };
}

/** A league's name, and its next game (the free key gets only one) as a check. */
async function lookUpLeague(ask, id) {
  const league = await leagueName(ask, id);
  const next = eventsOf(await ask(`eventsnextleague.php?id=${id}`), id);
  return { ...league, games: gamesOf(next).slice(0, 5) };
}

/** Names the league's teams: whoever plays in its last and its next round. */
async function leagueTeams(ask, id) {
  const teams = new Set();
  const rounds = new Set();
  for (const which of ["eventsnextleague", "eventspastleague"]) {
    for (const e of eventsOf(await ask(`${which}.php?id=${id}`), id)) {
      const round = roundQuery(e);
      if (!round || rounds.has(round) || rounds.size >= 2) continue;
      rounds.add(round);
      for (const { home, away } of gamesOf(eventsOf(await ask(`eventsround.php?id=${id}&${round}`), id))) teams.add(home).add(away);
    }
  }
  teams.delete("");
  return { teams: [...teams].sort().slice(0, MAX_LEAGUE_TEAMS) };
}

/** `YYYY-MM-DDTHH:MM:SS` (UTC, or with its own offset) in Unix seconds, or null. */
function unixOf(timestamp) {
  const m = /^(20\d\d-\d\d-\d\d)[T ](\d\d:\d\d)(?::\d\d)?(?:\.\d+)?(Z|[+-]\d\d:?\d\d)?$/.exec(timestamp ?? "");
  if (!m) return null;
  const ms = Date.parse(`${m[1]}T${m[2]}:00${m[3]?.replace(/^(...)(\d\d)$/, "$1:$2") ?? "Z"}`);
  return Number.isNaN(ms) ? null : ms / 1000;
}

const roundOf = (e) => `${e.strSeason}|${e.intRound}`;

/** The event's round as part of a request, or "" if it has none. */
const roundQuery = (e) =>
  /^[\w-]{1,20}$/.test(e.strSeason ?? "") && /^\d{1,5}$/.test(e.intRound ?? "") ? `r=${e.intRound}&s=${e.strSeason}` : "";

/**
 * Events as rows for the calendar. While a time isn't known, TheSportsDB says
 * 00:00:00 UTC, which can also be a real start. It counts as open without a
 * local time next to it, or when the whole round "starts" then.
 */
function gamesOf(events) {
  const midnight = (e) => {
    const start = unixOf(e.strTimestamp);
    return start === null || start % DAY_SECS === 0;
  };
  const rounds = new Map();
  for (const e of events) {
    const round = rounds.get(roundOf(e)) ?? { games: 0, midnight: 0 };
    round.games++;
    if (midnight(e)) round.midnight++;
    rounds.set(roundOf(e), round);
  }
  const games = [];
  for (const e of events) {
    const day = isDay(e.dateEvent) ? e.dateEvent : "";
    let start = unixOf(e.strTimestamp);
    const { games: n, midnight: open } = rounds.get(roundOf(e));
    const local = /^\d\d:\d\d/.exec(e.strTimeLocal ?? "")?.[0] ?? "00:00";
    const isOpen = start === null || (midnight(e) && (local === "00:00" || (n > 1 && n === open)));
    if (isOpen) start = day ? Date.parse(`${day}T00:00:00Z`) / 1000 : start;
    const title = cleanText(e.strEvent, MAX_TITLE);
    if (start === null || !title) continue;
    const status = String(e.strStatus ?? "");
    games.push({
      id: String(e.idEvent),
      title,
      home: cleanText(e.strHomeTeam, MAX_TEAM),
      away: cleanText(e.strAwayTeam, MAX_TEAM),
      start,
      day: isOpen ? dayOf(start) : "",
      status: /^canc/i.test(status)
        ? "cancelled"
        : /^(pst|postp)/i.test(status) || /^yes$/i.test(e.strPostponed ?? "")
          ? "postponed"
          : "",
    });
  }
  return games;
}

/**
 * A league's games from today to the end of next week. The free API lists only
 * 3 games per day but whole rounds, so: ask day by day, and for every round
 * once it is seen. Days with 3 known games or more need no question then.
 */
async function findGames(ask, id, today) {
  const found = new Map();
  const rounds = new Set();
  let inRound = 0;
  const add = async (events) => {
    for (const e of events) {
      found.set(String(e.idEvent), e);
      const round = roundQuery(e);
      if (!round || rounds.has(round) || rounds.size >= MAX_ROUNDS) continue;
      rounds.add(round);
      inRound = 1;
      for (const r of eventsOf(await ask(`eventsround.php?id=${id}&${round}`), id)) found.set(String(r.idEvent), r);
      inRound = 0;
    }
  };
  // The Monday after next week.
  const end = today + (14 - ((new Date(today * 1000).getUTCDay() + 6) % 7)) * DAY_SECS;
  // Nothing happens between today (whose games may have begun) and the next game.
  const coming = eventsOf(await ask(`eventsnextleague.php?id=${id}`), id);
  const [next] = gamesOf(coming);
  const from = next && next.start >= today ? next.start - (next.start % DAY_SECS) : today;
  const needed = (day) => {
    if (day > today && day < from) return false;
    const date = dayOf(day);
    return [...found.values()].filter((e) => e.dateEvent === date).length < 3;
  };
  let left = today; // The first day not asked for yet.
  // An estimate: a day can bring another round, and a round can spare days.
  ask.total = () => {
    let total = ask.answered.size + inRound;
    for (let day = left; day < end; day += DAY_SECS) if (needed(day)) total++;
    return total;
  };
  if (next && from < end) await add(coming);
  while (left < end) {
    const events = needed(left) ? eventsOf(await ask(`eventsday.php?d=${dayOf(left)}&l=${id}`), id) : [];
    left += DAY_SECS;
    await add(events);
  }
  return gamesOf([...found.values()])
    .filter((g) => g.start >= today && g.start < end + DAY_SECS)
    .slice(0, MAX_LEAGUE_GAMES);
}

/** Gets a league's games again; if that fails, it keeps the ones it has. */
async function syncLeague(db, site, id, waits = 0) {
  const t = now();
  const today = t - (t % DAY_SECS);
  const known = await db.prepare("UPDATE calendar_leagues SET tried = ?2, error = '' WHERE id = ?1 RETURNING id").bind(id, t).first();
  if (!known) return { error: CALENDAR.noLeague };
  const ask = sportsDb(site, waits);
  let games;
  try {
    games = await findGames(ask, id, today);
    if (!waits) await kept.forget(ask.answered);
  } catch (e) {
    const ours = e instanceof SportsDbError;
    if (!waits && !e.retryAfter) await kept.forget(ask.answered);
    if (!ours) console.error(e);
    const error = ours ? e.message : "Something went wrong.";
    await db.batch([db.prepare("UPDATE calendar_leagues SET error = ?2 WHERE id = ?1").bind(id, error), bump(db)]);
    return { error, retryAfter: e.retryAfter, answers: e.answers, total: e.total };
  }
  const rows = JSON.stringify(games);
  await db.batch([
    // Games that moved out of these days, or are gone; earlier ones stay.
    db
      .prepare(
        `DELETE FROM calendar_games WHERE league_id = ?2 AND start >= ?3
         AND id NOT IN (SELECT json_extract(value, '$.id') FROM json_each(?1))`,
      )
      .bind(rows, id, today),
    db
      .prepare(
        `INSERT INTO calendar_games (id, league_id, title, home, away, start, day, status)
         SELECT json_extract(value, '$.id'), ?2, json_extract(value, '$.title'), json_extract(value, '$.home'),
           json_extract(value, '$.away'), json_extract(value, '$.start'), json_extract(value, '$.day'), json_extract(value, '$.status')
         FROM json_each(?1) WHERE EXISTS (SELECT 1 FROM calendar_leagues WHERE id = ?2)
         ON CONFLICT (id) DO UPDATE SET league_id = excluded.league_id, title = excluded.title, home = excluded.home,
           away = excluded.away, start = excluded.start, day = excluded.day, status = excluded.status`,
      )
      .bind(rows, id),
    db.prepare("UPDATE calendar_leagues SET synced = ?2, error = '' WHERE id = ?1").bind(id, now()),
    db.prepare("DELETE FROM calendar_games WHERE start < ?1").bind(t - KEPT_DAYS * DAY_SECS),
    db
      .prepare("DELETE FROM calendar_edits WHERE at < ?1 AND game_id NOT IN (SELECT id FROM calendar_games)")
      .bind(t - KEPT_DAYS * DAY_SECS),
    bump(db),
  ]);
  return { games: games.length };
}

/** "Update" for one league. After "too many requests" the page counts down and asks again. */
async function syncNow(db, site, id, ctx) {
  const work = syncLeague(db, site, id);
  // Finish even if the page is closed meanwhile.
  ctx?.waitUntil(work.catch(() => undefined));
  const { error, retryAfter, answers, total, games } = await work;
  if (error === CALENDAR.noLeague) return json({ error }, 400);
  if (error) return json({ error, ...(retryAfter ? { retry_after: retryAfter, answers, total } : {}) }, retryAfter ? 429 : 502);
  return json({ games });
}

/**
 * The nightly update. Cloudflare starts it every 3 minutes from 3 to 4 (UTC);
 * each run gets one league, which stays within the free plan's limits per run
 * and TheSportsDB's per minute. Failed leagues get another try after the rest.
 */
async function nightly(time, env) {
  const db = env.DB;
  const night = Math.floor(time / 3600000) * 3600;
  try {
    const site = await siteValues(db);
    if (site.active !== "1") return;
    // Tried, but neither done nor failed: still running, or cut off long ago.
    // Two at once would only take each other's requests.
    const next = await db
      .prepare(
        `SELECT id FROM calendar_leagues
         WHERE (tried < ?1 OR (error <> '' AND tried < ?2) OR (error = '' AND synced < tried))
           AND NOT EXISTS (SELECT 1 FROM calendar_leagues WHERE error = '' AND synced < tried AND tried > ?3)
         ORDER BY tried >= ?1, tried, id LIMIT 1`,
      )
      .bind(night, Math.floor(time / 1000) - 5 * 60, Math.floor(time / 1000) - RUN_SECS)
      .first();
    if (next) await syncLeague(db, site, next.id, NIGHT_WAITS);
  } catch (e) {
    if (!tablesMissing(e)) throw e;
  }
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


