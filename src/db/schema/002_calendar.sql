-- The stream calendar. Leagues and their games come from TheSportsDB and are
-- written by the Worker only (hosted mode); everything else is Phil's.

CREATE TABLE IF NOT EXISTS calendar_leagues (
  id TEXT PRIMARY KEY,                 -- TheSportsDB's league number
  name TEXT NOT NULL,
  sport TEXT NOT NULL DEFAULT '',
  teams TEXT NOT NULL DEFAULT '[]',    -- JSON array of names; empty: every game
  added INTEGER NOT NULL DEFAULT 0,
  tried INTEGER NOT NULL DEFAULT 0,    -- last update started
  synced INTEGER NOT NULL DEFAULT 0,   -- last update that worked
  error TEXT NOT NULL DEFAULT ''       -- why the last one failed
);

-- Every game found in the leagues, whether it matches the teams or not.
CREATE TABLE IF NOT EXISTS calendar_games (
  id TEXT PRIMARY KEY,                 -- TheSportsDB's event number
  league_id TEXT NOT NULL,
  title TEXT NOT NULL,
  home TEXT NOT NULL DEFAULT '',
  away TEXT NOT NULL DEFAULT '',
  start INTEGER NOT NULL,              -- Unix seconds
  day TEXT NOT NULL DEFAULT '',        -- the date, if the time is still open
  status TEXT NOT NULL DEFAULT ''      -- '', 'postponed' or 'cancelled'
);
CREATE INDEX IF NOT EXISTS calendar_games_league ON calendar_games (league_id, start);

-- Phil's changes to found games, apart from them so an update keeps them.
CREATE TABLE IF NOT EXISTS calendar_edits (
  game_id TEXT PRIMARY KEY,
  hidden INTEGER NOT NULL DEFAULT 0,
  title TEXT NOT NULL DEFAULT '',      -- empty: as found
  start INTEGER NOT NULL DEFAULT 0,    -- 0: as found
  at INTEGER NOT NULL
);

-- Phil's own entries, in local time so repeats survive clock changes.
CREATE TABLE IF NOT EXISTS calendar_entries (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  note TEXT NOT NULL DEFAULT '',
  day TEXT NOT NULL,                   -- first (or only) day, YYYY-MM-DD
  time TEXT NOT NULL,                  -- HH:MM
  zone TEXT NOT NULL,                  -- IANA time zone of day and time
  repeat TEXT NOT NULL DEFAULT '',     -- '', 'daily' or 'weekly'
  until TEXT NOT NULL DEFAULT ''       -- last day of a repeat; empty: no end
);

-- Days without streams (YYYY-MM-DD).
CREATE TABLE IF NOT EXISTS calendar_free_days (
  day TEXT PRIMARY KEY
);

-- One-time tokens with which the PC asks the Worker to look something up at
-- TheSportsDB (SHA-256 hashes; valid for a minute).
CREATE TABLE IF NOT EXISTS calendar_tickets (
  token_hash TEXT PRIMARY KEY,
  expires INTEGER NOT NULL
);

-- The games of the chosen teams, with Phil's changes applied.
CREATE VIEW IF NOT EXISTS calendar_shown AS
SELECT g.id, g.league_id, l.name AS league,
  CASE WHEN COALESCE(e.title, '') <> '' THEN e.title ELSE g.title END AS title,
  CASE WHEN COALESCE(e.start, 0) > 0 THEN e.start ELSE g.start END AS start,
  CASE WHEN COALESCE(e.start, 0) > 0 THEN '' ELSE g.day END AS day,
  g.status, COALESCE(e.hidden, 0) AS hidden,
  g.title AS found_title, g.start AS found_start, g.day AS found_day
FROM calendar_games g
JOIN calendar_leagues l ON l.id = g.league_id
LEFT JOIN calendar_edits e ON e.game_id = g.id
WHERE l.teams = '[]' OR EXISTS (
  SELECT 1 FROM json_each(l.teams) t
  WHERE instr(lower(g.home), lower(t.value)) > 0 OR instr(lower(g.away), lower(t.value)) > 0
);
