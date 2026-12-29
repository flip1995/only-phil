// The stream calendar's rules: which entry shows on which day of this week
// and next week, in the visitor's time zone. No DOM (see calendar.ts).

/** One of Phil's own entries, in the time zone it was made in. */
export type Entry = {
  id: string;
  title: string;
  /** A league's name, or one of Phil's own; "": none. */
  category: string;
  /** First (or only) day, YYYY-MM-DD. */
  day: string;
  time: string;
  zone: string;
  repeat: "" | "daily" | "weekly";
  /** Last day of a repeat; "": no end. */
  until: string;
  /** Only Phil gets hidden entries. */
  hidden?: number;
};

export type Game = {
  id: string;
  league: string;
  title: string;
  /** Unix seconds. */
  start: number;
  /** The date, while the time isn't known. */
  day: string;
  status: "" | "postponed" | "cancelled";
  /** 1: shown because of "All teams", not for a picked team. */
  conference?: number;
  /** Only Phil gets hidden games. */
  hidden?: number;
  /** Only in the friend's own calendar: Phil doesn't stream it. */
  extra?: boolean;
};

export type CalendarData<G extends Game = Game> = { entries: Entry[]; games: G[]; free_days: string[] };

export type Item<G extends Game = Game> = {
  title: string;
  /** Milliseconds; null: the time isn't known yet. */
  at: number | null;
  entry?: Entry;
  game?: G;
  /** A conference: games of a league that start at the same time, without those of picked teams. */
  games?: G[];
};

/** A friend's own calendar: with Phil's streams or without, and the games picked. */
export type Mine = { streams: boolean; games: Game[] };

/** Phil's calendar and the friend's own games together, each game once. */
export function withMine(data: CalendarData, mine: Mine): CalendarData {
  const streamed = new Map(data.games.map((g) => [g.id, g]));
  const own = mine.games.map((g) => {
    const stream = streamed.get(g.id);
    // A picked team stands alone, also in a conference of Phil's.
    return stream ? { ...stream, conference: g.conference ? stream.conference : 0 } : { ...g, extra: true };
  });
  if (!mine.streams) return { entries: [], games: own, free_days: [] };
  const picked = new Set(own.map((g) => g.id));
  return { ...data, games: [...data.games.filter((g) => !picked.has(g.id)), ...own] };
}

const DAY_MS = 24 * 3600 * 1000;

export const localZone = () => Intl.DateTimeFormat().resolvedOptions().timeZone;

const formats = new Map<string, Intl.DateTimeFormat | null>();

/** The wall clock in `zone` at `ms`, as if it were UTC; an unknown zone counts as the visitor's. */
function wallClock(ms: number, zone: string): number {
  let format = formats.get(zone);
  if (format === undefined) {
    try {
      format = new Intl.DateTimeFormat("en-US", {
        timeZone: zone,
        hourCycle: "h23",
        year: "numeric",
        month: "numeric",
        day: "numeric",
        hour: "numeric",
        minute: "numeric",
        second: "numeric",
      });
    } catch {
      format = null;
    }
    formats.set(zone, format);
  }
  if (!format) return wallClock(ms, localZone());
  const part: Record<string, number> = {};
  for (const { type, value } of format.formatToParts(ms)) part[type] = Number(value);
  return Date.UTC(part.year, part.month - 1, part.day, part.hour, part.minute, part.second);
}

/** The day (YYYY-MM-DD) in `zone` at `ms`. */
export const dayAt = (ms: number, zone = localZone()) => new Date(wallClock(ms, zone)).toISOString().slice(0, 10);

const utc = (day: string) => Date.parse(`${day}T00:00:00Z`);

export const addDays = (day: string, days: number) => new Date(utc(day) + days * DAY_MS).toISOString().slice(0, 10);

/** The Monday of the day's week. */
export const mondayOf = (day: string) => addDays(day, -((new Date(utc(day)).getUTCDay() + 6) % 7));

/** Every day from `a` to `b`, in either order. */
export function daysBetween(a: string, b: string): string[] {
  const [first, last] = a <= b ? [a, b] : [b, a];
  const days = [];
  for (let day = first; day <= last; day = addDays(day, 1)) days.push(day);
  return days;
}

/** When a wall clock in `zone` shows this day and time (ms). A time that is
 * skipped when clocks go forward moves on by the skipped hour. */
export function instant(day: string, time: string, zone: string): number {
  const wall = Date.parse(`${day}T${time}:00Z`);
  const first = wall - (wallClock(wall, zone) - wall);
  const second = wall - (wallClock(first, zone) - first);
  return wallClock(second, zone) === wall ? second : Math.max(first, second);
}

function happensOn(entry: Entry, day: string): boolean {
  if (!entry.repeat) return day === entry.day;
  if (day < entry.day || (entry.until && day > entry.until)) return false;
  return entry.repeat === "daily" || (utc(day) - utc(entry.day)) % (7 * DAY_MS) === 0;
}

/** Monday of this week to Sunday of the next, in the visitor's time zone. */
export function twoWeeks(now: number, zone = localZone()): string[] {
  const monday = mondayOf(dayAt(now, zone));
  return daysBetween(monday, addDays(monday, 13));
}

/** What shows on each of the two weeks' days: by time, open times last.
 * Stream-free days keep their games and entries; they only look different. */
export function itemsByDay<G extends Game>(data: CalendarData<G>, now: number, zone = localZone()): Map<string, Item<G>[]> {
  const days = twoWeeks(now, zone);
  const items = new Map<string, Item<G>[]>(days.map((d) => [d, []]));
  const add = (day: string, item: Item<G>) => {
    items.get(day)?.push(item);
  };
  const conferences = new Map<string, Item<G> & { games: G[]; day: string }>();
  for (const game of data.games) {
    const at = game.day ? null : game.start * 1000;
    const day = at === null ? game.day : dayAt(at, zone);
    if (!game.conference) {
      add(day, { title: game.title, at, game });
      continue;
    }
    const key = [game.league, at ?? day, game.status, game.hidden ?? 0, game.extra ?? false].join("|");
    const conference = conferences.get(key) ?? { title: "Conference", at, games: [], day };
    conference.games.push(game);
    conferences.set(key, conference);
  }
  for (const { day, ...item } of conferences.values()) {
    const [game] = item.games;
    add(day, item.games.length > 1 ? item : { title: game.title, at: item.at, game });
  }
  // One day more on both sides: the entry's time zone may be on another date.
  for (const day of daysBetween(addDays(days[0], -1), addDays(days[13], 1))) {
    for (const entry of data.entries) {
      if (!happensOn(entry, day)) continue;
      const at = instant(day, entry.time, entry.zone);
      add(dayAt(at, zone), { title: entry.title, at, entry });
    }
  }
  for (const list of items.values()) {
    list.sort((a, b) => (a.at ?? Infinity) - (b.at ?? Infinity) || a.title.localeCompare(b.title));
  }
  return items;
}
