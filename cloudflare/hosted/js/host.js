// What the Rust code (../src/host.rs) needs from Cloudflare. No rules here:
// only the database, requests, encryption, the cache and the built-in files.

import { ASSETS } from "./build.js";

const GET_TIMEOUT_MS = 10000;
const SEND_TIMEOUT_MS = 15000;
/** How long a signature is valid (at most 24 h). */
const SIGNED_SECS = 12 * 3600;
/** The push services want an address; this one says nothing about Phil. */
const CONTACT = "mailto:noreply@example.com";

/** Runs `[{ sql, params }]` as one transaction; the rows of each, as JSON. */
export async function batch(db, stmts) {
  const results = await db.batch(JSON.parse(stmts).map(({ sql, params }) => db.prepare(sql).bind(...params)));
  return JSON.stringify(results.map((r) => r.results));
}

export async function pause(ms) {
  if (!rehearsal) await new Promise((done) => setTimeout(done, ms));
}

// ---------- The dry run (warmup.js) ----------

/**
 * Set only while it lasts: what every request to others "answers". Requests,
 * waiting and random numbers aren't possible yet then.
 */
let rehearsal = null;
export const rehearse = (answer) => (rehearsal = answer);

// ---------- If Rust crashes ----------

/** Rejects what is still running: Rust won't answer any more. */
const running = new Set();
let crashed = false;

export function crash(message) {
  console.error(message);
  crashed = true;
  for (const reject of running) reject(new Error("The Worker crashed."));
}

/** Runs `work` in Rust; after a crash, `reset` starts it afresh first. */
export async function inRust(work, reset) {
  if (crashed) {
    reset();
    crashed = false;
  }
  let fail;
  const failed = new Promise((_, reject) => running.add((fail = reject)));
  try {
    return await Promise.race([work(), failed]);
  } finally {
    running.delete(fail);
  }
}

// ---------- The built-in files ----------

/** By path: MIME type and contents. */
const known = (path) => (Object.hasOwn(ASSETS, path) ? ASSETS[path] : null);
export const file = (path) => Uint8Array.fromBase64(known(path)[1]);
export const fileType = (path) => known(path)?.[0];
export const fileText = (path) => (known(path) ? new TextDecoder().decode(file(path)) : undefined);

// ---------- Requests to others ----------

/** `[status, Retry-After, body]`; the body only with status 200, null: longer than `limit` bytes. */
export async function get(url, limit) {
  if (rehearsal) return [200, 0, bytes(rehearsal)];
  const response = await fetch(url, {
    redirect: "manual",
    headers: { accept: "application/json", "user-agent": "only-phil" },
    signal: AbortSignal.timeout(GET_TIMEOUT_MS),
  });
  const { status } = response;
  if (status !== 200) {
    await response.body?.cancel();
    return [status, Number(response.headers.get("retry-after")) || 0, null];
  }
  const chunks = [];
  let size = 0;
  for await (const chunk of response.body) {
    size += chunk.byteLength;
    if (size > limit) return [status, 0, null];
    chunks.push(chunk);
  }
  return [status, 0, concat(...chunks)];
}

/** Sends an encrypted notification; the answer's status. */
export async function post(url, authorization, ttl, body) {
  if (rehearsal) return 201;
  const headers = {
    authorization,
    "content-encoding": "aes128gcm",
    "content-type": "application/octet-stream",
    ttl: String(ttl),
    // Phones wake up for it.
    urgency: "high",
  };
  const signal = AbortSignal.timeout(SEND_TIMEOUT_MS);
  // slice: Rust's memory can move.
  return (await fetch(url, { method: "POST", headers, body: body.slice(), redirect: "manual", signal })).status;
}

// ---------- Answers in Cloudflare's cache ----------

const cache = () => caches.open("sportsdb");

export async function keptAnswer(url) {
  try {
    const kept = await (await cache()).match(url);
    return kept && new Uint8Array(await kept.arrayBuffer());
  } catch {
    return undefined; // Then ask again.
  }
}

export async function keepAnswer(url, body, seconds) {
  body = body.slice(); // Rust's memory can move.
  try {
    const headers = { "cache-control": `max-age=${seconds}`, "content-type": "application/json" };
    await (await cache()).put(url, new Response(body, { headers }));
  } catch (e) {
    console.error(e);
  }
}

export async function forgetAnswers(urls) {
  try {
    const kept = await cache();
    await Promise.all(urls.map((url) => kept.delete(url)));
  } catch (e) {
    console.error(e);
  }
}

// ---------- Encryption: Cloudflare's own takes much less CPU time than Rust's ----------

const bytes = (text) => new TextEncoder().encode(text);

const url64 = (data) => new Uint8Array(data).toBase64({ alphabet: "base64url", omitPadding: true });
const from64 = (text) => Uint8Array.fromBase64(text, { alphabet: "base64url" });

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

/** `text` for one browser (RFC 8291, aes128gcm). */
export async function encrypt(text, p256dh, auth) {
  if (rehearsal) return text;
  text = text.slice(); // Rust's memory can move.
  const salt = crypto.getRandomValues(new Uint8Array(16));
  const pair = await crypto.subtle.generateKey(EC, false, ["deriveBits"]);
  const ours = new Uint8Array(await crypto.subtle.exportKey("raw", pair.publicKey));
  const theirs = from64(p256dh);
  const theirKey = await crypto.subtle.importKey("raw", theirs, EC, false, []);
  const shared = new Uint8Array(await crypto.subtle.deriveBits({ name: "ECDH", public: theirKey }, pair.privateKey, 256));
  const input = await hkdf(shared, from64(auth), concat(bytes("WebPush: info\0"), theirs, ours), 32);
  const key = await hkdf(input, salt, bytes("Content-Encoding: aes128gcm\0"), 16);
  const iv = await hkdf(input, salt, bytes("Content-Encoding: nonce\0"), 12);
  const aes = await crypto.subtle.importKey("raw", key, "AES-GCM", false, ["encrypt"]);
  // 2: the last (and only) record.
  const sealed = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, aes, concat(text, new Uint8Array([2])));
  return concat(salt, new Uint8Array([0, 0, 16, 0, ours.length]), ours, new Uint8Array(sealed));
}

/** The `Authorization` header for a push service (VAPID, RFC 8292). */
export async function sign(json, service) {
  if (rehearsal) return "";
  const keys = JSON.parse(json);
  const raw = from64(keys.public);
  const jwk = { kty: "EC", crv: "P-256", d: keys.private, x: url64(raw.slice(1, 33)), y: url64(raw.slice(33)) };
  const ec = { name: "ECDSA", namedCurve: "P-256" };
  const key = await crypto.subtle.importKey("jwk", jwk, ec, false, ["sign"]);
  const claims = { aud: service, exp: Math.floor(Date.now() / 1000) + SIGNED_SECS, sub: CONTACT };
  const text = `${url64(bytes('{"typ":"JWT","alg":"ES256"}'))}.${url64(bytes(JSON.stringify(claims)))}`;
  const signature = await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, key, bytes(text));
  return `vapid t=${text}.${url64(signature)}, k=${keys.public}`;
}

export async function pbkdf2(password, salt, iterations) {
  salt = salt.slice();
  const key = await crypto.subtle.importKey("raw", bytes(password), "PBKDF2", false, ["deriveBits"]);
  return new Uint8Array(await crypto.subtle.deriveBits({ name: "PBKDF2", hash: "SHA-256", salt, iterations }, key, 256));
}

/** Checks an RS256 signature of `signed` with the public key `n`, `e` (base64url). */
export async function verifyRsa(n, e, signature, signed) {
  signature = signature.slice();
  const algorithm = { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" };
  const key = await crypto.subtle.importKey("jwk", { kty: "RSA", n, e }, algorithm, false, ["verify"]);
  return crypto.subtle.verify(algorithm.name, key, signature, bytes(signed));
}
