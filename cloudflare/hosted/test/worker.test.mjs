// Tests for the hosted-mode Worker, in Miniflare (the Workers runtime) with
// a local D1 that gets only-phil's real schema.
import { test } from "node:test";
import assert from "node:assert/strict";
import { createHash, pbkdf2Sync } from "node:crypto";
import { readFileSync } from "node:fs";
import { Miniflare } from "miniflare";

const dir = new URL("..", import.meta.url);
const vectors = JSON.parse(readFileSync(new URL("test-vectors.json", dir), "utf8"));
const schema = readFileSync(new URL("../../src/db/schema/001_init.sql", dir), "utf8");
const b64 = (text) => Buffer.from(text).toString("base64");
const assets = {
  "/index.html": ["text/html", b64("<html><meta content='__SITE__/preview.png'></html>")],
  "/wrapped.html": ["text/html", b64("<html>wrapped</html>")],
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
  const pc = { on: false, seen: [] };
  const mf = new Miniflare({
    modules: true,
    script,
    compatibilityDate: "2025-09-01",
    d1Databases: ["DB"],
    outboundService: async (request) => {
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
