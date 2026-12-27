// Notifications on the phones and PCs of friends with an account (Web Push).
// While the PC is off, friends turn them on and off here. The reminders before
// calendar entries always come from here, a few each minute; "Phil is live"
// comes from the PC. Both sides do the same (src/push in the app).

import { ENTRIES, FREE_DAYS } from "./calendar.js";
import { DAY_SECS, dayOf, isId } from "./calendar-rules.js";
import { decode64, json, now, sha256Hex, tablesMissing } from "./helpers.js";
import { IDLE_SECS } from "./logins.js";
import { LEAD_SECS, message, OWN, soon } from "./reminders.js";

/** `site` key of this site's key pair; the private one is never sent anywhere. */
const KEYS_SETTING = "push_keys";
/** Notifications per scheduled run: Cloudflare's free plan gives a run 10 ms of CPU time. */
const PER_RUN = 5;
const MAX_SUBSCRIPTIONS = 500;
const MAX_MUTED = 50;
/** Seconds between test notifications. */
const TEST_EVERY = 10;
const TEST_TTL = 60;
const RETRY_MS = 2000;
const SEND_TIMEOUT_MS = 15000;
/** How long a signature is valid (at most 24 h). */
const SIGNED_SECS = 12 * 3600;
/** The push services want an address; this one says nothing about Phil. */
const CONTACT = "mailto:noreply@example.com";

const PUSH = {
  badSubscription: "Your browser's push service isn't supported.",
  tooMany: "Too many devices get notifications already.",
  notOn: "Notifications aren't on here. Turn them on again.",
  tooSoon: "Wait a few seconds before the next test.",
  refused: "Your browser's push service didn't take the notification.",
  noTables: "Notifications aren't ready yet: start the new only-phil on the PC once.",
};

/** Browsers get something only while both their logins are valid. `?1`: the oldest use. */
const DEVICES = "push_devices WHERE last_used > ?1";

// ---------- Encryption and signature ----------

const bytes = (text) => new TextEncoder().encode(text);

function url64(data) {
  return btoa(String.fromCharCode(...new Uint8Array(data)))
    .replaceAll("+", "-")
    .replaceAll("/", "_")
    .replace(/=+$/, "");
}

const from64 = (text) => decode64(String(text).replaceAll("-", "+").replaceAll("_", "/"));

function concat(...parts) {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

const EC = { name: "ECDH", namedCurve: "P-256" };

async function hkdf(input, salt, info, length) {
  const key = await crypto.subtle.importKey("raw", input, "HKDF", false, ["deriveBits"]);
  return new Uint8Array(await crypto.subtle.deriveBits({ name: "HKDF", hash: "SHA-256", salt, info }, key, length * 8));
}

/** `text` for one browser (RFC 8291, aes128gcm). `sender` and `salt`: new ones, except in tests. */
export async function encrypt(text, { p256dh, auth }, sender, salt = crypto.getRandomValues(new Uint8Array(16))) {
  const pair = sender ?? (await crypto.subtle.generateKey(EC, false, ["deriveBits"]));
  const ours = new Uint8Array(await crypto.subtle.exportKey("raw", pair.publicKey));
  const theirs = from64(p256dh);
  const theirKey = await crypto.subtle.importKey("raw", theirs, EC, false, []);
  const shared = new Uint8Array(await crypto.subtle.deriveBits({ name: "ECDH", public: theirKey }, pair.privateKey, 256));
  const input = await hkdf(shared, from64(auth), concat(bytes("WebPush: info\0"), theirs, ours), 32);
  const key = await hkdf(input, salt, bytes("Content-Encoding: aes128gcm\0"), 16);
  const iv = await hkdf(input, salt, bytes("Content-Encoding: nonce\0"), 12);
  const aes = await crypto.subtle.importKey("raw", key, "AES-GCM", false, ["encrypt"]);
  // 2: the last (and only) record.
  const sealed = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, aes, concat(bytes(text), new Uint8Array([2])));
  return concat(salt, new Uint8Array([0, 0, 16, 0, ours.length]), ours, new Uint8Array(sealed));
}

/** The `Authorization` header for a push service (VAPID, RFC 8292). */
async function sign(keys, service) {
  const raw = from64(keys.public);
  const jwk = { kty: "EC", crv: "P-256", d: keys.private, x: url64(raw.slice(1, 33)), y: url64(raw.slice(33)) };
  const ec = { name: "ECDSA", namedCurve: "P-256" };
  const key = await crypto.subtle.importKey("jwk", jwk, ec, false, ["sign"]);
  const claims = { aud: service, exp: now() + SIGNED_SECS, sub: CONTACT };
  const text = `${url64(bytes('{"typ":"JWT","alg":"ES256"}'))}.${url64(bytes(JSON.stringify(claims)))}`;
  const signature = await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, key, bytes(text));
  return `vapid t=${text}.${url64(signature)}, k=${keys.public}`;
}

/** Signatures by public key and service, for as long as this Worker lives. */
const signed = new Map();

async function authorization(keys, service) {
  const id = `${keys.public} ${service}`;
  const known = signed.get(id);
  if (known && known.until > now()) return known.header;
  const header = await sign(keys, service);
  signed.set(id, { header, until: now() + SIGNED_SECS / 2 });
  return header;
}

/** The site's key pair, made on first use (here or on the PC: the first counts). */
async function siteKeys(db) {
  const read = db.prepare("SELECT value FROM site WHERE key = ?1").bind(KEYS_SETTING);
  const known = await read.first();
  if (known) return JSON.parse(known.value);
  const pair = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign"]);
  const { d } = await crypto.subtle.exportKey("jwk", pair.privateKey);
  const value = JSON.stringify({ private: d, public: url64(await crypto.subtle.exportKey("raw", pair.publicKey)) });
  const add = db.prepare("INSERT INTO site (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO NOTHING").bind(KEYS_SETTING, value);
  const [, rows] = await db.batch([add, read]);
  return JSON.parse(rows.results[0].value);
}

// ---------- Sending ----------

/** `https://host` of a known push service's address; null for anything else, as this Worker sends requests there. */
export function pushService(endpoint) {
  if (typeof endpoint !== "string" || endpoint.length > 1000) return null;
  const [, service, host] = /^(https:\/\/([a-z0-9.-]+))\/[!-~]*$/.exec(endpoint) ?? [];
  const known =
    ["fcm.googleapis.com", "jmt17.google.com", "web.push.apple.com"].includes(host) ||
    /.\.(push\.services\.mozilla|notify\.windows)\.com$/.test(host ?? "");
  return known ? service : null;
}

/** "sent", "gone" (the browser unsubscribed) or "failed", after two tries. */
async function sendOne(keys, to, text, ttl) {
  const service = pushService(to.endpoint);
  const headers = {
    authorization: await authorization(keys, service),
    "content-encoding": "aes128gcm",
    "content-type": "application/octet-stream",
    ttl: String(ttl),
    // Phones wake up for it.
    urgency: "high",
  };
  const body = await encrypt(text, to);
  for (const last of [false, true]) {
    let problem;
    try {
      const signal = AbortSignal.timeout(SEND_TIMEOUT_MS);
      const { status } = await fetch(to.endpoint, { method: "POST", headers, body, redirect: "manual", signal });
      if (status >= 200 && status < 300) return "sent";
      if (status === 404 || status === 410) return "gone";
      problem = `HTTP ${status}`;
    } catch (e) {
      problem = e.name;
    }
    // Never the address: it identifies a friend's browser.
    console.warn(`${service} didn't take a notification: ${problem}`);
    if (!last) await new Promise((done) => setTimeout(done, RETRY_MS));
  }
  return "failed";
}

/** Sends `[to, message]` pairs and forgets browsers that are gone; how many got theirs. */
async function send(db, pairs, ttl) {
  if (!pairs.length) return 0;
  const keys = await siteKeys(db);
  // Signed once per service, not once per browser.
  for (const service of new Set(pairs.map(([to]) => pushService(to.endpoint)))) await authorization(keys, service);
  const outcomes = await Promise.all(
    pairs.map(([to, content]) => sendOne(keys, to, JSON.stringify(content), ttl).catch((e) => (console.error(e), "failed"))),
  );
  const gone = pairs.filter((_, i) => outcomes[i] === "gone").map(([to]) => to.endpoint);
  if (gone.length) {
    await db.prepare("DELETE FROM push_subscriptions WHERE endpoint IN (SELECT value FROM json_each(?1))").bind(JSON.stringify(gone)).run();
  }
  return outcomes.filter((o) => o === "sent").length;
}

/** The scheduled run each minute: reminders that are due, PER_RUN at a time. */
export async function remind(db) {
  try {
    await sendReminders(db);
  } catch (e) {
    if (!tablesMissing(e)) throw e;
  }
}

async function sendReminders(db) {
  const t = now();
  const to = t + LEAD_SECS;
  const oldest = t - IDLE_SECS;
  const [settings, wanted, entries, games, free] = await db.batch([
    db.prepare("SELECT key, value FROM site WHERE key IN ('active', 'tz', 'zone')"),
    db.prepare(`SELECT 1 FROM ${DEVICES} AND (reminders = 1 OR mine = 1) LIMIT 1`).bind(oldest),
    db.prepare(ENTRIES),
    // By the start first: the view alone would read every game, every minute.
    db
      .prepare(
        `SELECT league_id, league, title, home, away, start, streamed, conference FROM calendar_all
         WHERE id IN (SELECT id FROM calendar_games WHERE start > ?1 AND start <= ?2
           UNION SELECT game_id FROM calendar_edits WHERE start > ?1 AND start <= ?2)
         AND start > ?1 AND start <= ?2 AND status = '' AND day = ''`,
      )
      .bind(t, to),
    db.prepare(FREE_DAYS).bind(dayOf(t - 2 * DAY_SECS)),
  ]);
  const site = Object.fromEntries(settings.results.map((r) => [r.key, r.value]));
  // Hosting is off: the PC sends them itself.
  if (site.active !== "1" || !wanted.results.length) return;
  const calendar = { entries: entries.results, games: games.results, free_days: free.results.map((r) => r.day) };
  if (!calendar.entries.length && !calendar.games.length) return;
  const zone = philsZone(site);
  const { results: devices } = await db
    .prepare(
      `SELECT endpoint, reminded, reminders, muted, mine, mine_muted, games FROM ${DEVICES} AND (reminders = 1 OR mine = 1)
       ORDER BY endpoint`,
    )
    .bind(oldest)
    .all();
  // What is due, by start; the same choices have to be looked at only once.
  const known = new Map();
  for (const d of devices) {
    const key = [d.reminders, d.muted, d.mine, d.mine_muted, d.games].join("|");
    if (!known.has(key)) known.set(key, dueByStart(calendar, t, zone, d));
    d.due = known.get(key);
  }
  const starts = new Set([...known.values()].flatMap((due) => [...due.keys()]));

  let left = PER_RUN;
  for (const start of [...starts].sort((a, b) => a - b)) {
    if (!left) return;
    const wanting = devices.filter((d) => d.reminded < start && d.due.has(start)).slice(0, left);
    if (!wanting.length) continue;
    // Claimed before sending, so nobody gets one twice.
    const { results } = await db
      .prepare(
        `UPDATE push_subscriptions SET reminded = ?1 WHERE endpoint IN (SELECT value FROM json_each(?2)) AND reminded < ?1
         RETURNING endpoint, p256dh, auth`,
      )
      .bind(start, JSON.stringify(wanting.map((d) => d.endpoint)))
      .all();
    left -= results.length;
    const messages = new Map(wanting.map((d) => [d.endpoint, message(d.due.get(start))]));
    await send(db, results.map((r) => [r, messages.get(r.endpoint)]), Math.max(60, start - t));
  }
}

/** What a device (a `push_devices` row) wants to be reminded of now: start -> items. */
function dueByStart(calendar, t, zone, d) {
  const wants = {
    reminders: !!d.reminders,
    muted: JSON.parse(d.muted),
    mine: !!d.mine,
    mine_muted: JSON.parse(d.mine_muted),
    games: JSON.parse(d.games),
  };
  const due = new Map();
  for (const item of soon(calendar, t, zone, wants)) due.set(item.start, [...(due.get(item.start) ?? []), item]);
  return due;
}

/** Phil's time zone, for the stream-free days. */
function philsZone(site) {
  if (site.zone) return site.zone;
  // From an older only-phil: only the hours from UTC ("Etc" counts the other way round).
  const hours = Math.round(Number(site.tz ?? 0) / 60);
  return hours ? `Etc/GMT${hours > 0 ? "-" : "+"}${Math.abs(hours)}` : "UTC";
}

// ---------- The friends' page ----------

const flag = (v) => (v ? 1 : 0);

async function validKeys({ p256dh, auth }) {
  try {
    if (from64(auth).length !== 16) return false;
    const key = from64(p256dh);
    await crypto.subtle.importKey("raw", key, EC, false, []);
    return key.length === 65;
  } catch {
    return false;
  }
}

/** `/api/push…`, for friends logged in to an account; null: no such request. */
export async function pushApi(db, method, path, body, sessionToken, account) {
  // The browser asking, by the logins in its cookies.
  const browser = { session: await sha256Hex(sessionToken), login: account.token_hash };
  try {
    return await pushAction(db, method, path, body, browser, account.name_key);
  } catch (e) {
    if (tablesMissing(e)) return json({ error: PUSH.noTables }, 503);
    throw e;
  }
}

async function pushAction(db, method, path, body, { session, login }, nameKey) {
  const refuse = (error) => json({ error }, 400);
  if (method === "GET" && path === "") {
    const [leagues, own, saved, savedMine] = await db.batch([
      db.prepare("SELECT id, name FROM calendar_leagues ORDER BY added, id"),
      db
        .prepare(
          `SELECT id, name FROM calendar_leagues WHERE id IN
           (SELECT p.key FROM calendar_choices c, json_each(c.games) p WHERE c.name_key = ?1) ORDER BY added, id`,
        )
        .bind(nameKey),
      db.prepare("SELECT live, reminders, muted FROM push_choices WHERE name_key = ?1").bind(nameKey),
      db.prepare("SELECT remind, muted FROM calendar_choices WHERE name_key = ?1").bind(nameKey),
    ]);
    const { live, reminders, muted } = saved.results[0] ?? { live: 1, reminders: 1, muted: "[]" };
    const mine = savedMine.results[0] ?? { remind: 0, muted: "[]" };
    const choices = {
      live: !!live,
      reminders: !!reminders,
      muted: JSON.parse(muted),
      mine: !!mine.remind,
      mine_muted: JSON.parse(mine.muted),
    };
    return json({ key: (await siteKeys(db)).public, leagues: leagues.results, my_leagues: own.results, choices });
  }
  if (method !== "POST") return null;
  if (path === "/off") {
    await db.prepare("DELETE FROM push_subscriptions WHERE session = ?1 OR login = ?2").bind(session, login).run();
    return json({ ok: true });
  }
  if (path === "/choices") {
    const sources = (list) => JSON.stringify(Array.isArray(list) ? list.filter((m) => m === OWN || isId(m)).slice(0, MAX_MUTED) : []);
    await db.batch([
      db.prepare("DELETE FROM push_choices WHERE name_key NOT IN (SELECT name_key FROM accounts)"),
      db
        .prepare(
          `INSERT INTO push_choices (name_key, live, reminders, muted) VALUES (?1, ?2, ?3, ?4) ON CONFLICT (name_key)
           DO UPDATE SET live = excluded.live, reminders = excluded.reminders, muted = excluded.muted`,
        )
        .bind(nameKey, flag(body.live), flag(body.reminders), sources(body.muted)),
      db
        .prepare(
          `INSERT INTO calendar_choices (name_key, remind, muted) VALUES (?1, ?2, ?3)
           ON CONFLICT (name_key) DO UPDATE SET remind = excluded.remind, muted = excluded.muted`,
        )
        .bind(nameKey, flag(body.mine), sources(body.mine_muted)),
    ]);
    return json({ ok: true });
  }
  if (path === "/test") {
    const [known, claimed] = await db.batch([
      db.prepare("SELECT 1 FROM push_subscriptions WHERE session = ?1 AND login = ?2").bind(session, login),
      db
        .prepare(
          "UPDATE push_subscriptions SET tested = ?3 WHERE session = ?1 AND login = ?2 AND tested <= ?4 RETURNING endpoint, p256dh, auth",
        )
        .bind(session, login, now(), now() - TEST_EVERY),
    ]);
    if (!known.results.length) return refuse(PUSH.notOn);
    if (!claimed.results.length) return refuse(PUSH.tooSoon);
    const text = { title: "It works", body: "Notifications from OnlyPhil arrive here.", tag: "test" };
    return (await send(db, [[claimed.results[0], text]], TEST_TTL)) ? json({ ok: true }) : refuse(PUSH.refused);
  }
  if (path !== "") return null;
  const { endpoint, p256dh, auth } = body;
  if (!pushService(endpoint) || !(await validKeys(body))) return refuse(PUSH.badSubscription);
  // Each browser has one address: a new one replaces it, known by its logins
  // (some browsers forget to unsubscribe).
  const [saved] = await db.batch([
    db
      .prepare(
        `INSERT INTO push_subscriptions (endpoint, p256dh, auth, session, login, reminded, at)
         SELECT ?1, ?2, ?3, ?4, ?5,
           (SELECT COALESCE(MAX(reminded), 0) FROM push_subscriptions WHERE session = ?4 OR login = ?5), ?6
         WHERE (SELECT COUNT(*) FROM push_subscriptions) < ?7
         ON CONFLICT (endpoint) DO UPDATE SET p256dh = excluded.p256dh, auth = excluded.auth, session = excluded.session,
         login = excluded.login, at = excluded.at RETURNING endpoint`,
      )
      .bind(endpoint, p256dh, auth, session, login, now(), MAX_SUBSCRIPTIONS),
    db
      .prepare("DELETE FROM push_subscriptions WHERE endpoint <> ?1 AND (session = ?2 OR login = ?3 OR at < ?4)")
      .bind(endpoint, session, login, now() - IDLE_SECS),
  ]);
  return saved.results.length ? json({ ok: true }) : refuse(PUSH.tooMany);
}
