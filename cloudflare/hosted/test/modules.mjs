// The Worker's modules for Miniflare, the entry first.
import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const SRC = fileURLToPath(new URL("../src", import.meta.url));

/** `changes`: by module name, its new code or a function that changes it. */
export function workerModules(changes = {}, dir = SRC) {
  const names = readdirSync(dir).filter((f) => f.endsWith(".js"));
  names.sort((a, b) => (b === "worker.js") - (a === "worker.js"));
  return names.map((path) => {
    const code = readFileSync(`${dir}/${path}`, "utf8");
    const change = changes[path.slice(0, -3)];
    return { type: "ESModule", path, contents: typeof change === "function" ? change(code) : (change ?? code) };
  });
}
