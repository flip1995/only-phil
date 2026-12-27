# Setup 1: Cloudflare Tunnel

Friends open your page through Cloudflare, and the streams go straight from
your PC to them. This works with every internet connection, including DS-Lite.

**You need:** only-phil [installed on your PC](install.md), your own domain and
a free Cloudflare account.

## 1. Move your domain's DNS to Cloudflare

Skip this if your domain is already at Cloudflare.

Your domain stays with your provider, and so do your website and email.
Cloudflare only takes over answering where they are.

1. Create a free account at <https://dash.cloudflare.com/sign-up>.
2. Go to **Domains → Onboard a domain**, enter your domain without `www`
   (for example `example.com`) and choose the **Free** plan.
3. Cloudflare copies your DNS records, but **often misses some**. Compare them
   with the list at your provider and add what is missing, above all the
   records for email (**MX** and **TXT**).
4. Set the existing **A**, **AAAA** and **CNAME** records to **DNS only** (grey
   cloud), so your website keeps working as before.
5. If DNSSEC is on at your provider, turn it off first.
6. Cloudflare shows two nameservers. Enter them at your provider, in place of
   the old ones. Cloudflare emails you when your domain is **Active**. That can
   take up to 24 hours.

Every click for one provider: [Domain at ALL-INKL.COM](all-inkl.md#move-your-domain-to-cloudflare).

## 2. Create the tunnel

1. In Cloudflare, open [**Networking → Tunnels**](https://dash.cloudflare.com/?to=/:account/tunnels)
   and click **Create Tunnel**. Name it `only-phil`.
2. Under **Setup Environment**, choose **Windows**, **64-bit**.
3. Cloudflare shows a command like `cloudflared.exe service install eyJhIjoi…`.
   **Don't run it.** Copy only the long code after `service install`. This is
   your **tunnel token**.
4. In only-phil's control panel, under **Web access**, choose **Cloudflare
   Tunnel**. Paste the code into **Tunnel token** and click **Save**. After a
   few seconds the **Tunnel** status says **connected**.

## 3. Point your address at only-phil

1. In Cloudflare, open the tunnel, go to **Routes**, then **Add route →
   Published application**.
2. **Hostname:** your subdomain (`stream`) and your domain (`example.com`).
3. **Service URL:** `http://127.0.0.1:8080`. Type it exactly like this: `http`,
   not `https`, and `127.0.0.1`, not `localhost`. Otherwise friends may get
   "502 Bad Gateway".
4. Click **Add route**. Cloudflare creates the DNS record for you.

## 4. Open the port for streams

[Open **UDP** port 443](ports.md) in your router. The page itself doesn't need
an open port.

## Check that it works

1. In the control panel, click **Run test** under **Test connection**.
2. Open your address on your phone, with Wi-Fi off, and log in with the viewer
   password.

Setup is done. Continue with [Going live](../using/going-live.md).

## What you can add

- [Hosting](hosting.md), so the site also works while your PC is off.
- A [page for when your PC is off](../options/offline-page.md), if you don't
  want hosting.
- The [Cloudflare relay](../options/relay.md), if your upload is too small or
  some friends can't connect.
