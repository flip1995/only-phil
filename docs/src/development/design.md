# Design

Notes for developers: what only-phil is made of and why. The code is the
reference for details.

## Overview

One Windows binary, `only-phil.exe`, is the whole server. It:

1. captures selected windows (video) and the sound of their processes,
2. encodes them (H.264 and Opus),
3. serves the viewer page and the local control panel,
4. sends the streams to viewers over WebRTC, directly or through Cloudflare's
   Realtime SFU.

Viewers control their own layout. The streamer controls what is streamed.

## Key decisions

| Topic | Decision | Why |
|---|---|---|
| Language | Rust; the two web pages in TypeScript | Layout UI needs browser libraries; everything heavy is Rust. |
| Viewer layout | dockview-core, built with Vite, embedded with `rust-embed` | Tiling, floating and pop-out panels out of the box; one exe. |
| Control panel | Local web page on `127.0.0.1:8090` plus a tray icon | One UI technology, nothing to install. |
| Video capture | Windows Graphics Capture (`windows-capture`) | Per window, GPU-backed, works for games and covered windows. |
| Audio capture | Process-tree loopback (Windows 10 2004+), system loopback as fallback | Per-app sound without hooking the app. |
| Mute for the streamer only | Route streamed processes to VB-CABLE; play a local monitor with per-stream mute and volume | The sound must leave the speakers but stay capturable. |
| Browser streams | Installed Google Chrome with its own `--user-data-dir` per stream | Own profile means own process tree, so its sound can be captured alone. Embedded Chromium is too big and has no DRM. |
| Browser proxy | Chrome flags per stream window: `--proxy-server` (all sites) or a generated PAC script (listed sites only) | A proxy extension's settings didn't carry over into the copied profiles; the streamer picks the proxy per window. |
| Encoding | Media Foundation H.264 (hardware first, software fallback), two independent encodes per stream ("hi" and "lo"); Opus via `opus-pure` | Separate encodes keep the sender simple; viewers pick a layer per tile. |
| WebRTC | `str0m` (sans-IO), ICE-lite, server is always the offerer, one UDP port (443 by default) | One port to open; UDP 443 passes most networks. |
| Web access | Cloudflare Tunnel (runs `cloudflared`) or DynDNS with Let's Encrypt (`rustls-acme`) | The Tunnel works behind DS-Lite and needs no port forwarding for the page. |
| Media path | Direct (default) or Cloudflare Realtime SFU; opt-in relay for viewers whose direct connection fails | Direct is free; the SFU needs upload only once per stream and reaches IPv4-only viewers. |
| Video through the Tunnel | Never | Tunnel hostnames carry no UDP, and Cloudflare's terms forbid video through the proxy on non-Enterprise plans. |
| Access | One shared viewer password (min. 4 characters), hashed with PBKDF2-HMAC-SHA256 (100,000 rounds, the most Workers' Web Crypto allows); session cookie (400 days, renewed on every visit, only its SHA-256 stored in the database so restarts keep friends logged in). Failed logins are limited per client (5 in 10 min, then 30 s lockout doubling up to 15 min; client = `CF-Connecting-IP` behind the Tunnel) and globally (30/min). A new password logs out everyone. | Simplest for friends, safe enough on the internet. |
| Crypto and TLS | str0m with `wincrypto` (Windows CNG) on Windows, `rust-crypto` elsewhere; `reqwest` with `native-tls` | No C code in the Windows build, except ring for ACME (default feature `acme`) and SQLite (default feature `sqlite`). |
| Storage | One SQL schema (`src/db/schema/`) on two backends: a local SQLite file (`rusqlite`, default feature `sqlite`) or Cloudflare D1 over its REST API (hosted mode). The app keeps its data in memory and writes differences. | Same code path in both modes; switching modes copies tables. |
| Hosting (optional) | D1 + a Worker on the site's address that passes through to the PC and answers from D1 while the PC is off; only-phil uploads it itself | Free plan; the site works while the PC is off; no extra service. |
| Release | Tag `vX.Y.Z` publishes `only-phil.exe` (static CRT) as a GitHub Release; CI builds also keep `only_phil.pdb` as an artifact | Download and run, no installer. |

## Modules

| Path | What it does |
|---|---|
| `src/main.rs` | Startup, listeners, media dispatch, shutdown |
| `src/config.rs` | Settings (`settings.toml`), browser proxy flags |
| `src/auth.rs` | Password hashing (PBKDF2), token hashes, viewer sessions |
| `src/db/` | Storage: schema and migrations (`schema.rs`, `schema/*.sql`), local SQLite (`local.rs`), D1 REST client (`d1.rs`), reading data and turning changes into SQL, table copy (`store.rs`) |
| `src/hosted/` | Hosted mode: sync with D1, Wrapped copy for the Worker, setup and back to local (`mod.rs`), Cloudflare API (`cloudflare.rs`), the Worker script with the pages built in (`worker.rs`) |
| `cloudflare/hosted/` | The hosted-mode Worker: Rust (`src/`, one file per topic), its small JavaScript side (`js/`), its Miniflare tests, and cases that both it and the app are tested with (`test-vectors.json`) |
| `src/calendar.rs`, `src/server/calendar.rs` | The stream calendar: rules, reading and changing it, asking the Worker; its control panel API |
| `src/push/` | Notifications: subscriptions and sending (`mod.rs`), encryption and signature (`crypto.rs`), when "Phil is live" goes out (`live.rs`), which reminders are due (`reminders.rs`) |
| `src/media/` | Stream registry, quality settings and layers |
| `src/server/viewer.rs` | Viewer page, login, signaling WebSocket |
| `src/server/control.rs` | Control panel API |
| `src/server/assets.rs` | Embedded web files |
| `src/transport/direct.rs` | Direct WebRTC to each viewer |
| `src/transport/cloudflare/` | SFU API (`api.rs`), publisher, relayed viewers, usage limit |
| `src/net/tunnel.rs` | Downloads and supervises `cloudflared` |
| `src/net/dyndns.rs`, `stun.rs`, `https.rs` | DynDNS updates, public IPv4 via STUN, HTTPS with Let's Encrypt |
| `src/net/reachability.rs` | The control panel's connection test |
| `src/net/date.rs` | Calendar math for the relay's billing periods (UTC) |
| `src/platform/mod.rs` | Platform interface, subcommands, data dir |
| `src/platform/convert.rs` | BGRA to NV12 scaling |
| `src/platform/stream_profile.rs` | The Chrome stream profile template and its copies |
| `src/platform/test_pattern.rs`, `tone.rs` | Test sources outside Windows |
| `src/platform/windows/` | Capture, encoder, browser, tray, autostart, self-test, watchdog |
| `src/platform/windows/audio/` | Capture, sessions, routing (`route.rs`), local monitor |
| `src/wrapped/` | Yearly stats: collector and line format (`mod.rs`), summary and personal year (`summary.rs`), sample data (`sample.rs`) |
| `src/game/` | Accounts, points and predictions (`mod.rs`), payout and refund rules (`predictions.rs`), usernames (`accounts.rs`) |
| `web/src/viewer.ts`, `web/src/control.ts` | Viewer page and control panel |
| `web/src/login.ts`, `web/src/wrapped.ts` | Shared login form (viewer password, optional account); the Wrapped slideshow |
| `web/src/stats.ts` | The viewer's Stats panel (D key): connection and frame numbers from `getStats()`, JSON export |
| `web/src/game.ts`, `web/src/dashboard-game.ts` | Account menu, prediction cards and toasts; the control panel's Predictions and Users |
| `web/src/calendar-days.ts`, `calendar.ts`, `calendar-admin.ts` | The calendar: which entry is on which day (no DOM), the week view and the friends' calendar with "My calendar", Phil's section for the control panel and the admin page |
| `web/src/dialog.ts` | Forms in dialogs, for both calendars |
| `web/src/notifications.ts`, `web/public/sw.js` | The bell menu; the service worker that shows notifications |
| `web/src/admin.ts`, `web/src/game-lists.ts` | The online admin page; the lists of accounts, gifts and predictions it shares with the control panel |

## Signaling

JSON over the WebSocket `/api/ws` on the viewer port (session cookie required).

| Direction | Message | Meaning |
|---|---|---|
| server → browser | `{type:"streams", streams:[{id,title}]}` | Live streams; sent on connect and on every change. |
| server → browser | `{type:"transport", kind:"direct"\|"relay", ice_servers}` | Media path; sent before the first offer. The browser creates a new peer connection. |
| server → browser | `{type:"offer", sdp, tracks?}` | New offer. `tracks` (relay only) maps each `mid` to a stream and kind. |
| server → browser | `{type:"closed", reason}` | Media connection lost; the browser reconnects. |
| server → browser | `{type:"stream_state", stream, paused}` | `paused` is a reason (`"minimized"`) or `null`. |
| server → browser | `{type:"error", code, message}` | Media can't be delivered; shown to the viewer. |
| server → browser | `{type:"account", account}` | The friend's account and points (`null`: none); on connect and on change. |
| server → browser | `{type:"predictions", predictions}` | Running predictions with pools and the friend's bet; empty for guests and opted-out accounts. |
| server → browser | `{type:"notice", text}` | A toast, e.g. a prediction's result. |
| server → browser | `{type:"keepalive"}` | Every 25 s, so Cloudflare doesn't close the idle WebSocket (it does after 100 s). |
| browser → server | `{type:"answer", sdp}` | Answer to the last offer. |
| browser → server | `{type:"subscribe", streams:[ids]}` | Streams the viewer has open and not paused; others get no media. |
| browser → server | `{type:"quality", stream, layer:"hi"\|"lo"}` | Layer per stream: the viewer's choice, or picked from the tile width with "Auto". |
| browser → server | `{type:"direct_failed"}` | The direct connection didn't come up within 10 s or failed. |

## Wrapped stats

A collector task adds a line to `wrapped_lines` (with its local year) once per minute
(`ONLY_PHIL_WRAPPED_INTERVAL_SECS` shortens it for development), but only while
a stream runs or a viewer page is open, and only if `wrapped_collect` is on.
The raw minutes are kept so new numbers can be computed for past years. Each
line is compact JSON tagged by `k` (empty fields are left out): `min` (`ts` Unix
seconds, `tz` the PC's UTC offset in minutes, `s` seconds covered, `st` streams
with `id`, label `l`, viewer accounts `v` and relay count `r`, `o` open pages by
account, `b` bytes sent directly, `f` frames encoded), `start`, `end` and
`rename` (streams seen at a tick), `exit` (written by the watchdog after an
unexpected exit), `pts` (account `u` earned `n` points), `bet` (`u` put `n` on
answer `a` of prediction `id`), `gift` (`f` gave `t` `n` points; no message),
and `pred` (a prediction ended: question `q`,
state `st`, winner `w`, and `p` = `[account, staked, got back]`; a later `pred`
line for the same `id`, e.g. after a refund, replaces the earlier one). Labels
are the stream's name, else the browser host or the program name, never window
titles. The watchdog (a separate process) leaves `exit` lines in
`<data dir>/wrapped-exits.jsonl`; the next start moves them into the database.
`GET /api/wrapped?year=` (viewer login required) reads the year's lines and
returns the summary, plus `you` (only the asking account's own numbers)
when an account is logged in; evenings run from 06:00 to 06:00 local time, and
a pause of 10 minutes ends a session. `?sample=1` returns deterministic
made-up data (with "Max" as `you`).

## Accounts, points and predictions

After the viewer-password login a friend can create an account (name, password
of at least 4 characters). Table `accounts` holds names, PBKDF2 hashes, points,
the opted-out flag and `blocked` (may not start predictions); `logins` the
SHA-256 of each login cookie (`op_account`, 400 days, renewed on every visit); `predictions` every
prediction with all bets and payouts (a JSON document each); `gifts` every gift
between friends (from, to, amount, optional message, time; amounts are
unsigned, so a gift can't take points). Account logins share the viewer
login's guessing limit.

Passwords: Phil never sets or sees a friend's password. For a forgotten one,
Phil's **Password link** creates a one-time token (only its SHA-256 in
`password_links`, 7 days, a new link replaces the old one) for `/password#<token>`,
where the friend sets the password (`POST /api/password-link/use`, no viewer
login needed: the link is the secret). Setting a password ends the account's
other logins and logs it in.

Storage: the game keeps everything in memory and remembers what the database
has (a "shadow"). After each change, `db::store` turns the difference into SQL:
new rows, changed fields, and points as deltas
(`points = MAX(0, points + Δ)`), so the PC's and the Worker's writes add up
instead of overwriting each other. Locally the SQL runs at once; for D1 it is
queued, sent in order in batches (one transaction each) by a background task,
and kept in `hosted-pending.json` while D1 can't be reached.

Points: every few seconds a task adds the elapsed time for each account that
has a stream open and not paused, also in a background tab (per account, however many pages);
every 5 minutes of that earn 100 points (`ONLY_PHIL_POINTS_INTERVAL_SECS`
shortens it for development).

Predictions run open → locked → resolved, or cancelled. On resolve, the whole
pot goes to the stakes on the winning answer in proportion, rounded down; the
leftover goes to the biggest winning stake (earliest bet on a tie). Nobody on
the winner: every stake is lost. Cancel: every stake goes back. Refund (Phil, resolved only,
once) gives each account `stake − payout`, never taking a balance below 0; what
couldn't be taken back is recorded with the prediction. Trust model: a friend
who bought a prediction (1,000 points, which become their stake) locks,
resolves or cancels it themselves; Phil can lock, resolve, cancel or refund any
prediction and stop friends from starting them. Predictions need a running stream:
starting one and betting are refused without one, and when the last stream
stops, every open prediction is locked (as if Phil had locked it); resolving,
cancelling and refunding work any time. So the Worker never writes predictions.

## Hosted mode

Optional (control panel → **Hosting**). Setup with an API token (D1 Edit,
Workers Scripts Edit, Workers Routes Edit, Zone Read): find or create the D1
database `only-phil`, run the migrations, copy all tables from the local file
(or keep D1's data if the PC has none), upload the Worker `only-phil`
(with every friend-facing file of `web/dist` as base64 in a generated
`build.js`, D1 bound as `DB`), and set the routes
`host/*` → Worker and `host/api/ws*` → no Worker (the stream WebSocket goes
straight to the PC). A Worker on the start page `host/` (the simple "PC is off" one,
`cloudflare/offline-page.js`) would win there, so its route is pointed at the
new Worker. Workers on other paths (this book on `host/docs/*`) stay. A new only-phil version uploads its Worker on the next start.

The Worker first passes every request through to the PC. On 530 (Tunnel
down) or 502–504 it answers from D1 itself, unless `site.active` isn't `1`
(hosting off again): then only a "PC is off" page. Offline it handles the
viewer login, account create/login/logout, password
links, gifts (guarded `UPDATE … WHERE points >= ?` so a balance never goes
below 0, plus a notice row and a Wrapped `gift` line with `src = 'worker'`),
waiting notices, read-only predictions and Wrapped from `wrapped_cache`. Every
write bumps `site.worker_changes`. Logins at the Worker have their own
guessing limit (`login_failures`: 5 per address in 10 minutes, 30 per minute
in total).

**One implementation.** The Worker is Rust too, compiled to WebAssembly. The
calendar, notifications, account and gift rules, texts, and how predictions are
shown are the app's own files, which `cloudflare/hosted/src/lib.rs` includes by
path; code only for the PC in them is marked `#[cfg(not(target_arch =
"wasm32"))]`. `build.rs` builds the Worker with every build of the app, so the
two always match. JavaScript remains for what Cloudflare offers only there:
`js/worker.js` starts the Worker and passes requests to the PC, `js/host.js`
gives Rust the database, requests, the cache, and Cloudflare's own encryption
and password hashing, which take much less CPU time than Rust's. If Rust
crashes, the running requests fail and the next one starts it afresh.

Cloudflare compiles each Rust function when it first runs, which costs far more
CPU time than running it. So the Worker is built for size, and it makes a dry run
with made-up data while it starts (`js/warmup.js`): starting has its own limit
(1 s) apart from the 10 ms per run.

The PC polls `worker_changes` every 30 s. When it changed, it reads all data
again, but only if nothing of its own was queued meanwhile (else it tries
again next time), so the in-memory state never drops its own unsent changes.
It keeps the Wrapped lines it read in memory (D1 bills rows read) and, every
10 minutes while lines come in, stores the summaries in `wrapped_cache`: per
year for everybody (`who = ''`), each account's own numbers (`who` = the
account), and the sample (`#sample`). `site` also carries the viewer password's
hash, the PC's UTC offset and the Wrapped switches. The PC keeps the last three
in step with its settings; the password hash it only writes when it is changed
on the PC, because the admin page can change it too. If D1 can't be reached at
start, the PC uses its copy from the last run (`hosted-cache.json`).

The Worker also has two cron triggers, set at every upload: `*/3 3 * * *` for the
[calendar](#calendar) and `* * * * *` for the reminders
([notifications](#notifications)). If they can't be set, the rest works without
them.

Back to local copies every table from D1 into the local file, sets
`site.active = 0` in D1 and switches over without a restart. `access_team` and
`access_aud` (below) and `sportsdb_key` belong to D1 and are never copied or
cleared.

**Admin page.** The Worker answers `/admin` and `/admin/api/*` itself, with the
PC on or off; none of it reaches the PC, and neither the Worker nor the viewer
port serves `admin.html` anywhere else (its scripts are public files without
secrets). The login is Cloudflare Access. The Worker doesn't rely on Access
being in front: on every request it checks `Cf-Access-Jwt-Assertion` itself
(RS256 only, signature against the team's published keys, issuer, audience,
`type`, `exp`, `nbf`). Team and audience are `site.access_team` and
`site.access_aud`, set in the D1 console; without them, without Access's keys,
or with hosting off, the page stays closed. The keys are cached for an hour
and asked for again when a token names an unknown one, at most every 30
seconds. Changes must be JSON with the site's own `Origin`, as Access's cookie
also comes along with requests from other websites.

It does what the control panel does for accounts, points, password links, the
calendar and the viewer password, and only reads gifts and predictions. Each change is one
D1 transaction with a `worker_changes` bump. Points leave a notice, so the
friend sees it now or on the next visit. A running PC takes changes over at its
next poll: pages of deleted accounts are logged out (their bets stay in the
pots), and a new viewer password goes into the PC's settings, closes every open
page and ends logins made on the PC with the old one meanwhile. Until then
(up to 30 seconds) the PC still works with what it knew: a friend can bet
points that were just taken away. The PC writes only the columns it changed
and adds logins and password links only for accounts that still exist, so it
never undoes a change from the admin page.

## Monthly ranking

`monthly_points` has one row per month (in Phil's time zone) and account. The PC
adds to it whenever watching earns points or a prediction is resolved; a refund
is taken out of the month the prediction ended in. It doesn't use Wrapped's
lines, as Wrapped can be off. `src/game/ranking.rs` counts, and picks what a
friend sees: the top five, their own place and last month's winners.
`ranking_hidden` lists who doesn't want to be in it; their points still count.

## Calendar

What Phil streams this week and next week. The tables (`002_calendar.sql`) hold
his own entries, stream-free days, leagues, the games found in them, and his
changes to games in a table of their own, so an update never touches them. The
view `calendar_shown` joins these and filters by team, so the code
only selects from it. The control panel (`/api/calendar…`) and the admin page
(`/admin/api/calendar…`) offer the same requests; friends get
`GET /api/calendar` after the viewer login, from the PC or the Worker, without
hidden games.

The browser works out the days, in the visitor's time zone: Monday to Sunday,
this week and the next, past days included. Own entries are
stored as local day and time plus IANA time zone, so a weekly entry keeps its
time when clocks change. Stream-free days are plain dates; they only mark
the day, its games and entries still show.

**Categories.** One list for streams and own entries (`calendar::categories`):
the leagues' names plus Phil's own in `calendar_categories`
(`005_categories_ranking_links.sql`). An entry keeps its category as text in its
`note` column, a stream as its name, so taking one off the list changes nothing
else. A name that differs only in case becomes the known spelling, so Wrapped
adds it up. Two streams with one category get a number in the title viewers
see, but not in Wrapped.

Calendar changes on the PC go to the database at once instead of into the
queue, so the page shows what is really stored. Hosted, the PC keeps the
friends' calendar for a minute, or until it or the Worker changed something.

**My calendar.** `calendar_choices` (`004_my_calendar.sql`) has what an account's
calendar shows: Phil's streams or not, and its own games as league numbers with
team names (none: every game). `GET /api/calendar/mine` returns that, what there
is to pick from, and the picked games. The view `calendar_all` has every stored
game with Phil's changes applied and says whether he streams it, so this needs no
requests to TheSportsDB. The page puts both calendars together (`withMine` in
`calendar-days.ts`), each game once; `/api/calendar` stays the same for everybody.
Phil's teams match as part of a name, a friend's picks only whole names.

A league's teams are those in its stored games and in `calendar_teams`, which is
written only when Phil presses **Update teams**.

**Calendar apps.** `/calendar/<token>.ics` (`src/ics.rs`, from the PC or the
Worker) needs no login, as calendar apps have none: the token is the secret, kept
readable in `calendar_links` because the page shows it again. The row with the
empty name is the link for everybody without an account. The events are what
`reminders::soon` finds for the two weeks, so conferences, stream-free days and
picked games are the same as for reminders; games without a time are left out.
Repeats are written out as single events, which needs no time zone rules in the
file.

Without its tables, the Worker skips the reminders silently. So a new Worker that
needs new tables may only go live after they exist. The app does it in that
order: it migrates the database, then uploads the Worker. Migrations must also
run on a database that has their tables already.

**Games** come from TheSportsDB's v1 API. There is no code for a certain league
or sport. Only the Worker asks: nightly it works without the PC, and friends'
browsers never contact another site. The free key returns at most 3 games per
day but whole rounds, so an update asks `eventsday.php` for each day until the
end of next week (without the empty ones between today and the league's next
game, from `eventsnextleague.php`), and `eventsround.php` for each season and
round as soon as it is seen (at most 6). Days with 3 known games or more are
skipped. It keeps the games from today on. Games that moved away or disappeared
are deleted, earlier ones stay. Round `0` means "no rounds"; it has only the season's first
games, so such leagues get 3 games per day. A time of 00:00 UTC can be real or
mean "not known yet": it counts as open if there's no local time with it or if
the whole round is at 00:00. Any failure keeps the league's games and is shown.
Answers are untrusted: size limit, timeout, no redirects, checked ids, cut
texts, and the pages only ever insert them as text.

**Teams and conferences.** **Update teams** looks up everybody who plays in the
league's last and next round (`eventspastleague.php`, `eventsnextleague.php`,
`eventsround.php`). With all teams, the pages show games of one league that
start at the same time as one entry; stored they stay single games. Teams picked
in addition keep their own entries (`teams` is then `["", "Team"]`: "" is part
of every name, so it matches every game).

**Limits.** The free key was cut off after about 10 requests in a minute; an
update needs 2 without games in these weeks, otherwise about 10 and at most 21.
The Worker doesn't wait beforehand: when TheSportsDB refuses (for two minutes),
it keeps the answers it has for 10 minutes in Cloudflare's cache, the page
counts down and the next try goes on from there. The nightly run waits by
itself, up to 5 times (Cloudflare allows it 15 minutes). It keeps its answers in
memory only, as using the cache more than doubled its CPU time. Cloudflare's
free plan allows 50 requests and 10 ms of CPU time per run. So each nightly run
(every 3 minutes for an hour) updates one league: the one waiting longest, then
failed ones again. A run does nothing while another league's update still runs,
as they would take each other's requests. In a simulation, an hour is enough for
5 leagues in their busiest weeks even with half the limit, and just for 12 with
the full one; leagues left over come first the next night.

**What was tried** (December 2026), if the nightly update ever gets too slow or is
cut off. Cloudflare lets a run go over 10 ms now and then; the NFL takes about
19 ms, and no run was ever cancelled.

- Only `eventsround.php` gives all games of a round (at most 50). It isn't in
  TheSportsDB's documentation. Following the rounds from the league's next game
  (`r`, `r + 1`, …) finds the same games with 5 to 7 requests instead of up to
  18, but misses postponed games (they keep their old round), playoffs (the
  numbers jump, from 18 to 160 in the NFL) and leagues without rounds. The CPU
  time stayed the same. It would pay off with many more leagues.
- A few requests per run, with the progress saved in D1, keeps each run at about
  10 ms, but needs most of the 20 runs a night for 5 leagues.
- Reading the answers with `JSON.parse` instead of in Rust didn't help.
- TheSportsDB allows the free key 30 requests a minute, but often refuses the
  Worker earlier, sometimes at the first one.

**The PC's "Update".** The control panel can't log in to Access, so it uses
`POST /api/calendar/run`, which the Worker answers itself. The PC first stores
the hash of a random one-time ticket in D1 (`calendar_tickets`) and sends the
ticket along; the Worker deletes the row, which works once and for 5 minutes.
Only someone who can write to D1 can make a ticket, so there is no lasting
secret to keep, and it only allows looking up or updating a league.

An own API key is `site.sportsdb_key`. It's part of the request's URL, so no
error text contains the URL. It never goes to a browser, into the PC's copy of
the data or into the local database.

## Notifications

Web Push, for friends with an account: the page subscribes at the browser's push
service and sends the address and keys to `POST /api/push`, which the PC and the
Worker both answer. `push_subscriptions` has where to reach each browser,
`push_choices` what each account wants (live, reminders, muted leagues or
`own`). Like the calendar, these tables are read and written directly, not kept
in memory.

A browser is known by its two logins, the viewer's and the account's. The view
`push_devices` only has browsers whose logins both exist, so a new viewer
password, logging out or a new account password stops the notifications. The page
sends its address again on every load and after logging in, which brings them
back.

Each browser has one address: a new one replaces it. Firefox on Android doesn't
tell with which key it subscribed, so the page remembers that itself; comparing
with the browser's answer made it subscribe again on every load.

**Sending.** Messages are encrypted for the browser (RFC 8291) and signed with
the site's key pair (VAPID, RFC 8292), `site.push_keys`, made on first use. The
private key never goes to a browser or into the PC's copy of the data; the pair
moves along between D1 and the local file, as browsers only accept the key they
subscribed with. The address comes from a browser and only-phil sends requests
there, so only the known push services are accepted, over HTTPS, and redirects
aren't followed. A message is tried twice; a browser that is gone (404, 410) is
deleted. Logs name the push service, never the address.

**"Phil is live"** comes from the PC (`live.rs`): two minutes after the first
stream, once until nothing was streamed for 30 minutes (`site.push_live` keeps
that over a restart). Accounts that have a stream open are left out, on all
their devices. It expires after an hour.

**Reminders** come from the Worker in hosted mode, else from the PC, with the
same code (`reminders.rs`, cases in `test-vectors.json`).
What starts within 30 minutes, is wanted and wasn't reminded of yet is due.
`push_devices` has the choices for Phil's streams and for the own calendar with
each browser; what is due is worked out once per different set of choices, and a
game in both comes once.
`push_subscriptions.reminded` holds the last start a browser was reminded of and
is written before sending, so nobody gets one twice; something added at the last
minute that starts before it gets none. Stream-free days count in Phil's time
zone (`site.zone`). The message carries the start in Unix seconds, and the
service worker writes the time in the friend's own time zone. The Worker sends 5
per run, because of the free plan's 10 ms of CPU time. It looks games up by an
index on their start, as reading all of them every minute would use up D1's free
rows.

## Control panel safety

The control panel has no password. It listens only on `127.0.0.1`, rejects a
`Host` header other than `localhost`, `127.0.0.1` or `[::1]` on its port (DNS
rebinding), and rejects state-changing requests that aren't JSON or come from
another `Origin`. The viewer port never serves `control.html` or `admin.html`. Requests
through the Tunnel arrive from localhost, so the control panel has its own
port.

## Cloudflare

**Tunnel.** only-phil downloads `cloudflared` from GitHub's latest release into
its data dir and runs `cloudflared tunnel --no-autoupdate run` with the token in
`TUNNEL_TOKEN`. It reads the log for the status, restarts with a backoff, and
kills a leftover `cloudflared` from a crash on the next start (pid file). The
viewer page also listens on `[::1]:8080`, because a route to `localhost` may
resolve to IPv6.

**Relay.** The PC publishes each stream to the SFU as one video track with two
simulcast layers (rid `h` and `l`) and one audio track. Each relayed viewer
gets its own SFU session. The publisher runs only while a relayed viewer exists
(plus 30 s grace).

**Usage limit.** Cloudflare has no hard spending cap for Realtime, so
only-phil enforces a monthly limit itself (default 950 GB of the free
1,000 GB):

- It adds up `sum.egressBytes` of the GraphQL datasets
  `callsUsageAdaptiveGroups` (SFU, undocumented) and
  `callsTurnUsageAdaptiveGroups` (TURN) for the billing period. Both were
  verified against a real account. An empty result means 0 bytes.
- The datasets are queried directly. Schema introspection fails with API
  tokens, because a token only sees the part of the schema it may use.
- Usage is checked before a viewer is relayed and every 5 minutes while
  relaying. At the limit, all relayed media stops and new relayed viewers are
  refused. If the query fails, relaying is refused too.
- After a failed query, `/user/tokens/verify` and
  `/accounts/{id}/tokens/verify` tell a rejected token apart from a missing
  permission, and the control panel says which.
- GraphQL analytics lag a few minutes; the Billable Usage API doesn't list
  Realtime and isn't used.
- The billing period starts on a configurable day (1 to 28), UTC.

## Windows notes

- **Window list:** `EnumWindows`, roughly what Alt+Tab shows; only-phil's own
  windows are left out.
- **Frames:** the capture thread keeps only the newest frame. The video thread
  encodes at the stream's frame rate and repeats the last frame at least once
  per second, so new viewers get a keyframe from a static window.
- **Scaling:** CPU bilinear BGRA to NV12, BT.601 limited range, sizes aligned
  down to multiples of 16. "hi" follows the stream's quality setting; "lo" is
  at most 640×360, 1 Mbit/s, 30 fps. A layer's encoder is rebuilt when the
  window size has been stable for 10 frames.
- **Encoder:** hardware MFTs first (async), then Microsoft's software MFT.
  CBR, low latency, baseline profile, GOP 2 s. A layer falls back to software
  after an error or 3 s without output.
- **Minimized windows** deliver no frames. The video thread checks `IsIconic`
  every 500 ms and tells viewers (`stream_state`) and the control panel.
- **Audio:** 48 kHz stereo, Opus in 20 ms packets on a wall clock, silence
  filled, backlog at most 100 ms. "Sound from" can switch to any app with an
  audio session or to all PC sound without a gap.
- **Routing to VB-CABLE:** uses the undocumented
  `IAudioPolicyConfigFactory::SetPersistedDefaultAudioEndpoint` (the way
  EarTrumpet does it), with a fallback IID for builds before 21390. The process
  tree is re-scanned every second. Routing happens only when per-app capture
  works.
- **Routing journal:** `audio-routing.json` lists each routed process (pid,
  exe, previous device, owning only-phil pid, time), guarded across processes
  by the named mutex `Local\only-phil-audio-journal`. A restore pass (at
  start, every 5 s, and in the watchdog) only touches entries whose owner has
  ended, or the own run's entries that no stream uses anymore (a refused
  restore is retried). The device seems to be stored per process; to be safe,
  an entry of an ended process is checked against running processes of the
  same program (reset if they still report VB-CABLE) and dropped after 7
  days at most.
- **Watchdog:** at startup only-phil runs `only-phil.exe watchdog-launch <pid>`,
  which starts `only-phil.exe watchdog <pid>` and exits. The watchdog is then
  not a child of only-phil, so ending only-phil in Task Manager doesn't end it.
  It waits for only-phil to exit. If the journal still lists running
  processes, it restores them, retrying for up to 10 minutes. After a normal
  exit the journal is empty and the watchdog ends at once.
- **PROPVARIANT lesson:** the process-loopback activation PROPVARIANT points at
  a stack blob, so it must never be dropped (`PropVariantClear` would free it
  and corrupt the heap); it lives in a `ManuallyDrop`.
- **Browser streams:** Chrome is found via registry App Paths, then the usual
  install folders. Each stream gets a throwaway profile in a kill-on-close job
  object, with flags that keep it rendering while covered.
- **Stream profile:** a template profile in `<data dir>/chrome-stream-profile`
  is set up in a normal Chrome window ("Set up stream browser"). Each stream
  copies it, skipping caches and lock files but keeping `Local State` (cookie
  key). While the setup window is open, browser streams are refused.
- **Autostart:** `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value
  `only-phil`, with `--autostart` (tray icon only, no browser tab).
- **Data dir:** `%LOCALAPPDATA%\only-phil`: the database (`only-phil.sqlite`;
  in hosted mode `hosted-cache.json` and `hosted-pending.json` instead), log
  (`only-phil.log`), browser profiles and the stream profile
  (`chrome-stream-profile`), routing journal, Wrapped exits
  (`wrapped-exits.jsonl`), self-test report, `cloudflared`, ACME certificates.
  Settings are in `%APPDATA%\only-phil\settings.toml`.
- **Known limits:** UWP apps under `ApplicationFrameHost.exe` need "Sound from"
  set by hand. DRM video shows black. Local addresses are read once at
  startup, so a new IPv6 prefix needs a restart.

## Development aids

Outside Windows, the sources are test patterns (`openh264`) and a tone, so
everything except capture runs on Linux and macOS.

| Variable | Effect |
|---|---|
| `ONLY_PHIL_CONFIG_DIR` | Settings directory (also used for `cloudflared`, certificates, the database, Wrapped exits and the hosted-mode files) |
| `ONLY_PHIL_DATA_DIR` | Data dir for logs, browser profiles, journal, self-test (not the database) |
| `ONLY_PHIL_UDP_PORT` | UDP port for media (443 needs privileges on Linux) |
| `ONLY_PHIL_LOOPBACK=1` | Also offer `127.0.0.1` as a media address |
| `ONLY_PHIL_NO_BROWSER` | Don't open the control panel on start |
| `ONLY_PHIL_NO_AUDIO` | Windows: streams without sound |
| `ONLY_PHIL_NO_ROUTING` | Windows: don't route to VB-CABLE |
| `ONLY_PHIL_SOFTWARE_ENCODER` | Windows: software H.264 encoder only |
| `ONLY_PHIL_CF_SFU_URL`, `ONLY_PHIL_CF_API_URL` | Point the Realtime API and the GraphQL API at test servers |
| `ONLY_PHIL_ACME_STAGING` | Use Let's Encrypt's staging directory |

Other notes:

- `web/scripts/extract-dockview-css.mjs` extracts dockview's CSS (shipped only
  inside its UMD bundle) before each web build.
- `build.rs` creates an empty `web/dist` so the crate builds before the web UI.
- To check the Windows build from Linux without the Windows SDK:
  `cargo check --target x86_64-pc-windows-msvc --no-default-features`.
