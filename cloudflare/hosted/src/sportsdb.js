// Games from TheSportsDB (free v1 API). Only this Worker asks it: at night
// (`nightly`), and when Phil clicks "Update" on the admin page or in the
// control panel.

import { CALENDAR, cleanText, DAY_SECS, dayOf, isDay, isId, KEPT_DAYS, MAX_TEAM, MAX_TITLE } from "./calendar-rules.js";
import { bump, json, now, siteValues, tablesMissing } from "./helpers.js";

const SPORTSDB = "https://www.thesportsdb.com/api/v1/json";
const FREE_KEY = "123";
/** `site` key of Phil's own TheSportsDB key; never sent to a browser. */
export const KEY_SETTING = "sportsdb_key";
/** Pause between requests. */
const PACE_MS = 500;
/** How long answers count for the next try (seconds). */
const KEPT_SECS = 600;
const FETCH_TIMEOUT_MS = 10000;
const MAX_RESPONSE = 1000000;
/** After "too many requests", wait this long if the answer doesn't say (seconds). */
const BUSY_SECS = 60;
/** A second of the nightly update's own waiting (tests shorten it). */
const NIGHT_SECOND_MS = 1000;
/** How often a nightly run waits; with two minutes each, it ends before RUN_SECS. */
const NIGHT_WAITS = 5;
/** Cloudflare ends a scheduled run after this long. */
const RUN_SECS = 15 * 60;

const MAX_LEAGUE_TEAMS = 200;
const MAX_ROUNDS = 6;
const MAX_LEAGUE_GAMES = 300;

/** A problem at TheSportsDB, in words that never contain the key. */
class SportsDbError extends Error {
  /** `answers`: how many there are already, for the next try; `total`: of about how many (0: unknown). */
  constructor(message, retryAfter = 0, answers = 0, total = 0) {
    super(message);
    this.retryAfter = retryAfter;
    this.answers = answers;
    this.total = total;
  }
}

/** Runs `work`; its result or TheSportsDB's problem becomes the answer. */
export async function askSportsDb(work) {
  try {
    return json(await work());
  } catch (e) {
    if (!(e instanceof SportsDbError)) throw e;
    return e.retryAfter ? json({ error: e.message, retry_after: e.retryAfter, answers: e.answers, total: e.total }, 429) : json({ error: e.message }, 502);
  }
}

/**
 * TheSportsDB's answers, for a few minutes: a try after "too many requests"
 * goes on where the last one stopped, and an update uses what the look-up or
 * the team list just got. In Cloudflare's cache, as a Worker's memory can be
 * gone by the next request. Without the API key. The nightly run goes without:
 * it waits by itself, and has little CPU time for many requests.
 */
const kept = {
  key: (path) => `${SPORTSDB}/${path}`,
  async get(path) {
    try {
      const response = await (await caches.open("sportsdb")).match(kept.key(path));
      return response ? await response.text() : null;
    } catch {
      return null; // Then ask again.
    }
  },
  async set(path, text) {
    try {
      const headers = { "cache-control": `max-age=${KEPT_SECS}`, "content-type": "application/json" };
      await (await caches.open("sportsdb")).put(kept.key(path), new Response(text, { headers }));
    } catch (e) {
      console.error(e);
    }
  },
  async forget(paths) {
    try {
      const cache = await caches.open("sportsdb");
      await Promise.all([...paths].map((path) => cache.delete(kept.key(path))));
    } catch (e) {
      console.error(e);
    }
  },
};

/** Asks TheSportsDB, one request at a time and not too quickly; `waits`: how often it may wait for the limit. */
export function sportsDb(site, waits = 0) {
  const keeps = !waits;
  const own = site[KEY_SETTING];
  let last = 0;
  const ask = async (path) => {
    const before = keeps ? await kept.get(path) : null;
    if (before !== null) {
      ask.answered.add(path);
      return JSON.parse(before);
    }
    const wait = last + PACE_MS - Date.now();
    if (wait > 0) await new Promise((done) => setTimeout(done, wait));
    last = Date.now();
    let response;
    let text;
    try {
      response = await fetch(`${SPORTSDB}/${own || FREE_KEY}/${path}`, {
        redirect: "manual",
        headers: { accept: "application/json", "user-agent": "only-phil" },
        signal: AbortSignal.timeout(FETCH_TIMEOUT_MS),
      });
      if (response.status === 200) text = await limitedText(response);
      else await response.body?.cancel();
    } catch (e) {
      if (e instanceof SportsDbError) throw e;
      throw new SportsDbError("TheSportsDB doesn't answer.");
    }
    if (response.status === 429) {
      const said = Number(response.headers.get("retry-after"));
      const secs = said > 0 ? Math.min(600, Math.ceil(said) + 1) : BUSY_SECS;
      if (waits-- > 0) {
        await new Promise((done) => setTimeout(done, secs * NIGHT_SECOND_MS));
        return ask(path);
      }
      throw new SportsDbError("TheSportsDB gets too many requests right now.", secs, ask.answered.size, ask.total());
    }
    if (response.status !== 200) {
      throw new SportsDbError(`TheSportsDB answered with an error (HTTP ${response.status})${own ? "; check your API key" : ""}.`);
    }
    try {
      const data = JSON.parse(text);
      if (data && typeof data === "object") {
        if (keeps) await kept.set(path, text);
        ask.answered.add(path);
        return data;
      }
    } catch {
      // Not JSON.
    }
    throw new SportsDbError(`TheSportsDB sent something unreadable${own ? "; check your API key" : ""}.`);
  };
  /** The paths that have an answer. */
  ask.answered = new Set();
  /** About how many it takes, if whoever asks knows. */
  ask.total = () => 0;
  return ask;
}

async function limitedText(response) {
  const decoder = new TextDecoder();
  let text = "";
  let size = 0;
  for await (const chunk of response.body) {
    size += chunk.byteLength;
    if (size > MAX_RESPONSE) throw new SportsDbError("TheSportsDB sent too much data.");
    text += decoder.decode(chunk, { stream: true });
  }
  return text + decoder.decode();
}

/** The events of an answer that belong to the league and have an id. */
function eventsOf(data, id) {
  if (data.events === null) return [];
  if (!Array.isArray(data.events)) throw new SportsDbError("TheSportsDB sent something unreadable.");
  return data.events.filter((e) => e && isId(String(e.idEvent ?? "")) && String(e.idLeague ?? "") === id);
}

export async function leagueName(ask, id) {
  const { leagues } = await ask(`lookupleague.php?id=${id}`);
  const league = Array.isArray(leagues) ? leagues[0] : null;
  const name = cleanText(league?.strLeague, MAX_TITLE);
  if (!name || String(league.idLeague) !== id) throw new SportsDbError("TheSportsDB doesn't know this league.");
  return { id, name, sport: cleanText(league.strSport, MAX_TEAM) };
}

/** A league's name, and its next game (the free key gets only one) as a check. */
export async function lookUpLeague(ask, id) {
  const league = await leagueName(ask, id);
  const next = eventsOf(await ask(`eventsnextleague.php?id=${id}`), id);
  return { ...league, games: gamesOf(next).slice(0, 5) };
}

/** Names the league's teams: whoever plays in its last and its next round. */
export async function leagueTeams(ask, id) {
  const teams = new Set();
  const rounds = new Set();
  for (const which of ["eventsnextleague", "eventspastleague"]) {
    for (const e of eventsOf(await ask(`${which}.php?id=${id}`), id)) {
      const round = roundQuery(e);
      if (!round || rounds.has(round) || rounds.size >= 2) continue;
      rounds.add(round);
      for (const { home, away } of gamesOf(eventsOf(await ask(`eventsround.php?id=${id}&${round}`), id))) teams.add(home).add(away);
    }
  }
  teams.delete("");
  return { teams: [...teams].sort().slice(0, MAX_LEAGUE_TEAMS) };
}

/** `YYYY-MM-DDTHH:MM:SS` (UTC, or with its own offset) in Unix seconds, or null. */
function unixOf(timestamp) {
  const m = /^(20\d\d-\d\d-\d\d)[T ](\d\d:\d\d)(?::\d\d)?(?:\.\d+)?(Z|[+-]\d\d:?\d\d)?$/.exec(timestamp ?? "");
  if (!m) return null;
  const ms = Date.parse(`${m[1]}T${m[2]}:00${m[3]?.replace(/^(...)(\d\d)$/, "$1:$2") ?? "Z"}`);
  return Number.isNaN(ms) ? null : ms / 1000;
}

const roundOf = (e) => `${e.strSeason}|${e.intRound}`;

/** The event's round as part of a request, or "" if it has none. */
const roundQuery = (e) =>
  /^[\w-]{1,20}$/.test(e.strSeason ?? "") && /^\d{1,5}$/.test(e.intRound ?? "") ? `r=${e.intRound}&s=${e.strSeason}` : "";

/**
 * Events as rows for the calendar. While a time isn't known, TheSportsDB says
 * 00:00:00 UTC, which can also be a real start. It counts as open without a
 * local time next to it, or when the whole round "starts" then.
 */
function gamesOf(events) {
  const midnight = (e) => {
    const start = unixOf(e.strTimestamp);
    return start === null || start % DAY_SECS === 0;
  };
  const rounds = new Map();
  for (const e of events) {
    const round = rounds.get(roundOf(e)) ?? { games: 0, midnight: 0 };
    round.games++;
    if (midnight(e)) round.midnight++;
    rounds.set(roundOf(e), round);
  }
  const games = [];
  for (const e of events) {
    const day = isDay(e.dateEvent) ? e.dateEvent : "";
    let start = unixOf(e.strTimestamp);
    const { games: n, midnight: open } = rounds.get(roundOf(e));
    const local = /^\d\d:\d\d/.exec(e.strTimeLocal ?? "")?.[0] ?? "00:00";
    const isOpen = start === null || (midnight(e) && (local === "00:00" || (n > 1 && n === open)));
    if (isOpen) start = day ? Date.parse(`${day}T00:00:00Z`) / 1000 : start;
    const title = cleanText(e.strEvent, MAX_TITLE);
    if (start === null || !title) continue;
    const status = String(e.strStatus ?? "");
    games.push({
      id: String(e.idEvent),
      title,
      home: cleanText(e.strHomeTeam, MAX_TEAM),
      away: cleanText(e.strAwayTeam, MAX_TEAM),
      start,
      day: isOpen ? dayOf(start) : "",
      status: /^canc/i.test(status)
        ? "cancelled"
        : /^(pst|postp)/i.test(status) || /^yes$/i.test(e.strPostponed ?? "")
          ? "postponed"
          : "",
    });
  }
  return games;
}

/**
 * A league's games from today to the end of next week. The free API lists only
 * 3 games per day but whole rounds, so: ask day by day, and for every round
 * once it is seen. Days with 3 known games or more need no question then.
 */
async function findGames(ask, id, today) {
  const found = new Map();
  const rounds = new Set();
  let inRound = 0;
  const add = async (events) => {
    for (const e of events) {
      found.set(String(e.idEvent), e);
      const round = roundQuery(e);
      if (!round || rounds.has(round) || rounds.size >= MAX_ROUNDS) continue;
      rounds.add(round);
      inRound = 1;
      for (const r of eventsOf(await ask(`eventsround.php?id=${id}&${round}`), id)) found.set(String(r.idEvent), r);
      inRound = 0;
    }
  };
  // The Monday after next week.
  const end = today + (14 - ((new Date(today * 1000).getUTCDay() + 6) % 7)) * DAY_SECS;
  // Nothing happens between today (whose games may have begun) and the next game.
  const coming = eventsOf(await ask(`eventsnextleague.php?id=${id}`), id);
  const [next] = gamesOf(coming);
  const from = next && next.start >= today ? next.start - (next.start % DAY_SECS) : today;
  const needed = (day) => {
    if (day > today && day < from) return false;
    const date = dayOf(day);
    return [...found.values()].filter((e) => e.dateEvent === date).length < 3;
  };
  let left = today; // The first day not asked for yet.
  // An estimate: a day can bring another round, and a round can spare days.
  ask.total = () => {
    let total = ask.answered.size + inRound;
    for (let day = left; day < end; day += DAY_SECS) if (needed(day)) total++;
    return total;
  };
  if (next && from < end) await add(coming);
  while (left < end) {
    const events = needed(left) ? eventsOf(await ask(`eventsday.php?d=${dayOf(left)}&l=${id}`), id) : [];
    left += DAY_SECS;
    await add(events);
  }
  return gamesOf([...found.values()])
    .filter((g) => g.start >= today && g.start < end + DAY_SECS)
    .slice(0, MAX_LEAGUE_GAMES);
}

/** Gets a league's games again; if that fails, it keeps the ones it has. */
async function syncLeague(db, site, id, waits = 0) {
  const t = now();
  const today = t - (t % DAY_SECS);
  const known = await db.prepare("UPDATE calendar_leagues SET tried = ?2, error = '' WHERE id = ?1 RETURNING id").bind(id, t).first();
  if (!known) return { error: CALENDAR.noLeague };
  const ask = sportsDb(site, waits);
  let games;
  try {
    games = await findGames(ask, id, today);
    if (!waits) await kept.forget(ask.answered);
  } catch (e) {
    const ours = e instanceof SportsDbError;
    if (!waits && !e.retryAfter) await kept.forget(ask.answered);
    if (!ours) console.error(e);
    const error = ours ? e.message : "Something went wrong.";
    await db.batch([db.prepare("UPDATE calendar_leagues SET error = ?2 WHERE id = ?1").bind(id, error), bump(db)]);
    return { error, retryAfter: e.retryAfter, answers: e.answers, total: e.total };
  }
  const rows = JSON.stringify(games);
  await db.batch([
    // Games that moved out of these days, or are gone; earlier ones stay.
    db
      .prepare(
        `DELETE FROM calendar_games WHERE league_id = ?2 AND start >= ?3
         AND id NOT IN (SELECT json_extract(value, '$.id') FROM json_each(?1))`,
      )
      .bind(rows, id, today),
    db
      .prepare(
        `INSERT INTO calendar_games (id, league_id, title, home, away, start, day, status)
         SELECT json_extract(value, '$.id'), ?2, json_extract(value, '$.title'), json_extract(value, '$.home'),
           json_extract(value, '$.away'), json_extract(value, '$.start'), json_extract(value, '$.day'), json_extract(value, '$.status')
         FROM json_each(?1) WHERE EXISTS (SELECT 1 FROM calendar_leagues WHERE id = ?2)
         ON CONFLICT (id) DO UPDATE SET league_id = excluded.league_id, title = excluded.title, home = excluded.home,
           away = excluded.away, start = excluded.start, day = excluded.day, status = excluded.status`,
      )
      .bind(rows, id),
    db.prepare("UPDATE calendar_leagues SET synced = ?2, error = '' WHERE id = ?1").bind(id, now()),
    db.prepare("DELETE FROM calendar_games WHERE start < ?1").bind(t - KEPT_DAYS * DAY_SECS),
    db
      .prepare("DELETE FROM calendar_edits WHERE at < ?1 AND game_id NOT IN (SELECT id FROM calendar_games)")
      .bind(t - KEPT_DAYS * DAY_SECS),
    bump(db),
  ]);
  return { games: games.length };
}

/** "Update" for one league. After "too many requests" the page counts down and asks again. */
export async function syncNow(db, site, id, ctx) {
  const work = syncLeague(db, site, id);
  // Finish even if the page is closed meanwhile.
  ctx?.waitUntil(work.catch(() => undefined));
  const { error, retryAfter, answers, total, games } = await work;
  if (error === CALENDAR.noLeague) return json({ error }, 400);
  if (error) return json({ error, ...(retryAfter ? { retry_after: retryAfter, answers, total } : {}) }, retryAfter ? 429 : 502);
  return json({ games });
}

/**
 * The nightly update. Cloudflare starts it every 3 minutes from 3 to 4 (UTC);
 * each run gets one league, which stays within the free plan's limits per run
 * and TheSportsDB's per minute. Failed leagues get another try after the rest.
 */
export async function nightly(time, env) {
  const db = env.DB;
  const night = Math.floor(time / 3600000) * 3600;
  try {
    const site = await siteValues(db);
    if (site.active !== "1") return;
    // Tried, but neither done nor failed: still running, or cut off long ago.
    // Two at once would only take each other's requests.
    const next = await db
      .prepare(
        `SELECT id FROM calendar_leagues
         WHERE (tried < ?1 OR (error <> '' AND tried < ?2) OR (error = '' AND synced < tried))
           AND NOT EXISTS (SELECT 1 FROM calendar_leagues WHERE error = '' AND synced < tried AND tried > ?3)
         ORDER BY tried >= ?1, tried, id LIMIT 1`,
      )
      .bind(night, Math.floor(time / 1000) - 5 * 60, Math.floor(time / 1000) - RUN_SECS)
      .first();
    if (next) await syncLeague(db, site, next.id, NIGHT_WAITS);
  } catch (e) {
    if (!tablesMissing(e)) throw e;
  }
}
