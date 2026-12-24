// Tests for the hosted-mode Worker, in Miniflare (the Workers runtime) with
// a local D1 that gets only-phil's real schema.
import { test } from "node:test";
import assert from "node:assert/strict";
import { createHash, createHmac, generateKeyPairSync, pbkdf2Sync, sign } from "node:crypto";
import { readFileSync } from "node:fs";
import { Miniflare } from "miniflare";

const dir = new URL("..", import.meta.url);
const vectors = JSON.parse(readFileSync(new URL("test-vectors.json", dir), "utf8"));
const schema = readFileSync(new URL("../../src/db/schema/001_init.sql", dir), "utf8");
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
const script = readFileSync(new URL("worker.js", dir), "utf8").replace(
  "const ASSETS = {};",
  `const ASSETS = ${JSON.stringify(assets)};`,
);
const SITE = "https://stream.example.com";
const sha256 = (text) => createHash("sha256").update(text).digest("hex");

/** A Worker with an empty database; `pc.on` says whether "the PC" answers. */
async function setup({ active = true } = {}) {
  const pc = { on: false, seen: [], keys: [], certsStatus: 200, certsAsked: 0 };
  const mf = new Miniflare({
    modules: true,
    script,
    compatibilityDate: "2025-09-01",
    d1Databases: ["DB"],
    outboundService: async (request) => {
      if (request.url === `${ISSUER}/cdn-cgi/access/certs`) {
        pc.certsAsked++;
        return new Response(JSON.stringify({ keys: pc.keys }), { status: pc.certsStatus });
      }
      pc.seen.push(`${request.method} ${new URL(request.url).pathname}`);
      if (!pc.on) return new Response("tunnel down", { status: 530 });
      return new Response(`PC: ${request.method} ${await request.text()}`);
    },
  });
  const db = await mf.getD1Database("DB");
  const statements = schema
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
      assert.deepEqual(Object.keys(JSON.parse(line.line)), ["k", "ts", "tz", "f", "t", "n"]);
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
    const before = await changes(db);
    assert.deepEqual((await call(`/admin/api/users/${jurgen}`, { method: "DELETE" })).json, { ok: true });
    assert.equal(await changes(db), before + 1);
    assert.equal((await stranger.call("/api/account")).status, 401);
    assert.equal((await anna.call("/api/account")).json.account, null);
    assert.equal((await max.call("/api/account")).json.account.username, "Max");
    assert.deepEqual([await count("accounts"), await count("logins"), await count("password_links"), await count("notices")], [1, 1, 0, 0]);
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
