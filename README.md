# only-phil

<img src="web/public/wordmark.svg" alt="OnlyPhil" height="56">

Phil streams several windows of a PC, and you watch them in your browser,
arranged the way you like. Here is how.

<!-- ANCHOR: friends -->
## Start watching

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
   - **?** at the top opens this guide.
4. Each stream has its own controls at the bottom:
   - **⏸ / ▶** pauses the stream for you. You don't download it while it's paused.
   - **🔊** and the slider set this stream's volume for you.
   - **Auto / High / Low** picks the quality. *Auto* uses full quality for big
     tiles and a smaller version for small ones. *Low* saves data.
   - **⛶** shows only this stream fullscreen. **Esc** leaves.

The controls hide after a few seconds without mouse movement. Move the mouse or
tap to bring them back. If the browser asks, click **🔊 Click to start the sound**.

Your layout and settings are saved in your browser. Nobody else sees them.

## A stream lags?

If a stream lags, click **Stats** at the top (or press **D**). It shows what
your browser measures (bitrate, frames, packet loss, round trip) with graphs of
the last 3 minutes, and a guess whether your network, your device or Phil's PC
is the cause. **Export JSON** saves the numbers to send to Phil.

## Account and points

An account is optional. Under **Account ▾** at the top, create an account with
a name and password (or log in to it). Phil then sees who is watching, and
while you watch (a stream open, not paused) you collect 100 ★ every 5 minutes.
You also need one for [notifications](#notifications).
Your account and points are kept by only-phil; only a hash of your password is
stored.

## Forgot your password?

Ask Phil for a **password link**: it opens a page where you set a new password
yourself (Phil never sees it). The link works once, for 7 days.

## Predictions

Phil can start a multiple-choice prediction. It shows up at the bottom left:
pick an answer and bet some of your points. When Phil picks the right answer,
everybody who picked it shares all the points bet, by how much they bet. If
nobody picked it, all points bet are lost. Predictions only run during streams:
betting closes when the last stream ends. For 1,000 ★ you can **Start a
prediction** yourself: the 1,000 ★ become your bet on your own answer, and you
close betting and pick the winner, or cancel it (every bet goes back, yours
too). Don't want them? Untick **Show predictions** in the Account menu; you
still collect points.

## Ranking

Logged in to your account, you see a list button at the top, next to the bell. It
shows this month's top five and your own place, and who won last month. It counts
the ★ from watching and predictions: lost bets too, but no gifts. Don't want to
be in it? Untick **Show me in the ranking**.

## Gifts

In the Account menu, **Gift points** sends some of your points to another
friend with an account, with a short message if you like. They get a notice.
You can't take a gift back; Phil sees every gift.

## Wrapped

**Wrapped** (at `/wrapped`, or the button at the top if Phil turned it on)
looks back at Phil's year: hours streamed, top streams, peak night, who watched
the most. Logged in to your account, you also see your own year and points.

## Calendar

While nothing streams, the page shows what Phil plans to stream this week and
next week, in your time zone. During a stream, **Calendar** at the top opens it
beside the streams.

Logged in to your account, **My calendar** makes it your own, on all your
devices. Untick **Phil's streams** to hide what he plans, and under **My games**
add leagues, or only some of their teams. Games Phil doesn't stream have another
colour and say "Not streamed". **Reset** brings Phil's calendar back.

**Calendar app** gives you an address for Google Calendar, Apple Calendar,
Outlook and others: add it there as a calendar from a URL, and it keeps itself up
to date (how often is up to the app; with Google it can take a day). Games show
up once their time is known. Logged in to your account, you get an address of
your own: it follows what you change under **My calendar** and stays the same.
Anyone who has an address can see that calendar.

## Notifications

Logged in to your account, you see a bell at the top. It turns on notifications
on this device, also while the page is closed: when **Phil is live**, and **30
minutes before** things start: Phil's streams, and if you tick it, the games in
your own calendar. Untick what you don't want, also single leagues; that counts
for all your devices. **Send a test** shows whether they
arrive.

- **Android and PC:** click the bell, then **Turn on**, and allow notifications
  when the browser asks. On a PC, the browser has to run.
- **iPhone and iPad:** tap **Share**, then **Add to Home Screen**. Open OnlyPhil
  from there, log in, and tap the bell.
- **Brave:** first turn on **Use Google services for push messaging** in its
  privacy settings.
- **Firefox says it blocks them, without asking you:** on this page, press
  Ctrl+I and open **Permissions**. At **Send Notifications**, untick **Use
  Default** and choose **Allow**, then reload the page. (For all sites: under
  **Settings → Privacy & Security → Notifications → Settings…**, untick **Block
  new requests asking to allow notifications**.)

Do it on each device where you want them. Logging out of your account stops them
on that device. After Phil changes the password, open the page and log in once,
so that they keep coming.

## While Phil's PC is off

If Phil set up hosting, the page still lets you log in, create an account, gift
points and see your points, predictions, the calendar and Wrapped. Gifts you
got meanwhile show up as a notice the next time you visit.
<!-- ANCHOR_END: friends -->

---

**Want to stream yourself?** Setup, use and development are in the
[only-phil book](https://onlyphil.philkrones.com/docs/). Download the app from
the [latest release](../../releases/latest).

License: MIT or Apache-2.0, at your choice: [LICENSE-MIT](LICENSE-MIT),
[LICENSE-APACHE](LICENSE-APACHE).
