// A dry run while the Worker starts, with made-up data and no database.
//
// Cloudflare compiles each Rust function when it first runs. Here that counts
// as starting (1 s allowed), not as CPU time of the first request or
// scheduled run (10 ms). Requests to others, waiting and random numbers aren't
// possible yet, so host.js only pretends (`rehearse`).

import { rehearse } from "./host.js";

const now = Math.floor(Date.now() / 1000);
const KEYS = { value: '{"private":"","public":""}' };
const SITE = Object.entries({ active: "1", zone: "Europe/Berlin", tz: "60" }).map(([key, value]) => ({ key, value }));
const DEVICE = { endpoint: "https://fcm.googleapis.com/x", p256dh: "", auth: "", reminded: -1, reminders: 1, muted: "[]", mine: 1, mine_muted: "[]", games: '{"1":["A"]}' };
const GAME = { id: "1", league_id: "1", league: "L", title: "A vs B", home: "A", away: "B", start: now + 600, day: "", status: "", streamed: 1, conference: 0 };
const ENTRY = { id: "1", title: "E", category: "", day: "2026-01-01", time: "20:00", zone: "Europe/Berlin", repeat: "daily", until: "" };
const LEAGUE = { id: "1", name: "L", known_teams: '["A"]' };
const CHOICES = { streams: 1, games: '{"1":["A"]}', live: 1, reminders: 1, remind: 1, muted: "[]" };
/** A friend who is logged in. */
const ACCOUNT = { name_key: "x", username: "X", points: 1, blocked: 0, opted_out: 0, last_used: now, login_used: now };
const PREDICTION = { id: 1, question: "Q", creator: "X", state: "open", answers: ["A", "B"], bets: [{ user: "X", answer: 0, amount: 1 }], created: 0 };
const EVENT = {
  idEvent: "1",
  idLeague: "1",
  strSeason: "2026",
  intRound: "1",
  strEvent: "A vs B",
  strHomeTeam: "A",
  strAwayTeam: "B",
  strTimestamp: "2026-01-01T20:00:00",
  dateEvent: "2026-01-01",
  strTimeLocal: "20:00:00",
  strStatus: "NS",
};

/** The rows for the statements that match, by the first pattern; none for others. */
const ROWS = [
  [/FROM site WHERE key = /, KEYS],
  [/^SELECT .* FROM push_devices|^UPDATE push_subscriptions/, DEVICE],
  [/^SELECT .* FROM (viewer_sessions|logins)/, ACCOUNT],
  [/^SELECT id FROM calendar_leagues|^UPDATE calendar_leagues SET tried|^SELECT id, name/, LEAGUE],
  [/FROM calendar_entries/, ENTRY],
  [/calendar_(all|shown)/, GAME],
  [/^SELECT .* FROM (push|calendar)_choices/, CHOICES],
  [/FROM calendar_links l/, { streams: 1, games: '{"1":["A"]}' }],
  [/FROM calendar_links/, { token: "x" }],
  [/FROM monthly_points/, { month: new Date().toISOString().slice(0, 7), name_key: "x", points: 1, username: "X" }],
  [/^SELECT id, text FROM notices/, { id: 1, text: "N" }],
  [/^SELECT data FROM predictions/, { data: JSON.stringify(PREDICTION) }],
  [/ FROM wrapped_cache/, { year: 2026, data: "{}" }],
];
function rows(sql) {
  if (/^SELECT key, value FROM site/.test(sql)) return SITE;
  const known = ROWS.find(([pattern]) => pattern.test(sql));
  return known ? [known[1]] : [];
}
const db = {
  prepare: (sql) => ({ bind: () => sql }),
  batch: async (stmts) => stmts.map((sql) => ({ results: rows(sql) })),
};

/** The requests of a friend who opens the page, and what they may do there. */
const REQUESTS = [
  ["GET", "/"],
  ["GET", "/api/session"],
  ["GET", "/api/calendar"],
  ["GET", "/api/account"],
  ["GET", "/api/calendar/mine"],
  ["GET", "/api/calendar/link"],
  ["GET", "/calendar/x.ics"],
  ["GET", "/api/push"],
  ["GET", "/api/predictions"],
  ["GET", "/api/accounts/names"],
  ["GET", "/api/wrapped"],
  ["GET", "/api/ranking"],
  ["POST", "/api/account/notices", {}],
  ["POST", "/api/account/gift", { to: "Y", amount: 1 }],
  ["POST", "/api/calendar/mine", { streams: true, picks: { 1: ["A"] } }],
  ["POST", "/api/push/choices", { live: true, reminders: true, muted: ["1"], mine: true, mine_muted: [] }],
  ["POST", "/api/login", {}],
  ["GET", "/admin"],
];

export async function warmUp(run, { handle, scheduled }) {
  const visit = async ([method, path, body]) => {
    const request = { method, path, origin: "https://x", query: "", headers: { cookie: "op_session=x; op_account=x" }, body: body ? JSON.stringify(body) : "" };
    const [status] = await handle(db, JSON.stringify(request));
    if (status === 500) throw new Error(`${path} failed`);
  };
  rehearse(JSON.stringify({ events: [EVENT] }));
  for (const work of [
    () => scheduled(db, "* * * * *", now * 1000),
    () => scheduled(db, "*/3 3 * * *", now * 1000),
    ...REQUESTS.map((r) => () => visit(r)),
  ]) {
    await run(work).catch((e) => console.error("warm-up:", e));
  }
  rehearse(null);
}
