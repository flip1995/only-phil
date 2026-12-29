// The ranking button in the top bar: who collected the most points this month.
// Only for friends logged in to an account.
import { placeMenu, stars } from "./game";
import { el } from "./game-lists";
import { post } from "./login";

type Ranking = {
  /** YYYY-MM. */
  month: string;
  /** The best, and this friend; `gap`: others before are left out. */
  friends: { place: number; name: string; points: number; me: boolean; gap: boolean }[];
  last: { month: string; names: string[]; points: number } | null;
  /** This friend isn't in it. */
  hidden: boolean;
};

const LIST =
  '<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 6h12M9 12h12M9 18h12M4 6h.01M4 12h.01M4 18h.01"/></svg>';

const monthText = (month: string) =>
  new Date(`${month}-01T00:00:00Z`).toLocaleDateString("en-GB", { month: "long", year: "numeric", timeZone: "UTC" });

const hint = (text: string) => el("p", { className: "hint" }, text);

export class RankingMenu {
  readonly menu = el("details", { className: "menu icon-menu", hidden: true });
  private body = el("div", { className: "menu-body account-body" });
  private account = "";

  constructor() {
    const summary = el("summary", { title: "Ranking" });
    summary.innerHTML = LIST;
    summary.setAttribute("aria-label", "Ranking");
    this.menu.append(summary, this.body);
    this.menu.addEventListener("toggle", () => this.menu.open && this.load());
  }

  /** Who is logged in on this page (empty: nobody, then there is no button). */
  setAccount(name: string) {
    if (name === this.account) return;
    this.account = name;
    this.menu.hidden = !name;
    this.menu.open = false;
    this.show(hint("One moment…"));
  }

  private show(...content: HTMLElement[]) {
    this.body.replaceChildren(...content);
    placeMenu(this.menu);
  }

  private async load() {
    const { account } = this;
    try {
      const response = await fetch("/api/ranking");
      if (!response.ok) throw new Error();
      const ranking: Ranking = await response.json();
      if (account === this.account) this.render(ranking);
    } catch {
      if (account === this.account) this.show(hint("The ranking isn't available right now."));
    }
  }

  private render({ month, friends, last, hidden }: Ranking) {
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
    const error = el("p", { className: "error" });
    error.setAttribute("role", "alert");
    show.addEventListener("change", async () => {
      show.disabled = true;
      error.textContent = "";
      try {
        await post("/api/ranking", { hidden: !show.checked });
        await this.load();
      } catch (err) {
        show.checked = !show.checked;
        error.textContent = (err as Error).message;
      } finally {
        show.disabled = false;
      }
    });
    this.show(
      el("strong", {}, `Ranking: ${monthText(month)}`),
      rows.length ? el("table", { className: "ranking" }, el("tbody", {}, ...rows)) : hint("Nobody has points this month yet."),
      ...(last ? [el("p", {}, `🏆 ${monthText(last.month)}: ${last.names.join(", ")} with ${stars(last.points)}`)] : []),
      hint("Points from watching and predictions count, lost bets too. Gifts don't."),
      el("label", {}, show, "Show me in the ranking"),
      error,
    );
  }
}
