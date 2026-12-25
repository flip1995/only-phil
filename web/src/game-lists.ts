// Lists of friends' accounts, predictions and gifts, for the control panel
// (dashboard-game.ts) and the online admin page (admin.ts).

import { dateTimeText } from "./dates";

export type Bet = { user: string; answer: number; amount: number };
export type Prediction = {
  id: number;
  question: string;
  answers: string[];
  creator: string | null;
  state: "open" | "locked" | "resolved" | "cancelled" | "refunded";
  winner: number | null;
  bets: Bet[];
  payouts: { user: string; got: number }[];
  shortfalls: { user: string; missing: number }[];
  created: number;
  ended: number | null;
  pot: number;
  pools: [number, number][];
};
export type User = {
  username: string;
  points: number;
  blocked: boolean;
  opted_out: boolean;
  created: number;
  /** Watching now (only the PC knows). */
  online?: boolean;
  /** Whether the account can log in (admin page only). */
  has_password?: boolean;
};

/** `dashboard`: given (or with `taken`, taken away) with Give. */
export type Gift = {
  from: string;
  to: string;
  amount: number;
  message?: string;
  at: number;
  dashboard?: boolean;
  taken?: boolean;
};

export function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<HTMLElementTagNameMap[K]> = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
}

export async function api<T>(method: string, path: string, body?: unknown): Promise<T> {
  const res = await fetch(path, {
    method,
    headers: { "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error ?? `${res.status} ${res.statusText}`);
  return data as T;
}

export const stars = (n: number) => `${n.toLocaleString("en-US")}\u00a0★`;
export const when = (unix: number | null) => (unix ? dateTimeText(unix * 1000) : "");
export const STATE_TEXT: Record<Prediction["state"], string> = {
  open: "open",
  locked: "betting closed",
  resolved: "resolved",
  cancelled: "cancelled",
  refunded: "refunded",
};
export const STATE_KIND: Record<Prediction["state"], string> = {
  open: "ok",
  locked: "warn",
  resolved: "info",
  cancelled: "warn",
  refunded: "error",
};

export function pools(p: Prediction): HTMLElement {
  return el(
    "div",
    { className: "game-pools" },
    ...p.answers.map((answer, i) => {
      const [points, bettors] = p.pools[i] ?? [0, 0];
      const share = p.pot ? Math.round((points / p.pot) * 100) : 0;
      const fill = el("span", { className: "fill" });
      fill.style.width = `${share}%`;
      return el(
        "div",
        { className: `game-pool${p.winner === i ? " winner" : ""}` },
        el("span", {}, answer),
        el("span", { className: "hint" }, `${stars(points)} · ${bettors} · ${share}%`),
        el("span", { className: "bar" }, fill),
      );
    }),
  );
}

/** One prediction with its bets, to fold out. Without `refund`: only to read. */
export function historyRow(p: Prediction, open: boolean, refund?: (p: Prediction) => void): HTMLElement {
  const winner = p.winner !== null ? p.answers[p.winner] : null;
  const summary = el(
    "summary",
    {},
    el("span", { className: "game-q" }, p.question),
    el("span", { className: `badge ${STATE_KIND[p.state]}` }, STATE_TEXT[p.state]),
    el(
      "span",
      { className: "hint" },
      ` ${p.creator ?? "you"} · ${winner ? `won: ${winner} · ` : ""}pot ${stars(p.pot)} · ${p.bets.length} ${p.bets.length === 1 ? "bettor" : "bettors"} · ${when(p.ended ?? p.created)}`,
    ),
  );
  const got = (user: string) => p.payouts.find((x) => x.user === user)?.got ?? 0;
  const table = el(
    "table",
    { className: "game-bets" },
    el("tr", {}, el("th", {}, "Friend"), el("th", {}, "Answer"), el("th", {}, "Bet"), el("th", {}, "Got back")),
    ...p.bets.map((b) =>
      el(
        "tr",
        {},
        el("td", {}, b.user),
        el("td", {}, p.answers[b.answer] ?? "?"),
        el("td", {}, stars(b.amount)),
        el("td", {}, p.state === "refunded" ? `${stars(got(b.user))} (undone)` : stars(got(b.user))),
      ),
    ),
  );
  const parts: HTMLElement[] = [summary, pools(p)];
  if (p.bets.length) parts.push(table);
  if (p.shortfalls.length) {
    parts.push(
      el(
        "p",
        { className: "error" },
        `Couldn't take back all winnings (already spent): ${p.shortfalls.map((s) => `${s.user} ${stars(s.missing)}`).join(", ")}.`,
      ),
    );
  }
  if (p.state === "resolved" && refund) {
    const button = el(
      "button",
      { className: "danger", title: "Stakes back, winnings taken back: everybody ends as if they never bet" },
      "Refund",
    );
    button.addEventListener("click", () => {
      if (
        confirm(
          `Undo "${p.question}"? Everybody gets their stake back and winners lose their winnings (never below 0). This can't be undone.`,
        )
      ) {
        refund(p);
      }
    });
    parts.push(el("div", { className: "row" }, button));
  }
  const row = el("details", { className: "game-history-row", open }, ...parts);
  row.dataset.id = String(p.id);
  return row;
}

/** The newest gifts (all of them are kept). */
const GIFTS_SHOWN = 50;

/** `total`: how many there are, if `gifts` has only the newest. */
export function showGifts(giftsList: HTMLElement, gifts: Gift[], total = gifts.length) {
  if (!gifts.length) {
    giftsList.replaceChildren(el("p", { className: "hint" }, "No gifts yet."));
    return;
  }
  giftsList.replaceChildren(
    el(
      "table",
      { className: "game-users game-gifts" },
      el("tr", {}, el("th", {}, "When"), el("th", {}, "From → to"), el("th", {}, "Points"), el("th", {}, "Message")),
      ...gifts.slice(0, GIFTS_SHOWN).map((g) =>
        el(
          "tr",
          {},
          el("td", { className: "hint" }, when(g.at)),
          el(
            "td",
            {},
            g.dashboard ? el("span", { className: "hint" }, "Dashboard") : g.from,
            ` → ${g.to}`,
          ),
          el("td", {}, g.dashboard ? `${g.taken ? "−" : "+"}${stars(g.amount)}` : stars(g.amount)),
          el("td", {}, g.message ?? ""),
        ),
      ),
    ),
    ...(total > GIFTS_SHOWN
      ? [el("p", { className: "hint" }, `${total - GIFTS_SHOWN} older gifts not shown.`)]
      : []),
  );
}

/** `root`: where the API is ("/api" or "/admin/api"); `done` runs after every
 * action, with the error if it failed; `changed`: reload the lists. */
export type UserActions = { root: string; done: (error: string, changed: boolean) => void };

export function showUsers(usersList: HTMLElement, users: User[], actions: UserActions) {
  if (!users.length) {
    usersList.replaceChildren(el("p", { className: "hint" }, "No accounts yet."));
    return;
  }
  usersList.replaceChildren(
    el(
      "table",
      { className: "game-users" },
      el("tr", {}, el("th", {}, "Name"), el("th", {}, "Points"), el("th", {}, "May predict"), el("th", {}, "")),
      ...users.map((u) => userRow(u, actions)),
    ),
  );
}

function userRow(u: User, { root, done }: UserActions): HTMLElement {
  const path = `${root}/users/${encodeURIComponent(u.username)}`;
  const act = async (method: string, sub: string, body?: unknown) => {
    try {
      await api(method, `${path}${sub}`, body);
      done("", true);
    } catch (err) {
      done((err as Error).message, true);
    }
  };
  const mayAsk = el("input", {
    type: "checkbox",
    checked: !u.blocked,
    title: "Untick to stop this friend from starting predictions",
  });
  mayAsk.addEventListener("change", () =>
    act("POST", "/blocked", { blocked: !mayAsk.checked }),
  );
  // The friend sets their password themselves; Phil only passes on the link.
  const password = el(
    "button",
    { title: "A one-time link (7 days) with which this friend sets a new password. Also for a forgotten password." },
    "Password link",
  );
  password.addEventListener("click", async () => {
    try {
      const made = await api<{ link: string | null; path: string }>("POST", `${path}/password-link`, {});
      const full = made.link ?? `https://<your site>${made.path}`;
      await navigator.clipboard?.writeText(full).catch(() => undefined);
      prompt(`Send this link to ${u.username} (copied). It works once, for 7 days; a new link replaces it:`, full);
      done("", false);
    } catch (err) {
      done((err as Error).message, false);
    }
  });
  // Give (or with a minus, take) points.
  const amount = el("input", {
    type: "number",
    className: "give-points",
    placeholder: "±★",
    step: "100",
    title: "Points to give this friend (a minus takes points away; never below 0)",
  });
  const give = el("button", { title: "Give these points" }, "Give");
  const giveNow = () => {
    const n = Math.trunc(Number(amount.value));
    if (!n) return;
    amount.value = "";
    act("POST", "/points", { amount: n });
  };
  give.addEventListener("click", giveNow);
  amount.addEventListener("keydown", (e) => {
    if (e.key === "Enter") giveNow();
  });
  const remove = el("button", { className: "danger" }, "Delete");
  remove.addEventListener("click", () => {
    if (!confirm(`Delete ${u.username}'s account and their ${stars(u.points)}? This can't be undone.`)) return;
    act("DELETE", "");
  });
  return el(
    "tr",
    {},
    el(
      "td",
      {},
      ...(u.online === undefined
        ? []
        : [el("span", { className: `dot${u.online ? " online" : ""}`, title: u.online ? "Watching now" : "Not here" })]),
      u.username,
      ...(u.has_password === false ? [el("small", { className: "hint" }, " (no password yet)")] : []),
      u.opted_out ? el("small", { className: "hint" }, " (predictions hidden)") : "",
      ...(u.has_password === undefined ? [] : [el("div", { className: "hint" }, `since ${dateTimeText(u.created * 1000).split(",")[0]}`)]),
    ),
    el("td", {}, stars(u.points)),
    el("td", {}, mayAsk),
    el("td", {}, el("div", { className: "game-user-actions" }, amount, give, password, remove)),
  );
}
