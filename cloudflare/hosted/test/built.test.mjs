// The script as only-phil uploads it (pages built in): it must load in the
// Workers runtime and serve the real pages.
import { test } from "node:test";
import assert from "node:assert/strict";
import { Miniflare } from "miniflare";
import { workerModules } from "./modules.mjs";

test("the uploaded script serves the real pages", async () => {
  const modules = workerModules();
  let log = "";
  const mf = new Miniflare({
    // Says whether the dry run at the start got through.
    modules: modules.map((m) => (m.path === "warmup.js" ? { ...m, contents: `${m.contents}\nconst from = warmUp;\nexport { logged as warmUp };\nasync function logged(...all) {\n  await from(...all);\n  console.log("warmed up");\n}\n`.replace("export async function warmUp", "async function warmUp") } : m)),
    handleRuntimeStdio: (out, err) => [out, err].forEach((s) => s.on("data", (d) => (log += d))),
    compatibilityDate: "2025-09-01",
    d1Databases: ["DB"],
    outboundService: () => new Response("down", { status: 530 }),
  });
  try {
    const db = await mf.getD1Database("DB");
    await db.prepare("CREATE TABLE site (key TEXT PRIMARY KEY, value TEXT NOT NULL)").run();
    await db.prepare("INSERT INTO site VALUES ('active', '1')").run();
    const index = await mf.dispatchFetch("https://stream.example.com/");
    const html = await index.text();
    assert.equal(index.status, 200);
    assert.match(log, /warmed up/);
    assert.doesNotMatch(log, /warm-up:/);
    assert.match(html, /https:\/\/stream\.example\.com\/preview\.png/);
    const script = html.match(/src="(\/assets\/viewer-[^"]+\.js)"/)[1];
    const js = await mf.dispatchFetch(`https://stream.example.com${script}`);
    assert.equal(js.status, 200);
    assert.match(js.headers.get("content-type"), /javascript/);
    assert.ok((await js.text()).length > 100_000);
    const png = await mf.dispatchFetch("https://stream.example.com/preview.png");
    assert.deepEqual([...new Uint8Array(await png.arrayBuffer()).slice(0, 4)], [0x89, 0x50, 0x4e, 0x47]);
    assert.equal((await mf.dispatchFetch("https://stream.example.com/control.html")).status, 404);
    // The admin page is in the script, but not without its login.
    assert.equal((await mf.dispatchFetch("https://stream.example.com/admin.html")).status, 404);
    assert.equal((await mf.dispatchFetch("https://stream.example.com/admin")).status, 503, "not set up");
    assert.match(modules.find((m) => m.path === "build.js").contents, /"\/admin\.html":\[/);
  } finally {
    await mf.dispose();
  }
});
