// Run with `npm test` (Node runs TypeScript by itself).
import assert from "node:assert/strict";
import { test } from "node:test";
import { type CalendarData, dayAt, daysBetween, type Entry, instant, itemsByDay, mondayOf, twoWeeks, withMine } from "../src/calendar-days.ts";

const BERLIN = "Europe/Berlin";
const at = (iso: string) => Date.parse(iso);
const entry = (more: Partial<Entry>): Entry => ({
  id: "e",
  title: "Movie",
  category: "",
  day: "2027-03-22",
  time: "20:00",
  zone: BERLIN,
  repeat: "",
  until: "",
  ...more,
});
const game = (id: string, start: string, more = {}) => ({ id, league: "L", title: id, start: at(start) / 1000, day: "", status: "" as const, ...more });
/** `day: title@UTC time` of everything shown. */
const shown = (data: Partial<CalendarData>, now: string, zone = BERLIN) =>
  [...itemsByDay({ entries: [], games: [], free_days: [], ...data }, at(now), zone)].flatMap(([day, items]) =>
    items.map((i) => `${day}: ${i.title}@${i.at === null ? "open" : new Date(i.at).toISOString().slice(0, 16)}`),
  );

test("weeks start on Monday, also over New Year", () => {
  assert.equal(mondayOf("2027-01-03"), "2026-12-28");
  assert.equal(mondayOf("2026-12-28"), "2026-12-28");
  const days = twoWeeks(at("2027-01-03T22:59:00Z"), BERLIN);
  assert.deepEqual([days[0], days[13], days.length], ["2026-12-28", "2027-01-10", 14]);
  assert.equal(twoWeeks(at("2027-01-03T23:00:00Z"), BERLIN)[0], "2027-01-04", "midnight in Berlin");
  assert.deepEqual(daysBetween("2027-03-01", "2027-02-27"), ["2027-02-27", "2027-02-28", "2027-03-01"]);
});

test("local times around clock changes", () => {
  const time = (day: string, t: string, zone = BERLIN) => new Date(instant(day, t, zone)).toISOString().slice(0, 16);
  assert.equal(time("2027-03-27", "20:00"), "2027-03-27T19:00");
  assert.equal(time("2027-03-28", "20:00"), "2027-03-28T18:00");
  assert.equal(time("2027-03-28", "02:30"), "2027-03-28T01:30", "skipped: shown as 03:30");
  assert.equal(dayAt(instant("2027-10-31", "02:30", BERLIN), BERLIN), "2027-10-31");
  assert.equal(time("2027-10-31", "20:00"), "2027-10-31T19:00");
  assert.equal(time("2027-01-01", "00:00", "Pacific/Kiritimati"), "2026-12-31T10:00");
  assert.equal(time("2027-01-01", "12:00", "Asia/Kolkata"), "2027-01-01T06:30");
  assert.ok(Number.isFinite(instant("2027-01-01", "12:00", "Not/AZone")));
});

test("games of a whole league at the same time are one conference", () => {
  const all = { conference: 1 };
  const games = [
    game("a", "2027-01-09T14:30:00Z", all),
    game("b", "2027-01-09T14:30:00Z", all),
    game("c", "2027-01-09T17:30:00Z", all),
    game("other league", "2027-01-09T14:30:00Z", { ...all, league: "M" }),
    game("one team's", "2027-01-09T14:30:00Z"),
    game("off", "2027-01-09T14:30:00Z", { ...all, status: "postponed" as const }),
    game("hidden", "2027-01-09T14:30:00Z", { ...all, hidden: 1 }),
    game("open 1", "2027-01-10T00:00:00Z", { ...all, day: "2027-01-10" }),
    game("open 2", "2027-01-10T00:00:00Z", { ...all, day: "2027-01-10" }),
  ];
  const now = "2027-01-08T12:00:00Z";
  assert.deepEqual(shown({ games }, now).sort(), [
    "2027-01-09: Conference@2027-01-09T14:30",
    "2027-01-09: c@2027-01-09T17:30",
    "2027-01-09: hidden@2027-01-09T14:30",
    "2027-01-09: off@2027-01-09T14:30",
    "2027-01-09: one team's@2027-01-09T14:30",
    "2027-01-09: other league@2027-01-09T14:30",
    "2027-01-10: Conference@open",
  ]);
  const items = itemsByDay({ entries: [], games, free_days: [] }, at(now), BERLIN).get("2027-01-09")!;
  assert.deepEqual(items.find((i) => i.games)!.games!.map((g) => g.id), ["a", "b"]);
});

test("repeats keep their local time and end", () => {
  const weekly = entry({ day: "2027-03-15", repeat: "weekly" });
  assert.deepEqual(shown({ entries: [weekly] }, "2027-03-24T12:00:00Z"), [
    "2027-03-22: Movie@2027-03-22T19:00",
    "2027-03-29: Movie@2027-03-29T18:00",
  ]);
  assert.deepEqual(shown({ entries: [{ ...weekly, until: "2027-03-28" }] }, "2027-03-24T12:00:00Z").length, 1);
  const daily = entry({ day: "2027-03-23", until: "2027-03-25", repeat: "daily" });
  assert.deepEqual(shown({ entries: [daily] }, "2027-03-24T12:00:00Z").map((s) => s.slice(0, 10)), ["2027-03-23", "2027-03-24", "2027-03-25"]);
});

test("the whole of both weeks, past days too", () => {
  const entries = [entry({ day: "2027-03-15", repeat: "daily" })];
  const days = shown({ entries }, "2027-03-24T12:00:00Z").map((s) => s.slice(0, 10));
  assert.deepEqual([days[0], days.at(-1)], ["2027-03-22", "2027-04-04"]);
});

test("another time zone can mean another day", () => {
  const late = entry({ day: "2027-03-24", time: "23:30", zone: "America/New_York" });
  assert.deepEqual(shown({ entries: [late] }, "2027-03-24T12:00:00Z"), ["2027-03-25: Movie@2027-03-25T03:30"]);
  // Monday evening there is still Monday here, on the week's first day.
  const early = entry({ day: "2027-03-22", time: "08:00", zone: "Asia/Tokyo" });
  assert.deepEqual(shown({ entries: [early] }, "2027-03-24T12:00:00Z", "America/New_York"), []);
});

test("games, open times and stream-free days", () => {
  const games = [
    game("late", "2027-03-24T23:30:00Z"),
    game("b", "2027-03-24T18:00:00Z"),
    game("a", "2027-03-24T18:00:00Z"),
    game("open", "2027-03-24T00:00:00Z", { day: "2027-03-24" }),
    game("free", "2027-03-26T18:00:00Z"),
    game("free open", "2027-03-26T00:00:00Z", { day: "2027-03-26" }),
    game("last week", "2027-03-21T18:00:00Z"),
  ];
  const own = entry({ day: "2027-03-26", title: "Own" });
  assert.deepEqual(shown({ games, entries: [own], free_days: ["2027-03-26"] }, "2027-03-24T12:00:00Z"), [
    "2027-03-24: a@2027-03-24T18:00",
    "2027-03-24: b@2027-03-24T18:00",
    "2027-03-24: open@open",
    "2027-03-25: late@2027-03-24T23:30",
    "2027-03-26: free@2027-03-26T18:00",
    "2027-03-26: Own@2027-03-26T19:00",
    "2027-03-26: free open@open",
  ]);
});

test("an own calendar: Phil's streams and picked games, each once", () => {
  const all = { conference: 1 };
  const soon = "2027-01-09T14:30:00Z";
  const data: CalendarData = {
    entries: [entry({ day: "2027-01-09" })],
    games: [game("team", soon), game("a", soon, all), game("b", soon, all), game("c", soon, all)],
    free_days: ["2027-01-10"],
  };
  const look = (d: CalendarData) => d.games.map((g) => `${g.id}${g.conference ? " conference" : ""}${g.extra ? " extra" : ""}`).sort();
  const games = [game("a", soon, { conference: 0 }), game("team", soon, all), game("x", soon, all), game("y", soon, { conference: 0 })];

  const both = withMine(data, { streams: true, games });
  assert.deepEqual(look(both), ["a", "b conference", "c conference", "team", "x conference extra", "y extra"]);
  assert.deepEqual([both.entries.length, both.free_days.length], [1, 1]);
  const own = withMine(data, { streams: false, games });
  assert.deepEqual(look(own), ["a", "team", "x conference extra", "y extra"]);
  assert.deepEqual([own.entries, own.free_days], [[], []]);
  assert.deepEqual(look(withMine(data, { streams: true, games: [] })), look(data));

  // Conferences of streamed and other games stay apart.
  const mixed = withMine(data, { streams: true, games: [game("x", soon, all), game("y", soon, all)] });
  const items = [...itemsByDay(mixed, at("2027-01-08T12:00:00Z"), BERLIN).values()].flat();
  assert.deepEqual(items.filter((i) => i.games).map((i) => i.games!.map((g) => g.id).join()).sort(), ["a,b,c", "x,y"]);
});
