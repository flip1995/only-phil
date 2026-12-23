// "only-phil Wrapped": the year in numbers, as full-screen story cards.
//
// All numbers come from only-phil's `/api/wrapped`, which sums up what the
// collector wrote on Phil's PC (see src/wrapped/). `?sample=1` shows made-up
// data, `?year=2026` another year. Nothing here talks to any other server.

import "./style.css";
import "./wrapped.css";
import { showLogin } from "./login";

type Session = { date: string; start: string; end: string; hours: number; label: string | null };
type Summary = {
  year: number;
  sample: boolean;
  hours: number;
  evenings: number;
  days: Record<string, number>;
  longest: Session | null;
  latest: { date: string; time: string } | null;
  weekday_hours: number[];
  favorite_weekday: string | null;
  hour_hours: number[];
  favorite_hour: number | null;
  top: { label: string; hours: number }[];
  peak: { date: string; viewers: number; names: string[]; label: string | null } | null;
  friend_hours: number;
  avg_viewers: number;
  people: { name: string; hours: number; evenings: number }[];
  most_loyal: { name: string; hours: number; evenings: number } | null;
  night_owl: { name: string; date: string; time: string } | null;
  relay_hours: number;
  relay_evenings: number;
  gb_direct: number;
  frames: number;
  first: string | null;
  last: string | null;
  unexpected_exits: number;
  most_generous: { name: string; total: number; count: number; top_recipient: string | null } | null;
};
/** The logged-in friend's own year (only sent to them). */
type You = {
  name: string;
  hours: number;
  evenings: number;
  favorite: { label: string; hours: number } | null;
  rank: number | null;
  of: number;
  latest: { date: string; time: string } | null;
  longest: Session | null;
  points: number;
  bets: number;
  won: number;
  biggest_win: { question: string; points: number } | null;
  boldest_bet: { question: string; points: number } | null;
  net: number;
  gifted: number;
  received: number;
};
type Response = { summary: Summary; you: You | null; years: number[]; button: boolean };

const app = document.getElementById("app")!;
const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<HTMLElementTagNameMap[K]> = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
}

const params = new URLSearchParams(location.search);

async function main() {
  const session = await fetch("/api/session").then((r) => r.json()).catch(() => ({}));
  if (session.authenticated) load();
  else showLogin(app, () => load(), "", "Show Wrapped");
}

async function load() {
  const query = new URLSearchParams();
  if (params.get("year")) query.set("year", params.get("year")!);
  if (params.get("sample")) query.set("sample", "1");
  const res = await fetch(`/api/wrapped?${query}`);
  if (res.status === 401) {
    showLogin(app, () => load(), "", "Show Wrapped");
    return;
  }
  const data: Response = await res.json();
  new Story(data).show();
}

// ---------- Formatting ----------

const number = (n: number, digits = 0) =>
  n.toLocaleString("en-US", { minimumFractionDigits: digits, maximumFractionDigits: digits });

function parseDate(iso: string): Date {
  const [y, m, d] = iso.split("-").map(Number);
  return new Date(y, m - 1, d);
}

const longDate = (iso: string) =>
  parseDate(iso).toLocaleDateString("en-GB", { weekday: "long", day: "numeric", month: "long" });
const shortDate = (iso: string) =>
  parseDate(iso).toLocaleDateString("en-GB", { day: "numeric", month: "short" });
const plural = (n: number, one: string, many = `${one}s`) => `${number(n)} ${n === 1 ? one : many}`;
const hoursText = (h: number) => (h >= 10 ? number(h) : number(h, 1));

function nameList(names: string[], others = 0): string {
  const all = others > 0 ? [...names, others === 1 ? "one more" : `${others} more`] : names;
  if (all.length <= 1) return all.join("");
  return `${all.slice(0, -1).join(", ")} and ${all[all.length - 1]}`;
}

/** A big number that counts up when its card shows. */
function bigNumber(value: number, digits = 0, unit = ""): HTMLElement {
  const span = el("span", { className: "count" }, number(reducedMotion ? value : 0, digits));
  span.dataset.value = String(value);
  span.dataset.digits = String(digits);
  return el("div", { className: "big" }, span, unit ? el("span", { className: "unit" }, unit) : "");
}

function countUp(root: HTMLElement) {
  for (const span of root.querySelectorAll<HTMLElement>(".count")) {
    const value = Number(span.dataset.value);
    const digits = Number(span.dataset.digits);
    if (reducedMotion) {
      span.textContent = number(value, digits);
      continue;
    }
    const started = performance.now();
    const step = (now: number) => {
      const t = Math.min(1, (now - started) / 1200);
      const eased = 1 - Math.pow(1 - t, 3);
      span.textContent = number(value * eased, digits);
      if (t < 1) requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  }
}

// ---------- Cards ----------

type Card = { kind: string; body: HTMLElement[] };

function card(kind: string, ...body: (HTMLElement | false | null | undefined)[]): Card {
  return { kind, body: body.filter((b): b is HTMLElement => !!b) };
}

const kicker = (text: string) => el("p", { className: "kicker" }, text);
const line = (text: string, className = "line") => el("p", { className }, text);

/** Bars: label, value text, share of the biggest. */
function bars(rows: { label: string; value: number; text: string }[], highlightFirst = true): HTMLElement {
  const max = Math.max(...rows.map((r) => r.value), 1);
  return el(
    "ol",
    { className: "bars" },
    ...rows.map((r, i) => {
      const fill = el("span", { className: "fill" });
      fill.style.setProperty("--share", `${Math.max(4, (r.value / max) * 100)}%`);
      fill.style.setProperty("--delay", `${i * 120}ms`);
      return el(
        "li",
        { className: i === 0 && highlightFirst ? "first" : "" },
        el("span", { className: "rank" }, `${i + 1}`),
        el("span", { className: "label" }, r.label),
        el("span", { className: "track" }, fill),
        el("span", { className: "value" }, r.text),
      );
    }),
  );
}

/** A GitHub-style calendar: one square per day, brighter = more hours. */
function heatmap(year: number, days: Record<string, number>): HTMLElement {
  const grid = el("div", { className: "heatmap" });
  const first = new Date(year, 0, 1);
  // Leading blanks so columns are weeks starting on Monday.
  const lead = (first.getDay() + 6) % 7;
  for (let i = 0; i < lead; i++) grid.append(el("span", { className: "blank" }));
  const max = Math.max(...Object.values(days), 1);
  for (let d = new Date(first); d.getFullYear() === year; d.setDate(d.getDate() + 1)) {
    const key = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
    const hours = days[key] ?? 0;
    const level = hours === 0 ? 0 : Math.min(4, 1 + Math.floor((hours / max) * 3.999));
    grid.append(el("span", { className: `l${level}`, title: hours ? `${shortDate(key)}: ${hoursText(hours)} h` : shortDate(key) }));
  }
  const months = el(
    "div",
    { className: "months" },
    ...["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].map((m) => el("span", {}, m)),
  );
  return el("div", { className: "calendar" }, grid, months);
}

function weekdayChart(hours: number[]): HTMLElement {
  // Monday first.
  const order = [1, 2, 3, 4, 5, 6, 0];
  const names = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
  const max = Math.max(...hours, 1);
  const best = hours.indexOf(Math.max(...hours));
  return el(
    "div",
    { className: "columns" },
    ...order.map((d, i) => {
      const bar = el("span", { className: "col" });
      bar.style.setProperty("--share", `${Math.max(3, (hours[d] / max) * 100)}%`);
      bar.style.setProperty("--delay", `${i * 80}ms`);
      return el("div", { className: d === best ? "best" : "" }, bar, el("small", {}, names[d]));
    }),
  );
}

const ordinal = (n: number) => {
  const tail = n % 100 >= 11 && n % 100 <= 13 ? "th" : ({ 1: "st", 2: "nd", 3: "rd" } as Record<number, string>)[n % 10] ?? "th";
  return `${n}${tail}`;
};
const signed = (n: number) => `${n > 0 ? "+" : n < 0 ? "−" : ""}${number(Math.abs(n))}`;

/** "Your year" and "Your points": only for the friend logged in to an account. */
function yourCards(you: You, year: number): Card[] {
  const out: Card[] = [];
  if (you.hours > 0) {
    out.push(
      card(
        "you",
        kicker(`Your ${year}, ${you.name}`),
        bigNumber(you.hours, you.hours >= 10 ? 0 : 1, "hours watched"),
        line(
          `On ${plural(you.evenings, "evening")}${you.rank ? `: ${ordinal(you.rank)} of ${plural(you.of, "friend")} with an account` : ""}.`,
        ),
        you.favorite ? line(`Your favorite: ${you.favorite.label} (${hoursText(you.favorite.hours)} h).`, "hint") : null,
        you.longest
          ? line(`Longest stretch: ${hoursText(you.longest.hours)} h on ${shortDate(you.longest.date)}, ${you.longest.start}–${you.longest.end}.`, "hint")
          : null,
        you.latest ? line(`Latest night: still watching at ${you.latest.time} (${shortDate(you.latest.date)}).`, "hint") : null,
      ),
    );
  }
  if (you.points > 0 || you.bets > 0 || you.gifted > 0 || you.received > 0) {
    out.push(
      card(
        "points",
        kicker("Your points"),
        bigNumber(you.points, 0, "★ earned"),
        you.bets > 0
          ? line(`${plural(you.bets, "prediction")} played, ${number(you.won)} won · ${signed(you.net)} ★ overall.`)
          : line("No predictions played yet. Next year?"),
        you.biggest_win ? line(`Best call: +${number(you.biggest_win.points)} ★ on "${you.biggest_win.question}"`, "hint") : null,
        you.boldest_bet ? line(`Boldest bet: ${number(you.boldest_bet.points)} ★ on "${you.boldest_bet.question}"`, "hint") : null,
        you.gifted > 0 || you.received > 0
          ? line(`Gifts: ${number(you.gifted)} ★ given, ${number(you.received)} ★ received.`, "hint")
          : null,
      ),
    );
  }
  return out;
}

function cards(s: Summary, you: You | null): Card[] {
  const out: Card[] = [];
  out.push(
    card(
      "intro",
      el("img", { className: "wordmark", src: "/wordmark.svg", alt: "OnlyPhil" }),
      el("h1", {}, "Wrapped ", el("span", { className: "accent" }, String(s.year))),
      line(you ? `Hi ${you.name}! Phil's year of streaming, and yours.` : "Phil's year of streaming, in numbers."),
      s.sample ? line("Preview with made-up data", "badge-sample") : null,
      line("Tap, swipe or press → to start", "hint"),
    ),
  );
  if (s.evenings === 0) {
    out.push(
      card(
        "empty",
        kicker(String(s.year)),
        el("h2", {}, `Nothing streamed yet in ${s.year}.`),
        line("Wrapped fills up as Phil streams. Come back later!"),
      ),
    );
    return out;
  }
  const days = s.hours / 24;
  out.push(
    card(
      "hours",
      kicker("This year, Phil streamed"),
      bigNumber(s.hours, s.hours >= 10 ? 0 : 1, "hours"),
      line(
        days >= 1
          ? `That's ${number(days, 1)} days of non-stop streaming.`
          : `That's about ${plural(Math.max(1, Math.round(s.hours / 2)), "movie")} back to back.`,
      ),
    ),
  );
  out.push(
    card(
      "evenings",
      kicker("Spread over"),
      bigNumber(s.evenings, 0, s.evenings === 1 ? "evening" : "evenings"),
      heatmap(s.year, s.days),
      s.first && s.last ? line(`First on ${shortDate(s.first)}, last on ${shortDate(s.last)}.`, "hint") : null,
    ),
  );
  if (s.longest) {
    const l = s.longest;
    out.push(
      card(
        "marathon",
        kicker("The longest marathon"),
        bigNumber(l.hours, 1, "hours"),
        line(`${longDate(l.date)}, ${l.start}–${l.end}${l.label ? ` · ${l.label}` : ""}`),
        s.latest ? line(`Latest night: still going at ${s.latest.time} (${shortDate(s.latest.date)}).`, "hint") : null,
      ),
    );
  }
  if (s.favorite_weekday) {
    out.push(
      card(
        "rhythm",
        kicker("Favorite day"),
        el("h2", { className: "gradient" }, s.favorite_weekday),
        weekdayChart(s.weekday_hours),
        s.favorite_hour !== null
          ? line(`Prime time: ${String(s.favorite_hour).padStart(2, "0")}:00`, "hint")
          : null,
      ),
    );
  }
  if (s.top.length) {
    out.push(
      card(
        "top",
        kicker("Top streams"),
        el("h2", {}, s.top[0].label),
        bars(s.top.map((t) => ({ label: t.label, value: t.hours, text: `${hoursText(t.hours)} h` }))),
      ),
    );
  }
  if (s.peak) {
    const p = s.peak;
    const others = Math.max(0, p.viewers - p.names.length);
    out.push(
      card(
        "peak",
        kicker("Peak night"),
        bigNumber(p.viewers, 0, p.viewers === 1 ? "friend at once" : "friends at once"),
        line(`${longDate(p.date)}${p.label ? ` · ${p.label}` : ""}`),
        p.names.length ? line(nameList(p.names, others), "names") : null,
      ),
    );
  }
  if (s.friend_hours > 0) {
    out.push(
      card(
        "audience",
        kicker("Together, friends watched"),
        bigNumber(s.friend_hours, s.friend_hours >= 10 ? 0 : 1, "hours"),
        line(`On average ${number(s.avg_viewers, 1)} ${s.avg_viewers === 1 ? "friend" : "friends"} were watching.`),
      ),
    );
  }
  if (s.people.length) {
    out.push(
      card(
        "people",
        kicker("Front row"),
        el("h2", {}, s.people[0].name),
        bars(
          s.people.slice(0, 5).map((p) => ({ label: p.name, value: p.hours, text: `${hoursText(p.hours)} h` })),
        ),
        s.most_loyal
          ? line(`Most loyal: ${s.most_loyal.name}, there on ${plural(s.most_loyal.evenings, "evening")}.`, "hint")
          : null,
        s.night_owl ? line(`Night owl: ${s.night_owl.name}, still watching at ${s.night_owl.time}.`, "hint") : null,
      ),
    );
  }
  if (s.most_generous) {
    const g = s.most_generous;
    out.push(
      card(
        "generous",
        kicker("Most generous"),
        el("h2", {}, g.name),
        line(`${number(g.total)} ★ given away in ${plural(g.count, "gift")}.`),
        g.top_recipient ? line(`Lucky ${g.top_recipient} got the most of it.`, "hint") : null,
      ),
    );
  }
  if (s.relay_evenings > 0) {
    out.push(
      card(
        "relay",
        kicker("Rescued by the relay"),
        bigNumber(s.relay_evenings, 0, s.relay_evenings === 1 ? "evening" : "evenings"),
        line(
          `Friends without IPv6 watched ${hoursText(s.relay_hours)} hours through Cloudflare's relay instead of missing out.`,
        ),
      ),
    );
  }
  if (s.gb_direct > 0 || s.frames > 0) {
    out.push(
      card(
        "data",
        kicker("Straight from Phil's PC"),
        bigNumber(s.gb_direct, s.gb_direct >= 10 ? 0 : 1, "GB"),
        s.frames > 0 ? line(`${number(s.frames)} frames encoded along the way.`) : null,
      ),
    );
  }
  if (s.unexpected_exits > 0) {
    out.push(
      card(
        "crashes",
        kicker("Bloopers"),
        bigNumber(s.unexpected_exits, 0, s.unexpected_exits === 1 ? "crash" : "crashes"),
        line("only-phil fell over now and then. It got back up every time."),
      ),
    );
  }
  // Your own year comes right before the summary.
  if (you) out.push(...yourCards(you, s.year));
  out.push(summaryCard(s, you));
  return out;
}

// ---------- Summary image ----------

function summaryCard(s: Summary, you: You | null): Card {
  const canvas = el("canvas", { className: "share" });
  const download = el("button", { className: "primary" }, "Download as image");
  download.addEventListener("click", () => {
    const a = el("a", { href: canvas.toDataURL("image/png"), download: `only-phil-wrapped-${s.year}.png` });
    a.click();
  });
  void drawSummary(canvas, s, you);
  return card("summary", kicker("That was " + s.year), canvas, download);
}

async function drawSummary(canvas: HTMLCanvasElement, s: Summary, you: You | null) {
  const W = 1080;
  const H = 1350;
  canvas.width = W;
  canvas.height = H;
  const ctx = canvas.getContext("2d")!;
  const bg = ctx.createLinearGradient(0, 0, W, H);
  bg.addColorStop(0, "#0b1a2a");
  bg.addColorStop(1, "#0f1115");
  ctx.fillStyle = bg;
  ctx.fillRect(0, 0, W, H);
  const glow = ctx.createRadialGradient(W * 0.85, H * 0.1, 0, W * 0.85, H * 0.1, W * 0.8);
  glow.addColorStop(0, "rgba(0,175,240,0.35)");
  glow.addColorStop(1, "rgba(0,175,240,0)");
  ctx.fillStyle = glow;
  ctx.fillRect(0, 0, W, H);

  const logo = new Image();
  logo.src = "/wordmark.svg";
  await logo.decode().catch(() => undefined);
  if (logo.naturalWidth) {
    const h = 110;
    ctx.drawImage(logo, 90, 90, (logo.naturalWidth / logo.naturalHeight) * h, h);
  }
  const font = (size: number, weight = 700) =>
    `${weight} ${size}px system-ui, -apple-system, "Segoe UI", Roboto, sans-serif`;
  ctx.fillStyle = "#e7e9ee";
  ctx.font = font(64, 800);
  ctx.fillText(`Wrapped ${s.year}`, 90, 290);
  if (s.sample) {
    ctx.fillStyle = "#f0c050";
    ctx.font = font(30, 600);
    ctx.fillText("Preview with made-up data", 90, 340);
  }

  const stats: [string, string][] = [
    [hoursText(s.hours), "hours streamed"],
    [number(s.evenings), s.evenings === 1 ? "evening" : "evenings"],
    [s.peak ? number(s.peak.viewers) : "0", "friends at peak"],
    [hoursText(s.friend_hours), "friend-hours watched"],
  ];
  stats.forEach(([value, label], i) => {
    const x = 90 + (i % 2) * 470;
    const y = 470 + Math.floor(i / 2) * 210;
    const grad = ctx.createLinearGradient(x, y - 110, x + 300, y);
    grad.addColorStop(0, "#00AFF0");
    grad.addColorStop(1, "#008CCF");
    ctx.fillStyle = grad;
    ctx.font = font(120, 800);
    ctx.fillText(value, x, y);
    ctx.fillStyle = "#9aa1ae";
    ctx.font = font(34, 500);
    ctx.fillText(label, x, y + 50);
  });

  let y = 930;
  ctx.fillStyle = "#e7e9ee";
  ctx.font = font(40, 700);
  ctx.fillText("Top streams", 90, y);
  y += 30;
  const max = Math.max(...s.top.map((t) => t.hours), 1);
  s.top.slice(0, 3).forEach((t, i) => {
    y += 70;
    ctx.fillStyle = "#1f232c";
    roundRect(ctx, 90, y - 42, 900, 56, 12);
    ctx.fill();
    ctx.fillStyle = i === 0 ? "#00AFF0" : "#008CCF";
    roundRect(ctx, 90, y - 42, Math.max(60, (t.hours / max) * 900), 56, 12);
    ctx.fill();
    ctx.fillStyle = "#0b0d12";
    ctx.font = font(30, 700);
    ctx.fillText(`${i + 1}. ${clip(ctx, t.label, 620)}`, 110, y - 4);
    ctx.fillStyle = "#e7e9ee";
    ctx.textAlign = "right";
    ctx.fillText(`${hoursText(t.hours)} h`, 970, y - 4);
    ctx.textAlign = "left";
  });
  ctx.fillStyle = "#9aa1ae";
  ctx.font = font(28, 500);
  const owl = s.most_loyal ? `Most loyal: ${s.most_loyal.name}` : "";
  ctx.fillText(owl, 90, H - 80);
  if (you) {
    // "You: 42 h · #2 · +3,400 ★"
    const parts = [`${hoursText(you.hours)} h`];
    if (you.rank) parts.push(`#${you.rank}`);
    if (you.bets > 0) parts.push(`${signed(you.net)} ★`);
    else if (you.points > 0) parts.push(`${number(you.points)} ★`);
    ctx.fillStyle = "#00AFF0";
    ctx.font = font(34, 700);
    ctx.textAlign = "right";
    ctx.fillText(clip(ctx, `${you.name}: ${parts.join(" · ")}`, 560), W - 90, H - 80);
    ctx.textAlign = "left";
  }
}

function roundRect(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number) {
  ctx.beginPath();
  ctx.roundRect(x, y, w, h, r);
}

function clip(ctx: CanvasRenderingContext2D, text: string, width: number): string {
  if (ctx.measureText(text).width <= width) return text;
  let t = text;
  while (t.length > 1 && ctx.measureText(`${t}…`).width > width) t = t.slice(0, -1);
  return `${t}…`;
}

// ---------- The story ----------

class Story {
  private index = 0;
  private cards: Card[];
  private stage = el("main", { className: "stage" });
  private dots = el("div", { className: "progress" });

  constructor(private data: Response) {
    this.cards = cards(data.summary, data.you);
  }

  show() {
    const s = this.data.summary;
    const years = el(
      "select",
      { className: "year", title: "Year" },
      ...this.data.years.map((y) => el("option", { value: String(y), selected: y === s.year }, String(y))),
    );
    years.addEventListener("change", () => {
      params.set("year", years.value);
      history.replaceState(null, "", `?${params}`);
      load();
    });
    const back = el("button", { className: "nav prev", title: "Back (←)" }, "‹");
    const next = el("button", { className: "nav next", title: "Next (→)" }, "›");
    back.addEventListener("click", (e) => {
      e.stopPropagation();
      this.go(this.index - 1);
    });
    next.addEventListener("click", (e) => {
      e.stopPropagation();
      this.go(this.index + 1);
    });
    const root = el(
      "div",
      { className: "wrapped" },
      el("header", {}, this.dots, el("div", { className: "head-row" }, el("span", { className: "brand" }, "Wrapped"), years)),
      this.stage,
      back,
      next,
    );
    app.replaceChildren(root);
    // Tap the right two thirds to go on, the left third to go back.
    this.stage.addEventListener("click", (e) => {
      if ((e.target as HTMLElement).closest("button, a, select, canvas")) return;
      const left = e.clientX < window.innerWidth / 3;
      this.go(this.index + (left ? -1 : 1));
    });
    let touchX: number | undefined;
    this.stage.addEventListener("touchstart", (e) => (touchX = e.touches[0].clientX), { passive: true });
    this.stage.addEventListener(
      "touchend",
      (e) => {
        if (touchX === undefined) return;
        const dx = e.changedTouches[0].clientX - touchX;
        touchX = undefined;
        if (Math.abs(dx) > 50) {
          e.preventDefault();
          this.go(this.index + (dx < 0 ? 1 : -1));
        }
      },
      { passive: false },
    );
    document.onkeydown = (e) => {
      if ((e.target as HTMLElement).closest("select, input")) return;
      if (e.key === "ArrowRight" || e.key === " " || e.key === "Enter") this.go(this.index + 1);
      if (e.key === "ArrowLeft") this.go(this.index - 1);
    };
    this.go(0);
  }

  private go(index: number) {
    this.index = Math.max(0, Math.min(this.cards.length - 1, index));
    const c = this.cards[this.index];
    const section = el("section", { className: `slide slide-${c.kind}` }, ...c.body);
    this.stage.replaceChildren(section);
    this.stage.dataset.kind = c.kind;
    this.dots.replaceChildren(
      ...this.cards.map((_, i) => el("span", { className: i < this.index ? "done" : i === this.index ? "now" : "" })),
    );
    countUp(section);
  }
}

main();
