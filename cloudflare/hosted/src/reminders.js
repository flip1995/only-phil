// Which calendar entries get a reminder, and what it says: the same rules as
// src/push/reminders.rs on the PC (test-vectors.json has the cases).

const DAY_MS = 24 * 3600 * 1000;
/** Reminders go out this long before the start (seconds). */
export const LEAD_SECS = 30 * 60;
/** Titles (and details) in one notification. */
const MAX_NAMED = 3;
/** Stands for Phil's own entries in a list of leagues. */
export const OWN = "own";
/** Follows the league of a game that is only in the friend's own calendar. */
const NOT_STREAMED = ", not streamed by Phil";

const formats = new Map();

/** The wall clock in `zone` at `ms`, as if it were UTC; null: unknown zone. */
function wallClock(ms, zone) {
  let format = formats.get(zone);
  if (format === undefined) {
    const n = "numeric";
    try {
      format = new Intl.DateTimeFormat("en-US", {
        timeZone: zone,
        hourCycle: "h23",
        year: n,
        month: n,
        day: n,
        hour: n,
        minute: n,
        second: n,
      });
    } catch {
      format = null;
    }
    formats.set(zone, format);
  }
  if (!format) return null;
  const part = {};
  for (const { type, value } of format.formatToParts(ms)) part[type] = Number(value);
  return Date.UTC(part.year, part.month - 1, part.day, part.hour, part.minute, part.second);
}

const dayText = (ms) => new Date(ms).toISOString().slice(0, 10);
const utc = (day) => Date.parse(`${day}T00:00:00Z`);

/** When a wall clock in `zone` shows this day and time (ms); a skipped time moves on (as web/src/calendar-days.ts). */
function instant(day, time, zone) {
  const wall = Date.parse(`${day}T${time}:00Z`);
  const first = wall - (wallClock(wall, zone) - wall);
  const second = wall - (wallClock(first, zone) - first);
  return wallClock(second, zone) === wall ? second : Math.max(first, second);
}

/** When an entry starts after `from` and until `to` (Unix seconds); 0: it doesn't. */
function starts(entry, from, to, philsZone) {
  const { day: first, repeat, until } = entry;
  // Most entries are far away in every time zone.
  if (!repeat && Math.abs(utc(first) - from * 1000) > 3 * DAY_MS) return 0;
  const zone = wallClock(0, entry.zone) === null ? philsZone : entry.zone;
  const today = utc(dayText(wallClock(from * 1000, zone)));
  for (let ms = today - DAY_MS; ms <= today + DAY_MS; ms += DAY_MS) {
    const day = dayText(ms);
    if (repeat ? day < first || (until && day > until) : day !== first) continue;
    if (repeat === "weekly" && (ms - utc(first)) % (7 * DAY_MS)) continue;
    const at = instant(day, entry.time, zone) / 1000;
    if (at > from && at <= to) return at;
  }
  return 0;
}

const compare = (a, b) => (a < b ? -1 : a > b ? 1 : 0);

/** Phil's streams, no own calendar. */
const STREAMS = { reminders: true, muted: [], mine: false, mine_muted: [], games: {} };

/**
 * What starts in the next LEAD_SECS and is wanted, in order: `{ start, title,
 * detail }`. `zone`: Phil's. `wants`: Phil's streams (`reminders`, without the
 * leagues in `muted`, which can have OWN for his entries) and the own calendar
 * (`mine`, without `mine_muted`; `games`: leagues with team names, none: all).
 */
export function soon({ entries, games, free_days }, now, zone, wants = STREAMS) {
  const to = now + LEAD_SECS;
  const isFree = (start) => free_days.length > 0 && free_days.includes(dayText(wallClock(start * 1000, zone)));
  const items = [];
  const add = ({ start }, title, detail, streamed) => items.push({ start, title, detail: detail + (streamed ? "" : NOT_STREAMED) });
  const conferences = new Map();
  for (const game of games) {
    const { start, league_id: id, home, away } = game;
    if (start <= now || start > to) continue;
    const streamed = !!(game.streamed ?? 1) && !isFree(start);
    const teams = wants.mine && !wants.mine_muted.includes(id) ? wants.games[id] : undefined;
    const picked = !!teams && (!teams.length || teams.includes(home) || teams.includes(away));
    if (!(streamed && wants.reminders && !wants.muted.includes(id)) && !picked) continue;
    if ((picked && teams.length) || (streamed && !game.conference)) {
      add(game, game.title, game.league, streamed);
      continue;
    }
    const key = `${start}|${id}|${streamed}`;
    const conference = conferences.get(key) ?? { streamed, list: [] };
    conference.list.push(game);
    conferences.set(key, conference);
  }
  for (const { streamed, list } of conferences.values()) {
    const [game] = list;
    if (list.length > 1) add(game, `${game.league} conference`, `${list.length} games`, streamed);
    else add(game, game.title, game.league, streamed);
  }
  if (wants.reminders && !wants.muted.includes(OWN)) {
    for (const entry of entries) {
      const start = starts(entry, now, to, zone);
      if (start && !isFree(start)) add({ start }, entry.title, entry.note, true);
    }
  }
  return items.sort((a, b) => a.start - b.start || compare(a.title, b.title) || compare(a.detail, b.detail));
}

/** The notification for things that start at the same time. The browser adds the time. */
export function message(items) {
  const titles = items.map((i) => i.title);
  const more = titles.length - MAX_NAMED;
  const details = [...new Set(items.map((i) => i.detail).filter(Boolean))];
  const { start } = items[0];
  return {
    title: titles.slice(0, MAX_NAMED).join(" + ") + (more > 0 ? ` + ${more} more` : ""),
    body: details.slice(0, MAX_NAMED).join(" · "),
    at: start,
    tag: `reminder-${start}`,
  };
}
