// What a calendar entry, a league or a team list may look like, the same as in
// Rust (src/calendar.rs).

export const DAY_SECS = 24 * 3600;

export const MAX_LEAGUES = 12;
const MAX_TEAMS = 40;
export const MAX_ENTRIES = 200;
export const MAX_FREE_DAYS = 1000;
export const MAX_DAYS_AT_ONCE = 400;
export const MAX_TITLE = 80;
const MAX_NOTE = 200;
export const MAX_TEAM = 60;
export const KEPT_DAYS = 30;

export const CALENDAR = {
  title: "Enter a title.",
  start: "Enter a date and a time.",
  zone: "Unknown time zone.",
  repeat: "Repeat daily, weekly or not at all.",
  until: "The repeat ends before it starts.",
  days: "Pick valid days.",
  picks: `Pick from up to ${MAX_LEAGUES} leagues.`,
  teams: `Pick up to ${MAX_TEAMS} teams.`,
  league: "Paste a league's address from thesportsdb.com, or its number.",
  time: "Enter a valid time.",
  noGame: "No such game.",
  noEntry: "No such entry.",
  noLeague: "No such league.",
  entriesFull: "The calendar is full. Delete old entries first.",
  leaguesFull: `That's the most leagues that fit into one night's update (${MAX_LEAGUES}).`,
  key: "That doesn't look like an API key.",
  noTables: "The calendar isn't ready yet: start the new only-phil on the PC once.",
};

/** Control characters removed, single spaces, at most `max` characters. */
export function cleanText(raw, max) {
  // Most texts are clean; the rest below takes much longer.
  if (typeof raw === "string" && raw.length <= max && /^[!-~]+(?: [!-~]+)*$/.test(raw)) return raw;
  const text = String(raw ?? "")
    .replace(/\p{White_Space}/gu, " ")
    .replace(/\p{Cc}/gu, "")
    .split(" ")
    .filter(Boolean)
    .join(" ");
  return [...text].slice(0, max).join("").trimEnd();
}

/** `YYYY-MM-DD`, a day that exists, from 2000 to 2099. */
export function isDay(s) {
  if (typeof s !== "string" || !/^20\d\d-\d\d-\d\d$/.test(s)) return false;
  const date = new Date(`${s}T00:00:00Z`);
  return !Number.isNaN(date.getTime()) && date.toISOString().slice(0, 10) === s;
}

const isTime = (s) => typeof s === "string" && /^([01]\d|2[0-3]):[0-5]\d$/.test(s);
const isZone = (s) => typeof s === "string" && /^[A-Za-z][A-Za-z0-9_+\-/]{0,63}$/.test(s);
export const isId = (s) => typeof s === "string" && /^\d{1,10}$/.test(s);

/** A league's number, from itself or a link to the league or a season; null: neither. */
export function leagueId(raw) {
  const s = String(raw ?? "").trim();
  if (isId(s)) return s;
  return /^(?:https?:\/\/)?(?:www\.)?thesportsdb\.com\/(?:league|season)\/(\d{1,10})(?:[-/?#].*)?$/s.exec(s)?.[1] ?? null;
}

/** Team names, cleaned, without doubles; null: not a list, or too many. "" (part of every name) is "All teams"; so is an empty list. */
export function cleanTeams(raw) {
  if (!Array.isArray(raw) || !raw.every((t) => typeof t === "string")) return null;
  const teams = new Map();
  for (const team of raw.map((t) => cleanText(t, MAX_TEAM))) {
    const key = team.toLowerCase();
    if (team && !teams.has(key)) teams.set(key, team);
  }
  if (teams.size > MAX_TEAMS) return null;
  return [...(teams.size && raw.includes("") ? [""] : []), ...teams.values()];
}

/** A friend's own games, cleaned: `{ picks }` (league numbers with team names; none: every game) or `{ error }`. */
export function cleanPicks(raw) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return { error: CALENDAR.picks };
  const picks = {};
  for (const [id, names] of Object.entries(raw)) {
    if (!isId(id)) continue;
    const teams = cleanTeams(names)?.filter(Boolean);
    if (!teams) return { error: CALENDAR.teams };
    // Names that were all empty must not become every game.
    if (!names.length || teams.length) picks[id] = teams;
  }
  return Object.keys(picks).length > MAX_LEAGUES ? { error: CALENDAR.picks } : { picks };
}

/** One of Phil's own entries, cleaned, or `{ error }`. */
export function cleanEntry(raw) {
  const title = cleanText(raw.title, MAX_TITLE);
  const note = cleanText(raw.note, MAX_NOTE);
  const { day, time, zone, repeat = "" } = raw;
  if (!title) return { error: CALENDAR.title };
  if (!isDay(day) || !isTime(time)) return { error: CALENDAR.start };
  if (!isZone(zone)) return { error: CALENDAR.zone };
  if (!["", "daily", "weekly"].includes(repeat)) return { error: CALENDAR.repeat };
  const until = repeat ? (raw.until ?? "") : "";
  if (until !== "" && (!isDay(until) || until < day)) return { error: CALENDAR.until };
  return { values: [title, note, day, time, zone, repeat, until] };
}

export const dayOf = (unix) => new Date(unix * 1000).toISOString().slice(0, 10);
