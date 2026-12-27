// The viewer password, accounts and their logins.

import { bump, cookie, cookieHeaders, hashPassword, json, now, randomToken, sha256Hex, verifyPassword } from "./helpers.js";
import { BUY_COST, cleanUsername, fold, MESSAGES, passwordProblem } from "./rules.js";

export const SESSION_COOKIE = "op_session";
export const ACCOUNT_COOKIE = "op_account";
/** Logins last 400 days after their last use (the longest a browser keeps a cookie). */
export const IDLE_SECS = 400 * 24 * 3600;
const RENEW_SECS = 24 * 3600;

export async function validViewer(db, token) {
  if (!token) return false;
  const hash = await sha256Hex(token);
  const row = await db.prepare("SELECT last_used FROM viewer_sessions WHERE token_hash = ?1").bind(hash).first();
  if (!row || now() - row.last_used >= IDLE_SECS) return false;
  if (now() - row.last_used > RENEW_SECS) {
    await db.prepare("UPDATE viewer_sessions SET last_used = MAX(last_used, ?1) WHERE token_hash = ?2").bind(now(), hash).run();
  }
  return true;
}

export async function accountOf(db, token) {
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

export function view(a) {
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

export async function viewerLogin(db, site, ip, body) {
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

export async function createAccount(db, ip, body) {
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

export async function accountLogin(db, ip, body) {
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

export async function linkAccount(db, token) {
  if (!token) return null;
  const row = await db
    .prepare(
      "SELECT a.username FROM password_links p JOIN accounts a ON a.name_key = p.name_key WHERE p.token_hash = ?1 AND p.expires >= ?2",
    )
    .bind(await sha256Hex(String(token)), now())
    .first();
  return row?.username ?? null;
}

export async function useLink(db, body) {
  const username = await linkAccount(db, body.token);
  if (!username) return json({ error: MESSAGES.linkInvalid }, 400);
  const problem = passwordProblem(body.password);
  if (problem) return json({ error: problem }, 400);
  const key = fold(username);
  const linkHash = await sha256Hex(String(body.token));
  const token = await setPassword(db, key, String(body.password), [db.prepare("DELETE FROM password_links WHERE token_hash = ?1").bind(linkHash)]);
  return json({ username }, 200, cookieHeaders(cookie(ACCOUNT_COOKIE, token, IDLE_SECS)));
}
