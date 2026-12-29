// The stream calendar as everybody sees it: this week and next week, whole
// weeks where there is room, else one day at a time. The viewer page shows
// it as it is (`FriendCalendar`); calendar-admin.ts adds Phil's controls.
import { type CalendarData, dayAt, type Game, type Item, itemsByDay, type Mine, twoWeeks, withMine } from "./calendar-days";
import { timeText } from "./dates";
import { button, dialog, STAY } from "./dialog";
import { el } from "./game-lists";
import { post } from "./login";

const REFRESH_MS = 5 * 60_000;
/** A stream that began this long ago is over, as far as the calendar knows. */
const OVER_MS = 3 * 3600_000;

/** A day (YYYY-MM-DD) in words. */
export const dayText = (day: string, options: Intl.DateTimeFormatOptions) =>
  new Date(`${day}T00:00:00Z`).toLocaleDateString("en-GB", { ...options, timeZone: "UTC" });

export class WeekView<G extends Game = Game> {
  readonly element = el("div", { className: "calendar" });
  /** The day shown where there is only room for one. */
  private selected = "";
  /** Conferences whose games are unfolded (redrawing must not fold them). */
  private unfolded = new Set<string>();

  /** `dress`: Phil's additions to an entry (else it is just text). */
  constructor(private dress?: (item: Item<G>, node: HTMLElement) => HTMLElement) {}

  show(data: CalendarData<G>) {
    const now = Date.now();
    const today = dayAt(now);
    const days = twoWeeks(now);
    const items = itemsByDay(data, now);
    const free = new Set(data.free_days);
    if (!days.includes(this.selected) || this.selected < today) this.selected = today;

    const strip = el(
      "div",
      { className: "cal-strip" },
      ...days.map((day) => {
        const list = items.get(day)!;
        const count = list.length;
        const extra = list.every(({ game, games }) => (game ?? games?.[0])?.extra);
        const button = el(
          "button",
          { type: "button", className: this.classes("cal-pick", day, today, free) },
          el("small", {}, dayText(day, { weekday: "short" })),
          dayText(day, { day: "numeric" }),
          el("span", { className: `cal-dot${count ? " some" : ""}${count && extra ? " extra" : ""}` }),
        );
        button.dataset.day = day;
        button.setAttribute(
          "aria-label",
          `${dayText(day, { weekday: "long", day: "numeric", month: "long" })}, ${free.has(day) ? "stream-free, " : ""}${count} ${extra && count ? "not streamed" : "planned"}`,
        );
        button.setAttribute("aria-pressed", String(day === this.selected));
        button.addEventListener("click", () => this.select(day));
        return button;
      }),
    );
    const week = (title: string, first: number) =>
      el(
        "div",
        { className: "cal-week" },
        el("h3", {}, title),
        el(
          "div",
          { className: "cal-days" },
          ...days.slice(first, first + 7).map((day) => {
            const list = items.get(day)!;
            const cell = el(
              "div",
              { className: this.classes("cal-day", day, today, free) },
              el(
                "h4",
                {},
                el("span", { className: "cal-short" }, dayText(day, { weekday: "short", day: "numeric" })),
                el("span", { className: "cal-long" }, dayText(day, { weekday: "long", day: "numeric", month: "long" })),
                ...(day === today ? [el("small", {}, "Today")] : []),
              ),
              ...(free.has(day) ? [el("p", { className: "cal-free" }, "Stream-free")] : []),
              ...list.map((item) => this.item(item, now)),
              ...(list.length || free.has(day) ? [] : [el("p", { className: "hint cal-none" }, "Nothing planned.")]),
            );
            cell.dataset.day = day;
            return cell;
          }),
        ),
      );
    // Redrawing must not take the keyboard's place away.
    const focused = strip.ownerDocument.activeElement;
    const focusedDay = this.element.contains(focused) && focused?.classList.contains("cal-pick") ? (focused as HTMLElement).dataset.day : undefined;
    this.element.replaceChildren(strip, week("This week", 0), week("Next week", 7));
    if (focusedDay) strip.querySelector<HTMLElement>(`[data-day="${focusedDay}"]`)?.focus();
    this.select(this.selected);
  }

  private classes(name: string, day: string, today: string, free: Set<string>): string {
    return [name, day < today && "past", day === today && "today", free.has(day) && "free"].filter(Boolean).join(" ");
  }

  private select(day: string) {
    this.selected = day;
    for (const node of this.element.querySelectorAll<HTMLElement>("[data-day]")) {
      const chosen = node.dataset.day === day;
      node.classList.toggle("selected", chosen);
      if (node.classList.contains("cal-pick")) node.setAttribute("aria-pressed", String(chosen));
    }
  }

  private item(item: Item<G>, now: number): HTMLElement {
    const { entry, at, games } = item;
    const game = item.game ?? games?.[0];
    const detail = game?.league ?? entry?.category;
    const node = el(
      "div",
      { className: `cal-item${entry ? " own" : ""}${at !== null && at < now - OVER_MS ? " past" : ""}` },
      el("time", {}, at === null ? "time open" : timeText(at)),
      el("strong", {}, item.title),
      ...(detail ? [el("small", {}, detail)] : []),
      ...(games ? [this.dress ? el("small", {}, `${games.length} games`) : this.unfold(games, at)] : []),
      ...(game?.status ? [el("small", { className: "cal-status" }, game.status)] : []),
      ...(game?.extra ? [el("small", { className: "cal-not" }, "Not streamed")] : []),
    );
    if (game?.status) node.classList.add("off");
    if (game?.extra) node.classList.add("extra");
    return this.dress ? this.dress(item, node) : node;
  }

  /** A conference's games, to unfold. */
  private unfold(games: G[], at: number | null): HTMLElement {
    const key = `${games[0].league}|${at ?? games[0].day}|${!!games[0].extra}`;
    const list = el(
      "details",
      { open: this.unfolded.has(key) },
      el("summary", {}, `${games.length} games`),
      ...games.map((g) => el("div", {}, g.title)),
    );
    list.addEventListener("toggle", () => (list.open ? this.unfolded.add(key) : this.unfolded.delete(key)));
    return list;
  }
}

/** A friend's own games: league numbers with team names; none: every game. */
type Picks = Record<string, string[]>;
type MyCalendar = Mine & { picks: Picks; leagues: { id: string; name: string; known_teams: string[] }[] };

async function get<T>(path: string): Promise<T> {
  const response = await fetch(path);
  if (!response.ok) throw new Error(String(response.status));
  return (await response.json()) as T;
}

/** The calendar on the viewer page; keeps itself up to date while it is
 * shown. Friends with an account can make it their own. */
export class FriendCalendar {
  private view = new WeekView();
  private problem = el("p", { className: "hint" });
  private about = el("p", { className: "hint cal-about" });
  private edit = button("My calendar", { hidden: true, title: "Choose what your calendar shows" });
  private app = button("Calendar app", { title: "See this calendar in Google Calendar, Apple Calendar, Outlook, …" });
  readonly element = el(
    "div",
    { className: "friend-calendar" },
    el("div", { className: "row cal-mine" }, this.edit, this.app, this.about),
    this.view.element,
    this.problem,
  );
  private data?: CalendarData;
  private account = "";
  private mine?: MyCalendar;
  private loaded = 0;

  constructor() {
    this.edit.addEventListener("click", () => this.mine && this.choose(this.mine));
    this.app.addEventListener("click", () => this.showLink());
    setInterval(() => this.tick(), 60_000);
  }

  /** The address to add in a calendar app. */
  private async showLink() {
    let link: { path: string; own: boolean };
    try {
      link = await get("/api/calendar/link");
    } catch {
      this.problem.textContent = "The link isn't available right now.";
      return;
    }
    this.problem.textContent = "";
    const address = el("input", { type: "text", readOnly: true, autocomplete: "off", value: location.origin + link.path });
    const copied = el("p", { className: "hint" });
    copied.setAttribute("role", "status");
    address.addEventListener("focus", () => address.select());
    dialog(
      "Calendar app",
      [
        el("p", {}, "Add this address in your calendar app, as a calendar from a URL (a subscription). It then keeps itself up to date."),
        address,
        copied,
        el(
          "p",
          { className: "hint" },
          link.own
            ? "This address is yours: it follows what you choose under My calendar and stays the same. Anyone who has it can see your calendar."
            : "This is Phil's calendar. Anyone who has the address can see it. Logged in to an account, you get an address of your own that follows My calendar.",
        ),
        el("p", { className: "hint" }, "Your app decides how often it looks for changes; with Google that can take a day."),
      ],
      async () => {
        address.select();
        await navigator.clipboard.writeText(address.value);
        copied.textContent = "✓ Copied";
        return STAY;
      },
      [],
      { save: "Copy", cancel: "Close" },
    );
  }

  /** Who is logged in on this page (empty: nobody, then it is Phil's calendar). */
  setAccount(name: string) {
    if (name === this.account) return;
    this.account = name;
    this.mine = undefined;
    this.loaded = 0;
    this.show();
    this.tick();
  }

  /** Call after showing it somewhere. */
  tick() {
    if (!this.element.isConnected || document.hidden) return;
    if (Date.now() - this.loaded >= REFRESH_MS) this.load();
    else this.show();
  }

  private show() {
    const { data, mine } = this;
    this.edit.hidden = !mine;
    if (!data) return;
    const shown = mine ? withMine(data, mine) : data;
    this.view.show(shown);
    const about = [
      ...(mine && !mine.streams ? ["Phil's other streams are hidden."] : []),
      ...(shown.games.some((g) => g.extra) ? [el("span", { className: "cal-key-extra" }, "Your games, not streamed by Phil")] : []),
    ];
    this.about.replaceChildren(...about.flatMap((a, i) => (i ? [" ", a] : [a])));
  }

  private async load() {
    this.loaded = Date.now();
    const { account } = this;
    try {
      const [data, mine] = await Promise.all([
        get<CalendarData>("/api/calendar"),
        // Without it, the calendar is Phil's (or what was here before).
        account ? get<MyCalendar>("/api/calendar/mine").catch(() => this.mine) : undefined,
      ]);
      // Meanwhile somebody else logged in: that asks again.
      if (account !== this.account) return;
      this.data = data;
      this.mine = mine;
      this.problem.textContent = "";
      this.show();
    } catch {
      // Again in a minute.
      this.loaded = Date.now() - REFRESH_MS + 60_000;
      if (!this.data) this.problem.textContent = "The calendar isn't available right now.";
    }
  }

  private choose({ streams, picks, leagues }: MyCalendar) {
    const phils = el("input", { type: "checkbox", checked: streams });
    const rows = leagues.map((l) => leaguePicker(l, picks[l.id]));
    const save = async (body: { streams: boolean; picks: Picks }) => {
      await post("/api/calendar/mine", body);
      await this.load();
    };
    dialog(
      "My calendar",
      [
        el("label", { className: "cal-check" }, phils, el("strong", {}, "Phil's streams")),
        el("p", { className: "hint" }, "Everything Phil plans to stream."),
        el("strong", {}, "My games"),
        el("p", { className: "hint" }, "Shown as well, in another colour if Phil doesn't stream them."),
        ...(rows.length ? rows.map((r) => r.element) : [el("p", { className: "hint" }, "There are no leagues to pick from yet.")]),
      ],
      () => {
        const chosen = rows.flatMap((r) => {
          const teams = r.value();
          return teams ? [[r.id, teams] as const] : [];
        });
        return save({ streams: phils.checked, picks: Object.fromEntries(chosen) });
      },
      [{ label: "Reset", act: () => save({ streams: true, picks: {} }) }],
    );
  }
}

/** One league under "My games": none, all, or some teams' games. */
function leaguePicker(league: MyCalendar["leagues"][number], picked?: string[]) {
  const teams = [...new Set([...league.known_teams, ...(picked ?? [])])].sort((a, b) => a.localeCompare(b));
  const option = (value: string, text: string) => el("option", { value }, text);
  const select = el(
    "select",
    {},
    option("none", "None"),
    option("all", "All games"),
    ...(teams.length ? [option("teams", "Only some teams")] : []),
  );
  select.value = !picked ? "none" : picked.length ? "teams" : "all";
  const boxes = teams.map((value) => el("input", { type: "checkbox", value, checked: !!picked?.includes(value) }));
  const list = el("div", { className: "cal-teams" }, ...boxes.map((b) => el("label", { className: "cal-check" }, b, b.value)));
  const update = () => (list.hidden = select.value !== "teams");
  select.addEventListener("change", update);
  update();
  return {
    id: league.id,
    element: el("div", { className: "cal-pick-league" }, el("label", {}, el("span", {}, league.name), select), list),
    /** undefined: none of its games; empty: all. */
    value(): string[] | undefined {
      if (select.value === "all") return [];
      const some = boxes.filter((b) => b.checked).map((b) => b.value);
      if (select.value === "none") return undefined;
      if (!some.length) throw new Error(`Pick a team of ${league.name}, or choose None.`);
      return some;
    },
  };
}
