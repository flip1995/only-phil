// Where Cloudflare starts the Worker. Everything it decides is in Rust
// (../src); this passes requests to the PC, and the rest to Rust.
//
// It runs on the site's address (route `host/*`; `host/api/ws*` goes straight
// to the PC).

import wasm from "./rust_bg.wasm";
import { __wbg_reset_state, always_ours, handle, initSync, scheduled } from "./rust.js";
import { file, inRust } from "./host.js";
import { warmUp } from "./warmup.js";

initSync({ module: wasm });

const PASS_THROUGH_FAILED = [502, 503, 504, 530];
const HEADERS = ["cf-access-jwt-assertion", "cf-connecting-ip", "content-type", "cookie", "origin", "x-only-phil-ticket"];

const run = (work) => inRust(work, __wbg_reset_state);
await warmUp(run, { handle, scheduled });

async function answer(request, db) {
  const { method } = request;
  const { origin, pathname: path, search: query } = new URL(request.url);
  const headers = Object.fromEntries(HEADERS.map((name) => [name, request.headers.get(name) ?? ""]));
  const body = method === "GET" || method === "HEAD" ? "" : await request.text();
  const [status, pairs, text, isFile] = await run(() => handle(db, JSON.stringify({ method, origin, path, query, headers, body })));
  const response = new Response(isFile ? file(text) : text || null, { status });
  response.headers.delete("content-type");
  for (let i = 0; i < pairs.length; i += 2) response.headers.append(pairs[i], pairs[i + 1]);
  return response;
}

export default {
  async fetch(request, env, ctx) {
    let ours = request;
    if (!(await run(() => always_ours(new URL(request.url).pathname)))) {
      // Keep the body for answering here if the PC can't.
      if (request.method !== "GET" && request.method !== "HEAD") ours = request.clone();
      try {
        const response = await fetch(request);
        // 530: the tunnel is down; 502-504: only-phil isn't answering.
        if (!PASS_THROUGH_FAILED.includes(response.status)) return response;
      } catch {
        // Unreachable: answer here.
      }
    }
    const work = answer(ours, env.DB);
    // Finish changes even if the page is closed meanwhile.
    ctx.waitUntil(work.catch(() => undefined));
    return work;
  },
  scheduled: (controller, env) => run(() => scheduled(env.DB, controller.cron, controller.scheduledTime)),
};
