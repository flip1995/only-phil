# only-phil

<img src="web/public/wordmark.svg" alt="OnlyPhil" height="56">

Stream several windows of your Windows PC to your friends' browsers. Your PC
is the server. By default, the streams go straight from your PC to your friends.
Each friend arranges the streams the way they like.

---

## For friends: watching

1. Open the link you got (for example `https://stream.example.com`).
2. Enter the password and click **Watch**.
3. Streams appear by themselves. Arrange them:
   - **Drag** a stream's tab to put it next to, above or below another one.
   - **Drag the borders** between streams to resize them.
   - **Grid**, **Focus** and **PiP** at the top switch between ready-made layouts.
   - **⧉** floats a stream on top of the others, **⇱** opens it in its own
     window, **⤢** makes it big.
   - **Streams ▾** at the top lets you close streams and open them again.
   - **⛶** at the top makes the whole page fullscreen.
4. Each stream has its own controls at the bottom:
   - **⏸ / ▶** pauses the stream for you. You don't download it while it's paused.
   - **🔊** and the slider set this stream's volume for you.
   - **Auto / High / Low** picks the quality. *Auto* uses full quality for big
     tiles and a smaller version for small ones. *Low* saves data.
   - **⛶** shows only this stream fullscreen. **Esc** leaves.

The controls hide after a few seconds without mouse movement. Move the mouse or
tap to bring them back. If the browser asks, click **🔊 Click to start the sound**.

Your layout and settings are saved in your browser. Nobody else sees them.

If a stream lags, click **Stats** at the top (or press **D**). It shows what
your browser measures (bitrate, frames, packet loss, round trip) with graphs of
the last 3 minutes, and a guess whether your network, your device or Phil's PC
is the cause. **Export JSON** saves the numbers to send to Phil.

**Account and points (optional).** Under **Account ▾** at the top, create an
account with a name and password (or log in to it). Phil then sees who is
watching, and while you watch (a stream open, not paused) you collect
100 ★ every 5 minutes. Your account and points are kept by only-phil; only a
hash of your password is stored.

**Forgot your password?** Ask Phil for a **password link**: it opens a page
where you set a new password yourself (Phil never sees it). The link works
once, for 7 days.

**Predictions.** Phil can start a multiple-choice prediction. It shows up at the
bottom left: pick an answer and bet some of your points. When Phil picks the
right answer, everybody who picked it shares all the points bet, by how much
they bet. If nobody picked it, all points bet are lost. Predictions only run
during streams: betting closes when the last stream ends. For 1,000 ★ you
can **Start a prediction** yourself: the 1,000 ★ become your bet on your own answer,
and you close betting and pick the winner, or cancel it (every bet goes
back, yours too). Don't want them? Untick **Show
predictions** in the Account menu; you still collect points.

**Gifts.** In the Account menu, **Gift points** sends some of your points to
another friend with an account, with a short message if you like. They get a
notice. You can't take a gift back; Phil sees every gift.

**Wrapped** (at `/wrapped`, or the button at the top if Phil turned it on)
looks back at Phil's year: hours streamed, top streams, peak night, who watched
the most. Logged in to your account, you also see your own year and points.

**Calendar.** While nothing streams, the page shows what Phil plans to stream
this week and next week, in your time zone. During a stream,
**Calendar** at the top opens it beside the streams.

**While Phil's PC is off** (only if Phil set up [hosting](#optional-hosting-on-cloudflare-pc-can-be-off)),
the page still lets you log in, create an account, gift points and see your
points, predictions, the calendar and Wrapped. Gifts you got meanwhile show up as a notice
the next time you visit.

---

## For the streamer

### One-time setup

#### 1. Download and start only-phil

1. Download `only-phil.exe` from the [latest release](../../releases/latest).
2. Put it in a folder, for example `Documents\only-phil`, and double-click it.
3. If Windows says *"Windows protected your PC"*, click **More info**, then
   **Run anyway**. (The app isn't signed with a paid certificate.)
4. If Windows asks about the firewall, click **Allow**.

The control panel opens in your browser at <http://127.0.0.1:8090>. You can
also open it from the only-phil icon in the taskbar tray.

#### 2. Install VB-CABLE

VB-CABLE lets you mute a stream for yourself while your friends still hear it.

1. Download **VB-CABLE** from <https://vb-audio.com/Cable/> and unzip it.
2. Right-click `VBCABLE_Setup_x64.exe`, choose **Run as administrator**, then
   click **Install Driver**.
3. Restart your PC.

only-phil finds the cable by itself. To check that everything works, run the
[self-test](#self-test).

#### 3. Install Google Chrome

Browser streams (**New Chrome window**) use Google Chrome. If you don't have it,
install it from <https://www.google.com/chrome/>.

#### 4. Give your PC a web address

Your friends need an address like `stream.example.com` that leads to your PC.
You need your own domain for this. Choose one way:

**A: Cloudflare Tunnel (recommended).** Works with every internet connection,
including DS-Lite. Your domain's DNS moves to Cloudflare (free).

1. In Cloudflare, open [**Networking → Tunnels**](https://dash.cloudflare.com/?to=/:account/tunnels)
   and click **Create Tunnel**. Name it and choose **Windows**.
2. Cloudflare shows a command with `service install` in it. Don't run it. Copy
   only the long code after `service install`.
3. In the control panel, under **Web access**, choose **Cloudflare Tunnel**.
   Paste the code into **Tunnel token** and click **Save**. After a few
   seconds the **Tunnel** status says **connected**.
4. In Cloudflare, add a route to the tunnel: **Published application**, your
   subdomain, and the **Service URL** `http://127.0.0.1:8080`. Type it exactly
   like this: `http`, not `https`, and `127.0.0.1`, not `localhost`.

**B: DynDNS.** Only if your internet has a public IPv4 address (not DS-Lite).

1. In the control panel, under **Web access**, choose **DynDNS + port forwarding**.
2. Fill in **Address**, **Update URL**, **Username** and **Password** from your
   DNS provider. Click **Save**, then **Test**.
3. Restart only-phil once. It then gets an HTTPS certificate by itself.

If the provider refuses the update (for example a wrong password), only-phil
stops sending updates until you change the settings or click **Test**.

Step-by-step guide for a provider: [ALL-INKL.COM](docs/all-inkl.md).

#### 5. Open port 443 in your router

1. Open your router's settings page (often <http://192.168.0.1>,
   <http://192.168.178.1> or <http://fritz.box>).
2. Allow incoming port **443** to your PC:
   - with a Cloudflare Tunnel (A): **UDP** only,
   - with DynDNS (B): **TCP and UDP**.
3. If your router has an **IPv6 firewall**, allow the same port there too.
   Direct streams use IPv6 when they can.

In the control panel, click **Run test** under **Test connection**. It shows
what works and what is still missing.

#### 6. Set the viewer password

In the control panel, under **Viewer password**, enter the password for your
friends (at least 4 characters) and click **Save password**.

Friends stay logged in, also when only-phil restarts. Changing the password
logs out everyone. After 5 wrong passwords, a visitor has to wait (30
seconds, longer each time).

Setup is done.

### Going live

1. Start `only-phil.exe`. Friends can now open the page and log in.
2. In the control panel, under **Streams**, pick a window and click
   **Add stream**. Or pick **New Chrome window (with its own sound)** to open
   a new Chrome window that is streamed with only its own sound. You can enter
   a start page for it.
3. Send your friends the link and the password.
4. To stop a stream, click **Stop**. To end everything, click
   **Quit only-phil** (or use the tray icon).

Tip: under **App**, turn on **Start with Windows**. only-phil then starts with
only the tray icon, and the page is up whenever your PC is on.

Each stream in the control panel has these settings:

- **🔈 and the slider:** mute or turn down the stream **for you only**. Your
  friends still hear it. This needs VB-CABLE.
- **👁 N watching:** who has the stream open right now (friends without an
  account are "someone"). The top of the control panel shows who is online.
- **Name:** what your friends see on the stream's tab (and what Wrapped counts).
  Type a name and press Enter, or pick one you used before from the list.
  Leave it empty to show the window title.
- **Sound from:** where the stream's sound comes from. *Automatic* takes the
  window's app. If the sound is missing or wrong, pick the right app. ♪ marks
  apps that play sound right now. **↻** refreshes the list.
- **Quality:** the largest resolution (720p, 1080p, 1440p or **Window size**),
  30 or 60 fps, and the bitrate. **Auto bitrate** is about 6 Mbit/s at 1080p
  and 30 fps. Changes apply right away. New streams start with your last choice.

**Don't minimize a streamed window.** Windows sends no picture of minimized
windows, so your friends see a pause screen. Covering the window with other
windows is fine.

**Upload:** every friend gets every stream they watch from your PC. For
example, 5 friends watching 3 streams at 6 Mbit/s need 90 Mbit/s of upload.
Lower the quality or use the [Cloudflare relay](#optional-cloudflare-relay)
if that's too much.

#### Predictions and accounts

Friends can create accounts on the viewer page and collect points while they
watch. Under **Predictions** in the control panel you start a multiple-choice
prediction (2 to 6 answers), close betting, and pick the winning answer; the
winners share the pot by stake. **Cancel** gives everybody their points back.
At most 3 predictions run at once. Predictions need a running stream: without one,
**Start prediction** is off, and when the last stream stops, betting closes on
every open prediction (you can still resolve or cancel them any time).

Friends can also buy a prediction for 1,000 ★ and resolve or cancel it themselves. If
someone abuses that, **Refund** under **History** undoes a resolved prediction
(stakes back, winnings taken back, never below 0), and under **Users** you can
untick **May predict** for them or delete the account. **Password link** makes a
one-time link (7 days) for a friend who forgot their password: send it to
them, they set a new password themselves. You never see or set friends' passwords.
**Give** adds points to a friend's account (a minus takes some away, never
below 0); they get a notice. **Gifts** lists every gift between friends and
every **Give** (as "Dashboard"); if a gift looks like abuse (e.g. points
farmed on a second account), take them back with **Give** and a minus.

Everything (accounts, points, every prediction and gift, logins, Wrapped) is in
one SQLite file, `%LOCALAPPDATA%\only-phil\only-phil.sqlite` (passwords and
login cookies only as hashes), or in Cloudflare D1 with
[hosting](#optional-hosting-on-cloudflare-pc-can-be-off).

#### Wrapped: your year in numbers

While you stream, only-phil writes one small line per minute: what is streamed
(the stream's name, else the app or site, never window titles) and who watches
(by account), plus points and predictions. It is kept with only-phil's other
data (a few MB per year).
`/wrapped` on the viewer page turns it into a slideshow for you and your
friends.

Under **Wrapped** in the control panel you can turn collecting off, show friends
a **Wrapped** button, preview the page with made-up data, and delete a year.

#### Stream browser: extensions and logins

A new Chrome window starts empty: no extensions, not logged in. To change that:

1. Under **Stream browser**, click **Set up stream browser**.
2. In the Chrome window that opens, install your extensions and log in to your
   sites.
3. Close that window.

Every new Chrome window stream now starts with a copy of these extensions and
logins. Your normal browser isn't affected.

Without a start page, a stream window opens Chrome's New Tab page. Its
shortcuts come from the stream profile too: in the setup window, open a new
tab and add your sites with **Add shortcut**. If that button is missing,
choose **Customize Chrome → Shortcuts → My shortcuts** first. To change something later, click
**Open stream browser**. **Reset stream profile** deletes it.

#### Proxy for browser streams

1. Under **Stream browser → Proxy**, enter a proxy, for example
   `socks5://127.0.0.1:1080`.
2. Under **Use it for**, choose **All sites** or **Only these sites**. For
   *Only these sites*, list the sites, for example `*.example.com; *.example-cdn.com`.
3. Click **Save proxy**.
4. When you add a **New Chrome window**, tick **Use the proxy in this window**
   if this window should use it.

The setup window of the stream browser always uses the proxy. Chrome can't log
in to SOCKS proxies with a username and password. Use this setting instead of a
proxy extension.

### Optional: Cloudflare relay

By default, your PC sends every stream to every friend directly. The Cloudflare
relay helps in two cases:

- You have many friends watching and not enough upload.
- Some friends can't connect directly, for example because their internet has
  IPv4 only and yours is DS-Lite.

Under **Streaming** in the control panel:

- **Streams go: Through Cloudflare** sends each stream to Cloudflare once.
  Cloudflare forwards it to all friends. No port needs to be open for the
  streams.
- **Relay IPv4-only friends** keeps streams direct. Only friends whose direct
  connection fails go through Cloudflare.

Cloudflare's first **1,000 GB per month are free**. After that, Cloudflare
charges for the traffic. only-phil reads your usage from Cloudflare and
**stops relaying when your monthly limit is reached**. Without the analytics
token (step 3 below) it doesn't relay at all.

Set it up once in the Cloudflare dashboard (a free account is enough):

1. **Account ID:** open the [Cloudflare dashboard](https://dash.cloudflare.com/).
   The Account ID is the 32-character code in the address bar right after
   `dash.cloudflare.com/`.
2. **Realtime app:** open
   [**Realtime → Serverless SFU**](https://dash.cloudflare.com/?to=/:account/realtime/sfu),
   create an app and copy its **App ID** and **App Secret**. The secret is
   shown only once.
3. **Analytics token:** open
   [**My Profile → API Tokens**](https://dash.cloudflare.com/profile/api-tokens),
   click **Create Token**, then **Create Custom Token**. Add the permission
   **Account → Account Analytics → Read**, choose your account under
   **Account Resources**, create the token and copy it.
4. *Optional:* **TURN key**, for friends behind strict firewalls: open
   [**Realtime → TURN Server**](https://dash.cloudflare.com/?to=/:account/realtime/turn),
   create a key and copy its ID and secret.
5. In the control panel, under **Cloudflare**, paste the values. Check
   **Monthly limit (GB)** (950 by default) and **Billing period starts on day**.
   Click **Save**.

The **Traffic this month** box shows your usage. Cloudflare reports it a few
minutes late. As a second safety net, set a budget alert in Cloudflare under
**Manage Account → Billing → Billable Usage**.

### Calendar

Under **Calendar** in the control panel (and on the
[admin page](#optional-admin-page-on-the-web)) you plan what your friends see:

- **+ Entry** adds your own: title, day, time, an optional note, and if you like
  every day or every week. Click an entry to change or delete it.
- **Stream-free days:** click a day, or drag over several (on a phone: tap the
  first, then the last). The calendar marks these days as stream-free; games
  and entries still show.
- **Leagues** (needs [hosting](#optional-hosting-on-cloudflare-pc-can-be-off)):
  find the league on thesportsdb.com, paste its address, and pick the teams you
  stream, or **All teams**. With all teams, games at the same time become one
  entry, the conference; teams you pick as well keep their own entries. The
  games are looked up every night between 3 and 4 (UTC), with your PC on or off,
  or with **Update** (one league) and **Update all**. Click a game to hide it or
  change its title or time; updates keep your changes.

You can add up to 12 leagues. TheSportsDB's free access allows only a few
requests a minute, so an update may pause for a minute or two, even within a
league; **Retry now** tries right away. Leagues without match days there (mostly
those with games every day) show at most 3 games per day.

### Optional: hosting on Cloudflare (PC can be off)

Your friends' accounts, points, gifts and Wrapped normally live on your PC, so
the site is gone while the PC is off. With hosting, only-phil keeps them in
**Cloudflare D1** (a database) and puts a small **Worker** on your site's
address. Both are on Cloudflare's free plan. Streams still need your PC.

While your PC is on, nothing changes for friends: the Worker passes everything
through. While it's off, the site still lets friends:

- log in with the viewer password, create an account or log in to it,
  set a new password with a password link;
- gift points (the friend gets a notice on their next visit);
- see their points, the open predictions (no betting), the calendar and Wrapped.

**Set up** (Cloudflare Tunnel; about 5 minutes):

1. Create an API token under [**My Profile → API Tokens**](https://dash.cloudflare.com/profile/api-tokens)
   → **Create Token** → **Create Custom Token** with these permissions:
   - Account · **D1** · Edit
   - Account · **Workers Scripts** · Edit
   - Zone · **Workers Routes** · Edit
   - Zone · **Zone** · Read

   Under **Zone Resources**, pick your domain. Click **Continue to summary** →
   **Create Token** and copy it.
2. In the control panel, under **Hosting**, enter your site's address
   (e.g. `stream.example.com`), your **Account ID** (in the Cloudflare
   dashboard under **Account details**) and the token. Click **Set up hosting**.

only-phil then creates the database `only-phil`, copies all your data into it,
uploads the Worker `only-phil` with the pages, and adds two routes:
`stream.example.com/*` (the Worker) and `stream.example.com/api/ws*` (straight
to your PC, for streams). A route of the old "PC is off" Worker on your address
is switched to the new Worker; you can delete the old Worker afterwards. When
you update only-phil, it uploads the matching Worker by itself on the next
start.

It also sets the nightly update of the [calendar](#calendar)'s games.

**Back to local:** **Back to local** under **Hosting** copies everything from
D1 to `only-phil.sqlite` and keeps the data on your PC again. The Worker stays,
but only shows the "PC is off" page. You can set up hosting again any time.

**Free plan limits:** 100,000 Worker requests and 100,000 D1 rows written per
day, 5 million rows read, 5 GB stored. A typical evening (5 friends, 4 hours)
writes about 2,000 rows; the PC checks D1 every 30 seconds (about 3,000 reads a
day) and keeps what it read in memory. Logins while your PC is off use some
extra Worker CPU (password hashing); with many logins at once, a few may fail
on the free plan. Try again a moment later.

If your PC can't reach D1 (no internet), only-phil keeps working with its last
copy and sends the changes once D1 is back.

### Optional: admin page on the web

With [hosting](#optional-hosting-on-cloudflare-pc-can-be-off), your site also
has an admin page at `/admin` that works with your PC on or off: see and delete
accounts, choose who may start predictions, make password links, give or take
points, read the gifts and predictions, plan the [calendar](#calendar), and
change the viewer password. A
running only-phil takes over changes within about 30 seconds. Streams and all
other settings stay in the control panel.

Only you may open it, so it stays closed until you set up its login,
Cloudflare Access (part of Cloudflare **Zero Trust**, free for up to 50 users).
You log in with a passkey, which can live in your password manager:

1. In [**Zero Trust**](https://one.dash.cloudflare.com/), pick a team name if
   you're asked for one. Under **Integrations → Identity providers**, add
   **Passkeys**. (**One-time PIN**, a code by email at every login, works too.)
2. Under **Access controls → Applications**, create a **self-hosted**
   application. Add your address twice, once with the path `admin` and once
   with `admin/*`.
3. Add one policy: action **Allow**, include **Emails**, and only your own
   address. Don't include **Login Methods**: that would let in anyone with a
   passkey. Turn off **Accept all available identity providers**, pick only
   **Passkeys** and create the application.
4. Open the application again and copy its **Application Audience (AUD) Tag**
   under **Additional settings**. Your team name is the first part of
   `<team>.cloudflareaccess.com` in the Zero Trust settings.
5. In Cloudflare, open the D1 database `only-phil`, then **Console**, and run
   this with your two values:

   ```sql
   INSERT INTO site (key, value) VALUES
     ('access_team', 'your-team'),
     ('access_aud', 'your-aud-tag')
   ON CONFLICT (key) DO UPDATE SET value = excluded.value;
   ```

Then open `https://stream.example.com/admin` (your address). The first time,
choose **Don't have a passkey? Set one up**: Cloudflare sends a code to your
email address and then saves the passkey. Also check in a private window that
`/admin` asks for a login and your normal page doesn't. To close the page
again, delete the two values or the application.

### Optional: a page for when your PC is off

Not needed with [hosting](#optional-hosting-on-cloudflare-pc-can-be-off),
which includes it.

When you share the link in Discord or another chat, it shows a preview with
the logo. While your PC is off, Cloudflare can't reach it, so there is no
preview and friends see Cloudflare's error page. A small, free Cloudflare
Worker fixes both (Cloudflare Tunnel only):

1. In Cloudflare, open [**Workers & Pages**](https://dash.cloudflare.com/?to=/:account/workers-and-pages),
   click **Create**, and start from **Hello World**. Name it `onlyphil-offline`
   and click **Deploy**.
2. Click **Edit code**, replace all the code with the contents of
   [`cloudflare/offline-page.js`](cloudflare/offline-page.js), and click **Deploy**.
3. In the Worker, open **Domains** (older dashboards: **Settings → Domains &
   Routes**) and add a **Route**: your zone, and the pattern of your address
   with a slash at the end, e.g. `stream.example.com/`. Choose **Fail open**
   if asked.

Only the start page goes through the Worker; streams don't. While your PC is
on, friends get the normal page. While it's off, they see "Phil's PC is off
right now", and the page reloads by itself every 30 seconds.

### Something doesn't work?

| Problem | What to do |
|---|---|
| Friends can't open the page | Click **Run test** under **Test connection**. Check [step 4](#4-give-your-pc-a-web-address). With DynDNS, also check [step 5](#5-open-port-443-in-your-router). |
| Friends get "502 Bad Gateway" | In Cloudflare, set the tunnel route's **Service URL** to `http://127.0.0.1:8080`. Check that only-phil is running. |
| The tunnel status says the token isn't accepted | Copy the token again from [**Networking → Tunnels**](https://dash.cloudflare.com/?to=/:account/tunnels). |
| The page opens, but streams stay black | Allow **UDP** 443 in your router, including the IPv6 firewall ([step 5](#5-open-port-443-in-your-router)). |
| A friend sees "Your connection can't reach Phil's PC directly" | Their internet may have IPv4 only, or your router blocks incoming IPv6. Test from your phone on mobile data. Open UDP 443 in the IPv6 firewall, or set up the [Cloudflare relay](#optional-cloudflare-relay) and turn on **Relay IPv4-only friends**. |
| A friend sees "traffic limit is used up" | Your monthly Cloudflare limit is reached. Raise it under **Cloudflare** or wait for the next billing period. Direct streams keep working. |
| Friends see "Paused: Phil minimized this window" | Restore the window. Covering it is fine, minimizing isn't. |
| Netflix, Disney+ and similar are black | These services block screen capture. This can't be changed. |
| A stream has no sound, or says "All PC sound" | Pick the app under **Sound from**. Store apps often play sound from another process than their window. Per-app sound needs Windows 10 version 2004 or newer. |
| The 🔈 button doesn't work | Install VB-CABLE ([step 2](#2-install-vb-cable)) and restart only-phil. Then run the [self-test](#self-test). |
| An app stays silent after only-phil was killed or crashed | Wait a few seconds: only-phil puts the app back on your speakers by itself. If it stays silent, start only-phil again. Or open **Settings → System → Sound → Volume mixer** and set the app's output device to **Default**. |
| A stream's Chrome window is logged out or misses an extension | Set up the [stream browser](#stream-browser-extensions-and-logins), close its window, then start the stream again. |
| "Close the stream browser setup window first" | Close the stream browser's setup window, then try again. |
| "Install Google Chrome to use browser streams" | Install Google Chrome ([step 3](#3-install-google-chrome)) and try again. |
| only-phil shows "couldn't start" | The message names the problem and the settings file. A damaged settings file is renamed to `settings.toml.broken`, and only-phil starts with default settings. |
| "Too many attempts, try again in …" on the login page | Someone entered a wrong password 5 times. Wait the time shown, then use the right password. |
| `/admin` says "Not logged in with Cloudflare Access" | Access doesn't cover the page, or the team name or AUD tag in D1 is another one. Check steps 2, 4 and 5 of the [admin page](#optional-admin-page-on-the-web). |
| A league says "The last update failed" | It keeps the games it had, and the next night tries again. With "too many requests", wait two minutes, then click the league's **Update**. |
| The calendar's games don't update at night | In Cloudflare, open the Worker `only-phil` → **Settings** → **Trigger Events**: there should be a Cron Trigger `*/3 3 * * *`. **Update the site Worker** under **Hosting** sets it again and says why if it can't. |
| **Hosting** says it can't reach D1 | Check your internet. only-phil keeps the changes and sends them once D1 answers. If it says the token lacks permissions, create a new token with the four permissions above and set up hosting again. |

### Self-test

The self-test checks that per-app sound and "mute for me" work on your PC.

1. Right-click the Start button and open **Terminal**.
2. Go to the folder with `only-phil.exe` and run:

   ```
   .\only-phil.exe selftest audio
   ```

3. A Chrome window plays a tone for about 15 seconds. Keep other sound off
   meanwhile.
4. The result says **PASS** or **FAIL**. It is also saved as
   `selftest-audio.txt` in `%LOCALAPPDATA%\only-phil`.

## Development

You need [Rust](https://rustup.rs) and [Node.js](https://nodejs.org) (LTS).

```sh
cd web && npm ci && npm run build && cd ..   # build the web pages
ONLY_PHIL_UDP_PORT=50443 cargo run           # control panel: http://127.0.0.1:8090
                                             # viewer page:   http://127.0.0.1:8080
```

On Linux and macOS, only-phil streams test patterns instead of windows, so you
can try everything except capture without Windows. For live reload of the viewer and
Wrapped pages, run `npm run dev` in `web/` (it forwards `/api` to the viewer
port only, so the control panel needs the real one on port 8090).

The hosted-mode Worker has its own tests in the Workers runtime (Miniflare):

```sh
cd cloudflare/hosted && npm ci && npm test
```

The calendar's day and time zone rules have some too: `npm test` in `web/`.

Rules that exist in both Rust and the Worker (names, passwords, gifts, the
calendar, the messages) are checked against the same cases in
`cloudflare/hosted/test-vectors.json`.

CI (GitHub Actions, Windows) checks formatting, runs clippy and the tests
(Rust and Worker), and uploads `only-phil.exe` and its debug symbols
(`only_phil.pdb`) as a build artifact.

`cargo check --target x86_64-pc-windows-msvc --no-default-features` checks the
Windows code from Linux without a C compiler for Windows: it leaves out the
features that compile C (`acme` and `sqlite`; without `sqlite` the database is
a stand-in that can't store anything).

**Releasing:** set `version` in `Cargo.toml`, commit, then push a matching tag:

```sh
git tag v2.2.0 && git push origin v2.2.0
```

GitHub Actions builds `only-phil.exe` and publishes it as a GitHub Release.
The build fails if the tag doesn't match the version in `Cargo.toml`.

How it works inside: [docs/design.md](docs/design.md).

## License

MIT or Apache-2.0, at your choice: [LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE).
