-- Notifications (Web Push), for friends with an account. Written by the PC
-- and the Worker directly, like the calendar.

-- One row per browser that wants them.
CREATE TABLE IF NOT EXISTS push_subscriptions (
  endpoint TEXT PRIMARY KEY,            -- the browser's address at its push service
  p256dh TEXT NOT NULL,                 -- the browser's keys (base64url)
  auth TEXT NOT NULL,
  session TEXT NOT NULL,                -- its viewer login (token hash)
  login TEXT NOT NULL,                  -- its account login (token hash)
  reminded INTEGER NOT NULL DEFAULT 0,  -- start of the last entry reminded of (Unix seconds)
  tested INTEGER NOT NULL DEFAULT 0,    -- last test notification
  at INTEGER NOT NULL                   -- last sent in by the page
);

-- What an account wants, on all its devices. No row: everything.
CREATE TABLE IF NOT EXISTS push_choices (
  name_key TEXT PRIMARY KEY,
  live INTEGER NOT NULL DEFAULT 1,      -- "Phil is live"
  reminders INTEGER NOT NULL DEFAULT 1, -- before calendar entries
  muted TEXT NOT NULL DEFAULT '[]'      -- no reminders for these (JSON): league numbers, 'own'
);

-- The browsers that may get something: both logins still exist. (Whether they
-- are too old is up to the query.)
CREATE VIEW IF NOT EXISTS push_devices AS
SELECT p.endpoint, p.p256dh, p.auth, p.reminded, l.name_key,
  COALESCE(c.live, 1) AS live, COALESCE(c.reminders, 1) AS reminders, COALESCE(c.muted, '[]') AS muted,
  MIN(s.last_used, l.last_used) AS last_used
FROM push_subscriptions p
JOIN viewer_sessions s ON s.token_hash = p.session
JOIN logins l ON l.token_hash = p.login
LEFT JOIN push_choices c ON c.name_key = l.name_key;

-- The reminders look for games by their start every minute.
CREATE INDEX IF NOT EXISTS calendar_games_start ON calendar_games (start);
