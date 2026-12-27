// The Worker's modules for Miniflare, the entry first.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const BUILT = fileURLToPath(new URL("../build", import.meta.url));

/** `changes`: by module name, its new code or a function that changes it. */
export function workerModules(changes = {}) {
  if (!existsSync(BUILT)) throw new Error("Build the Worker first: cargo test write_worker -- --ignored");
  const names = readdirSync(BUILT);
  names.sort((a, b) => (b === "worker.js") - (a === "worker.js"));
  return names.map((path) => {
    const contents = readFileSync(`${BUILT}/${path}`);
    if (path.endsWith(".wasm")) return { type: "CompiledWasm", path, contents };
    const code = contents.toString();
    const change = changes[path.slice(0, -3)];
    return { type: "ESModule", path, contents: typeof change === "function" ? change(code) : (change ?? code) };
  });
}
