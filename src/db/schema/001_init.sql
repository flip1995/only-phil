-- only-phil's data, the same in the local SQLite file and in Cloudflare D1.
-- Token columns hold SHA-256 hashes (hex) of the cookie tokens, never the
-- tokens themselves. Passwords are PBKDF2-SHA256 hashes.

-- Small settings both sides read: schema_version, viewer_hash (the viewer
-- password), next_prediction_id, tz (the PC's UTC offset in minutes),
-- wrapped_collect, wrapped_button, active ('1': this database is in use),
-- worker_changes (bumped by the Worker whenever it writes), access_team and
-- access_aud (who may open the Worker's admin page; D1 only, set by hand),
-- sportsdb_key (Phil's own TheSportsDB key; D1 only, never copied).
CREATE TABLE IF NOT EXISTS site (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS accounts (
  name_key TEXT PRIMARY KEY,      -- the name, trimmed and lowercased
  username TEXT NOT NULL,
  hash TEXT NOT NULL DEFAULT '',  -- empty: can't log in (a password link sets one)
  points INTEGER NOT NULL DEFAULT 0,
  blocked INTEGER NOT NULL DEFAULT 0,
  opted_out INTEGER NOT NULL DEFAULT 0,
  created INTEGER NOT NULL DEFAULT 0
);

-- Account logins (cookie op_account).
CREATE TABLE IF NOT EXISTS logins (
  token_hash TEXT PRIMARY KEY,
  name_key TEXT NOT NULL,
  last_used INTEGER NOT NULL
);

-- Viewer-password logins (cookie op_session).
CREATE TABLE IF NOT EXISTS viewer_sessions (
  token_hash TEXT PRIMARY KEY,
  last_used INTEGER NOT NULL
);

-- Only the PC writes predictions: one JSON document each.
CREATE TABLE IF NOT EXISTS predictions (
  id INTEGER PRIMARY KEY,
  data TEXT NOT NULL
);

-- Gifts between friends and points given in the dashboard: JSON documents.
CREATE TABLE IF NOT EXISTS gifts (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  at INTEGER NOT NULL,
  data TEXT NOT NULL
);

-- Notices for friends who weren't online (gifts made while the PC was off).
CREATE TABLE IF NOT EXISTS notices (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name_key TEXT NOT NULL,
  text TEXT NOT NULL,
  at INTEGER NOT NULL
);

-- Wrapped: one JSON line per minute or event, by local year.
CREATE TABLE IF NOT EXISTS wrapped_lines (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  year INTEGER NOT NULL,
  line TEXT NOT NULL,
  src TEXT NOT NULL DEFAULT 'pc'
);
CREATE INDEX IF NOT EXISTS wrapped_lines_year ON wrapped_lines (year, id);
CREATE INDEX IF NOT EXISTS wrapped_lines_src ON wrapped_lines (src, id);

-- Wrapped as computed by the PC, for the Worker while the PC is off:
-- who = '' (the year for everybody), '#sample', or an account's name_key.
CREATE TABLE IF NOT EXISTS wrapped_cache (
  year INTEGER NOT NULL,
  who TEXT NOT NULL,
  data TEXT NOT NULL,
  updated INTEGER NOT NULL,
  PRIMARY KEY (year, who)
);

-- Failed logins at the Worker, for its guessing limit.
CREATE TABLE IF NOT EXISTS login_failures (
  ip TEXT NOT NULL,
  at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS login_failures_at ON login_failures (at);

-- One-time links that let a friend set their account password (the
-- dashboard makes them; Phil never sees the password). Valid 7 days, one use.
CREATE TABLE IF NOT EXISTS password_links (
  token_hash TEXT PRIMARY KEY,
  name_key TEXT NOT NULL,
  expires INTEGER NOT NULL
);
