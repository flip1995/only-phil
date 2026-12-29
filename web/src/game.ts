// Accounts, points and predictions on the viewer page: the Account menu,
// the prediction cards (bottom left), the "Start a prediction" and "Gift points"
// dialogs and toasts.
// The server pushes the account and the running predictions over the viewer
// WebSocket; actions go to /api/account/… and /api/predictions/….

import { dialog } from "./dialog";
import { post } from "./login";

export type AccountView = {
  username: string;
  points: number;
  opted_out: boolean;
  blocked: boolean;
  can_buy: boolean;
  /** Why "Start a prediction" isn't possible right now. */
  buy_hint: string | null;
  buy_cost: number;
};

export type PredictionView = {
  id: number;
  question: string;
  creator: string | null;
  state: "open" | "locked";
  answers: { text: string; points: number; bettors: number; percent: number }[];
  pot: number;
  bettors: number;
  mine: { answer: number; amount: number } | null;
  manage: boolean;
};

type Ranking = {
  /** YYYY-MM. */
  month: string;
  /** The best, and this friend; `gap`: others before are left out. */
  friends: { place: number; name: string; points: number; me: boolean; gap: boolean }[];
  last: { month: string; names: string[]; points: number } | null;
  /** This friend isn't in it. */
  hidden: boolean;
};

const monthText = (month: string) =>
  new Date(`${month}-01T00:00:00Z`).toLocaleDateString("en-GB", { month: "long", year: "numeric", timeZone: "UTC" });

const COLLAPSED_KEY = "only-phil.predictions.collapsed";
const MAX_ANSWERS = 6;
const TOAST_MS = 7000;

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<HTMLElementTagNameMap[K]> = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
}

const stars = (n: number) => `${n.toLocaleString("en-US")} ★`;

/** What the friend typed into a card, kept across re-renders. */
type Draft = { answer?: number; amount: string };

export class GameUi {
  /** The toolbar's Account menu. */
  readonly menu = el("details", { className: "menu account-menu" });
  /** Prediction cards, bottom left. */
  readonly overlay = el("div", { className: "predictions", hidden: true });
  readonly toasts = el("div", { className: "toasts" });

  private account: AccountView | null = null;
  private predictions: PredictionView[] = [];
  private drafts = new Map<number, Draft>();
  private errors = new Map<number, string>();
  private collapsed = localStorage.getItem(COLLAPSED_KEY) === "1";
  private loginMode: "login" | "create" = "login";
  private menuError = "";
  /** Notices that waited were fetched for this account. */
  private noticesFor = "";

  /** Gets the account's name whenever it is known or changed (empty: nobody is logged in). */
  onAccount?: (name: string) => void;

  /** `offline`: Phil's PC is off (the hosted site): no betting, no new predictions. */
  constructor(private offline = false) {
    this.renderMenu();
  }

  setAccount(account: AccountView | null) {
    this.account = account;
    this.onAccount?.(account?.username ?? "");
    this.renderMenu();
    this.renderPredictions();
    if (account && account.username !== this.noticesFor) {
      this.noticesFor = account.username;
      this.fetchNotices();
    }
  }

  /** Notices that waited (e.g. gifts while Phil's PC was off), shown once. */
  private async fetchNotices() {
    try {
      const { notices } = await post<{ notices: string[] }>("/api/account/notices");
      for (const text of notices) this.notice(text);
    } catch {
      // Not important enough to bother anyone.
    }
  }

  setPredictions(predictions: PredictionView[]) {
    const ids = new Set(predictions.map((p) => p.id));
    for (const id of this.drafts.keys()) if (!ids.has(id)) this.drafts.delete(id);
    this.predictions = predictions;
    this.renderPredictions();
  }

  notice(text: string) {
    const toast = el("div", { className: "toast" }, text);
    this.toasts.append(toast);
    setTimeout(() => toast.classList.add("leaving"), TOAST_MS);
    setTimeout(() => toast.remove(), TOAST_MS + 400);
  }

  // ---------- Account menu ----------

  private renderMenu() {
    const open = this.menu.open;
    const a = this.account;
    const summary = el(
      "summary",
      { title: a ? "Your account and points" : "Log in to collect points and play predictions" },
      a ? `★ ${a.points.toLocaleString("en-US")} · ${a.username} ▾` : "Account ▾",
    );
    const body = el("div", { className: "menu-body account-body" }, ...(a ? this.accountBody(a) : this.loginBody()));
    this.menu.replaceChildren(summary, body);
    this.menu.open = open;
    placeMenu(this.menu);
  }

  private loginBody(): HTMLElement[] {
    const create = this.loginMode === "create";
    const username = el("input", {
      type: "text",
      placeholder: "Name",
      maxLength: 24,
      autocomplete: "username",
      required: true,
    });
    const password = el("input", {
      type: "password",
      placeholder: create ? "Password (at least 4 characters)" : "Password",
      autocomplete: create ? "new-password" : "current-password",
      required: true,
    });
    const error = el("p", { className: "error" }, this.menuError);
    const form = el(
      "form",
      { className: "account-form" },
      username,
      password,
      el("button", { className: "primary", type: "submit" }, create ? "Create account" : "Log in"),
      error,
    );
    form.addEventListener("submit", async (e) => {
      e.preventDefault();
      error.textContent = "";
      try {
        const { account } = await post<{ account: AccountView | null }>(
          create ? "/api/account/create" : "/api/account/login",
          { username: username.value, password: password.value },
        );
        this.menuError = "";
        this.setAccount(account);
      } catch (err) {
        this.menuError = (err as Error).message;
        error.textContent = this.menuError;
      }
    });
    const switchMode = el("button", { type: "button", className: "link" }, create ? "I have an account" : "Create an account");
    switchMode.addEventListener("click", () => {
      this.loginMode = create ? "login" : "create";
      this.menuError = "";
      this.renderMenu();
    });
    return [
      el(
        "p",
        { className: "hint" },
        "With an account you collect points while you watch (100 every 5 minutes), bet them on predictions, and get notifications and your own Wrapped.",
      ),
      form,
      switchMode,
    ];
  }

  private accountBody(a: AccountView): HTMLElement[] {
    const show = el("input", { type: "checkbox", checked: !a.opted_out });
    show.addEventListener("change", async () => {
      show.disabled = true;
      try {
        await post("/api/account/opt-out", { opted_out: !show.checked });
      } catch (err) {
        show.checked = !show.checked;
        this.notice((err as Error).message);
      } finally {
        show.disabled = false;
      }
    });
    const ask = el(
      "button",
      {
        disabled: !a.can_buy,
        title: a.can_buy ? "Start your own prediction" : this.buyHint(a),
      },
      `Start a prediction (${stars(a.buy_cost)})`,
    );
    ask.addEventListener("click", () => {
      this.menu.open = false;
      this.openAskDialog(a);
    });
    const gift = el("button", { title: "Give some of your points to another friend" }, "Gift points");
    gift.addEventListener("click", () => {
      this.menu.open = false;
      this.openGiftDialog(a);
    });
    const ranking = el("button", { title: "Who collected the most points this month" }, "Ranking");
    ranking.addEventListener("click", () => {
      this.menu.open = false;
      this.openRanking();
    });
    const logout = el("button", {}, "Log out");
    logout.addEventListener("click", async () => {
      await post("/api/account/logout").catch(() => undefined);
      this.setAccount(null);
    });
    if (this.offline) {
      return [
        el("div", { className: "account-points" }, el("strong", {}, stars(a.points)), el("span", { className: "hint" }, ` · ${a.username}`)),
        el("p", { className: "hint" }, "Phil's PC is off: points and predictions wait for the next stream."),
        gift,
        ranking,
        logout,
      ];
    }
    return [
      el("div", { className: "account-points" }, el("strong", {}, stars(a.points)), el("span", { className: "hint" }, ` · ${a.username}`)),
      el("p", { className: "hint" }, "100 ★ for every 5 minutes you watch a stream."),
      el("label", { className: "row" }, show, "Show predictions"),
      ...(a.opted_out ? [el("p", { className: "hint" }, "Points keep counting while predictions are hidden.")] : []),
      ...(a.opted_out ? [] : [ask]),
      ...(!a.can_buy && !a.opted_out ? [el("p", { className: "hint" }, this.buyHint(a))] : []),
      gift,
      ranking,
      logout,
    ];
  }

  private buyHint(a: AccountView): string {
    return a.buy_hint ?? "";
  }

  // ---------- Start a prediction ----------

  private openAskDialog(a: AccountView) {
    const question = el("input", { type: "text", maxLength: 120, placeholder: "Your question", required: true });
    const answers = el("div", { className: "ask-answers" });
    const pick = "ask-pick";
    const addAnswer = (value = "") => {
      if (answers.children.length >= MAX_ANSWERS) return;
      const radio = el("input", { type: "radio", name: pick, title: "Your pick: your points go here" });
      if (!answers.children.length) radio.checked = true;
      const text = el("input", { type: "text", maxLength: 60, placeholder: `Answer ${answers.children.length + 1}`, value });
      const remove = el("button", { type: "button", className: "link", title: "Remove" }, "✕");
      const row = el("label", { className: "ask-answer" }, radio, text, remove);
      remove.addEventListener("click", (e) => {
        e.preventDefault();
        if (answers.children.length > 2) row.remove();
      });
      answers.append(row);
    };
    addAnswer();
    addAnswer();
    const more = el("button", { type: "button" }, "+ Answer");
    more.addEventListener("click", () => addAnswer());
    const error = el("p", { className: "error" });
    const cancel = el("button", { type: "button" }, "Cancel");
    const form = el(
      "form",
      { className: "dialog-box" },
      el("h3", {}, "Start a prediction"),
      el(
        "p",
        { className: "hint" },
        `Costs ${stars(a.buy_cost)}. They become your bet on the answer you pick (●). You close betting and pick the winner; Phil can step in.`,
      ),
      question,
      answers,
      more,
      el("div", { className: "row dialog-actions" }, cancel, el("button", { className: "primary", type: "submit" }, `Start for ${stars(a.buy_cost)}`)),
      error,
    );
    const dialog = el("div", { className: "dialog" }, form);
    const close = () => dialog.remove();
    cancel.addEventListener("click", close);
    dialog.addEventListener("click", (e) => {
      if (e.target === dialog) close();
    });
    form.addEventListener("submit", async (e) => {
      e.preventDefault();
      const rows = [...answers.querySelectorAll<HTMLLabelElement>(".ask-answer")];
      const texts = rows.map((r) => r.querySelector<HTMLInputElement>("input[type=text]")!.value);
      const chosen = rows.findIndex((r) => r.querySelector<HTMLInputElement>("input[type=radio]")!.checked);
      // The server drops empty answers: count only filled ones before the pick.
      const filled = texts.map((t) => t.trim() !== "");
      if (chosen < 0 || !filled[chosen]) {
        error.textContent = "Pick one of your answers (●) for your points.";
        return;
      }
      const answer = filled.slice(0, chosen).filter(Boolean).length;
      try {
        await post("/api/predictions", { question: question.value, answers: texts, answer });
        close();
      } catch (err) {
        error.textContent = (err as Error).message;
      }
    });
    document.body.append(dialog);
    question.focus();
  }

  // ---------- Ranking ----------

  private async openRanking() {
    let ranking: Ranking;
    try {
      const response = await fetch("/api/ranking");
      if (!response.ok) throw new Error();
      ranking = await response.json();
    } catch {
      return this.notice("The ranking isn't available right now.");
    }
    const { month, friends, last, hidden } = ranking;
    const rows = friends.flatMap((f) => [
      ...(f.gap ? [el("tr", {}, el("td", {}, "…"))] : []),
      el(
        "tr",
        { className: f.me ? "me" : "" },
        el("td", {}, `${f.place}.`),
        el("td", {}, f.me ? `${f.name} (you)` : f.name),
        el("td", {}, stars(f.points)),
      ),
    ]);
    const show = el("input", { type: "checkbox", checked: !hidden });
    dialog(
      `Ranking: ${monthText(month)}`,
      [
        rows.length ? el("table", { className: "ranking" }, el("tbody", {}, ...rows)) : el("p", { className: "hint" }, "Nobody has points this month yet."),
        ...(last ? [el("p", {}, `🏆 ${monthText(last.month)}: ${last.names.join(", ")} with ${stars(last.points)}`)] : []),
        el("p", { className: "hint" }, "Points from watching and predictions count, lost bets too. Gifts don't."),
        el("label", { className: "cal-check" }, show, "Show me in the ranking"),
      ],
      () => post("/api/ranking", { hidden: !show.checked }),
    );
  }

  // ---------- Gift points ----------

  private async openGiftDialog(a: AccountView) {
    const to = el("select", { required: true, title: "Who gets the points" });
    // Whole numbers of 1 or more only; the server refuses anything else too.
    const amount = el("input", {
      type: "number",
      min: "1",
      step: "1",
      max: String(a.points),
      placeholder: "★",
      required: true,
      title: `How many points (you have ${stars(a.points)})`,
    });
    amount.addEventListener("keydown", (e) => {
      if (["-", "+", "e", "E", ".", ","].includes(e.key)) e.preventDefault();
    });
    amount.addEventListener("input", () => {
      if (amount.value.startsWith("-")) amount.value = amount.value.replace(/^-+/, "");
    });
    const quick = (label: string, value: number) => {
      const b = el("button", { type: "button", disabled: value < 1 }, label);
      b.addEventListener("click", () => (amount.value = String(Math.min(value, a.points))));
      return b;
    };
    const message = el("input", { type: "text", maxLength: 60, placeholder: "Message (optional), e.g. for the beer" });
    const error = el("p", { className: "error" });
    const cancel = el("button", { type: "button" }, "Cancel");
    const submit = el("button", { className: "primary", type: "submit" }, "Gift");
    const form = el(
      "form",
      { className: "dialog-box" },
      el("h3", {}, "Gift points"),
      el("p", { className: "hint" }, `You have ${stars(a.points)}. Your friend gets a notice.`),
      to,
      el("div", { className: "bet-row" }, amount, quick("100", 100), quick("500", 500), quick("All", a.points)),
      message,
      el("div", { className: "row dialog-actions" }, cancel, submit),
      error,
    );
    const dialog = el("div", { className: "dialog" }, form);
    const close = () => dialog.remove();
    cancel.addEventListener("click", close);
    dialog.addEventListener("click", (e) => {
      if (e.target === dialog) close();
    });
    form.addEventListener("submit", async (e) => {
      e.preventDefault();
      const n = Number(amount.value);
      if (!Number.isInteger(n) || n < 1) {
        error.textContent = "Gift a whole number of points, 1 or more.";
        return;
      }
      submit.disabled = true;
      try {
        await post("/api/account/gift", { to: to.value, amount: n, message: message.value });
        close();
        this.notice(`You gave ${to.value} ${stars(n)}.`);
      } catch (err) {
        error.textContent = (err as Error).message;
        submit.disabled = false;
      }
    });
    document.body.append(dialog);
    try {
      const res = await fetch("/api/accounts/names");
      const { names } = (await res.json()) as { names: string[] };
      if (!names.length) {
        to.append(el("option", { value: "" }, "No other friends with an account yet"));
        to.disabled = true;
        submit.disabled = true;
      } else {
        to.append(el("option", { value: "", disabled: true, selected: true }, "Pick a friend"), ...names.map((n) => el("option", { value: n }, n)));
      }
    } catch {
      error.textContent = "Couldn't load your friends' names.";
    }
    to.focus();
  }

  // ---------- Prediction cards ----------

  private renderPredictions() {
    const visible = !!this.account && !this.account.opted_out && this.predictions.length > 0;
    this.overlay.hidden = !visible;
    if (!visible) return;
    // Keep typing in an amount field going across updates.
    const focused = document.activeElement;
    const focusId = focused instanceof HTMLInputElement ? focused.dataset.prediction : undefined;
    const caret = focused instanceof HTMLInputElement ? focused.selectionStart : null;

    const toggle = el(
      "button",
      { className: "predictions-head", title: this.collapsed ? "Show predictions" : "Hide predictions" },
      `★ ${this.predictions.length === 1 ? "Prediction" : `Predictions (${this.predictions.length})`} ${this.collapsed ? "▴" : "▾"}`,
    );
    toggle.addEventListener("click", () => {
      this.collapsed = !this.collapsed;
      localStorage.setItem(COLLAPSED_KEY, this.collapsed ? "1" : "0");
      this.renderPredictions();
    });
    const cards = this.collapsed ? [] : this.predictions.map((p) => this.card(p));
    this.overlay.replaceChildren(toggle, ...cards);

    if (focusId) {
      const input = this.overlay.querySelector<HTMLInputElement>(`input[data-prediction="${focusId}"]`);
      input?.focus();
      if (input && caret !== null) input.setSelectionRange(caret, caret);
    }
  }

  private card(p: PredictionView): HTMLElement {
    const a = this.account!;
    const draft = this.drafts.get(p.id) ?? { amount: "" };
    this.drafts.set(p.id, draft);
    const chosen = p.mine?.answer ?? draft.answer;
    const open = p.state === "open";

    const answers = p.answers.map((answer, i) => {
      const fill = el("span", { className: "fill" });
      fill.style.setProperty("--share", `${answer.percent}%`);
      const mine = p.mine?.answer === i;
      const button = el(
        "button",
        {
          className: `answer${chosen === i ? " chosen" : ""}${mine ? " mine" : ""}`,
          disabled: this.offline || !open || (p.mine !== null && !mine),
          title: mine ? "Your pick" : open ? "Pick this answer" : "",
        },
        el("span", { className: "answer-text" }, answer.text),
        el("span", { className: "answer-stats" }, `${answer.percent}% · ${stars(answer.points)}`),
        el("span", { className: "bar" }, fill),
      );
      button.addEventListener("click", () => {
        draft.answer = i;
        this.renderPredictions();
      });
      return button;
    });

    const parts: HTMLElement[] = [
      el("div", { className: "prediction-question" }, p.question),
      el(
        "div",
        { className: "hint prediction-meta" },
        `${p.creator ?? "Phil"}'s prediction · pot ${stars(p.pot)} · ${p.bettors} ${p.bettors === 1 ? "bet" : "bets"}${open ? "" : " · betting closed"}`,
      ),
      el("div", { className: "answers" }, ...answers),
    ];
    if (p.mine) {
      parts.push(el("div", { className: "hint" }, `Your bet: ${stars(p.mine.amount)} on "${p.answers[p.mine.answer].text}"`));
    }
    if (this.offline) {
      parts.push(el("p", { className: "hint" }, "Predictions open during streams."));
    } else {
      if (open) parts.push(this.betRow(p, draft, chosen, a));
      if (p.manage) parts.push(this.manageRow(p));
    }
    const error = this.errors.get(p.id);
    if (error) parts.push(el("p", { className: "error" }, error));
    return el("section", { className: "prediction" }, ...parts);
  }

  private betRow(p: PredictionView, draft: Draft, chosen: number | undefined, a: AccountView): HTMLElement {
    const amount = el("input", {
      type: "number",
      min: "1",
      max: String(a.points),
      placeholder: "★",
      value: draft.amount,
      title: `How many points (you have ${stars(a.points)})`,
    });
    amount.dataset.prediction = String(p.id);
    amount.addEventListener("input", () => (draft.amount = amount.value));
    const quick = (label: string, value: number) => {
      const b = el("button", { type: "button", disabled: value < 1 }, label);
      b.addEventListener("click", () => {
        draft.amount = String(Math.min(value, a.points));
        this.renderPredictions();
      });
      return b;
    };
    const bet = el(
      "button",
      { className: "primary", disabled: chosen === undefined || a.points < 1 },
      p.mine ? "Add" : "Bet",
    );
    bet.addEventListener("click", async () => {
      const value = Math.floor(Number(draft.amount));
      if (chosen === undefined || !(value >= 1)) {
        this.errors.set(p.id, chosen === undefined ? "Pick an answer first." : "How many points?");
        this.renderPredictions();
        return;
      }
      bet.disabled = true;
      try {
        await post(`/api/predictions/${p.id}/bet`, { answer: chosen, amount: value });
        draft.amount = "";
        this.errors.delete(p.id);
      } catch (err) {
        this.errors.set(p.id, (err as Error).message);
      }
      this.renderPredictions();
    });
    return el(
      "div",
      { className: "bet-row" },
      amount,
      quick("100", 100),
      quick("500", 500),
      quick("All", a.points),
      bet,
    );
  }

  /** The buyer of a prediction closes betting, picks the winner, or cancels it. */
  private manageRow(p: PredictionView): HTMLElement {
    const row = el("div", { className: "manage-row" });
    if (p.state === "open") {
      const lock = el("button", { title: "No more bets" }, "Close betting");
      lock.addEventListener("click", () => this.action(p.id, `/api/predictions/${p.id}/lock`, {}));
      row.append(lock);
    }
    const winner = el(
      "select",
      { title: "The right answer" },
      el("option", { value: "" }, "Winner…"),
      ...p.answers.map((a, i) => el("option", { value: String(i) }, a.text)),
    );
    const resolve = el("button", { className: "primary" }, "Resolve");
    resolve.addEventListener("click", () => {
      if (winner.value === "") return;
      const text = p.answers[Number(winner.value)].text;
      if (!confirm(`"${text}" won? The pot goes to everyone who picked it.`)) return;
      this.action(p.id, `/api/predictions/${p.id}/resolve`, { winner: Number(winner.value) });
    });
    const cancel = el("button", { className: "danger", title: "End it without a result: every bet goes back" }, "Cancel");
    cancel.addEventListener("click", () => {
      if (!confirm("Cancel this prediction? Everyone gets their ★ back.")) return;
      this.action(p.id, `/api/predictions/${p.id}/cancel`, {});
    });
    row.append(winner, resolve, cancel);
    return row;
  }

  private async action(id: number, path: string, body: unknown) {
    try {
      await post(path, body);
      this.errors.delete(id);
    } catch (err) {
      this.errors.set(id, (err as Error).message);
    }
    this.renderPredictions();
  }
}

/** Keeps an open menu inside the window. Menus hang from the right edge of
 * their button, which runs off the left side when the button sits far left
 * (e.g. the account menu while Phil's PC is off). */
export function placeMenu(menu: HTMLDetailsElement) {
  const body = menu.querySelector<HTMLElement>(":scope > .menu-body");
  if (!menu.open || !body) return;
  body.style.transform = "";
  const margin = 8;
  const rect = body.getBoundingClientRect();
  let shift = 0;
  if (rect.left < margin) shift = margin - rect.left;
  else if (rect.right > window.innerWidth - margin) shift = window.innerWidth - margin - rect.right;
  if (shift) body.style.transform = `translateX(${Math.round(shift)}px)`;
}
