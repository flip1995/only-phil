// The control panel's "Predictions" and "Users" sections: start and settle
// predictions (including refunds), manage friends' accounts, and see every
// gift between friends.

type Bet = { user: string; answer: number; amount: number };
type Prediction = {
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
type User = {
  username: string;
  needs_password: boolean;
  points: number;
  blocked: boolean;
  opted_out: boolean;
  created: number;
  online: boolean;
};

/** `dashboard`: given (or with `taken`, taken away) with Give here. */
type Gift = {
  from: string;
  to: string;
  amount: number;
  message?: string;
  at: number;
  dashboard?: boolean;
  taken?: boolean;
};

const MAX_ANSWERS = 6;

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<HTMLElementTagNameMap[K]> = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
}

async function api<T>(method: string, path: string, body?: unknown): Promise<T> {
  const res = await fetch(path, {
    method,
    headers: { "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error ?? `${res.status} ${res.statusText}`);
  return data as T;
}

const stars = (n: number) => `${n.toLocaleString("en-US")} ★`;
const when = (unix: number | null) => (unix ? new Date(unix * 1000).toLocaleString() : "");
const STATE_TEXT: Record<Prediction["state"], string> = {
  open: "open",
  locked: "betting closed",
  resolved: "resolved",
  cancelled: "cancelled",
  refunded: "refunded",
};
const STATE_KIND: Record<Prediction["state"], string> = {
  open: "ok",
  locked: "warn",
  resolved: "info",
  cancelled: "warn",
  refunded: "error",
};

export const predictionsSection = el("section");
export const usersSection = el("section");

const predictionsStatus = el("p", { className: "hint" });
const running = el("div", { className: "game-running" });
const history = el("div", { className: "game-history" });
const usersList = el("div");
const usersStatus = el("p", { className: "hint" });
const giftsList = el("div");
/** Predictions run during streams only. */
const startButton = el("button", { className: "primary", type: "submit" }, "Start prediction");
const startHint = el("small", { className: "hint" });
function showStreaming(streaming: boolean) {
  startButton.disabled = !streaming;
  startButton.title = streaming ? "" : "Start a stream first";
  startHint.textContent = streaming ? "Betting closes when the last stream stops." : "Start a stream first.";
}
let shownPredictions = "";
let shownUsers = "";
let shownGifts = "";

/** Builds both sections once; the lists refresh in place. */
export function renderGame() {
  predictionsSection.replaceChildren(
    el("h2", {}, "Predictions"),
    el(
      "p",
      { className: "hint" },
      "Start a multiple-choice prediction for your friends. Friends with an account bet the points they earn " +
        "by watching (100 every 5 minutes); the winners share the pot by stake. Friends can also buy a " +
        "prediction for 1,000 points and resolve or cancel it themselves; you can step in on any of them.",
    ),
    createForm(),
    running,
    el("h3", {}, "History"),
    history,
    predictionsStatus,
  );
  usersSection.replaceChildren(
    el("h2", {}, "Users"),
    el("p", { className: "hint" }, "Friends' accounts. They create them on the viewer page."),
    usersList,
    usersStatus,
    el("h3", {}, "Gifts"),
    el(
      "p",
      { className: "hint" },
      "Every gift between friends and every Give here (Dashboard), newest first. To undo a gift, take the points back with Give (a minus).",
    ),
    giftsList,
  );
}

function createForm(): HTMLElement {
  const question = el("input", { type: "text", maxLength: 120, placeholder: "Question, e.g. Who scores first?" });
  const answers = el("div", { className: "game-answers" });
  const addAnswer = () => {
    if (answers.children.length >= MAX_ANSWERS) return;
    const input = el("input", { type: "text", maxLength: 60, placeholder: `Answer ${answers.children.length + 1}` });
    const remove = el("button", { type: "button", title: "Remove this answer" }, "✕");
    const row = el("div", { className: "row" }, input, remove);
    remove.addEventListener("click", () => {
      if (answers.children.length > 2) row.remove();
    });
    answers.append(row);
  };
  addAnswer();
  addAnswer();
  const more = el("button", { type: "button" }, "+ Answer");
  more.addEventListener("click", addAnswer);
  const start = startButton;
  const error = el("p", { className: "error" });
  const form = el(
    "form",
    { className: "game-create" },
    question,
    answers,
    el("div", { className: "row" }, more, start, startHint),
    error,
  );
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    error.textContent = "";
    const texts = [...answers.querySelectorAll("input")].map((i) => i.value);
    try {
      await api("POST", "/api/predictions", { question: question.value, answers: texts });
      question.value = "";
      for (const input of answers.querySelectorAll("input")) input.value = "";
      while (answers.children.length > 2) answers.lastElementChild!.remove();
      loadGame();
    } catch (err) {
      error.textContent = (err as Error).message;
    }
  });
  return form;
}

/** Refreshes both lists (unless the streamer is using a control in them). */
/** `force`: redraw even while the cursor is in a section (after an action there). */
export async function loadGame(force = false) {
  try {
    const [{ predictions, streaming }, { users }, { gifts }] = await Promise.all([
      api<{ predictions: Prediction[]; streaming: boolean }>("GET", "/api/predictions"),
      api<{ users: User[] }>("GET", "/api/users"),
      api<{ gifts: Gift[] }>("GET", "/api/gifts"),
    ]);
    showStreaming(streaming);
    // Don't redraw under the streamer's cursor (typing), unless they just acted.
    const busy = (root: HTMLElement) => !force && root.contains(document.activeElement);
    const pKey = JSON.stringify(predictions);
    if (pKey !== shownPredictions && !busy(running) && !busy(history)) {
      shownPredictions = pKey;
      showPredictions(predictions);
    }
    const uKey = JSON.stringify(users);
    if (uKey !== shownUsers && !busy(usersList)) {
      shownUsers = uKey;
      showUsers(users);
    }
    const gKey = JSON.stringify(gifts);
    if (gKey !== shownGifts) {
      shownGifts = gKey;
      showGifts(gifts);
    }
  } catch (err) {
    predictionsStatus.textContent = (err as Error).message;
  }
}

async function act(path: string, body: unknown = {}, status = predictionsStatus) {
  try {
    await api("POST", path, body);
    status.textContent = "";
  } catch (err) {
    status.textContent = (err as Error).message;
  }
  shownPredictions = "";
  shownUsers = "";
  shownGifts = "";
  loadGame(true);
}

function showPredictions(all: Prediction[]) {
  const active = all.filter((p) => p.state === "open" || p.state === "locked");
  const done = all.filter((p) => p.state !== "open" && p.state !== "locked");
  // Rows the streamer opened stay open.
  const open = new Set([...history.querySelectorAll<HTMLElement>("details[open]")].map((d) => d.dataset.id));
  running.replaceChildren(
    ...(active.length ? active.map(runningCard) : [el("p", { className: "hint" }, "No prediction is running.")]),
  );
  history.replaceChildren(
    ...(done.length ? done.map((p) => historyRow(p, open.has(String(p.id)))) : [el("p", { className: "hint" }, "Nothing yet.")]),
  );
}

function pools(p: Prediction): HTMLElement {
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

function runningCard(p: Prediction): HTMLElement {
  const lock = el("button", { disabled: p.state !== "open", title: "No more bets" }, "Close betting");
  lock.addEventListener("click", () => act(`/api/predictions/${p.id}/lock`));
  const winner = el(
    "select",
    {},
    el("option", { value: "" }, "Winner…"),
    ...p.answers.map((a, i) => el("option", { value: String(i) }, a)),
  );
  const resolve = el("button", { className: "primary" }, "Resolve");
  resolve.addEventListener("click", () => {
    if (winner.value === "") return;
    const text = p.answers[Number(winner.value)];
    if (!confirm(`"${text}" won? The pot of ${stars(p.pot)} goes to everyone who picked it.`)) return;
    act(`/api/predictions/${p.id}/resolve`, { winner: Number(winner.value) });
  });
  const cancel = el("button", { className: "danger", title: "End it without a result: every bet goes back" }, "Cancel");
  cancel.addEventListener("click", () => {
    if (confirm(`Cancel "${p.question}"? Everybody gets their points back.`)) act(`/api/predictions/${p.id}/cancel`);
  });
  return el(
    "div",
    { className: "game-card" },
    el(
      "div",
      { className: "row" },
      el("strong", {}, p.question),
      el("span", { className: `badge ${STATE_KIND[p.state]}` }, STATE_TEXT[p.state]),
    ),
    el("p", { className: "hint" }, `${p.creator ? `Bought by ${p.creator}` : "Your prediction"} · pot ${stars(p.pot)} · ${p.bets.length} ${p.bets.length === 1 ? "bet" : "bets"}`),
    pools(p),
    el("div", { className: "row" }, lock, winner, resolve, cancel),
  );
}

function historyRow(p: Prediction, open: boolean): HTMLElement {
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
  if (p.state === "resolved") {
    const refund = el(
      "button",
      { className: "danger", title: "Stakes back, winnings taken back: everybody ends as if they never bet" },
      "Refund",
    );
    refund.addEventListener("click", () => {
      if (
        confirm(
          `Undo "${p.question}"? Everybody gets their stake back and winners lose their winnings (never below 0). This can't be undone.`,
        )
      ) {
        act(`/api/predictions/${p.id}/refund`);
      }
    });
    parts.push(el("div", { className: "row" }, refund));
  }
  const row = el("details", { className: "game-history-row", open }, ...parts);
  row.dataset.id = String(p.id);
  return row;
}

/** The newest gifts (all of them are kept). */
const GIFTS_SHOWN = 50;

function showGifts(gifts: Gift[]) {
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
    ...(gifts.length > GIFTS_SHOWN
      ? [el("p", { className: "hint" }, `${gifts.length - GIFTS_SHOWN} older gifts not shown.`)]
      : []),
  );
}

function showUsers(users: User[]) {
  if (!users.length) {
    usersList.replaceChildren(el("p", { className: "hint" }, "No accounts yet."));
    return;
  }
  usersList.replaceChildren(
    el(
      "table",
      { className: "game-users" },
      el("tr", {}, el("th", {}, "Name"), el("th", {}, "Points"), el("th", {}, "May predict"), el("th", {}, "")),
      ...users.map(userRow),
    ),
  );
}

function userRow(u: User): HTMLElement {
  const name = encodeURIComponent(u.username);
  const mayAsk = el("input", {
    type: "checkbox",
    checked: !u.blocked,
    title: "Untick to stop this friend from starting predictions",
  });
  mayAsk.addEventListener("change", () =>
    act(`/api/users/${name}/blocked`, { blocked: !mayAsk.checked }, usersStatus),
  );
  // The friend sets their password themselves; Phil only passes on the link.
  const password = el(
    "button",
    { title: "A one-time link (7 days) with which this friend sets a new password. Also for a forgotten password." },
    "Password link",
  );
  password.addEventListener("click", async () => {
    try {
      const { link, path } = await api<{ link: string | null; path: string }>("POST", `/api/users/${name}/password-link`);
      const full = link ?? `https://<your site>${path}`;
      await navigator.clipboard?.writeText(full).catch(() => undefined);
      prompt(`Send this link to ${u.username} (copied). It works once, for 7 days; a new link replaces it:`, full);
      usersStatus.textContent = "";
    } catch (err) {
      usersStatus.textContent = (err as Error).message;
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
    act(`/api/users/${name}/points`, { amount: n }, usersStatus);
  };
  give.addEventListener("click", giveNow);
  amount.addEventListener("keydown", (e) => {
    if (e.key === "Enter") giveNow();
  });
  const remove = el("button", { className: "danger" }, "Delete");
  remove.addEventListener("click", async () => {
    if (!confirm(`Delete ${u.username}'s account and their ${stars(u.points)}? This can't be undone.`)) return;
    try {
      await api("DELETE", `/api/users/${name}`);
      usersStatus.textContent = "";
    } catch (err) {
      usersStatus.textContent = (err as Error).message;
    }
    shownUsers = "";
    loadGame(true);
  });
  return el(
    "tr",
    {},
    el(
      "td",
      {},
      el("span", { className: `dot${u.online ? " online" : ""}`, title: u.online ? "Watching now" : "Not here" }),
      u.username,
      u.opted_out ? el("small", { className: "hint" }, " (predictions hidden)") : "",
      u.needs_password ? el("small", { className: "hint" }, " (needs a new password: send a password link)") : "",
    ),
    el("td", {}, stars(u.points)),
    el("td", {}, mayAsk),
    el("td", {}, el("div", { className: "game-user-actions" }, amount, give, password, remove)),
  );
}
