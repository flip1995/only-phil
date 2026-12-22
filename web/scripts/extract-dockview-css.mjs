// dockview-core's npm package ships its stylesheet only inside the UMD bundle,
// where it is injected at runtime. The ES module build we use doesn't inject
// it, so we extract the CSS into src/generated/dockview.css before building.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const require = createRequire(import.meta.url);
const umd = readFileSync(require.resolve("dockview-core/dist/dockview-core.js"), "utf8");
const match = umd.match(/\.textContent = ("(?:[^"\\]|\\.)*")/);
if (!match) throw new Error("dockview stylesheet not found in dockview-core.js");
const css = JSON.parse(match[1]);
if (!css.includes(".dv-tabs-and-actions-container")) throw new Error("unexpected dockview stylesheet");

const out = resolve(dirname(fileURLToPath(import.meta.url)), "../src/generated/dockview.css");
mkdirSync(dirname(out), { recursive: true });
writeFileSync(out, css);
