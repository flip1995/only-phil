-- The friends' own calendars, and the leagues' team lists. (No ALTER TABLE:
-- all of this can run on a database that has it already.)

-- A league's teams, from TheSportsDB when Phil asks for them.
CREATE TABLE IF NOT EXISTS calendar_teams (
  league_id TEXT PRIMARY KEY,
  teams TEXT NOT NULL DEFAULT '[]',     -- JSON array of names
  at INTEGER NOT NULL DEFAULT 0         -- when it was asked for
);

-- What an account's calendar shows. No row: Phil's streams.
CREATE TABLE IF NOT EXISTS calendar_choices (
  name_key TEXT PRIMARY KEY,
  streams INTEGER NOT NULL DEFAULT 1,   -- Phil's streams
  games TEXT NOT NULL DEFAULT '{}',     -- its own games (JSON): league number -> team names; none: every game
  remind INTEGER NOT NULL DEFAULT 0,    -- reminders for its own games
  muted TEXT NOT NULL DEFAULT '[]'      -- but not for these leagues (JSON)
);

-- Every found game, with Phil's changes applied. `streamed`: friends see it in
-- the stream calendar. `conference`: because of "All teams", not for a picked
-- team; such games at the same time become one entry.
CREATE VIEW IF NOT EXISTS calendar_all AS
SELECT id, league_id, league, home, away, title, start, day, status,
  hidden = 0 AND (every OR picked) AS streamed, every AND NOT picked AS conference
FROM (
  SELECT g.id, g.league_id, l.name AS league, g.home, g.away, g.status, COALESCE(e.hidden, 0) AS hidden,
    CASE WHEN COALESCE(e.title, '') <> '' THEN e.title ELSE g.title END AS title,
    CASE WHEN COALESCE(e.start, 0) > 0 THEN e.start ELSE g.start END AS start,
    CASE WHEN COALESCE(e.start, 0) > 0 THEN '' ELSE g.day END AS day,
    l.teams = '[]' OR EXISTS (SELECT 1 FROM json_each(l.teams) WHERE value = '') AS every,
    EXISTS (SELECT 1 FROM json_each(l.teams) t WHERE t.value <> ''
      AND (instr(lower(g.home), lower(t.value)) > 0 OR instr(lower(g.away), lower(t.value)) > 0)) AS picked
  FROM calendar_games g
  JOIN calendar_leagues l ON l.id = g.league_id
  LEFT JOIN calendar_edits e ON e.game_id = g.id
);

-- As before, with the account's own calendar.
DROP VIEW IF EXISTS push_devices;
CREATE VIEW push_devices AS
SELECT p.endpoint, p.p256dh, p.auth, p.reminded, l.name_key,
  COALESCE(c.live, 1) AS live, COALESCE(c.reminders, 1) AS reminders, COALESCE(c.muted, '[]') AS muted,
  COALESCE(m.remind, 0) AS mine, COALESCE(m.muted, '[]') AS mine_muted, COALESCE(m.games, '{}') AS games,
  MIN(s.last_used, l.last_used) AS last_used
FROM push_subscriptions p
JOIN viewer_sessions s ON s.token_hash = p.session
JOIN logins l ON l.token_hash = p.login
LEFT JOIN push_choices c ON c.name_key = l.name_key
LEFT JOIN calendar_choices m ON m.name_key = l.name_key;
