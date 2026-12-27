// Small things every part of the Worker uses.

export async function siteValues(db) {
  const { results } = await db.prepare("SELECT key, value FROM site").all();
  return Object.fromEntries(results.map((r) => [r.key, r.value]));
}

export function now() {
  return Math.floor(Date.now() / 1000);
}

/** The Worker changed something: the PC reads everything again. */
export function bump(db) {
  return db.prepare(
    "INSERT INTO site (key, value) VALUES ('worker_changes', '1') ON CONFLICT (key) DO UPDATE SET value = CAST(value AS INTEGER) + 1",
  );
}

/** Before the new only-phil ran once, D1 lacks its tables (or columns of a view). */
export const tablesMissing = (e) => /no such (table|column)/i.test(String(e?.message ?? e));

const PBKDF2_ROUNDS = 100000;

export function json(body, status = 200, headers = new Headers()) {
  headers.set("content-type", "application/json");
  headers.set("cache-control", "no-store");
  return new Response(JSON.stringify(body), { status, headers });
}

export function cookieHeaders(...cookies) {
  const headers = new Headers();
  for (const c of cookies) headers.append("set-cookie", c);
  return headers;
}

export function cookie(name, value, maxAge) {
  return `${name}=${value}; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=${maxAge}`;
}

export function parseCookies(header) {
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

export async function sha256Hex(text) {
  return hex(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)));
}

export function randomToken() {
  return hex(crypto.getRandomValues(new Uint8Array(32)));
}

function encode64(bytes) {
  let s = "";
  for (const b of new Uint8Array(bytes)) s += String.fromCharCode(b);
  return btoa(s).replace(/=+$/, "");
}

export function decode64(text) {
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
export async function hashPassword(password) {
  const salt = crypto.getRandomValues(new Uint8Array(16));
  const hash = await pbkdf2(password, salt, PBKDF2_ROUNDS);
  return `$pbkdf2-sha256$i=${PBKDF2_ROUNDS}$${encode64(salt)}$${encode64(hash)}`;
}

export async function verifyPassword(password, stored) {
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
