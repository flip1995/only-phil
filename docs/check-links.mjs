// Checks the built book: every link inside it must lead to a page, and every
// #anchor to a heading there. Run after `mdbook build docs`.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";

const book = join(import.meta.dirname, "book");
const pages = readdirSync(book, { recursive: true })
  .filter((f) => f.endsWith(".html") && !["print.html", "404.html", "toc.html"].includes(f))
  .map((f) => join(book, f));
const ids = new Map();
const idsOf = (file) => {
  if (!ids.has(file)) ids.set(file, new Set([...readFileSync(file, "utf8").matchAll(/\bid="([^"]+)"/g)].map((m) => m[1])));
  return ids.get(file);
};

let links = 0;
const broken = [];
for (const page of pages) {
  const main = readFileSync(page, "utf8").match(/<main>([\s\S]*?)<\/main>/)?.[1] ?? "";
  for (const [, href] of main.matchAll(/<a\b[^>]*\bhref="([^"]+)"/g)) {
    if (/^[a-z]+:/i.test(href)) continue;
    links++;
    const [path, anchor] = href.split("#");
    const target = path ? resolve(dirname(page), decodeURIComponent(path)) : page;
    if (!existsSync(target)) broken.push(`${relative(book, page)}: ${href} (no such page)`);
    else if (anchor && !idsOf(target).has(decodeURIComponent(anchor))) broken.push(`${relative(book, page)}: ${href} (no such heading)`);
  }
}
if (!pages.length || !links) broken.push("no pages or links found: is the book built?");
console.log(`${pages.length} pages, ${links} links inside the book, ${broken.length} broken`);
for (const b of broken) console.error(b);
process.exit(broken.length ? 1 : 0);
