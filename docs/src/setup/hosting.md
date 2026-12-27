# Setup 3: Cloudflare with hosting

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

**You need:** a working [setup 1](tunnel.md). Hosting is one more step on top
of it.

## 1. Create an API token

The token lets only-phil create the database and the Worker for you.

1. In Cloudflare, open [**My Profile → API Tokens**](https://dash.cloudflare.com/profile/api-tokens)
   → **Create Token** → **Create Custom Token**.
2. Add these permissions:
   - Account · **D1** · Edit
   - Account · **Workers Scripts** · Edit
   - Zone · **Workers Routes** · Edit
   - Zone · **Zone** · Read
3. Under **Zone Resources**, pick your domain.
4. Click **Continue to summary** → **Create Token** and copy it.

## 2. Set up hosting

In the control panel, under **Hosting**, enter your site's address (e.g.
`stream.example.com`), your **Account ID** (in the Cloudflare dashboard under
**Account details**) and the token. Click **Set up hosting**.

only-phil then:

- creates the database `only-phil` and copies all your data into it,
- uploads the Worker `only-phil` with the pages,
- adds two routes: `stream.example.com/*` (the Worker) and
  `stream.example.com/api/ws*` (straight to your PC, for streams),
- sets the nightly update of the [calendar](../using/calendar.md)'s games, and
  the check for [reminders](../using/notifications.md) every minute.

If you used the ["PC is off" page](../options/offline-page.md) before, its route
is switched to the new Worker. You can delete the old Worker afterwards.

When you update only-phil, it uploads the matching Worker by itself on the next
start.

## Check that it works

1. Open your address and log in: everything looks as before.
2. Quit only-phil and reload the page. You can still log in and see the
   calendar and your points.
3. Start only-phil again.

Continue with [Going live](../using/going-live.md).

## What you can add

- The [admin page on the web](../options/admin.md), to manage the site from
  anywhere.
- The [Cloudflare relay](../options/relay.md), if your upload is too small or
  some friends can't connect.

## Back to local

**Back to local** under **Hosting** copies everything from
D1 to `only-phil.sqlite` and keeps the data on your PC again. The Worker stays,
but only shows the "PC is off" page. You can set up hosting again any time.

## Limits of the free plan

100,000 Worker requests and 100,000 D1 rows written per day, 5 million rows read
per day, 5 GB stored. A typical evening (5 friends, 4 hours)
writes about 2,000 rows; the PC checks D1 every 30 seconds (about 3,000 reads a
day) and keeps what it read in memory. Looking for reminders every minute takes
about 1,500 requests and at most a few ten thousand rows read a day. Logins while your PC is off use some
extra Worker CPU (password hashing); with many logins at once, a few may fail
on the free plan. Try again a moment later.

If your PC can't reach D1 (no internet), only-phil keeps working with its last
copy and sends the changes once D1 is back.
