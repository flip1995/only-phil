// The control panel's "Predictions" and "Users" sections: start and settle
// predictions (including refunds), manage friends' accounts, and see every
// gift between friends.

import {
  api,
  el,
  type Gift,
  historyRow,
  pools,
  type Prediction,
  STATE_KIND,
  STATE_TEXT,
  showGifts,
  showUsers,
  stars,
  type User,
} from "./game-lists";

const MAX_ANSWERS = 6;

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
      showUsers(usersList, users, { root: "/api", done: userActionDone });
    }
    const gKey = JSON.stringify(gifts);
    if (gKey !== shownGifts) {
      shownGifts = gKey;
      showGifts(giftsList, gifts);
    }
  } catch (err) {
    predictionsStatus.textContent = (err as Error).message;
  }
}

/** Draws all lists again after an action. */
function redraw() {
  shownPredictions = "";
  shownUsers = "";
  shownGifts = "";
  loadGame(true);
}

function userActionDone(error: string, changed: boolean) {
  usersStatus.textContent = error;
  if (changed) redraw();
}

async function act(path: string, body: unknown = {}) {
  try {
    await api("POST", path, body);
    predictionsStatus.textContent = "";
  } catch (err) {
    predictionsStatus.textContent = (err as Error).message;
  }
  redraw();
}

const refund = (p: Prediction) => act(`/api/predictions/${p.id}/refund`);

function showPredictions(all: Prediction[]) {
  const active = all.filter((p) => p.state === "open" || p.state === "locked");
  const done = all.filter((p) => p.state !== "open" && p.state !== "locked");
  // Rows the streamer opened stay open.
  const open = new Set([...history.querySelectorAll<HTMLElement>("details[open]")].map((d) => d.dataset.id));
  running.replaceChildren(
    ...(active.length ? active.map(runningCard) : [el("p", { className: "hint" }, "No prediction is running.")]),
  );
  history.replaceChildren(
    ...(done.length ? done.map((p) => historyRow(p, open.has(String(p.id)), refund)) : [el("p", { className: "hint" }, "Nothing yet.")]),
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
