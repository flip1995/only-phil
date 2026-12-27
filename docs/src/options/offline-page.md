# "PC is off" page

**You need:** a [Cloudflare Tunnel](../setup/tunnel.md). With
[hosting](../setup/hosting.md) you don't need this page: hosting includes it.

When you share the link in Discord or another chat, it shows a preview with
the logo. While your PC is off, Cloudflare can't reach it, so there is no
preview and friends see Cloudflare's error page. A small, free Cloudflare
Worker fixes both:

1. In Cloudflare, open [**Workers & Pages**](https://dash.cloudflare.com/?to=/:account/workers-and-pages),
   click **Create**, and start from **Hello World**. Name it `onlyphil-offline`
   and click **Deploy**.
2. Click **Edit code**, replace all the code with the contents of
   [`cloudflare/offline-page.js`](https://github.com/flip1995/only-phil/blob/main/cloudflare/offline-page.js), and click **Deploy**.
3. In the Worker, open **Domains** (older dashboards: **Settings → Domains &
   Routes**) and add a **Route**: your zone, and the pattern of your address
   with a slash at the end, e.g. `stream.example.com/`. Choose **Fail open**
   if asked.

Only the start page goes through the Worker; streams don't. While your PC is
on, friends get the normal page. While it's off, they see "Phil's PC is off
right now", and the page reloads by itself every 30 seconds.
