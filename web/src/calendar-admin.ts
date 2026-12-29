// Phil's calendar section, the same in the control panel ("/api") and on the
// online admin page ("/admin/api"): his own entries, found games, stream-free
// days and the leagues whose games are looked up.
import { dayText, WeekView } from "./calendar";
import { addDays, type CalendarData, dayAt, daysBetween, type Entry, type Game, type Item, localZone, mondayOf } from "./calendar-days";
import { type Categories, type Category, categoryCombo } from "./categories";
import { dateText, parseDate, parseTime, timeText } from "./dates";
import { button, dialog, field } from "./dialog";
import { el, when } from "./game-lists";

type FoundGame = Game & {
  league_id: string;
  hidden: number;
  /** Before Phil's changes. */
  found_title: string;
  found_start: number;
  found_day: string;
};
type League = {
  id: string;
  name: string;
  sport: string;
  /** Empty: every game. With "": also every game, but those of the other teams stand alone. */
  teams: string[];
  /** Those asked for with "Update teams", and whoever plays in the games found. */
  known_teams: string[];
  /** Last "Update teams" (Unix seconds, 0: never). */
  teams_at: number;
  /** Last update that worked (Unix seconds, 0: never). */
  synced: number;
  /** Why the last one failed. */
  error: string;
};
type Data = CalendarData<FoundGame> & { hosted: boolean; own_key: boolean; leagues: League[]; categories: Category[] };

class ApiError extends Error {
  constructor(
    message: string,
    /** Seconds to wait before trying again. */
    readonly retryAfter = 0,
    /** What TheSportsDB answered already; the next try goes on from there. */
    readonly answers = 0,
    /** Of about how many; 0: unknown. */
    readonly total = 0,
  ) {
    super(message);
  }
}

const edited = (g: FoundGame) => !!g.hidden || g.title !== g.found_title || g.start !== g.found_start || g.day !== g.found_day;
const longDay = (day: string) => dayText(day, { weekday: "short", day: "numeric", month: "short", year: "numeric" });

// Browsers show their own date and time inputs in the browser's language
// (12/31/2026, 8:15 PM), so these are text fields.
function typed(value: string, required: boolean, placeholder: string, parse: (text: string) => string | null, problem: string) {
  const input = el("input", { type: "text", required, value, placeholder, autocomplete: "off" });
  const check = () => input.setCustomValidity(input.value.trim() && parse(input.value) === null ? problem : "");
  input.addEventListener("input", check);
  /** "" when empty (or not valid, which keeps the form from being sent). */
  return { input, check, value: () => parse(input.value) ?? "" };
}

/** A time: 20:15. */
function timeField(time: string, required = false) {
  const { input, value } = typed(time, required, "20:15", parseTime, "A time like 20:15, please.");
  return { element: input, value };
}

/** A date (value: YYYY-MM-DD): typed as 31.12.2026, or picked in the browser's month view. */
function dateField(day: string, required = false) {
  const { input, check, value } = typed(dateText(day), required, "31.12.2026", parseDate, "A date like 31.12.2026, please.");
  const picker = el("input", { type: "date", tabIndex: -1 });
  picker.setAttribute("aria-hidden", "true");
  picker.addEventListener("change", () => {
    if (picker.value) input.value = dateText(picker.value);
    check();
  });
  const open = button("📅", { title: "Pick a date" });
  open.setAttribute("aria-label", "Pick a date");
  open.addEventListener("click", () => {
    picker.value = value();
    picker.showPicker();
  });
  return { element: el("div", { className: "cal-date" }, input, picker, open), input, value };
}

export class CalendarSection {
  readonly element = el("section", { className: "cal-section" });
  private data?: Data;
  private shown = "";
  private updating = false;
  /** The league being updated: its last problem is no news then. */
  private current = "";
  private week = new WeekView<FoundGame>((item, node) => this.dress(item, node));
  private status = el("p", { className: "error" });
  private entries = el("div", { className: "cal-list" });
  private free = new FreeDays((days, free) => this.change("POST", "/free-days", { days, free }));
  private leagues = el("div");

  /** For the fields that ask for one, also the streams'. */
  readonly categories: Categories = {
    list: () => this.data?.categories ?? [],
    forget: (name) => this.change("POST", "/categories/forget", { name }),
  };

  /** `root`: where the API is. */
  constructor(private root: string) {
    this.status.setAttribute("role", "alert");
    const add = button("+ Entry", { className: "primary" });
    add.addEventListener("click", () => this.editEntry());
    this.element.append(
      el("h2", {}, "Calendar"),
      el(
        "p",
        { className: "hint" },
        "What you stream this week and next week. Friends see it after logging in. Click an entry to change it.",
      ),
      this.week.element,
      this.status,
      el("div", { className: "row" }, add),
      this.entries,
      el("h3", {}, "Stream-free days"),
      this.free.element,
      el("h3", {}, "Leagues"),
      this.leagues,
    );
  }

  private async api<T>(method: string, path: string, body?: unknown): Promise<T> {
    const response = await fetch(`${this.root}/calendar${path}`, {
      method,
      headers: { "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const data = await response.json().catch(() => ({}));
    if (!response.ok) throw new ApiError(data.error ?? `${response.status} ${response.statusText}`, data.retry_after, data.answers, data.total);
    return data as T;
  }

  async load() {
    try {
      const data = await this.api<Data>("GET", "");
      this.status.textContent = "";
      this.data = data;
    } catch (e) {
      // A login that ran out on the admin page looks like a network error;
      // the page says so itself.
      if (!(e instanceof TypeError)) this.status.textContent = (e as Error).message;
      return;
    }
    // Also without changes: the days move on.
    const key = `${dayAt(Date.now())} ${Math.floor(Date.now() / 600_000)} ${JSON.stringify(this.data)}`;
    if (key === this.shown) return;
    this.shown = key;
    this.week.show(this.data);
    this.free.show(this.data.free_days);
    this.showEntries(this.data.entries);
    this.showLeagues(this.data);
  }

  /** Changes something, then shows what the database has now. */
  private async change(method: string, path: string, body: unknown = {}) {
    await this.api(method, path, body);
    await this.load();
  }

  /** The same, for buttons outside of dialogs. */
  private async act(method: string, path: string, body?: unknown) {
    try {
      await this.change(method, path, body);
    } catch (e) {
      this.status.textContent = (e as Error).message;
    }
  }

  // ---------- Entries and games ----------

  private dress(item: Item<FoundGame>, node: HTMLElement): HTMLElement {
    const { entry, games } = item;
    const game = item.game ?? games?.[0];
    const open = el("button", { type: "button", className: `${node.className} cal-open` }, ...node.childNodes);
    if (game?.hidden) {
      open.classList.add("off");
      open.append(el("small", { className: "cal-status" }, "hidden"));
    } else if (games ? games.some(edited) : game && edited(game)) {
      open.append(el("small", { className: "cal-status" }, "changed"));
    }
    open.addEventListener("click", () => (entry ? this.editEntry(entry) : games ? this.editConference(games) : this.editGame(game!)));
    return open;
  }

  private showEntries(entries: Entry[]) {
    const repeats = { "": "", daily: "every day", weekly: "every week" };
    const today = dayAt(Date.now());
    const rows = entries
      .filter((e) => (e.repeat ? !e.until || e.until >= today : e.day >= today))
      .map((e) => {
        const row = el(
          "button",
          { type: "button", className: "cal-row" },
          el("strong", {}, e.title),
          el(
            "span",
            { className: "hint" },
            [
              `${e.repeat ? "from " : ""}${longDay(e.day)}, ${e.time}`,
              repeats[e.repeat],
              e.until && `until ${longDay(e.until)}`,
              e.zone !== localZone() && e.zone,
            ]
              .filter(Boolean)
              .join(" · "),
          ),
        );
        row.addEventListener("click", () => this.editEntry(e));
        return row;
      });
    this.entries.replaceChildren(...(rows.length ? [el("h3", {}, "Your entries"), ...rows] : []));
  }

  /** One dialog for own entries and found games. `found`: a game, whose category
   * and repeat can't be changed; only games can be hidden. */
  private edit(
    heading: string,
    hint: string,
    values: { title: string; day: string; time: string; category: string; repeat: Entry["repeat"]; until: string; hidden: boolean },
    found: boolean,
    save: (values: { title: string; day: string; time: string; category: string; repeat: string; until: string; hidden: boolean }) => Promise<unknown>,
    more: { label?: string; act: () => Promise<unknown> }[],
  ) {
    const title = el("input", { type: "text", required: !found, maxLength: 80, value: values.title, placeholder: "e.g. Movie night" });
    const day = dateField(values.day, true);
    const time = timeField(values.time, !found);
    const category = el("input", { type: "text", maxLength: 60, value: values.category, placeholder: "optional, e.g. NFL", disabled: found });
    const repeat = el(
      "select",
      { disabled: found },
      ...([["", "Never"], ["daily", "Every day"], ["weekly", "Every week"]] as const).map(([value, label]) =>
        el("option", { value, selected: value === values.repeat }, label),
      ),
    );
    const until = dateField(values.until);
    const untilField = field("Until (empty: no end)", until.element);
    const showUntil = () => {
      untilField.hidden = !repeat.value;
      // A mistake in a hidden field must not keep the form from being sent.
      until.input.disabled = !repeat.value;
    };
    repeat.addEventListener("change", showUntil);
    showUntil();
    const hidden = el("input", { type: "checkbox", checked: values.hidden, disabled: !found });
    dialog(
      heading,
      [
        ...(hint ? [el("p", { className: "hint" }, hint)] : []),
        field("Title", title),
        el("div", { className: "row" }, field("Day", day.element), field("Time", time.element)),
        field("Category", found ? category : categoryCombo(category, this.categories)),
        el("div", { className: "row" }, field("Repeat", repeat), untilField),
        el("label", { className: "cal-check" }, hidden, "Hide it from the calendar"),
      ],
      () =>
        save({
          title: title.value.trim(),
          day: day.value(),
          time: time.value(),
          category: category.value,
          repeat: repeat.value,
          until: repeat.value ? until.value() : "",
          hidden: hidden.checked,
        }),
      more,
    );
  }

  private editEntry(entry?: Entry) {
    const zone = entry?.zone ?? localZone();
    const path = entry ? `/entries/${entry.id}` : "/entries";
    const { title = "", day = dayAt(Date.now()), time = "20:00", category = "", repeat = "", until = "" } = entry ?? {};
    this.edit(
      entry ? "Change entry" : "New entry",
      zone === localZone() ? "" : `Day and time are in the time zone ${zone}.`,
      { title, day, time, category, repeat, until, hidden: false },
      false,
      ({ hidden: _, ...values }) => this.change("POST", path, { ...values, zone }),
      entry ? [{ act: () => this.change("DELETE", path) }] : [],
    );
  }

  /** A conference: hide it as a whole, or change one of its games. */
  private editConference(games: FoundGame[]) {
    const [first] = games;
    const hidden = el("input", { type: "checkbox", checked: !!first.hidden });
    const start = first.day ? `${longDay(first.day)}, time open` : `${longDay(dayAt(first.start * 1000))}, ${timeText(first.start * 1000)}`;
    const box = dialog(
      `${first.league} conference`,
      [
        el("p", { className: "hint" }, `${start} · ${games.length} games. Click one to change only that game.`),
        el(
          "div",
          { className: "cal-teams" },
          ...games.map((g) => {
            const row = button(g.title, { className: "cal-row" });
            row.addEventListener("click", () => {
              box.close();
              this.editGame(g);
            });
            return row;
          }),
        ),
        el("label", { className: "cal-check" }, hidden, "Hide the whole conference from the calendar"),
      ],
      async () => {
        if (hidden.checked === !!first.hidden) return;
        for (const g of games) {
          await this.api("POST", `/games/${g.id}`, {
            hidden: hidden.checked,
            title: g.title === g.found_title ? "" : g.title,
            start: g.start === g.found_start && g.day === g.found_day ? 0 : g.start,
          });
        }
        this.shown = "";
        await this.load();
      },
    );
  }

  private editGame(g: FoundGame) {
    const path = `/games/${g.id}`;
    const found = g.found_day ? `${longDay(g.found_day)}, time open` : `${longDay(dayAt(g.found_start * 1000))}, ${timeText(g.found_start * 1000)}`;
    const day = g.day || dayAt(g.start * 1000);
    const time = g.day ? "" : timeText(g.start * 1000);
    // Kept to the second unless touched; 0: as found.
    const start = (newDay: string, newTime: string) => {
      if (newTime === time && (newDay === day || !newTime)) return g.start === g.found_start && g.day === g.found_day ? 0 : g.start;
      const at = newTime ? Math.floor(new Date(`${newDay}T${newTime}`).getTime() / 1000) || 0 : 0;
      return !g.found_day && at === g.found_start ? 0 : at;
    };
    this.edit(
      "Change entry",
      `Found: ${g.found_title}, ${found}${g.status ? ` · ${g.status}` : ""}. An empty title or time means as found.`,
      { title: g.title, day, time, category: g.league, repeat: "", until: "", hidden: !!g.hidden },
      true,
      (values) =>
        this.change("POST", path, {
          hidden: values.hidden,
          title: values.title === g.found_title ? "" : values.title,
          start: start(values.day, values.time),
        }),
      edited(g) ? [{ label: "Undo changes", act: () => this.change("DELETE", path) }] : [],
    );
  }

  // ---------- Leagues ----------

  private progress = el("p", { className: "hint" });
  /** Built once: redrawing the leagues keeps what was looked up. */
  private add = this.addForm();

  private showLeagues(data: Data) {
    if (!data.hosted) {
      this.leagues.replaceChildren(
        el(
          "p",
          { className: "hint" },
          "With hosting (see the Hosting section), the calendar can fill itself with the games of leagues and teams you pick. " +
            "Your own entries and stream-free days work without it.",
        ),
      );
      return;
    }
    // Leave the form alone while Phil types in it.
    if (this.leagues.contains(document.activeElement) && document.activeElement instanceof HTMLInputElement) {
      this.shown = "";
      return;
    }
    const update = button("Update all", { disabled: this.updating || !data.leagues.length });
    update.addEventListener("click", () => this.update(data.leagues));
    this.progress.setAttribute("role", "status");
    const keyOpen = !!this.leagues.querySelector(".cal-key[open]");
    this.leagues.replaceChildren(
      el("p", { className: "hint" }, "Their games are looked up every night, with your PC on or off."),
      ...data.leagues.map((l) => this.leagueRow(l)),
      ...(data.leagues.length ? [el("div", { className: "row" }, update)] : []),
      this.progress,
      this.add,
      this.keyForm(data.own_key, keyOpen),
    );
  }

  private leagueRow(l: League): HTMLElement {
    const teams = button("Teams");
    teams.addEventListener("click", () => this.pickTeams(l));
    const update = button("Update", { disabled: this.updating });
    update.addEventListener("click", () => this.update([l]));
    const remove = button("Remove", { className: "danger" });
    remove.addEventListener("click", () => {
      if (confirm(`Remove ${l.name} and its games from the calendar?`)) this.act("DELETE", `/leagues/${l.id}`);
    });
    return el(
      "div",
      { className: "cal-league" },
      el(
        "div",
        {},
        el("strong", {}, l.name),
        el("small", { className: "hint" }, ` ${l.sport}`),
        el("div", { className: "hint" }, l.teams.length ? l.teams.map((t) => t || "All teams").join(", ") : "All teams"),
        el("div", { className: "hint" }, `${l.synced ? `Last update: ${when(l.synced)}` : "Not updated yet"}${this.current === l.id ? " · updating…" : ""}`),
        ...(l.error && this.current !== l.id ? [el("div", { className: "error" }, `The last update failed: ${l.error}`)] : []),
      ),
      el("div", { className: "row" }, update, teams, remove),
    );
  }

  /** `then` runs once the dialog is closed. */
  private pickTeams(l: League, then?: () => void) {
    const all = el("input", { type: "checkbox", checked: !l.teams.length || l.teams.includes("") });
    const picked = l.teams.filter(Boolean);
    const asked = (at: number) => (at ? `Team list from ${when(at)}.` : "The full team list wasn't asked for yet: these play in the games found.");
    const status = el("p", { className: "hint" }, asked(l.teams_at));
    status.setAttribute("role", "status");
    const list = el("div", { className: "cal-teams" });
    const inputs = () => [...list.querySelectorAll("input")];
    const box = (name: string, checked: boolean) =>
      el("label", { className: "cal-check" }, el("input", { type: "checkbox", value: name, checked }), name);
    /** Adds teams in alphabetical order; keeps what is ticked. */
    const show = (teams: string[]) => {
      const ticked = new Map(inputs().map((i) => [i.value, i.checked]));
      for (const t of teams) if (!ticked.has(t)) ticked.set(t, picked.includes(t));
      list.replaceChildren(...[...ticked].sort(([a], [b]) => a.localeCompare(b)).map(([t, on]) => box(t, on)));
    };
    show([...l.known_teams, ...picked]);
    const typed = el("input", { type: "text", maxLength: 60, placeholder: "Another team" });
    const add = button("Add");
    const updateTeams = button("Update teams", { title: "Asks TheSportsDB for the league's teams" });
    const addTyped = () => {
      const name = typed.value.trim();
      typed.value = "";
      if (!name) return;
      show([name]);
      for (const i of inputs()) if (i.value === name) i.checked = true;
    };
    add.addEventListener("click", addTyped);
    typed.addEventListener("keydown", (e) => {
      if (e.key !== "Enter") return;
      e.preventDefault();
      addTyped();
    });
    const opened = dialog(
      l.name,
      [
        el("label", { className: "cal-check" }, all, el("strong", {}, "All teams")),
        el("p", { className: "hint" }, "Every game; those at the same time become one entry, the conference."),
        el("p", { className: "hint" }, "Teams whose games always get their own entry:"),
        list,
        status,
        el("div", { className: "row" }, updateTeams, typed, add),
      ],
      () => {
        addTyped();
        const teams = inputs().filter((i) => i.checked).map((i) => i.value);
        if (!teams.length && !all.checked) throw new Error("Pick a team, or All teams.");
        return this.change("POST", `/leagues/${l.id}`, { teams: all.checked ? ["", ...teams] : teams });
      },
    );
    if (then) opened.addEventListener("close", then);
    // Only when asked: TheSportsDB allows few requests.
    updateTeams.addEventListener("click", () => {
      updateTeams.disabled = true;
      status.textContent = "Getting the league's teams…";
      this.patiently(
        () => this.api<{ teams: string[] }>("POST", `/leagues/${l.id}/teams`, {}),
        (countdown) => status.replaceChildren(countdown),
        () => opened.open,
      ).then(
        ({ teams }) => {
          show(teams);
          l.teams_at = Math.floor(Date.now() / 1000);
          status.textContent = teams.length ? `${teams.length} teams found.` : "TheSportsDB names no teams for this league.";
          updateTeams.disabled = false;
        },
        (e) => {
          status.textContent = `Couldn't get the teams: ${(e as Error).message}`;
          updateTeams.disabled = false;
        },
      );
    });
  }

  private addForm(): HTMLElement {
    const link = el("input", { type: "text", placeholder: "League address from thesportsdb.com, or its number" });
    link.setAttribute("aria-label", "League to add");
    const look = el("button", { type: "submit" }, "Look up");
    const result = el("div", { className: "cal-preview" });
    const form = el("form", {}, el("div", { className: "row" }, link, look), result);
    form.addEventListener("submit", async (e) => {
      e.preventDefault();
      look.disabled = true;
      result.replaceChildren(el("p", { className: "hint" }, "Looking it up…"));
      try {
        const found = await this.patiently(
          () => this.api<{ id: string; name: string; sport: string; games: Game[] }>("POST", "/leagues/look-up", { link: link.value }),
          (countdown) => result.replaceChildren(el("p", { className: "hint" }, countdown)),
        );
        const add = button(`Add ${found.name}`, { className: "primary" });
        add.addEventListener("click", async () => {
          add.disabled = true;
          const note = el("p", { className: "hint" });
          result.append(note);
          try {
            await this.patiently(
              () => this.api("POST", "/leagues", { link: found.id }),
              (countdown) => note.replaceChildren(countdown),
            );
          } catch (err) {
            add.disabled = false;
            note.className = "error";
            note.textContent = (err as Error).message;
            return;
          }
          link.value = "";
          result.replaceChildren();
          this.shown = "";
          await this.load();
          const league = this.data?.leagues.find((l) => l.id === found.id);
          if (league) this.pickTeams(league, () => this.update([league]));
        });
        result.replaceChildren(
          el("p", {}, el("strong", {}, found.name), el("span", { className: "hint" }, ` ${found.sport}`)),
          ...(found.games.length
            ? found.games.map((g) =>
                el(
                  "p",
                  { className: "hint" },
                  `Next: ${g.title}, ${g.day ? `${longDay(g.day)}, time open` : `${longDay(dayAt(g.start * 1000))}, ${timeText(g.start * 1000)}`}`,
                ),
              )
            : [el("p", { className: "hint" }, "No game planned at the moment.")]),
          el("div", { className: "row" }, add),
        );
      } catch (err) {
        result.replaceChildren(el("p", { className: "error" }, (err as Error).message));
      } finally {
        look.disabled = false;
      }
    });
    return form;
  }

  private keyForm(own: boolean, open: boolean): HTMLElement {
    const key = el("input", { type: "password", autocomplete: "off", placeholder: own ? "Stored (type to replace)" : "API key" });
    key.setAttribute("aria-label", "TheSportsDB API key");
    const clear = button("Use the free key");
    clear.addEventListener("click", () => this.act("POST", "/key", { key: "" }));
    const form = el("form", { className: "row" }, key, el("button", { type: "submit" }, "Save"), ...(own ? [clear] : []));
    form.addEventListener("submit", (e) => {
      e.preventDefault();
      const value = key.value.trim();
      key.value = "";
      key.blur();
      if (value) this.act("POST", "/key", { key: value });
    });
    return el(
      "details",
      { className: "cal-key", open },
      el("summary", { className: "hint" }, own ? "Uses your own TheSportsDB key" : "Uses TheSportsDB's free key"),
      el("p", { className: "hint" }, "Only needed if you have a paid key: updates are then quicker. It's kept in your database and never shown again."),
      form,
    );
  }

  /**
   * Waits as long as TheSportsDB asks for and tries again. `show` gets the
   * countdown with a button to try right away.
   */
  private async patiently<T>(work: () => Promise<T>, show: (countdown: Node) => void = () => undefined, wanted = () => true): Promise<T> {
    let refused = "TheSportsDB allows only a few requests a minute.";
    for (let tries = 0; ; ) {
      try {
        return await work();
      } catch (e) {
        if (!(e instanceof ApiError) || !e.retryAfter || tries >= 3) throw e;
        const text = el("span");
        const of = e.total > e.answers ? ` of about ${e.total}` : "";
        const got = e.answers ? ` ${e.answers}${of} ${e.answers === 1 && !of ? "answer is" : "answers are"} here already.` : "";
        const now = button("Retry now");
        show(el("span", { className: "cal-wait" }, text, now));
        let clicked = false;
        const click = new Promise<void>((done) =>
          now.addEventListener("click", () => {
            clicked = true;
            now.disabled = true;
            text.textContent = "Trying again…";
            done();
          }),
        );
        for (let s = e.retryAfter; s > 0 && !clicked; s--) {
          text.textContent = `${refused}${got} Going on in ${s} s…`;
          await Promise.race([click, new Promise((done) => setTimeout(done, 1000))]);
          if (!wanted()) throw e;
        }
        now.disabled = true;
        // Tries by hand don't count. A refusal comes back at once, so make
        // sure that both the try and its result can be seen.
        if (clicked) await new Promise((done) => setTimeout(done, 600));
        else tries++;
        refused = `Tried at ${new Date().toLocaleTimeString("de-DE")}: TheSportsDB still refuses.`;
      }
    }
  }

  /** "Update": one league after another, so each stays within the limits. */
  private async update(leagues: League[]) {
    if (this.updating || !leagues.length) return;
    this.updating = true;
    const refresh = () => {
      this.shown = "";
      return this.load();
    };
    const failed: string[] = [];
    for (const [i, l] of leagues.entries()) {
      this.current = l.id;
      await refresh();
      const step = `${l.name} (${i + 1} of ${leagues.length})`;
      const text = `Updating ${step}…`;
      this.progress.textContent = text;
      try {
        await this.patiently(
          () => {
            this.progress.textContent = text;
            return this.api("POST", `/leagues/${l.id}/sync`, {});
          },
          (wait) => {
            this.progress.replaceChildren(`${step}: `, wait);
          },
        );
      } catch (e) {
        failed.push(`${l.name}: ${(e as Error).message}`);
      }
    }
    this.current = "";
    this.updating = false;
    this.progress.textContent = failed.length ? `Not everything could be updated. ${failed.join(" ")}` : "Updated.";
    await refresh();
  }
}

// ---------- Stream-free days ----------

/** Weeks shown at a time. */
const WEEKS = 6;

/**
 * Days to mark as stream-free. Mouse: click one, or drag over several. Touch:
 * tap the first day, then the last. Keyboard: arrows, Shift+arrows for
 * several, Enter. All chosen days become what the first one wasn't.
 */
class FreeDays {
  readonly element = el("div", { className: "cal-picker" });
  private first = mondayOf(dayAt(Date.now()));
  private free = new Set<string>();
  /** Where a choice began, and its other end. */
  private anchor?: string;
  private end?: string;
  private dragging = false;
  private pointer = "mouse";
  private focused = dayAt(Date.now());
  private grid = el("div", { className: "cal-picker-days" });
  private title = el("strong", {});
  private hint = el("p", { className: "hint" });
  private earlier = button("‹", { title: "Earlier" });

  constructor(private set: (days: string[], free: boolean) => Promise<void>) {
    const later = button("›", { title: "Later" });
    this.earlier.setAttribute("aria-label", "Earlier");
    later.setAttribute("aria-label", "Later");
    this.earlier.addEventListener("click", () => this.move(-4));
    later.addEventListener("click", () => this.move(4));
    this.hint.setAttribute("role", "status");
    this.grid.setAttribute("role", "group");
    this.grid.setAttribute("aria-label", "Stream-free days");
    this.element.append(
      el("div", { className: "row cal-picker-head" }, this.earlier, this.title, later),
      this.grid,
      this.hint,
    );
    this.grid.addEventListener("pointerdown", (e) => this.down(e));
    this.grid.addEventListener("pointerover", (e) => {
      const day = this.dayOf(e.target);
      if (this.dragging && day) this.reach(day);
    });
    window.addEventListener("pointerup", () => {
      if (!this.dragging) return;
      this.dragging = false;
      this.finish();
    });
    window.addEventListener("pointercancel", () => {
      if (this.dragging) this.cancel();
    });
    this.grid.addEventListener("click", (e) => this.click(e));
    this.grid.addEventListener("keydown", (e) => this.key(e));
    this.build();
  }

  show(days: string[]) {
    this.free = new Set(days);
    const monday = mondayOf(dayAt(Date.now()));
    if (this.first < monday) {
      this.first = monday;
      this.build();
    }
    this.paint();
  }

  private dayOf(target: EventTarget | null): string | undefined {
    const cell = target instanceof Element ? target.closest<HTMLButtonElement>("button[data-day]") : null;
    return cell && !cell.disabled ? cell.dataset.day : undefined;
  }

  private move(weeks: number) {
    const monday = mondayOf(dayAt(Date.now()));
    const to = addDays(this.first, weeks * 7);
    this.first = to < monday ? monday : to;
    this.build();
  }

  private build() {
    const today = dayAt(Date.now());
    const days = daysBetween(this.first, addDays(this.first, WEEKS * 7 - 1));
    if (!days.includes(this.focused) || this.focused < today) this.focused = days.find((d) => d >= today)!;
    this.earlier.disabled = this.first <= mondayOf(today);
    const month = (day: string) => dayText(day, { month: "short", year: "numeric" });
    this.title.textContent = `${month(days[0])} – ${month(days.at(-1)!)}`;
    this.grid.replaceChildren(
      ...days.slice(0, 7).map((d) => el("span", { className: "hint", ariaHidden: "true" }, dayText(d, { weekday: "short" }))),
      ...days.map((day, i) => {
        const start = i === 0 || day.endsWith("-01");
        const cell = button(dayText(day, start ? { day: "numeric", month: "short" } : { day: "numeric" }), { disabled: day < today });
        cell.dataset.day = day;
        return cell;
      }),
    );
    this.paint();
  }

  private chosen(): string[] {
    const today = dayAt(Date.now());
    return this.anchor ? daysBetween(this.anchor, this.end ?? this.anchor).filter((d) => d >= today) : [];
  }

  private paint() {
    const chosen = new Set(this.chosen());
    const makeFree = !!this.anchor && !this.free.has(this.anchor);
    for (const cell of this.grid.querySelectorAll<HTMLButtonElement>("button")) {
      const day = cell.dataset.day!;
      const free = this.free.has(day);
      cell.classList.toggle("free", chosen.has(day) ? makeFree : free);
      cell.classList.toggle("chosen", chosen.has(day));
      cell.setAttribute("aria-pressed", String(free));
      cell.setAttribute("aria-label", `${dayText(day, { weekday: "long", day: "numeric", month: "long", year: "numeric" })}${free ? ", stream-free" : ""}`);
      cell.tabIndex = day === this.focused ? 0 : -1;
    }
    this.hint.textContent =
      this.anchor && this.pointer === "touch"
        ? "Now tap the last day (the same one again for a single day)."
        : matchMedia("(pointer: coarse)").matches
          ? "Tap the first day, then the last. The calendar marks these days; games and entries still show."
          : "Click a day, or drag over several. The calendar marks these days; games and entries still show.";
  }

  private begin(day: string) {
    this.anchor = day;
    this.end = day;
    this.focused = day;
    this.paint();
  }

  private reach(day: string) {
    this.end = day;
    this.paint();
  }

  private cancel() {
    this.anchor = this.end = undefined;
    this.dragging = false;
    this.paint();
  }

  private async finish() {
    const days = this.chosen();
    const free = !!this.anchor && !this.free.has(this.anchor);
    this.anchor = this.end = undefined;
    if (!days.length) return this.paint();
    const before = new Set(this.free);
    for (const day of days) {
      if (free) this.free.add(day);
      else this.free.delete(day);
    }
    this.paint();
    try {
      await this.set(days, free);
    } catch (e) {
      this.free = before;
      this.paint();
      this.hint.textContent = (e as Error).message;
    }
  }

  private down(e: PointerEvent) {
    this.pointer = e.pointerType;
    const day = this.dayOf(e.target);
    if (e.pointerType === "touch" || e.button !== 0 || !day) return;
    // No text selection; the focus still goes there.
    e.preventDefault();
    // A pen would keep sending its events to the first day.
    if (e.target instanceof Element && e.target.hasPointerCapture(e.pointerId)) e.target.releasePointerCapture(e.pointerId);
    this.dragging = true;
    this.begin(day);
    this.focus();
  }

  private click(e: MouseEvent) {
    const day = this.dayOf(e.target);
    // A mouse click is done with already; without a pointer (screen readers), it's one day.
    if (!day || (e.detail > 0 && this.pointer !== "touch")) return;
    if (e.detail === 0 || this.anchor) {
      if (!this.anchor) this.begin(day);
      this.reach(day);
      this.finish();
    } else {
      this.begin(day);
    }
  }

  private key(e: KeyboardEvent) {
    const step = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -7, ArrowDown: 7 }[e.key];
    this.pointer = "keyboard";
    if (step) {
      e.preventDefault();
      const day = addDays(this.focused, step);
      if (day < dayAt(Date.now())) return;
      if (!e.shiftKey) this.anchor = this.end = undefined;
      else if (!this.anchor) this.anchor = this.focused;
      if (e.shiftKey) this.end = day;
      if (day < this.first) this.move(-4);
      if (day > addDays(this.first, WEEKS * 7 - 1)) this.move(4);
      this.focused = day;
      this.paint();
      this.focus();
    } else if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      if (!this.anchor) this.begin(this.focused);
      this.finish();
    } else if (e.key === "Escape") {
      this.cancel();
    }
  }

  private focus() {
    this.grid.querySelector<HTMLElement>(`[data-day="${this.focused}"]`)?.focus();
  }
}
