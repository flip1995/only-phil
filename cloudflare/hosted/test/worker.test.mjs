// Tests for the hosted-mode Worker, in Miniflare (the Workers runtime) with
// a local D1 that gets only-phil's real schema.
import { test } from "node:test";
import assert from "node:assert/strict";
import { createDecipheriv, createECDH, createHash, createHmac, createPublicKey, generateKeyPairSync, hkdfSync, pbkdf2Sync, sign, verify } from "node:crypto";
import { readFileSync } from "node:fs";
import { Miniflare } from "miniflare";
import { workerModules } from "./modules.mjs";

const dir = new URL("..", import.meta.url);
const vectors = JSON.parse(readFileSync(new URL("test-vectors.json", dir), "utf8"));
const schemas = ["001_init", "002_calendar", "003_push", "004_my_calendar", "005_categories_ranking_links"].map((name) =>
  readFileSync(new URL(`../../src/db/schema/${name}.sql`, dir), "utf8"),
);
const b64 = (text) => Buffer.from(text).toString("base64");
const ACCESS_TEAM = "test-team";
const ACCESS_AUD = "ab".repeat(32);
const ISSUER = `https://${ACCESS_TEAM}.cloudflareaccess.com`;
const assets = {
  "/index.html": ["text/html", b64("<html><meta content='__SITE__/preview.png'></html>")],
  "/wrapped.html": ["text/html", b64("<html>wrapped</html>")],
  "/admin.html": ["text/html", b64("<html>admin</html>")],
  "/assets/app.js": ["text/javascript", b64("console.log(1)")],
};
const modules = workerModules({
  build: `export const ASSETS = ${JSON.stringify(assets)};\nexport const VERSION = "test";\n`,
  // No waiting.
  host: (code) =>
    code.replace("setTimeout(done, ms)", "setTimeout(done, 0)").replace("const GET_TIMEOUT_MS = 10000;", "const GET_TIMEOUT_MS = 300;"),
});
const SITE = "https://stream.example.com";
const sha256 = (text) => createHash("sha256").update(text).digest("hex");

/** A Worker with an empty database; `pc.on` says whether "the PC" answers,
 * `pc.sports` what TheSportsDB does. */
async function setup({ active = true, calendar = true, change = (m) => m } = {}) {
  const pc = { on: false, seen: [], keys: [], certsStatus: 200, certsAsked: 0, sports: null, asked: [], pushed: [], push: () => 201 };
  const mf = new Miniflare({
    modules: modules.map(change),
    compatibilityDate: "2025-09-01",
    d1Databases: ["DB"],
    outboundService: async (request) => {
      if (request.url === `${ISSUER}/cdn-cgi/access/certs`) {
        pc.certsAsked++;
        return new Response(JSON.stringify({ keys: pc.keys }), { status: pc.certsStatus });
      }
      const url = new URL(request.url);
      if (url.hostname === "www.thesportsdb.com") {
        pc.asked.push(url.pathname + url.search);
        return pc.sports(url);
      }
      if (url.hostname === "fcm.googleapis.com") {
        pc.pushed.push({ path: url.pathname, headers: request.headers, body: Buffer.from(await request.arrayBuffer()) });
        return new Response(null, { status: pc.push(url) });
      }
      pc.seen.push(`${request.method} ${new URL(request.url).pathname}`);
      if (!pc.on) return new Response("tunnel down", { status: 530 });
      return new Response(`PC: ${request.method} ${await request.text()}`);
    },
  });
  const db = await mf.getD1Database("DB");
  const statements = schemas
    .slice(0, calendar ? undefined : 1)
    .join("\n")
    .split("\n")
    .map((line) => line.split("--")[0])
    .join("\n")
    .split(";")
    .map((s) => s.trim())
    .filter(Boolean);
  for (const sql of statements) await db.prepare(sql).run();
  const site = { viewer_hash: vectors.hashes[0].hash, tz: "60", wrapped_button: "1", wrapped_collect: "1" };
  if (active) site.active = "1";
  for (const [key, value] of Object.entries(site)) {
    await db.prepare("INSERT INTO site (key, value) VALUES (?1, ?2)").bind(key, value).run();
  }
  return { mf, db, pc };
}

/** A browser: keeps cookies, comes from `ip`. */
function browser(mf, ip = "203.0.113.1") {
  const jar = {};
  return {
    jar,
    async call(path, body, method = body === undefined ? "GET" : "POST") {
      const headers = { "cf-connecting-ip": ip, cookie: Object.entries(jar).map(([k, v]) => `${k}=${v}`).join("; ") };
      if (body !== undefined) headers["content-type"] = "application/json";
      const res = await mf.dispatchFetch(`${SITE}${path}`, {
        method,
        headers,
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      for (const c of res.headers.getSetCookie()) {
        const [pair] = c.split(";");
        const [k, v] = pair.split("=");
        if (/Max-Age=0/.test(c)) delete jar[k];
        else jar[k] = v;
      }
      const text = await res.text();
      let json;
      try {
        json = JSON.parse(text);
      } catch {
        json = undefined;
      }
      return { status: res.status, json, text, headers: res.headers };
    },
  };
}

async function loggedIn(mf, ip) {
  const b = browser(mf, ip);
  const r = await b.call("/api/login", { password: vectors.hashes[0].password });
  assert.equal(r.status, 200, r.text);
  return b;
}

const changes = async (db) =>
  Number((await db.prepare("SELECT value FROM site WHERE key = 'worker_changes'").first())?.value ?? 0);

test("passes everything through while the PC answers", async () => {
  const { mf, pc } = await setup();
  try {
    pc.on = true;
    const b = browser(mf);
    assert.equal((await b.call("/")).text, "PC: GET ");
    assert.equal((await b.call("/api/account/gift", { amount: 5 })).text, 'PC: POST {"amount":5}');
    pc.on = false;
    const r = await b.call("/api/session");
    assert.deepEqual(r.json, { authenticated: false, wrapped_button: true, offline: true });
  } finally {
    await mf.dispose();
  }
});

test("after a crash in Rust the next request works", async () => {
  // Rust expects two answers here; with none it panics.
  const breaks = (m) => m.path === "host.js" && { contents: m.contents.replace("  const results", '  if (stmts.includes("crash-me")) return "[]";\n  const results') };
  const { mf } = await setup({ change: (m) => ({ ...m, ...breaks(m) }) });
  try {
    const b = browser(mf, "crash-me");
    const r = await b.call("/api/login", { password: "x" });
    assert.equal(r.status, 500);
    assert.match(r.text, /crashed/);
    await loggedIn(mf, "192.0.2.1");
  } finally {
    await mf.dispose();
  }
});

test("only the 'PC is off' page while hosting is off", async () => {
  const { mf } = await setup({ active: false });
  try {
    const b = browser(mf);
    const page = await b.call("/");
    assert.equal(page.status, 503);
    assert.match(page.text, /Phil's PC is off/);
    assert.match(page.text, /https:\/\/stream\.example\.com\/preview\.png/);
    assert.equal((await b.call("/api/login", { password: "x" })).status, 503);
  } finally {
    await mf.dispose();
  }
});

test("pages and files", async () => {
  const { mf } = await setup();
  try {
    const b = browser(mf);
    assert.match((await b.call("/")).text, /https:\/\/stream\.example\.com\/preview\.png/);
    assert.match((await b.call("/password")).text, /preview\.png/);
    assert.equal((await b.call("/wrapped")).text, "<html>wrapped</html>");
    const js = await b.call("/assets/app.js");
    assert.equal(js.text, "console.log(1)");
    assert.match(js.headers.get("cache-control"), /immutable/);
    assert.equal((await b.call("/control.html")).status, 404);
    assert.equal((await b.call("/admin.html")).status, 404, "only at /admin, after its login");
  } finally {
    await mf.dispose();
  }
});

test("viewer password: login, renewal, guessing limit", async () => {
  const { mf, db } = await setup();
  try {
    const b = browser(mf);
    assert.equal((await b.call("/api/account")).status, 401);
    const wrong = await b.call("/api/login", { password: "nope" });
    assert.deepEqual([wrong.status, wrong.json.error], [401, "Wrong password."]);
    const ok = await b.call("/api/login", { password: "hunter42" });
    assert.equal(ok.status, 200);
    assert.match(ok.headers.get("set-cookie"), /op_session=[0-9a-f]{64}; Path=\/; HttpOnly; Secure; SameSite=Strict; Max-Age=34560000/);
    const stored = await db.prepare("SELECT token_hash FROM viewer_sessions").first();
    assert.equal(stored.token_hash, sha256(b.jar.op_session), "only the hash is stored");
    assert.equal((await b.call("/api/session")).json.authenticated, true);
    assert.equal(await changes(db), 1, "the PC hears about new logins");

    const guesser = browser(mf, "198.51.100.7");
    for (let i = 0; i < 5; i++) assert.equal((await guesser.call("/api/login", { password: `x${i}` })).status, 401);
    const locked = await guesser.call("/api/login", { password: "hunter42" });
    assert.equal(locked.status, 429);
    assert.match(locked.json.error, /Too many attempts/);
    assert.equal((await browser(mf, "198.51.100.8").call("/api/login", { password: "hunter42" })).status, 200);
  } finally {
    await mf.dispose();
  }
});

test("account rules match the test vectors", async () => {
  const { mf, db } = await setup();
  try {
    const m = vectors.messages;
    let n = 0;
    for (const c of vectors.usernames) {
      const b = await loggedIn(mf, `192.0.2.${++n}`);
      const r = await b.call("/api/account/create", { username: c.in, password: "pass1" });
      if (c.ok) assert.equal(r.json.account?.username, c.ok, JSON.stringify(c));
      else assert.equal(r.json.error, c.error, JSON.stringify(c));
    }
    for (const c of vectors.passwords) {
      const b = await loggedIn(mf, `192.0.2.${++n}`);
      const r = await b.call("/api/account/create", { username: `P${n}`, password: c.password });
      if (c.error) assert.equal(r.json.error, c.error);
      else assert.equal(r.status, 200, r.text);
    }
    const b = await loggedIn(mf, "192.0.2.200");
    const dup = await b.call("/api/account/create", { username: "MAX", password: "pass1" });
    assert.equal(dup.json.error, '"MAX" is taken. Pick another name or log in.');
    const bad = await b.call("/api/account/login", { username: "max", password: "wrong" });
    assert.equal(bad.json.error, m.wrong_login);
    const good = await b.call("/api/account/login", { username: " MAX ", password: "pass1" });
    assert.equal(good.json.account.username, "Max");
    assert.equal(good.json.account.can_buy, false, "no predictions while the PC is off");
    assert.equal(good.json.account.buy_hint, "You can start a prediction while Phil streams.");

    // The Worker's hashes are standard PBKDF2 in only-phil's format.
    const { hash } = await db.prepare("SELECT hash FROM accounts WHERE name_key = 'max'").first();
    const [, , rounds, salt, digest] = hash.split("$");
    assert.equal(rounds, "i=100000");
    const expected = pbkdf2Sync("pass1", Buffer.from(salt, "base64"), 100000, 32, "sha256").toString("base64").replace(/=+$/, "");
    assert.equal(digest, expected);
    // And it checks hashes made elsewhere (Node, like Rust).
    for (const c of vectors.hashes) {
      await db.prepare("UPDATE accounts SET hash = ?1 WHERE name_key = 'max'").bind(c.hash).run();
      assert.equal((await b.call("/api/account/login", { username: "Max", password: c.password })).status, 200);
      assert.equal((await b.call("/api/account/login", { username: "Max", password: "nope" })).status, 401);
    }
  } finally {
    await mf.dispose();
  }
});

test("gifts match the test vectors", async () => {
  for (const c of vectors.gifts.slice(1)) {
    const { mf, db } = await setup();
    try {
      const max = await loggedIn(mf, "192.0.2.1");
      await max.call("/api/account/create", { username: "Max", password: "pass1" });
      const anna = await loggedIn(mf, "192.0.2.2");
      await anna.call("/api/account/create", { username: "Anna", password: "pass1" });
      await db.prepare("UPDATE accounts SET points = ?1 WHERE name_key = 'max'").bind(c.balance).run();
      const r = await max.call("/api/account/gift", { to: c.to, amount: c.amount, message: c.message ?? "" });
      if (c.error) {
        assert.equal(r.json.error, c.error, JSON.stringify(c));
        assert.equal((await db.prepare("SELECT COUNT(*) AS n FROM gifts").first()).n, 0);
        continue;
      }
      assert.deepEqual(r.json, { points: c.after });
      assert.equal((await anna.call("/api/account")).json.account.points, c.amount);
      assert.deepEqual((await anna.call("/api/account/notices", {})).json.notices, [c.notice]);
      assert.deepEqual((await anna.call("/api/account/notices", {})).json.notices, [], "handed out once");
      const gift = JSON.parse((await db.prepare("SELECT data FROM gifts").first()).data);
      assert.equal(gift.from, "Max");
      assert.equal(gift.to, "Anna");
      const line = await db.prepare("SELECT year, line, src FROM wrapped_lines").first();
      assert.equal(line.src, "worker");
      assert.deepEqual(Object.keys(JSON.parse(line.line)).sort(), ["f", "k", "n", "t", "ts", "tz"]);
      assert.equal(JSON.parse(line.line).tz, 60);
    } finally {
      await mf.dispose();
    }
  }
});

test("gift messages match the test vectors", async () => {
  const { mf, db } = await setup();
  try {
    const max = await loggedIn(mf, "192.0.2.1");
    await max.call("/api/account/create", { username: "Max", password: "pass1" });
    const anna = await loggedIn(mf, "192.0.2.2");
    await anna.call("/api/account/create", { username: "Anna", password: "pass1" });
    await db.prepare("UPDATE accounts SET points = 1000 WHERE name_key = 'max'").run();
    for (const c of vectors.gift_messages) {
      await db.prepare("DELETE FROM gifts").run();
      const r = await max.call("/api/account/gift", { to: "Anna", amount: 1, message: c.in });
      assert.equal(r.status, 200, JSON.stringify(c));
      const gift = JSON.parse((await db.prepare("SELECT data FROM gifts").first()).data);
      assert.equal(gift.message ?? "", c.out, JSON.stringify(c));
    }
  } finally {
    await mf.dispose();
  }
});

test("gift amounts must be whole and positive", async () => {
  const { mf } = await setup();
  try {
    const max = await loggedIn(mf);
    await max.call("/api/account/create", { username: "Max", password: "pass1" });
    for (const amount of [-1, 1.5, "500", null, 1e300]) {
      const r = await max.call("/api/account/gift", { to: "Anna", amount });
      assert.equal(r.json.error, "Enter a whole number of points, 1 or more.", String(amount));
    }
  } finally {
    await mf.dispose();
  }
});

test("a gift that fails halfway gives the points back", async () => {
  const { mf, db } = await setup();
  try {
    const max = await loggedIn(mf, "192.0.2.1");
    await max.call("/api/account/create", { username: "Max", password: "pass1" });
    const anna = await loggedIn(mf, "192.0.2.2");
    await anna.call("/api/account/create", { username: "Anna", password: "pass1" });
    await db.prepare("UPDATE accounts SET points = 500 WHERE name_key = 'max'").run();
    // The second step (credit, gift, notice) fails: no notices table.
    await db.prepare("DROP TABLE notices").run();
    const r = await max.call("/api/account/gift", { to: "Anna", amount: 200 });
    assert.equal(r.status, 500);
    const points = async (key) => (await db.prepare("SELECT points FROM accounts WHERE name_key = ?1").bind(key).first()).points;
    assert.equal(await points("max"), 500, "Max gets his points back");
    assert.equal(await points("anna"), 0);
    assert.equal((await db.prepare("SELECT COUNT(*) AS n FROM gifts").first()).n, 0);
  } finally {
    await mf.dispose();
  }
});

test("an account without a password can't log in; a password link sets one", async () => {
  const { mf, db } = await setup();
  try {
    await db.prepare("INSERT INTO accounts (name_key, username, hash, points) VALUES ('max', 'Max', '', 300)").run();
    const b = await loggedIn(mf);
    const m = vectors.messages;
    for (const password of ["", "x"]) {
      assert.equal((await b.call("/api/account/login", { username: "max", password })).json.error, m.wrong_login);
    }
    assert.equal((await db.prepare("SELECT COUNT(*) AS n FROM login_failures").first()).n, 2);

    // A password link from Phil: no viewer login needed, one use.
    const link = "a".repeat(64);
    const now = Math.floor(Date.now() / 1000);
    await db.prepare("INSERT INTO password_links (token_hash, name_key, expires) VALUES (?1, 'max', ?2)").bind(sha256(link), now + 3600).run();
    const stranger = browser(mf, "192.0.2.50");
    assert.deepEqual((await stranger.call("/api/password-link", { token: link })).json, { username: "Max" });
    assert.equal((await stranger.call("/api/password-link/use", { token: link, password: "ab" })).json.error, m.short_password);
    const used = await stranger.call("/api/password-link/use", { token: link, password: "fromlink" });
    assert.deepEqual(used.json, { username: "Max" });
    assert.ok(stranger.jar.op_account);
    assert.equal((await stranger.call("/api/password-link/use", { token: link, password: "again1" })).json.error, m.link_invalid);
    assert.equal((await b.call("/api/account/login", { username: "max", password: "fromlink" })).status, 200);
    await db.prepare("INSERT INTO password_links (token_hash, name_key, expires) VALUES (?1, 'max', ?2)").bind(sha256("late"), now - 1).run();
    assert.equal((await stranger.call("/api/password-link", { token: "late" })).json.error, m.link_invalid);
  } finally {
    await mf.dispose();
  }
});

test("predictions are read-only while the PC is off", async () => {
  const { mf, db } = await setup();
  try {
    const b = await loggedIn(mf);
    await b.call("/api/account/create", { username: "Max", password: "pass1" });
    const prediction = {
      id: 3,
      question: "Who wins?",
      answers: ["Bayern", "BVB"],
      creator: null,
      state: "locked",
      bets: [
        { user: "Max", answer: 0, amount: 300 },
        { user: "Anna", answer: 1, amount: 400 },
      ],
      created: 1,
    };
    await db.prepare("INSERT INTO predictions (id, data) VALUES (3, ?1)").bind(JSON.stringify(prediction)).run();
    await db.prepare("INSERT INTO predictions (id, data) VALUES (2, ?1)").bind(JSON.stringify({ ...prediction, id: 2, state: "resolved" })).run();
    const views = (await b.call("/api/predictions")).json.predictions;
    assert.deepEqual(views, [
      {
        id: 3,
        question: "Who wins?",
        creator: null,
        state: "locked",
        answers: [
          { text: "Bayern", points: 300, bettors: 1, percent: 42 },
          { text: "BVB", points: 400, bettors: 1, percent: 57 },
        ],
        pot: 700,
        bettors: 2,
        mine: { answer: 0, amount: 300 },
        manage: false,
      },
    ]);
    const bet = await b.call("/api/predictions/3/bet", { answer: 0, amount: 1 });
    assert.equal(bet.status, 503);
    assert.equal(bet.json.error, "Phil's PC is off. This works again when it's on.");
  } finally {
    await mf.dispose();
  }
});

test("Wrapped comes from the PC's copy", async () => {
  const { mf, db } = await setup();
  try {
    const b = await loggedIn(mf);
    assert.equal((await b.call("/api/wrapped")).status, 404);
    await b.call("/api/account/create", { username: "Max", password: "pass1" });
    const put = (year, who, data) =>
      db.prepare("INSERT INTO wrapped_cache (year, who, data, updated) VALUES (?1, ?2, ?3, 1)").bind(year, who, JSON.stringify(data)).run();
    await put(2025, "", { year: 2025, hours: 10 });
    await put(2025, "max", { minutes: 42 });
    const r = (await b.call("/api/wrapped?year=2025")).json;
    assert.deepEqual(r.summary, { year: 2025, hours: 10 });
    assert.deepEqual(r.you, { minutes: 42 });
    assert.equal(r.button, true);
    assert.ok(r.years.includes(2025));
    // A year without data falls back to the newest one there is.
    assert.equal((await b.call("/api/wrapped?year=1999")).json.summary.year, 2025);
    const year = new Date(Date.now() + 60 * 60 * 1000).getUTCFullYear();
    await put(year, "#sample", { summary: { sample: true }, you: { minutes: 1 } });
    assert.deepEqual((await b.call("/api/wrapped?sample=1")).json.summary, { sample: true });
  } finally {
    await mf.dispose();
  }
});

// ---------- Admin page ----------

function keyPair(kid) {
  const { privateKey, publicKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
  return { kid, privateKey, jwk: { ...publicKey.export({ format: "jwk" }), kid, alg: "RS256", use: "sig" } };
}
const KEY = keyPair("key-1");
const OTHER_KEY = keyPair("key-2");
const part = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");
const seconds = () => Math.floor(Date.now() / 1000);

/** A token as Access makes it, with changes. */
function token({ claims = {}, header = {}, key = KEY } = {}) {
  const t = seconds();
  const body = { aud: [ACCESS_AUD], email: "phil@example.com", exp: t + 600, iat: t, nbf: t, iss: ISSUER, type: "app", sub: "1", ...claims };
  const signed = `${part({ alg: "RS256", kid: key.kid, typ: "JWT", ...header })}.${part(body)}`;
  return `${signed}.${sign("sha256", Buffer.from(signed), key.privateKey).toString("base64url")}`;
}

/** A Worker with the admin page set up; `call` is Phil's browser behind Access. */
async function adminSetup(options) {
  const { mf, db, pc } = await setup(options);
  pc.keys = [KEY.jwk];
  const site = (key, value) =>
    db.prepare("INSERT INTO site (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2").bind(key, value).run();
  await site("access_team", ACCESS_TEAM);
  await site("access_aud", ACCESS_AUD);
  const call = async (path, { method = "GET", body, jwt = token(), headers = {} } = {}) => {
    const all = method === "GET" ? {} : { origin: SITE, "content-type": "application/json" };
    if (jwt) all["cf-access-jwt-assertion"] = jwt;
    Object.assign(all, headers); // null: not sent
    for (const k of Object.keys(all)) if (all[k] === null) delete all[k];
    const res = await mf.dispatchFetch(`${SITE}${path}`, { method, headers: all, body: body && JSON.stringify(body) });
    const text = await res.text();
    let json;
    try {
      json = JSON.parse(text);
    } catch {
      json = undefined;
    }
    return { status: res.status, text, json, headers: res.headers };
  };
  const post = (path, body = {}) => call(`/admin/api${path}`, { method: "POST", body });
  const count = async (table) => (await db.prepare(`SELECT COUNT(*) AS n FROM ${table}`).first()).n;
  return { mf, db, pc, site, call, post, count };
}

test("admin: only with a valid Access login", async () => {
  const { mf, pc, call, count } = await adminSetup();
  try {
    const t = seconds();
    const [head, , signature] = token().split(".");
    const hmac = `${part({ alg: "HS256", kid: KEY.kid })}.${token().split(".")[1]}`;
    const refused = {
      missing: null,
      garbage: "a.b.c",
      "not three parts": "abc",
      "changed claims": `${head}.${part({ aud: [ACCESS_AUD], iss: ISSUER, exp: t + 600, type: "app" })}.${signature}`,
      "signed by somebody else": token({ key: { ...OTHER_KEY, kid: KEY.kid } }),
      "unknown key": token({ key: OTHER_KEY }),
      expired: token({ claims: { exp: t - 1 } }),
      "no expiry": token({ claims: { exp: undefined } }),
      "not valid yet": token({ claims: { nbf: t + 300 } }),
      "another application": token({ claims: { aud: ["cd".repeat(32)] } }),
      "no audience": token({ claims: { aud: undefined } }),
      "another team": token({ claims: { iss: "https://evil.cloudflareaccess.com" } }),
      "global session token": token({ claims: { type: "org" } }),
      "alg none": `${part({ alg: "none", kid: KEY.kid })}.${token().split(".")[1]}.`,
      "alg none, some signature": token({ header: { alg: "none" } }),
      "alg HS256": `${hmac}.${createHmac("sha256", KEY.jwk.n).update(hmac).digest("base64url")}`,
      "alg RS512": token({ header: { alg: "RS512" } }),
    };
    for (const on of [false, true]) {
      pc.on = on;
      for (const [what, jwt] of Object.entries(refused)) {
        for (const path of ["/admin", "/admin/", "/admin/api/data", "/admin/other"]) {
          const r = await call(path, { jwt });
          assert.equal(r.status, 403, `${what} ${path}: ${r.text}`);
          assert.doesNotMatch(r.text, /<html>admin/);
        }
        const change = await call("/admin/api/viewer-password", { method: "POST", body: { password: "hacked" }, jwt });
        assert.equal(change.status, 403, what);
      }
      // The cookie alone doesn't count, only what Access adds.
      assert.equal((await call("/admin", { jwt: null, headers: { cookie: `CF_Authorization=${token()}` } })).status, 403);
      const page = await call("/admin");
      assert.deepEqual([page.status, page.text], [200, "<html>admin</html>"]);
      assert.equal(page.headers.get("cache-control"), "no-store");
      assert.match(page.headers.get("content-security-policy"), /frame-ancestors 'none'/);
      const data = await call("/admin/api/data", { jwt: token({ claims: { aud: ACCESS_AUD } }) });
      assert.equal(data.json.email, "phil@example.com");
      assert.equal(data.headers.get("cache-control"), "no-store");
    }
    assert.deepEqual(pc.seen, [], "nothing under /admin reaches the PC");
    assert.ok(pc.certsAsked <= 2, `an unknown key doesn't ask Access every time (${pc.certsAsked})`);
    assert.equal(await count("viewer_sessions"), 0);
  } finally {
    await mf.dispose();
  }
});

test("admin: closed until it is set up, and without Access's keys", async () => {
  const { mf, pc, site, call } = await adminSetup();
  try {
    const bad = [
      ["access_team", ""],
      ["access_team", "evil.example.com/x"],
      ["access_team", "a@evil"],
      ["access_aud", ""],
      ["access_aud", "short"],
    ];
    for (const [key, value] of bad) {
      await site(key, value);
      const r = await call("/admin");
      assert.equal(r.status, 503, `${key}=${value}`);
      assert.match(r.text, /isn't set up yet/);
      assert.equal((await call("/admin/api/data")).status, 503);
      await site("access_team", ACCESS_TEAM);
      await site("access_aud", ACCESS_AUD);
    }
    assert.equal(pc.certsAsked, 0);
    pc.certsStatus = 500;
    assert.equal((await call("/admin")).status, 503);
    assert.equal((await call("/admin/api/data")).status, 503);
  } finally {
    await mf.dispose();
  }
  const off = await adminSetup({ active: false });
  try {
    // The team's whole address works as well.
    await off.site("access_team", `${ISSUER}/`);
    const r = await off.call("/admin");
    assert.equal(r.status, 503);
    assert.match(r.text, /Hosting is off/);
    assert.equal((await off.post("/viewer-password", { password: "newpass" })).status, 503);
  } finally {
    await off.mf.dispose();
  }
});

test("admin: other websites can't change anything", async () => {
  const { mf, db, call } = await adminSetup();
  try {
    await db.prepare("INSERT INTO accounts (name_key, username, hash) VALUES ('max', 'Max', 'h')").run();
    const tries = [
      [{ origin: "https://evil.example" }, 403],
      [{ origin: "null" }, 403],
      [{ origin: null }, 403],
      [{ "content-type": "text/plain" }, 415],
    ];
    for (const [headers, status] of tries) {
      const post = await call("/admin/api/users/Max/points", { method: "POST", body: { amount: 5 }, headers });
      assert.equal(post.status, status, JSON.stringify(headers));
      assert.equal((await call("/admin/api/users/Max", { method: "DELETE", headers })).status, status);
    }
    assert.equal((await call("/admin/api/users/Max/points")).status, 404, "GET changes nothing");
    assert.equal((await db.prepare("SELECT points FROM accounts").first()).points, 0);
    assert.equal(await changes(db), 0);
  } finally {
    await mf.dispose();
  }
});

test("admin: points match the test vectors", async () => {
  const { mf, db, post, count } = await adminSetup();
  try {
    await db.prepare("INSERT INTO accounts (name_key, username, hash) VALUES ('max', 'Max', 'h'), ('anna', 'Anna', 'h')").run();
    for (const c of vectors.given_points.slice(1)) {
      await db.batch([db.prepare("DELETE FROM gifts"), db.prepare("DELETE FROM notices"), db.prepare("UPDATE accounts SET points = ?1").bind(c.balance)]);
      const before = await changes(db);
      const r = await post("/users/MAX/points", { amount: c.amount });
      if (c.error) {
        assert.deepEqual([r.status, r.json.error], [400, c.error]);
        assert.equal(await count("gifts"), 0);
        continue;
      }
      assert.deepEqual(r.json, { points: c.after }, JSON.stringify(c));
      const { at, data } = await db.prepare("SELECT at, data FROM gifts").first();
      assert.deepEqual(JSON.parse(data), { from: "", to: "Max", amount: c.moved, at, dashboard: true, taken: c.taken });
      assert.ok(data.includes(`"amount":${c.moved},`), `a whole number, as Rust reads it: ${data}`);
      assert.deepEqual(await db.prepare("SELECT name_key, text FROM notices").first(), { name_key: "max", text: c.notice });
      assert.equal(await count("wrapped_lines"), 0, "not in Wrapped");
      assert.equal((await db.prepare("SELECT points FROM accounts WHERE name_key = 'anna'").first()).points, c.balance);
      assert.equal(await changes(db), before + 1);
    }
    for (const amount of [1.5, "5", null, 1e300]) assert.equal((await post("/users/Max/points", { amount })).status, 400);
    await db.prepare("DELETE FROM gifts").run();
    assert.equal((await post("/users/Nobody/points", { amount: 5 })).json.error, vectors.messages.no_account);
    assert.equal(await count("gifts"), 0);
  } finally {
    await mf.dispose();
  }
});

test("admin: accounts", async () => {
  const { mf, db, call, post, count } = await adminSetup();
  try {
    const max = await loggedIn(mf, "192.0.2.1");
    await max.call("/api/account/create", { username: "Max", password: "pass1" });
    const anna = await loggedIn(mf, "192.0.2.2");
    await anna.call("/api/account/create", { username: "Jürgen B", password: "pass1" });
    const jurgen = encodeURIComponent("Jürgen B");

    assert.deepEqual((await post(`/users/${jurgen}/blocked`, { blocked: true })).json, { ok: true });
    assert.equal((await anna.call("/api/account")).json.account.blocked, true);
    assert.equal((await max.call("/api/account")).json.account.blocked, false);
    await post(`/users/${jurgen}/blocked`, { blocked: false });
    assert.equal((await anna.call("/api/account")).json.account.blocked, false);
    assert.equal((await post("/users/Max/blocked", { blocked: "yes" })).status, 400);
    assert.equal((await post("/users/Nobody/blocked", { blocked: true })).json.error, vectors.messages.no_account);

    // Password links: only the newest works; the friend sets the password.
    const first = (await post(`/users/${jurgen}/password-link`)).json;
    const second = (await post(`/users/${jurgen}/password-link`)).json;
    assert.match(second.link, /^https:\/\/stream\.example\.com\/password#[0-9a-f]{64}$/);
    const secret = (link) => link.split("#")[1];
    const { token_hash, expires } = await db.prepare("SELECT token_hash, expires FROM password_links").first();
    assert.equal(token_hash, sha256(secret(second.link)), "only the hash is stored");
    assert.ok(Math.abs(expires - seconds() - 7 * 24 * 3600) < 10);
    const stranger = browser(mf, "192.0.2.50");
    assert.equal((await stranger.call("/api/password-link", { token: secret(first.link) })).status, 400);
    assert.deepEqual((await stranger.call("/api/password-link/use", { token: secret(second.link), password: "fresh1" })).json, { username: "Jürgen B" });
    assert.equal((await post("/users/Nobody/password-link")).json.error, vectors.messages.no_account);

    // Deleting: everything that belongs to the account, nothing else.
    await post(`/users/${jurgen}/password-link`);
    await post(`/users/${jurgen}/points`, { amount: 10 });
    for (const table of ["push_choices", "calendar_choices"]) {
      await db.prepare(`INSERT INTO ${table} (name_key) SELECT name_key FROM accounts`).run();
    }
    const before = await changes(db);
    assert.deepEqual((await call(`/admin/api/users/${jurgen}`, { method: "DELETE" })).json, { ok: true });
    assert.equal(await changes(db), before + 1);
    assert.equal((await stranger.call("/api/account")).status, 401);
    assert.equal((await anna.call("/api/account")).json.account, null);
    assert.equal((await max.call("/api/account")).json.account.username, "Max");
    assert.deepEqual([await count("accounts"), await count("logins"), await count("password_links"), await count("notices")], [1, 1, 0, 0]);
    assert.deepEqual([await count("push_choices"), await count("calendar_choices")], [1, 1]);
    assert.equal(await count("gifts"), 1, "the history stays");
    assert.equal((await call(`/admin/api/users/${jurgen}`, { method: "DELETE" })).json.error, vectors.messages.no_account);
    assert.equal((await call("/admin/api/users/%zz", { method: "DELETE" })).status, 400);
  } finally {
    await mf.dispose();
  }
});

test("admin: lists", async () => {
  const { mf, db, call } = await adminSetup();
  try {
    await db
      .prepare(
        "INSERT INTO accounts (name_key, username, hash, points, blocked, created) VALUES ('max', 'Max', 'h', 5, 0, 7), ('bob', 'Bob', '', 5, 1, 8), ('anna', 'Anna', 'h', 9, 0, 9)",
      )
      .run();
    for (let i = 1; i <= 60; i++) {
      await db.prepare("INSERT INTO gifts (at, data) VALUES (?1, ?2)").bind(i, JSON.stringify({ from: "Max", to: "Bob", amount: i, at: i })).run();
    }
    const prediction = {
      id: 1,
      question: "Q?",
      answers: ["a", "b"],
      state: "resolved",
      winner: 0,
      bets: [
        { user: "Max", answer: 0, amount: 30 },
        { user: "Bob", answer: 1, amount: 10 },
      ],
      payouts: [{ user: "Max", got: 40 }],
      created: 1,
    };
    await db.prepare("INSERT INTO predictions (id, data) VALUES (1, ?1), (2, ?2)").bind(JSON.stringify(prediction), JSON.stringify({ ...prediction, id: 2, state: "open", winner: null })).run();
    const { json } = await call("/admin/api/data");
    assert.deepEqual(json.users.map((u) => u.username), ["Anna", "Bob", "Max"], "points, then name");
    assert.deepEqual(json.users[1], { username: "Bob", points: 5, blocked: true, opted_out: false, created: 8, has_password: false });
    assert.ok(!JSON.stringify(json).includes("hash"));
    assert.equal(json.viewer_password, true);
    assert.deepEqual([json.gifts.length, json.gifts[0].amount, json.gift_count], [50, 60, 60]);
    assert.deepEqual(json.predictions.map((p) => p.id), [2, 1]);
    assert.deepEqual(json.predictions[1].pools, [[30, 1], [10, 1]]);
    assert.equal(json.predictions[1].pot, 40);
    assert.deepEqual([json.predictions[1].creator, json.predictions[1].shortfalls], [null, []]);
  } finally {
    await mf.dispose();
  }
});

test("admin: a new viewer password logs everybody out", async () => {
  const { mf, db, post } = await adminSetup();
  try {
    const b = await loggedIn(mf);
    for (const password of ["abc", "", undefined, 12345]) {
      const r = await post("/viewer-password", { password });
      assert.deepEqual([r.status, r.json.error], [400, vectors.messages.short_viewer_password]);
    }
    assert.equal((await b.call("/api/session")).json.authenticated, true);
    const before = await changes(db);
    assert.deepEqual((await post("/viewer-password", { password: "neu 🙂 pass" })).json, { ok: true });
    assert.equal(await changes(db), before + 1);
    assert.equal((await b.call("/api/session")).json.authenticated, false);
    assert.equal((await b.call("/api/login", { password: "hunter42" })).status, 401);
    assert.equal((await b.call("/api/login", { password: "neu 🙂 pass" })).status, 200);
  } finally {
    await mf.dispose();
  }
});

// ---------- Calendar ----------

const DAY = 24 * 3600;
const dayAt = (unix) => new Date(unix * 1000).toISOString().slice(0, 10);

/** Days from today to the end of next week (UTC). */
const daysLeft = () => 14 - ((new Date().getUTCDay() + 6) % 7);

/** An event as TheSportsDB sends it. */
function event(id, start, more = {}) {
  const time = new Date(start * 1000).toISOString();
  return {
    idEvent: String(id),
    idLeague: "77",
    strEvent: `Home ${id} vs Away ${id}`,
    strHomeTeam: `Home ${id}`,
    strAwayTeam: `Away ${id}`,
    strSeason: "2026-2027",
    intRound: "5",
    dateEvent: time.slice(0, 10),
    strTimestamp: time.slice(0, 19),
    strTimeLocal: "19:00:00",
    strStatus: "NS",
    strPostponed: "no",
    ...more,
  };
}

/** TheSportsDB with these events: 3 per day, whole rounds. */
function sportsDbWith(events) {
  const answer = (list) => Response.json({ events: list.length ? list : null });
  return (url) => {
    const q = url.searchParams;
    if (url.pathname.endsWith("/lookupleague.php")) {
      return Response.json({ leagues: [{ idLeague: q.get("id"), strLeague: " Some\nLeague ", strSport: "Chess" }] });
    }
    if (url.pathname.endsWith("/eventsnextleague.php")) {
      const coming = events.filter((e) => e.strTimestamp && Date.parse(`${e.strTimestamp.slice(0, 19)}Z`) > Date.now());
      return answer(coming.sort((a, b) => a.strTimestamp.localeCompare(b.strTimestamp)).slice(0, 1));
    }
    if (url.pathname.endsWith("/eventspastleague.php")) return answer(events.slice(-1));
    if (url.pathname.endsWith("/eventsday.php")) return answer(events.filter((e) => e.dateEvent === q.get("d")).slice(0, 3));
    if (url.pathname.endsWith("/eventsround.php")) {
      return answer(events.filter((e) => e.intRound === q.get("r") && e.strSeason === q.get("s")));
    }
    return new Response("?", { status: 404 });
  };
}

/** The admin page's setup with a league, 77. */
async function calendarSetup(options) {
  const all = await adminSetup(options);
  const cal = (path, body, method = body === undefined ? "GET" : "POST") => all.call(`/admin/api/calendar${path}`, { method, body });
  await all.db.prepare("INSERT INTO calendar_leagues (id, name) VALUES ('77', 'Some League')").run();
  return { ...all, cal };
}

test("calendar: rules match the test vectors", async () => {
  const { mf, db, pc, cal } = await calendarSetup();
  try {
    const v = vectors.calendar;
    pc.sports = sportsDbWith([]);
    for (const { in: link, ok } of v.league_links) {
      const r = await cal("/leagues/look-up", { link });
      if (ok) assert.deepEqual([r.status, r.json], [200, { id: ok, name: "Some League", sport: "Chess", games: [] }], link);
      else assert.deepEqual([r.status, r.json.error], [400, v.bad_league], link);
    }
    for (const { in: entry, ok, error } of v.entries) {
      await db.prepare("DELETE FROM calendar_entries").run();
      const r = await cal("/entries", entry);
      if (error) {
        assert.deepEqual([r.status, r.json.error], [400, error], JSON.stringify(entry));
        continue;
      }
      assert.equal(r.status, 200, r.text);
      const { id, ...row } = await db.prepare("SELECT id, title, note AS category, day, time, zone, repeat, until FROM calendar_entries").first();
      assert.match(id, /^[0-9a-f]{16}$/);
      assert.deepEqual(row, ok);
    }
    for (const { in: teams, ok } of v.teams) {
      assert.equal((await cal("/leagues/77", { teams })).status, 200);
      assert.deepEqual((await cal("")).json.leagues[0].teams, ok);
    }
    assert.equal((await cal("/leagues/77", { teams: Array.from({ length: 41 }, (_, i) => `T${i}`) })).status, 400);
    assert.equal((await cal("/leagues/77", { teams: "x" })).status, 400);
    for (const [i, [home, away]] of v.matching.games.entries()) {
      await db
        .prepare("INSERT INTO calendar_games (id, league_id, title, home, away, start) VALUES (?1, '77', 't', ?2, ?3, ?4)")
        .bind(String(i), home, away, seconds() + i)
        .run();
    }
    for (const { teams, ok, conference } of v.matching.cases) {
      await cal("/leagues/77", { teams });
      const { games } = (await cal("")).json;
      assert.deepEqual(games.map((g) => Number(g.id)), ok, JSON.stringify(teams));
      assert.deepEqual(games.filter((g) => g.conference).map((g) => Number(g.id)), conference, JSON.stringify(teams));
    }
  } finally {
    await mf.dispose();
  }
});

test("calendar: a league's games", async () => {
  const { mf, db, pc, cal } = await calendarSetup();
  try {
    const t = seconds();
    const today = t - (t % DAY);
    const at = (days, hours) => today + days * DAY + hours * 3600;
    const events = [
      ...[1, 2, 3, 4, 5].map((id) => event(id, at(2, 12 + id))),
      event(6, at(4, 0), { intRound: "6" }), // alone in the round, with a local time: really at midnight
      event(7, at(5, 0), { intRound: "7" }),
      event(8, at(5, 0), { intRound: "7" }), // a whole round at midnight: open
      event(9, at(1, 0), { intRound: "8", strTimeLocal: "00:00:00" }),
      event(10, at(6, 12), { intRound: "8", strPostponed: "yes" }),
      event(11, at(6, 13), { intRound: "8", strStatus: "CANC" }),
      event(12, at(6, 14), { intRound: "0", strTimestamp: `${dayAt(at(6, 14))}T14:00:00+02:00` }),
      event(13, at(30, 14)), // later in round 5
      event(14, at(3, 14), { idLeague: "78" }),
      event(15, at(3, 15), { idEvent: "15; DROP" }),
      event(16, at(3, 16), { strEvent: `<img src=x>\u0000${"y".repeat(500)}`, strHomeTeam: null, strAwayTeam: { a: 1 } }),
      event(17, at(3, 17), { strTimestamp: null, dateEvent: "soon" }),
      event(18, at(3, 18), { strSeason: "../x", intRound: "1&x=2" }),
    ];
    pc.sports = sportsDbWith(events);
    const before = await changes(db);
    const r = await cal("/leagues/77/sync", {});
    assert.equal(r.status, 200, r.text);
    assert.equal(await changes(db), before + 1);
    assert.ok(pc.asked.length <= 1 + daysLeft() + 6, `${pc.asked.length} requests`);
    assert.ok(pc.asked.every((p) => p.startsWith("/api/v1/json/123/")));
    assert.ok(!pc.asked.some((p) => p.includes("..") || p.includes("x=2")));
    assert.deepEqual(pc.seen, [], "nothing reaches the PC");
    const { games, leagues } = (await cal("")).json;
    const game = (id) => games.find((g) => g.id === String(id));
    for (const id of [1, 2, 3, 4, 5]) assert.equal(game(id).start, at(2, 12 + id));
    assert.deepEqual([game(6).start, game(6).day], [at(4, 0), ""]);
    assert.equal(game(7).day, dayAt(at(5, 0)));
    assert.equal(game(8).day, dayAt(at(5, 0)));
    assert.equal(game(9).day, dayAt(at(1, 0)));
    assert.equal(game(10).status, "postponed");
    assert.equal(game(11).status, "cancelled");
    assert.equal(game(12).start, at(6, 12));
    assert.equal([...game(16).title].length, 80);
    assert.ok(game(16).title.startsWith("<img src=x>yyy"), "shown as text by the pages");
    for (const id of [13, 14, 15, 17]) assert.equal(game(id), undefined, `game ${id}`);
    assert.ok(leagues[0].synced >= t && leagues[0].error === "");
    assert.ok(leagues[0].known_teams.includes("Home 1") && leagues[0].known_teams.includes("Away 5"));

    // Changes by Phil survive the next update; moved and gone games follow.
    assert.equal((await cal("/games/1", { hidden: true })).status, 200);
    assert.equal((await cal("/games/2", { title: "Final", start: at(2, 20) })).status, 200);
    assert.equal((await cal("/games/99", { hidden: true })).json.error, "No such game.");
    assert.equal((await cal("/games/2", { start: 5 })).status, 400);
    await db.prepare("INSERT INTO calendar_games (id, league_id, title, start) VALUES ('50', '77', 'Yesterday', ?1)").bind(today - 3600).run();
    pc.sports = sportsDbWith([event(1, at(2, 13)), event(2, at(3, 14)), event(3, at(20, 15))]);
    assert.deepEqual((await cal("/leagues/77/sync", {})).json, { games: 2 });
    const later = (await cal("")).json.games;
    assert.deepEqual(later.map((g) => g.id).sort(), ["1", "2", "50"]);
    assert.equal(later.find((g) => g.id === "1").hidden, 1);
    const two = later.find((g) => g.id === "2");
    assert.deepEqual([two.title, two.start, two.found_title, two.found_start], ["Final", at(2, 20), "Home 2 vs Away 2", at(3, 14)]);
    assert.equal((await cal("/games/2", undefined, "DELETE")).status, 200);
    assert.equal((await cal("")).json.games.find((g) => g.id === "2").title, "Home 2 vs Away 2");
  } finally {
    await mf.dispose();
  }
});

test("calendar: a failed update keeps the games and never shows the key", async () => {
  const { mf, db, pc, cal } = await calendarSetup();
  try {
    const key = "my-secret-key";
    pc.sports = sportsDbWith([event(1, seconds() + 3600)]);
    assert.equal((await cal("/leagues/77/sync", {})).status, 200);
    for (const bad of ["a/b", "x y", "k".repeat(65)]) assert.equal((await cal("/key", { key: bad })).status, 400);
    assert.equal((await cal("/key", { key })).status, 200);
    const failures = {
      busy: [() => new Response("slow down", { status: 429 }), 429],
      "busy for longer": [() => new Response("", { status: 429, headers: { "retry-after": "120" } }), 429],
      error: [() => new Response(`no ${key}`, { status: 500 }), 502],
      redirect: [() => new Response(null, { status: 302, headers: { location: "https://elsewhere.example/" } }), 502],
      "not JSON": [() => new Response("<html>"), 502],
      "no list": [() => Response.json({ events: "x" }), 502],
      "no events": [() => Response.json({}), 502],
      null: [() => Response.json(null), 502],
      "too much": [() => new Response("x".repeat(1100000)), 502],
      "no answer": [() => new Promise((done) => setTimeout(() => done(new Response("late")), 1000)), 502],
      "fails in the middle": [
        (url) => (url.pathname.includes("eventsround") ? new Response("", { status: 503 }) : sportsDbWith([event(2, seconds() + 60)])(url)),
        502,
      ],
    };
    for (const [name, [answer, status]] of Object.entries(failures)) {
      pc.sports = answer;
      const r = await cal("/leagues/77/sync", {});
      assert.equal(r.status, status, name);
      if (status === 429) assert.equal(r.json.retry_after, name === "busy" ? 60 : 121);
      const all = await cal("");
      assert.deepEqual(all.json.games.map((g) => g.id), ["1"], name);
      assert.equal(all.json.leagues[0].error, r.json.error, name);
      assert.ok(!r.text.includes(key) && !all.text.includes(key), name);
      assert.equal(all.json.own_key, true);
    }
    assert.ok(pc.asked.at(-1).startsWith(`/api/v1/json/${key}/`));
    assert.ok(!(await call(mf, "/admin/api/data")).includes(key));
    assert.equal((await cal("/key", { key: "" })).status, 200);
    pc.sports = sportsDbWith([]);
    assert.deepEqual((await cal("/leagues/77/sync", {})).json, { games: 0 });
    assert.ok(pc.asked.at(-1).startsWith("/api/v1/json/123/"));
    const { json } = await cal("");
    assert.deepEqual([json.games, json.leagues[0].error, json.own_key], [[], "", false]);
  } finally {
    await mf.dispose();
  }
});

/** The text of a page behind Access. */
async function call(mf, path) {
  return (await mf.dispatchFetch(`${SITE}${path}`, { headers: { "cf-access-jwt-assertion": token() } })).text();
}

test("calendar: leagues, entries and free days", async () => {
  const { mf, db, pc, cal, count } = await calendarSetup();
  try {
    pc.sports = sportsDbWith([event(1, seconds() + 3600)]);
    const looked = (await cal("/leagues/look-up", { link: "77" })).json;
    assert.deepEqual([looked.name, looked.games.length], ["Some League", 1]);
    assert.deepEqual((await cal("/leagues", { link: "https://www.thesportsdb.com/league/5-x", teams: ["A"] })).json, { id: "5" });
    for (let i = 100; i < 110; i++) await db.prepare("INSERT INTO calendar_leagues (id, name) VALUES (?1, 'x')").bind(String(i)).run();
    assert.match((await cal("/leagues", { link: "6" })).json.error, /most leagues/);
    assert.equal(await count("calendar_leagues"), 12);
    await cal("/leagues/77/sync", {});
    assert.equal(await count("calendar_games"), 1);
    assert.equal((await cal("/leagues/77", undefined, "DELETE")).status, 200);
    assert.equal(await count("calendar_games"), 0);
    assert.equal((await cal("/leagues/77", undefined, "DELETE")).json.error, "No such league.");
    assert.equal((await cal("/leagues/77/sync", {})).status, 400);
    pc.sports = () => Response.json({ leagues: null });
    assert.match((await cal("/leagues", { link: "9999" })).json.error, /doesn't know/);

    const today = dayAt(seconds());
    const entry = { title: "Movie", day: today, time: "20:00", zone: "Europe/Berlin" };
    await cal("/entries", { ...entry, day: "2020-01-01" });
    await cal("/entries", entry);
    const [saved, ...none] = (await cal("")).json.entries;
    assert.equal(none.length, 0, "old ones go");
    assert.equal((await cal(`/entries/${saved.id}`, { ...entry, title: "Quiz" })).status, 200);
    assert.equal((await cal("/entries/abc", entry)).json.error, "No such entry.");
    await cal(`/entries/${saved.id}`, { ...entry, title: "Quiz", category: "Fun" });
    await cal(`/entries/${saved.id}`, { ...entry, title: "Quiz", category: "fun" });
    const own = async () => (await cal("")).json.categories.filter((c) => c.own).map((c) => c.name);
    assert.deepEqual(await own(), ["Fun"]);
    assert.equal((await cal("")).json.entries[0].category, "Fun");
    assert.equal((await cal("/categories/forget", { name: "Fun" })).status, 200);
    assert.equal((await cal("/free-days", { days: [today, "2099-12-31"], free: true })).status, 200);
    assert.equal((await cal("/free-days", { days: [today], free: true })).status, 200);
    for (const body of [{ days: [], free: true }, { days: ["2027-02-30"], free: true }, { days: [today] }, {}]) {
      assert.equal((await cal("/free-days", body)).status, 400);
    }

    // Friends: after the viewer login, without what is Phil's.
    assert.equal((await browser(mf).call("/api/calendar")).status, 401);
    const friend = await loggedIn(mf);
    const seen = (await friend.call("/api/calendar")).json;
    assert.deepEqual(Object.keys(seen).sort(), ["entries", "free_days", "games"]);
    assert.equal(seen.entries[0].title, "Quiz");
    assert.deepEqual(seen.free_days, [today, "2099-12-31"]);
    await cal("/free-days", { days: [today], free: false });
    assert.deepEqual((await friend.call("/api/calendar")).json.free_days, ["2099-12-31"]);
    assert.equal((await cal(`/entries/${saved.id}`, undefined, "DELETE")).status, 200);
    assert.equal(await count("calendar_entries"), 0);
    assert.equal((await cal("/nothing", {})).status, 404);
  } finally {
    await mf.dispose();
  }
});

test("calendar: looks to the end of next week, but not at empty days", async () => {
  const { mf, pc, cal } = await calendarSetup();
  try {
    const t = seconds();
    const last = t - (t % DAY) + (daysLeft() - 1) * DAY;
    pc.sports = sportsDbWith([event(1, last + 20 * 3600), event(2, last + 21 * 3600), event(3, last + 3 * DAY)]);
    assert.deepEqual((await cal("/leagues/77/sync", {})).json, { games: 2 });
    assert.deepEqual((await cal("")).json.games.map((g) => g.id), ["1", "2"]);
    assert.equal(pc.asked.length, 4, "next game, today, its day, its round");
    pc.asked.length = 0;
    pc.sports = sportsDbWith([1, 2, 3, 4].map((id) => event(id, last + id * 3600)));
    assert.deepEqual((await cal("/leagues/77/sync", {})).json, { games: 4 });
    assert.equal(pc.asked.length, 3, "the round has that day's games already");
    pc.asked.length = 0;
    pc.sports = sportsDbWith([event(3, last + 3 * DAY)]);
    assert.deepEqual((await cal("/leagues/77/sync", {})).json, { games: 0 });
    assert.equal(pc.asked.length, 2, "next game and today");
  } finally {
    await mf.dispose();
  }
});

test("calendar: all teams of a league, also without games this week", async () => {
  const { mf, db, pc, cal } = await calendarSetup();
  try {
    const later = seconds() + 20 * DAY;
    const last = { intRound: "4" };
    pc.sports = sportsDbWith([event(1, later), event(2, later), event(1, later - 40 * DAY, last), event(3, later - 40 * DAY, last)]);
    assert.deepEqual((await cal("/leagues/77/teams", {})).json, { teams: ["Away 1", "Away 2", "Away 3", "Home 1", "Home 2", "Home 3"] });
    assert.equal(pc.asked.length, 4);
    pc.sports = sportsDbWith([]);
    assert.deepEqual((await cal("/leagues/78/teams", {})).json, { teams: [] });
    pc.sports = () => new Response("", { status: 503 });
    assert.equal((await cal("/leagues/79/teams", {})).status, 502);
    assert.equal((await cal("/games/77/teams", {})).status, 404);

    // Saved for the next time, and only asked for when Phil wants it.
    pc.asked.length = 0;
    const [league] = (await cal("")).json.leagues;
    assert.equal(league.known_teams.length, 6);
    assert.ok(league.teams_at > 0);
    // Today: the update still has the answer about the next game from above.
    pc.sports = sportsDbWith([event(9, seconds())]);
    await cal("/leagues/77/sync", {});
    const after = (await cal("")).json.leagues[0];
    assert.equal(after.teams_at, league.teams_at, "an update leaves the list alone");
    assert.equal(after.known_teams.length, 8, "with the teams of its games");
    assert.equal((await db.prepare("SELECT COUNT(*) AS n FROM calendar_teams").first()).n, 1, "none for unknown leagues");
    await cal("/leagues/77", undefined, "DELETE");
    assert.equal((await db.prepare("SELECT COUNT(*) AS n FROM calendar_teams").first()).n, 0);
  } finally {
    await mf.dispose();
  }
});

test("calendar: hidden games stay with Phil", async () => {
  const { mf, pc, cal } = await calendarSetup();
  try {
    pc.sports = sportsDbWith([event(1, seconds() + 3600), event(2, seconds() + 7200)]);
    await cal("/leagues/77/sync", {});
    await cal("/games/1", { hidden: true });
    const { games } = (await (await loggedIn(mf)).call("/api/calendar")).json;
    assert.deepEqual(games.map((g) => g.id), ["2"]);
    assert.deepEqual(Object.keys(games[0]).sort(), ["conference", "day", "id", "league", "start", "status", "title"]);
    assert.equal(games[0].conference, 1);
    await cal("/leagues/77", { teams: ["Home 2"] });
    assert.equal((await cal("")).json.games[0].conference, 0);
  } finally {
    await mf.dispose();
  }
});

test("calendar: a friend's own calendar", async () => {
  const { mf, db, pc, cal } = await calendarSetup();
  try {
    const t = seconds() + 3600;
    pc.sports = sportsDbWith([event(1, t), event(2, t + 60), event(3, t + 120)]);
    await cal("/leagues/77/sync", {});
    await cal("/leagues/77", { teams: ["Home 1"] });
    const mine = "/api/calendar/mine";
    const guest = await loggedIn(mf);
    assert.equal((await guest.call(mine)).status, 401, "needs an account");
    const b = await friend(mf, "Max");
    const before = (await b.call(mine)).json;
    assert.deepEqual([before.streams, before.picks, before.games], [true, {}, []]);
    assert.deepEqual(before.leagues, [{ id: "77", name: "Some League", known_teams: ["Away 1", "Away 2", "Away 3", "Home 1", "Home 2", "Home 3"] }]);

    const picks = { 77: ["Away 1", "Home 3"] };
    assert.equal((await b.call(mine, { streams: false, picks })).status, 200);
    await cal("/games/1", { hidden: true });
    const after = (await b.call(mine)).json;
    assert.deepEqual([after.streams, after.picks], [false, picks]);
    assert.deepEqual(after.games.map((g) => [g.id, g.conference]), [["1", 0], ["3", 0]], "also what Phil hides");
    assert.deepEqual((await guest.call("/api/calendar")).json.games, [], "everybody else sees Phil's calendar");
    await b.call(mine, { streams: true, picks: { 77: [] } });
    assert.deepEqual((await b.call(mine)).json.games.map((g) => g.conference), [1, 1, 1]);
    const many = Object.fromEntries(Array.from({ length: 13 }, (_, i) => [i, []]));
    for (const bad of [undefined, [], { 77: "x" }, { 77: Array.from({ length: 41 }, (_, i) => `T${i}`) }, many]) {
      assert.equal((await b.call(mine, { streams: true, picks: bad })).status, 400);
    }

    // Reminders: only once they are on for the own calendar.
    await db.prepare("UPDATE calendar_games SET start = ?1").bind(seconds() + 1200).run();
    const { subscription, read } = device("m");
    await b.call("/api/push", subscription);
    const worker = await mf.getWorker();
    await worker.scheduled({ cron: EVERY_MINUTE });
    assert.equal(pc.pushed.length, 0);
    const { choices, my_leagues } = (await b.call("/api/push")).json;
    assert.deepEqual(my_leagues, [{ id: "77", name: "Some League" }]);
    await b.call("/api/push/choices", { ...choices, mine: true });
    assert.deepEqual((await b.call(mine)).json.picks, { 77: [] }, "still there");
    await worker.scheduled({ cron: EVERY_MINUTE });
    await worker.scheduled({ cron: EVERY_MINUTE });
    assert.equal(pc.pushed.length, 1);
    const { title, body } = read(pc.pushed[0].body);
    assert.deepEqual([title, body], ["Some League conference", "3 games, not streamed by Phil"]);
  } finally {
    await mf.dispose();
  }
});

test("calendar: links for calendar apps, without a login", async () => {
  const { mf, pc, cal, call } = await calendarSetup();
  try {
    pc.sports = sportsDbWith([event(1, seconds() + 3600), event(2, seconds() + 3600), event(3, seconds() + 7200)]);
    await cal("/leagues/77/sync", {});
    await cal("/leagues/77", { teams: ["", "Home 3"] });
    const link = "/api/calendar/link";
    const app = browser(mf);
    assert.equal((await app.call(link)).status, 401);
    const guest = (await (await loggedIn(mf)).call(link)).json;
    assert.match(guest.path, /^\/calendar\/[0-9a-f]{64}\.ics$/);
    assert.equal(guest.own, false);
    const b = await friend(mf, "Max");
    const own = (await b.call(link)).json;
    assert.equal(own.own, true);
    assert.notEqual(own.path, guest.path);
    assert.deepEqual((await (await loggedIn(mf)).call(link)).json, guest, "one for everybody without an account");

    const read = async (path) => {
      const r = await mf.dispatchFetch(SITE + path);
      assert.deepEqual([r.status, r.headers.get("content-type")], [200, "text/calendar; charset=utf-8"]);
      return [...(await r.text()).matchAll(/^SUMMARY:(.*)\r$/gm)].map((m) => m[1]);
    };
    const all = await read(guest.path);
    assert.equal(all.length, 2);
    assert.equal(all[0], "Some League conference");
    const file = await (await mf.dispatchFetch(SITE + guest.path)).text();
    assert.match(file, /^DESCRIPTION:2 games\\nHome 1 vs Away 1\\nHome 2 vs Away 2\r$/m);
    assert.deepEqual(await read(own.path), all);
    await b.call("/api/calendar/mine", { streams: false, picks: { 77: ["Home 1"] } });
    assert.deepEqual((await b.call(link)).json, own, "stays");
    assert.equal((await read(own.path)).length, 1);
    assert.deepEqual(await read(guest.path), all);
    for (const bad of ["/calendar/", "/calendar/x.ics", guest.path.replace(".ics", "")]) {
      assert.equal((await mf.dispatchFetch(SITE + bad)).status, 404, bad);
    }

    // Gone with the account.
    assert.equal((await call("/admin/api/users/Max", { method: "DELETE" })).status, 200);
    assert.equal((await mf.dispatchFetch(SITE + own.path)).status, 404);
    assert.deepEqual(await read(guest.path), all);
  } finally {
    await mf.dispose();
  }
});

test("the monthly ranking", async () => {
  const { mf, db } = await setup();
  try {
    assert.equal((await (await loggedIn(mf)).call("/api/ranking")).status, 401, "needs an account");
    const max = await friend(mf, "Max");
    const anna = await friend(mf, "Anna");
    const month = (await max.call("/api/ranking")).json.month;
    const [year, number] = month.split("-").map(Number);
    const last = new Date(Date.UTC(year, number - 2, 1)).toISOString().slice(0, 7);
    for (const row of [[month, "max", -50], [month, "anna", 300], [last, "max", 100], ["2020-01", "anna", 9999]]) {
      await db.prepare("INSERT INTO monthly_points (month, name_key, points) VALUES (?1, ?2, ?3)").bind(...row).run();
    }
    assert.deepEqual((await max.call("/api/ranking")).json, {
      month,
      friends: [
        { place: 1, name: "Anna", points: 300, me: false, gap: false },
        { place: 2, name: "Max", points: -50, me: true, gap: false },
      ],
      last: { month: last, names: ["Max"], points: 100 },
      hidden: false,
    });
    assert.equal((await max.call("/api/ranking", {})).status, 400);
    assert.equal((await max.call("/api/ranking", { hidden: true })).status, 200);
    const seen = (await anna.call("/api/ranking")).json;
    assert.deepEqual([seen.friends.map((f) => f.name), seen.last, seen.hidden], [["Anna"], null, false]);
    assert.equal((await max.call("/api/ranking")).json.hidden, true);
    await max.call("/api/ranking", { hidden: false });
    assert.equal((await anna.call("/api/ranking")).json.friends.length, 2);
  } finally {
    await mf.dispose();
  }
});

test("calendar: the PC's requests need a one-time ticket", async () => {
  const { mf, db, pc } = await calendarSetup();
  try {
    pc.on = true;
    pc.sports = sportsDbWith([event(1, seconds() + 3600)]);
    const run = async (ticket, body, method = "POST") => {
      const headers = { "content-type": "application/json", ...(ticket ? { "x-only-phil-ticket": ticket } : {}) };
      const res = await mf.dispatchFetch(`${SITE}/api/calendar/run`, { method, headers, body: method === "GET" ? undefined : JSON.stringify(body) });
      return { status: res.status, json: await res.json() };
    };
    const newTicket = async (ticket, expires = seconds() + 60) => {
      await db.prepare("INSERT INTO calendar_tickets VALUES (?1, ?2)").bind(sha256(ticket), expires).run();
      return ticket;
    };
    const sync = { do: "sync", league: "77" };
    const good = "ab".repeat(32);
    for (const bad of [null, "x", good, sha256(good)]) assert.equal((await run(bad, sync)).status, 403);
    await newTicket(good);
    assert.equal((await run(sha256(good), sync)).status, 403, "the hash itself is no ticket");
    assert.deepEqual(await run(good, sync), { status: 200, json: { games: 1 } });
    assert.equal((await run(good, sync)).status, 403, "works once");
    assert.equal((await run(await newTicket("cd".repeat(32), seconds() - 1), sync)).status, 403, "too old");
    assert.equal((await run(await newTicket("ef".repeat(32)), { do: "lookup", league: "77" })).json.name, "Some League");
    assert.equal((await run(await newTicket("04".repeat(32)), { do: "teams", league: "77" })).json.teams.length, 2);
    assert.equal((await run(await newTicket("01".repeat(32)), { do: "sync", league: "7/../" })).status, 400);
    assert.equal((await run(await newTicket("02".repeat(32)), { do: "delete", league: "77" })).status, 404);
    assert.equal((await run(await newTicket("03".repeat(32)), sync, "GET")).status, 403);
    assert.deepEqual(pc.seen, [], "never passed on to the PC");
  } finally {
    await mf.dispose();
  }
});

test("calendar: the nightly update takes one league per run", async () => {
  const { mf, db, pc, site } = await calendarSetup();
  try {
    await db.prepare("INSERT INTO calendar_leagues (id, name) VALUES ('78', 'x'), ('79', 'y')").run();
    pc.sports = (url) => (url.searchParams.get("l") === "78" ? new Response("", { status: 429 }) : Response.json({ events: null }));
    const worker = await mf.getWorker();
    const night = Math.floor(Date.now() / 3600000) * 3600000;
    const run = async (minute) => {
      pc.asked.length = 0;
      await worker.scheduled({ scheduledTime: new Date(night + minute * 60000), cron: "*/3 3 * * *" });
      return [...new Set(pc.asked.map((p) => p.match(/(?:l|id)=(\d+)/)[1]))];
    };
    assert.deepEqual([await run(0), await run(3), await run(6)], [["77"], ["78"], ["79"]]);
    assert.deepEqual(await run(1), [], "all done; 78 was tried just now");
    // Not the real time of the tries: this must work at any minute of the hour.
    await db.prepare("UPDATE calendar_leagues SET tried = ?1").bind(night / 1000 + 60).run();
    assert.deepEqual(await run(10), ["78"], "another try later");
    assert.deepEqual(await run(70), ["77"], "the next night");
    // 77 still waits for the limit: nobody else asks meanwhile, unless it was cut off.
    const busy = (minute) => db.prepare("UPDATE calendar_leagues SET error = '', tried = ?1, synced = CASE id WHEN '77' THEN 0 ELSE ?1 END").bind(night / 1000 + minute * 60).run();
    await busy(120);
    assert.deepEqual(await run(123), [], "one at a time");
    assert.deepEqual(await run(136), ["77"], "cut off");
    await busy(120);
    assert.deepEqual(await run(180), ["77"], "also the next night");
    await site("active", "0");
    assert.deepEqual(await run(300), [], "hosting is off");
  } finally {
    await mf.dispose();
  }
});

test("calendar: works without its tables until the new only-phil ran", async () => {
  const { mf, call } = await adminSetup({ calendar: false });
  try {
    const friend = await loggedIn(mf);
    assert.deepEqual((await friend.call("/api/calendar")).json, { entries: [], games: [], free_days: [] });
    const r = await call("/admin/api/calendar");
    assert.equal(r.status, 503);
    assert.match(r.json.error, /isn't ready/);
    await (await mf.getWorker()).scheduled({ scheduledTime: new Date(), cron: "" });
    const run = await mf.dispatchFetch(`${SITE}/api/calendar/run`, { method: "POST", headers: { "x-only-phil-ticket": "ab".repeat(32) } });
    assert.equal(run.status, 503);
  } finally {
    await mf.dispose();
  }
});

test("calendar: asks at once, and goes on after the limit where it stopped", async () => {
  const { mf, db, pc, cal } = await calendarSetup();
  try {
    const answers = sportsDbWith([event(1, seconds() + 3600)]);
    const all = 1 + daysLeft() + 1; // next game, days, round
    let left = 5;
    pc.sports = (url) => (left-- > 0 ? answers(url) : new Response("", { status: 429 }));
    const r = await cal("/leagues/77/sync", {});
    assert.deepEqual([r.status, r.json.retry_after, r.json.answers, r.json.total, pc.asked.length], [429, 60, 5, all, 6]);
    left = 100;
    assert.deepEqual((await cal("/leagues/77/sync", {})).json, { games: 1 });
    assert.equal(pc.asked.length, all + 1, "only what was missing");
    await cal("/leagues/77/sync", {});
    assert.equal(pc.asked.length, 2 * all + 1, "a new update asks for everything");

    // What the team list got needs no second question.
    pc.asked.length = 0;
    await cal("/leagues/77/teams", {});
    await cal("/leagues/77/sync", {});
    assert.equal(new Set(pc.asked).size, pc.asked.length, "nothing twice");
    assert.ok(pc.asked.length > all);

    // At night nobody asks again: the run waits by itself.
    await db.prepare("UPDATE calendar_leagues SET tried = 0, synced = 0").run();
    left = 5;
    pc.sports = (url) => (left-- === 0 ? new Response("", { status: 429 }) : answers(url));
    await (await mf.getWorker()).scheduled({ scheduledTime: new Date(), cron: "*/3 3 * * *" });
    assert.ok((await cal("")).json.leagues[0].synced > 0);
  } finally {
    await mf.dispose();
  }
});

// ---------- Notifications ----------

const unix = (iso) => Date.parse(iso) / 1000;
const EVERY_MINUTE = "* * * * *";

/** A browser that can read its notifications. */
function device(name) {
  const keys = createECDH("prime256v1");
  keys.generateKeys();
  const auth = Buffer.alloc(16, name);
  const subscription = {
    endpoint: `https://fcm.googleapis.com/fcm/send/${name}`,
    p256dh: keys.getPublicKey("base64url"),
    auth: auth.toString("base64url"),
  };
  const read = (body) => {
    const salt = body.subarray(0, 16);
    const theirs = body.subarray(21, 86);
    const hkdf = (input, salt, info, n) => Buffer.from(hkdfSync("sha256", input, salt, info, n));
    const info = Buffer.concat([Buffer.from("WebPush: info\0"), keys.getPublicKey(), theirs]);
    const input = hkdf(keys.computeSecret(theirs), auth, info, 32);
    const key = hkdf(input, salt, "Content-Encoding: aes128gcm\0", 16);
    const aes = createDecipheriv("aes-128-gcm", key, hkdf(input, salt, "Content-Encoding: nonce\0", 12));
    aes.setAuthTag(body.subarray(-16));
    const text = Buffer.concat([aes.update(body.subarray(86, -16)), aes.final()]);
    assert.equal(text.at(-1), 2);
    return JSON.parse(text.subarray(0, -1).toString());
  };
  return { subscription, read };
}

/** A browser logged in to a new account. */
async function friend(mf, name) {
  const b = await loggedIn(mf);
  const r = await b.call("/api/account/create", { username: name, password: "pass1" });
  assert.equal(r.status, 200, r.text);
  return b;
}

test("notifications: one address per browser, choices per account", async () => {
  const { mf, db, pc } = await setup();
  const count = async () => (await db.prepare("SELECT COUNT(*) AS n FROM push_devices").first()).n;
  try {
    assert.equal((await browser(mf).call("/api/push")).status, 401);
    assert.equal((await (await loggedIn(mf)).call("/api/push")).status, 401, "needs an account");
    const b = await friend(mf, "Max");
    await db.prepare("INSERT INTO calendar_leagues (id, name) VALUES ('4391', 'NFL')").run();
    const { key, leagues, choices } = (await b.call("/api/push")).json;
    assert.deepEqual(leagues, [{ id: "4391", name: "NFL" }]);
    assert.deepEqual(choices, { live: true, reminders: true, muted: [], mine: false, mine_muted: [] });
    assert.equal((await b.call("/api/push")).json.key, key, "the key stays");
    assert.equal(Buffer.from(key, "base64url").length, 65);

    const { subscription, read } = device("a");
    assert.equal((await b.call("/api/push/test", {})).status, 400, "not on yet");
    for (const bad of [{ endpoint: "https://192.168.1.1/x" }, { p256dh: "AAAA" }, { p256dh: undefined }, { auth: "AAAA" }]) {
      assert.equal((await b.call("/api/push", { ...subscription, ...bad })).status, 400, JSON.stringify(bad));
    }
    // A browser that signs up with a new address every time.
    assert.equal((await b.call("/api/push", device("x").subscription)).status, 200);
    await db.prepare("UPDATE push_subscriptions SET reminded = 99").run();
    assert.equal((await b.call("/api/push", subscription)).status, 200);
    assert.equal((await b.call("/api/push", subscription)).status, 200);
    const rows = await db.prepare("SELECT endpoint, reminded FROM push_subscriptions").all();
    assert.deepEqual(rows.results, [{ endpoint: subscription.endpoint, reminded: 99 }]);

    // The same account on another device: same choices.
    await b.call("/api/push/choices", { live: false, reminders: true, muted: ["own", "x"] });
    const phone = await loggedIn(mf);
    await phone.call("/api/account/login", { username: "Max", password: "pass1" });
    assert.deepEqual((await phone.call("/api/push")).json.choices, { live: false, reminders: true, muted: ["own"], mine: false, mine_muted: [] });
    assert.equal((await phone.call("/api/push/test", {})).status, 400, "not on there");
    await phone.call("/api/push", device("phone").subscription);
    assert.equal(await count(), 2);
    await phone.call("/api/account/logout", {});
    assert.equal(await count(), 1, "logging out ends it");

    assert.equal((await b.call("/api/push/test", {})).status, 200);
    assert.match((await b.call("/api/push/test", {})).json.error, /few seconds/);
    assert.equal(pc.pushed.length, 1);
    const { headers, body } = pc.pushed[0];
    assert.equal(read(body).title, "It works");
    const [, signed, signature, k] = /^vapid t=([^.]+\.[^.]+)\.([^,]+), k=(.+)$/.exec(headers.get("authorization"));
    assert.equal(k, key);
    const point = Buffer.from(key, "base64url");
    const [x, y] = [point.subarray(1, 33), point.subarray(33)].map((p) => p.toString("base64url"));
    const verifier = { key: createPublicKey({ key: { kty: "EC", crv: "P-256", x, y }, format: "jwk" }), dsaEncoding: "ieee-p1363" };
    assert.ok(verify("sha256", Buffer.from(signed), verifier, Buffer.from(signature, "base64url")));
    assert.equal(JSON.parse(Buffer.from(signed.split(".")[1], "base64url")).aud, "https://fcm.googleapis.com");

    // The browser unsubscribed by itself: forgotten.
    await db.prepare("UPDATE push_subscriptions SET tested = 0").run();
    pc.push = () => 410;
    assert.equal((await b.call("/api/push/test", {})).status, 400);
    assert.equal(await count(), 0);
    await b.call("/api/push", subscription);
    assert.equal(await count(), 1);
    assert.equal((await b.call("/api/push/off", {})).status, 200);
    assert.equal(await count(), 0);
  } finally {
    await mf.dispose();
  }
});

test("reminders: a few each minute, everybody once, nothing for muted leagues", async () => {
  const { mf, db, pc } = await setup();
  try {
    const worker = await mf.getWorker();
    const run = () => worker.scheduled({ cron: EVERY_MINUTE });
    const t = Math.floor(Date.now() / 1000);
    await db.batch([
      db.prepare("INSERT INTO site (key, value) VALUES ('zone', 'Europe/Berlin')"),
      db.prepare("INSERT INTO calendar_leagues (id, name) VALUES ('1', 'NFL'), ('2', 'NBA')"),
      db
        .prepare(
          `INSERT INTO calendar_games (id, league_id, title, start, status) VALUES
           ('10', '1', 'A vs B', ?1, ''), ('11', '2', 'C vs D', ?1, ''), ('12', '2', 'off', ?1, 'cancelled'),
           ('13', '2', 'hidden', ?1, ''), ('14', '2', 'tomorrow', ?2, '')`,
        )
        .bind(t + 1200, t + 86400),
      db.prepare("INSERT INTO calendar_edits (game_id, hidden, at) VALUES ('13', 1, 1)"),
    ]);
    const devices = {};
    for (const name of ["a", "b", "c", "d", "e", "f"]) {
      devices[name] = device(name);
      const b = await friend(mf, `Friend ${name}`);
      assert.equal((await b.call("/api/push", devices[name].subscription)).status, 200);
      const muted = name === "a" ? ["1"] : name === "b" ? ["1", "2"] : [];
      if (muted.length) await b.call("/api/push/choices", { live: true, reminders: true, muted });
    }
    const gone = device("logged-out").subscription;
    await (await friend(mf, "Gone")).call("/api/push", gone);
    await db.prepare("UPDATE push_subscriptions SET session = 'x' WHERE endpoint = ?1").bind(gone.endpoint).run();

    await db.prepare("UPDATE site SET value = '0' WHERE key = 'active'").run();
    await run();
    assert.equal(pc.pushed.length, 0, "hosting is off");
    await db.prepare("UPDATE site SET value = '1' WHERE key = 'active'").run();
    for (let i = 0; i < 3; i++) await run();
    const got = Object.fromEntries(pc.pushed.map(({ path, body }) => [path.at(-1), devices[path.at(-1)].read(body)]));
    assert.equal(pc.pushed.length, 5, "everybody once");
    assert.deepEqual(Object.keys(got).sort(), ["a", "c", "d", "e", "f"]);
    assert.deepEqual(got.a, { title: "C vs D", body: "NBA", at: t + 1200, tag: `reminder-${t + 1200}` });
    assert.equal(got.c.title, "A vs B + C vs D");
    assert.ok(Number(pc.pushed[0].headers.get("ttl")) <= 1200);

    // Six due at once: five now, the rest a minute later.
    await db.prepare("UPDATE push_subscriptions SET reminded = 0").run();
    await db.prepare("DELETE FROM push_choices").run();
    pc.pushed.length = 0;
    await run();
    assert.equal(pc.pushed.length, 5);
    await run();
    assert.equal(pc.pushed.length, 6);

    // A stream-free day.
    await db.prepare("UPDATE push_subscriptions SET reminded = 0").run();
    const day = new Intl.DateTimeFormat("sv-SE", { timeZone: "Europe/Berlin" }).format((t + 1200) * 1000);
    await db.prepare("INSERT INTO calendar_free_days (day) VALUES (?1)").bind(day).run();
    await run();
    assert.equal(pc.pushed.length, 6);
  } finally {
    await mf.dispose();
  }
});

test("notifications before the new only-phil ran once", async () => {
  const { mf } = await setup({ calendar: false });
  try {
    await (await mf.getWorker()).scheduled({ cron: EVERY_MINUTE });
    const r = await (await friend(mf, "Max")).call("/api/push");
    assert.equal(r.status, 503);
    assert.match(r.json.error, /start the new only-phil/);
  } finally {
    await mf.dispose();
  }
});
