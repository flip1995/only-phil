// The calendar: what friends and Phil see, and Phil's changes. The PC changes
// everything but the games by itself, with the same rules (src/calendar.rs).

import {
  CALENDAR,
  cleanEntry,
  cleanPicks,
  cleanTeams,
  cleanText,
  DAY_SECS,
  dayOf,
  isDay,
  isId,
  KEPT_DAYS,
  leagueId,
  MAX_DAYS_AT_ONCE,
  MAX_ENTRIES,
  MAX_FREE_DAYS,
  MAX_LEAGUES,
  MAX_TITLE,
} from "./calendar-rules.js";
import { bump, json, now, randomToken, sha256Hex, siteValues, tablesMissing } from "./helpers.js";
import { askSportsDb, KEY_SETTING, leagueName, leagueTeams, lookUpLeague, sportsDb, syncNow } from "./sportsdb.js";

export const ENTRIES = "SELECT id, title, note, day, time, zone, repeat, until FROM calendar_entries ORDER BY day, time, id";
export const FREE_DAYS = "SELECT day FROM calendar_free_days WHERE day >= ?1 ORDER BY day";

/** A league's teams: those TheSportsDB named, and whoever plays in its games. */
const KNOWN_TEAMS = `(SELECT json_group_array(team) FROM (
  SELECT home AS team FROM calendar_games g WHERE g.league_id = l.id AND home <> ''
  UNION SELECT away FROM calendar_games g WHERE g.league_id = l.id AND away <> ''
  UNION SELECT value FROM calendar_teams t, json_each(t.teams) WHERE t.league_id = l.id ORDER BY 1
)) AS known_teams`;

/**
 * 1: shown because of "All teams", not for a picked team. Such games at the
 * same time become one entry, the conference (web/src/calendar-days.ts).
 */
const CONFERENCE = `(SELECT (l.teams = '[]' OR EXISTS (SELECT 1 FROM json_each(l.teams) WHERE value = ''))
  AND NOT EXISTS (SELECT 1 FROM json_each(l.teams) t WHERE t.value <> ''
    AND (instr(lower(g.home), lower(t.value)) > 0 OR instr(lower(g.away), lower(t.value)) > 0))
  FROM calendar_games g JOIN calendar_leagues l ON l.id = g.league_id WHERE g.id = calendar_shown.id) AS conference`;

/** What friends see (as `for_friends` in src/calendar.rs). */
export async function friendsCalendar(db) {
  const t = now();
  try {
    const [entries, games, free] = await db.batch([
      db.prepare(ENTRIES),
      db
        .prepare(
          `SELECT id, league, title, start, day, status, ${CONFERENCE} FROM calendar_shown
           WHERE hidden = 0 AND start >= ?1 AND start < ?2 ORDER BY start, title`,
        )
        .bind(t - 9 * DAY_SECS, t + 16 * DAY_SECS),
      db.prepare(FREE_DAYS).bind(dayOf(t - 9 * DAY_SECS)),
    ]);
    return { entries: entries.results, games: games.results, free_days: free.results.map((r) => r.day) };
  } catch (e) {
    if (!tablesMissing(e)) throw e;
    return { entries: [], games: [], free_days: [] };
  }
}

/** `/api/calendar/mine`: a friend's own calendar (as `mine` and `set_mine` in src/calendar.rs); null: no such request. */
export async function myCalendar(db, method, body, nameKey) {
  try {
    if (method === "POST") {
      const { picks, error } = cleanPicks(body.picks);
      if (error) return json({ error }, 400);
      await db.batch([
        db.prepare("DELETE FROM calendar_choices WHERE name_key NOT IN (SELECT name_key FROM accounts)"),
        db
          .prepare(
            `INSERT INTO calendar_choices (name_key, streams, games) VALUES (?1, ?2, ?3)
             ON CONFLICT (name_key) DO UPDATE SET streams = excluded.streams, games = excluded.games`,
          )
          .bind(nameKey, body.streams ? 1 : 0, JSON.stringify(picks)),
      ]);
      return json({ ok: true });
    }
    if (method !== "GET") return null;
    const t = now();
    const [saved, leagues, games] = await db.batch([
      db.prepare("SELECT streams, games FROM calendar_choices WHERE name_key = ?1").bind(nameKey),
      db.prepare(`SELECT id, name, ${KNOWN_TEAMS} FROM calendar_leagues l ORDER BY added, id`),
      db
        .prepare(
          `SELECT a.id, a.league, a.title, a.start, a.day, a.status, json_array_length(p.value) = 0 AS conference
           FROM calendar_choices c, json_each(c.games) p, calendar_all a
           WHERE c.name_key = ?1 AND a.league_id = p.key
             AND (json_array_length(p.value) = 0
               OR EXISTS (SELECT 1 FROM json_each(p.value) t WHERE t.value IN (a.home, a.away)))
             AND a.start >= ?2 AND a.start < ?3 ORDER BY a.start, a.title`,
        )
        .bind(nameKey, t - 9 * DAY_SECS, t + 16 * DAY_SECS),
    ]);
    const { streams, games: picks } = saved.results[0] ?? { streams: 1, games: "{}" };
    return json({
      streams: !!streams,
      picks: JSON.parse(picks),
      leagues: leagues.results.map((l) => ({ ...l, known_teams: JSON.parse(l.known_teams) })),
      games: games.results,
    });
  } catch (e) {
    if (tablesMissing(e)) return json({ error: CALENDAR.noTables }, 503);
    throw e;
  }
}

/** Asks TheSportsDB for a league's teams and saves them: only when Phil wants it. */
async function updateTeams(db, site, id) {
  const answer = await askSportsDb(() => leagueTeams(sportsDb(site), id));
  if (!answer.ok) return answer;
  const { teams } = await answer.json();
  // No answer worth keeping: the list from before stays.
  if (!teams.length) return json({ teams });
  const save = `INSERT INTO calendar_teams (league_id, teams, at) SELECT id, ?2, ?3 FROM calendar_leagues WHERE id = ?1
    ON CONFLICT (league_id) DO UPDATE SET teams = excluded.teams, at = excluded.at`;
  await db.batch([db.prepare(save).bind(id, JSON.stringify(teams), now()), bump(db)]);
  return json({ teams });
}

/** Everything, for the admin page (as `for_phil` in src/calendar.rs). */
async function philsCalendar(db, site) {
  const t = now();
  const [entries, games, free, leagues] = await db.batch([
    db.prepare(ENTRIES),
    db
      .prepare(
        `SELECT id, league_id, league, title, start, day, status, hidden, found_title, found_start, found_day,
         ${CONFERENCE} FROM calendar_shown WHERE start >= ?1 AND start < ?2 ORDER BY start, title`,
      )
      .bind(t - 9 * DAY_SECS, t + 16 * DAY_SECS),
    db.prepare(FREE_DAYS).bind(dayOf(t - 9 * DAY_SECS)),
    db.prepare(
      `SELECT id, name, sport, teams, synced, error, ${KNOWN_TEAMS},
         COALESCE((SELECT at FROM calendar_teams t WHERE t.league_id = l.id), 0) AS teams_at
       FROM calendar_leagues l ORDER BY added, id`,
    ),
  ]);
  return {
    hosted: true,
    own_key: !!site[KEY_SETTING],
    entries: entries.results,
    games: games.results,
    free_days: free.results.map((r) => r.day),
    leagues: leagues.results.map((l) => ({ ...l, teams: JSON.parse(l.teams), known_teams: JSON.parse(l.known_teams) })),
  };
}

/** `/admin/api/calendar…`: the same requests as the control panel's `/api/calendar…`. */
export async function calendarApi(method, path, body, db, site, ctx) {
  try {
    return (await calendarAction(method, path, body, db, site, ctx)) ?? json({ error: "Not found." }, 404);
  } catch (e) {
    if (tablesMissing(e)) return json({ error: CALENDAR.noTables }, 503);
    throw e;
  }
}

async function calendarAction(method, path, body, db, site, ctx) {
  const post = method === "POST";
  const refuse = (error) => json({ error }, 400);
  /** Runs the statements; without a row from the one at `row`, `missing` is the answer. */
  const write = async (statements, missing, row = 0) => {
    const results = await db.batch([...statements, bump(db)]);
    return missing && !results[row].results.length ? refuse(missing) : json({ ok: true });
  };
  if (method === "GET" && path === "") return json(await philsCalendar(db, site));

  if (post && path === "/entries") {
    const { values, error } = cleanEntry(body);
    if (error) return refuse(error);
    return write(
      [
        db
          .prepare("DELETE FROM calendar_entries WHERE (repeat = '' AND day < ?1) OR (until <> '' AND until < ?1)")
          .bind(dayOf(now() - KEPT_DAYS * DAY_SECS)),
        db
          .prepare(
            `INSERT INTO calendar_entries (id, title, note, day, time, zone, repeat, until)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8 WHERE (SELECT COUNT(*) FROM calendar_entries) < ?9 RETURNING id`,
          )
          .bind(randomToken().slice(0, 16), ...values, MAX_ENTRIES),
      ],
      CALENDAR.entriesFull,
      1,
    );
  }
  if (post && path === "/free-days") {
    const { days, free } = body;
    if (!Array.isArray(days) || !days.length || days.length > MAX_DAYS_AT_ONCE || !days.every(isDay)) return refuse(CALENDAR.days);
    if (typeof free !== "boolean") return refuse("Expected free: true or false.");
    const list = JSON.stringify(days);
    if (!free) return write([db.prepare("DELETE FROM calendar_free_days WHERE day IN (SELECT value FROM json_each(?1))").bind(list)]);
    return write([
      db.prepare("DELETE FROM calendar_free_days WHERE day < ?1").bind(dayOf(now() - KEPT_DAYS * DAY_SECS)),
      db
        .prepare(
          `INSERT INTO calendar_free_days (day) SELECT value FROM json_each(?1)
           WHERE (SELECT COUNT(*) FROM calendar_free_days) < ?2 ON CONFLICT (day) DO NOTHING`,
        )
        .bind(list, MAX_FREE_DAYS),
    ]);
  }
  if (post && path === "/key") {
    const key = String(body.key ?? "").trim();
    if (!key) return write([db.prepare("DELETE FROM site WHERE key = ?1").bind(KEY_SETTING)]);
    if (!/^[A-Za-z0-9_-]{1,64}$/.test(key)) return refuse(CALENDAR.key);
    return write([
      db
        .prepare("INSERT INTO site (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(KEY_SETTING, key),
    ]);
  }
  if (post && path === "/leagues/look-up") {
    const id = leagueId(body.link);
    return id ? askSportsDb(() => lookUpLeague(sportsDb(site), id)) : refuse(CALENDAR.league);
  }
  if (post && path === "/leagues") {
    const id = leagueId(body.link);
    if (!id) return refuse(CALENDAR.league);
    const teams = cleanTeams(body.teams ?? []);
    if (!teams) return refuse(CALENDAR.teams);
    const found = await askSportsDb(() => leagueName(sportsDb(site), id));
    if (!found.ok) return found;
    const { name, sport } = await found.json();
    const added = await write(
      [
        db
          .prepare(
            `INSERT INTO calendar_leagues (id, name, sport, teams, added) SELECT ?1, ?2, ?3, ?4, ?5
             WHERE (SELECT COUNT(*) FROM calendar_leagues WHERE id <> ?1) < ?6
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, sport = excluded.sport, teams = excluded.teams RETURNING id`,
          )
          .bind(id, name, sport, JSON.stringify(teams), now(), MAX_LEAGUES),
      ],
      CALENDAR.leaguesFull,
    );
    return added.ok ? json({ id }) : added;
  }

  const [, kind, id, action] = /^\/(entries|games|leagues)\/([0-9a-f]{1,16})(\/sync|\/teams)?$/.exec(path) ?? [];
  if (!kind || (action && kind !== "leagues")) return null;
  const remove = method === "DELETE" && !action;
  if (kind === "entries" && remove) {
    return write([db.prepare("DELETE FROM calendar_entries WHERE id = ?1 RETURNING id").bind(id)], CALENDAR.noEntry);
  }
  if (kind === "entries" && post) {
    const { values, error } = cleanEntry(body);
    if (error) return refuse(error);
    const update = `UPDATE calendar_entries SET title = ?2, note = ?3, day = ?4, time = ?5, zone = ?6, repeat = ?7, until = ?8
      WHERE id = ?1 RETURNING id`;
    return write([db.prepare(update).bind(id, ...values)], CALENDAR.noEntry);
  }
  if (kind === "games" && (remove || post)) {
    const { hidden = false, start = 0 } = body;
    const title = cleanText(body.title, MAX_TITLE);
    if (typeof hidden !== "boolean") return refuse("Expected hidden: true or false.");
    // 2000-01-01 to 2099-12-31, like the days.
    if (start !== 0 && !(Number.isSafeInteger(start) && start >= 946684800 && start < 4102444800)) return refuse(CALENDAR.time);
    if (remove || (!hidden && !title && !start)) {
      return write([db.prepare("DELETE FROM calendar_edits WHERE game_id = ?1").bind(id)]);
    }
    const change = `INSERT INTO calendar_edits (game_id, hidden, title, start, at)
      SELECT id, ?2, ?3, ?4, ?5 FROM calendar_games WHERE id = ?1
      ON CONFLICT (game_id) DO UPDATE SET hidden = excluded.hidden, title = excluded.title, start = excluded.start,
      at = excluded.at RETURNING game_id`;
    return write([db.prepare(change).bind(id, hidden ? 1 : 0, title, start, now())], CALENDAR.noGame);
  }
  if (kind === "leagues" && remove) {
    return write(
      [
        db.prepare("DELETE FROM calendar_leagues WHERE id = ?1 RETURNING id").bind(id),
        db.prepare("DELETE FROM calendar_games WHERE league_id = ?1").bind(id),
        db.prepare("DELETE FROM calendar_teams WHERE league_id = ?1").bind(id),
      ],
      CALENDAR.noLeague,
    );
  }
  if (kind === "leagues" && post && action === "/teams") return updateTeams(db, site, id);
  if (kind === "leagues" && post && action) return syncNow(db, site, id, ctx);
  if (kind === "leagues" && post) {
    const teams = cleanTeams(body.teams);
    if (!teams) return refuse(CALENDAR.teams);
    const update = "UPDATE calendar_leagues SET teams = ?2 WHERE id = ?1 RETURNING id";
    return write([db.prepare(update).bind(id, JSON.stringify(teams))], CALENDAR.noLeague);
  }
  return null;
}

/**
 * The PC's requests (`/api/calendar/run`): the control panel can't pass
 * Access, so it proves itself with a one-time ticket whose hash it put into
 * D1. Only these things can be done with it.
 */
export async function runForPc(request, env, ctx) {
  const ticket = request.headers.get("x-only-phil-ticket") ?? "";
  if (request.method !== "POST" || !/^[0-9a-f]{64}$/.test(ticket)) return json({ error: "Not allowed." }, 403);
  const db = env.DB;
  try {
    const known = await db
      .prepare("DELETE FROM calendar_tickets WHERE token_hash = ?1 AND expires >= ?2 RETURNING token_hash")
      .bind(await sha256Hex(ticket), now())
      .first();
    if (!known) return json({ error: "Not allowed." }, 403);
    const body = (await request.json().catch(() => null)) ?? {};
    if (!isId(body.league)) return json({ error: CALENDAR.noLeague }, 400);
    const site = await siteValues(db);
    if (body.do === "name") return await askSportsDb(() => leagueName(sportsDb(site), body.league));
    if (body.do === "lookup") return await askSportsDb(() => lookUpLeague(sportsDb(site), body.league));
    if (body.do === "teams") return await updateTeams(db, site, body.league);
    if (body.do === "sync") return await syncNow(db, site, body.league, ctx);
    return json({ error: "Not found." }, 404);
  } catch (e) {
    console.error(e);
    return json({ error: tablesMissing(e) ? CALENDAR.noTables : "The database doesn't answer. Try again in a moment." }, 503);
  }
}
