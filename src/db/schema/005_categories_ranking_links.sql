-- Categories, the monthly ranking and calendar links.

-- What a stream or an own calendar entry is, if it isn't a league. An entry's
-- category is in its `note` column.
CREATE TABLE IF NOT EXISTS calendar_categories (
  name TEXT PRIMARY KEY,
  used INTEGER NOT NULL DEFAULT 0       -- last picked (Unix seconds)
);
INSERT OR IGNORE INTO calendar_categories (name)
SELECT MIN(trim(substr(note, 1, 60))) FROM calendar_entries
WHERE trim(note) <> '' AND lower(trim(note)) NOT IN (SELECT lower(name) FROM calendar_leagues)
GROUP BY lower(trim(substr(note, 1, 60)));

-- Own entries only Phil sees (hidden games are in calendar_edits).
CREATE TABLE IF NOT EXISTS calendar_hidden (
  entry_id TEXT PRIMARY KEY
);

-- Points from watching and predictions, in Phil's months.
CREATE TABLE IF NOT EXISTS monthly_points (
  month TEXT NOT NULL,                  -- YYYY-MM
  name_key TEXT NOT NULL,
  points INTEGER NOT NULL DEFAULT 0,    -- can be below 0 (lost bets)
  PRIMARY KEY (month, name_key)
);

-- Friends who don't want to be in the ranking.
CREATE TABLE IF NOT EXISTS ranking_hidden (
  name_key TEXT PRIMARY KEY
);

-- Addresses for calendar apps: whoever knows the token sees the calendar.
CREATE TABLE IF NOT EXISTS calendar_links (
  name_key TEXT PRIMARY KEY,            -- '': the link everybody shares
  token TEXT NOT NULL UNIQUE
);
