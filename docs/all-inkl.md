# Web address with ALL-INKL.COM

This guide covers [step 4 of the README](../README.md#4-give-your-pc-a-web-address)
for domains at [ALL-INKL.COM](https://all-inkl.com). There are two ways:

| | **A: Cloudflare Tunnel** (recommended) | **B: DynDNS** |
|---|---|---|
| Works with DS-Lite (no public IPv4) | ✅ | ⚠️ only friends with IPv6 can open the page |
| Port forwarding for the website | not needed | TCP 443 |
| Effort | about 30 minutes once, DNS moves to Cloudflare | about 10 minutes |

Not sure if you have DS-Lite? Your router's internet status page or your
contract tells you. If in doubt, use **A**.

Menus at Cloudflare and all-inkl change now and then. If a button has a
slightly different name, pick the closest match.

---

## A: Cloudflare Tunnel

Your domain's DNS moves to Cloudflare (free). **Your website and email stay at
all-inkl.** Cloudflare only answers DNS queries for your domain and points
them back to all-inkl.

### A1. Note your DNS records at all-inkl

1. Log in at <https://kas.all-inkl.com>.
2. Click **Tools → DNS-Einstellungen**, then **Bearbeiten** next to your domain.
3. Keep this tab open for A2. Note:
   - your **KAS login**, the username you just logged in with (like `w0123456`),
   - the **MX** records (email),
   - the **TXT** records: **SPF** (starts with `v=spf1`), **DMARC** (name
     `_dmarc`) and **DKIM** (name starts with `kas` and ends with `_domainkey`).

> **DNSSEC:** if DNSSEC is on for your domain, turn it off before the move, or
> your domain can become unreachable. It is off unless you turned it on. To
> check, open <https://dns.google/resolve?name=YOURDOMAIN.com&type=DS>. If the
> answer has no `"Answer"` section, DNSSEC is off.

### A2. Add your domain to Cloudflare

1. Create a free account at <https://dash.cloudflare.com/sign-up>.
2. Go to **Domains → Onboard a domain**, enter your domain without `www`
   (for example `example.com`) and click **Continue**.
3. Choose the **Free** plan.
4. Cloudflare scans your DNS records. **The scan often misses some**, usually
   the DKIM record. Make sure every record from KAS exists at Cloudflare. A
   typical all-inkl domain has these:

   | Type | Name | Content | Proxy status |
   |---|---|---|---|
   | A | `@` (your domain) | the IP address from KAS (e.g. `203.0.113.10`) | **DNS only** |
   | CNAME | `*` | `<KAS login>.kasserver.com` | **DNS only** |
   | CNAME | `www` | `<KAS login>.kasserver.com` (added by Cloudflare, harmless) | **DNS only** |
   | MX | `@` | `<KAS login>.kasserver.com`, priority as in KAS (usually **10**) | – |
   | TXT | `@` | SPF: `v=spf1 a mx include:spf.kasserver.com ~all` | – |
   | TXT | `_dmarc` | `v=DMARC1; p=none;` (copy from KAS) | – |
   | TXT | `kas<numbers>._domainkey` | DKIM: starts with `v=DKIM1; k=rsa; p=` | – |

   Cloudflare imports web records as **Proxied** (orange cloud). Click
   **Edit** on each A and CNAME record and set it to **DNS only** (grey cloud).
   This keeps your all-inkl website working as before.

   **DKIM:** in KAS, click the ✏️ pencil on the `_domainkey` row and copy the
   **whole value**. Don't type it: one wrong character breaks it. At
   Cloudflare, click **Add record**, choose **TXT**, paste name and value, and
   save.

   Copy any other records from KAS too.

5. Click **Continue**. Cloudflare shows **two nameservers** (like
   `ada.ns.cloudflare.com`). Keep this page open.

### A3. Switch the nameservers at all-inkl

1. Log in at <https://members.all-inkl.com> (the Members Area, not KAS).
2. Click **Domainverwaltung → Domainliste**, then **Bearbeiten** next to your domain.
3. Click **Nameserver ändern**.
4. Enter the **first** Cloudflare nameserver and click **WEITER**. The second
   one is filled in for you. Click **SPEICHERN**.
5. Wait. all-inkl says 3 to 4 hours, Cloudflare says up to 24 hours.
   Cloudflare emails you when your domain is **Active**.

Then check that your website still opens, and send yourself a test email.

### A4. Create the tunnel

1. In Cloudflare, go to [**Networking → Tunnels**](https://dash.cloudflare.com/?to=/:account/tunnels)
   and click **Create Tunnel**.
2. Name it `only-phil` and click **Create Tunnel**.
3. Under **Setup Environment**, choose **Windows**, **64-bit**.
4. Cloudflare shows a command like `cloudflared.exe service install eyJhIjoi…`.
   **Don't run it.** Copy only the long code after `service install`. This is
   your **tunnel token**.
5. Start only-phil. In the control panel, under **Web access**, choose
   **Cloudflare Tunnel**, paste the code into **Tunnel token** and click
   **Save**. After a few seconds the **Tunnel** status says **connected**.
6. In Cloudflare, the tunnel turns **Healthy**. Click **Continue**.

### A5. Point your subdomain at only-phil

1. Open the `only-phil` tunnel, go to **Routes**, then **Add route →
   Published application**.
2. **Hostname:** subdomain `stream`, domain `example.com`.
3. **Service URL:** `http://127.0.0.1:8080`. Type it exactly like this:
   `http`, not `https`, and `127.0.0.1`, not `localhost`. Otherwise friends
   may get "502 Bad Gateway".
4. Click **Add route**. Cloudflare creates the DNS record for you.

If you created a DynDNS entry or a subdomain with the same name at all-inkl
before, delete it.

Done. Continue with [step 5 of the README](../README.md#5-open-port-443-in-your-router).

---

## B: DynDNS

> **Your tariff needs DynDNS.** It's included in *PrivatPlus*, *Premium* and
> *Business*, but not in *Privat*.

### B1. Create a DDNS user in KAS

1. Log in at <https://kas.all-inkl.com>.
2. Click **Tools**, then on the right **DDNS-Einstellungen (Dynamisches DNS)**.
3. Click **neuen DDNS-Benutzer anlegen**.
4. Fill in:
   - **Domain:** your domain (e.g. `example.com`).
   - **Subdomain:** the name your friends will type (e.g. `stream`).
   - **Beschreibung:** anything, e.g. `only-phil`.
   - **Passwort:** a new password just for this. Write it down.
   - **Dual-Stack:** on, so IPv6 works too.
5. Click **speichern**.

> If the subdomain already exists as a normal subdomain in KAS, the DDNS entry
> may conflict with it. Delete the old subdomain first.

### B2. Find the DDNS username

Go back to **Tools → DDNS-Einstellungen**. Copy the **Benutzername** of your
new entry.

### B3. Enter it in only-phil

In the control panel, under **Web access**, choose **DynDNS + port forwarding**
and enter:

| Field | Value |
|---|---|
| Address | your subdomain, e.g. `stream.example.com` |
| Update URL | `https://dyndns.kasserver.com` |
| Username | the **Benutzername** from B2 |
| Password | the password from B1 |

Click **Save**, then **Test** in the **DynDNS** box. If it says **ok**, it
works. Restart only-phil once so it starts the HTTPS page for the new address.
Then continue with [step 5 of the README](../README.md#5-open-port-443-in-your-router).

> all-inkl detects your IPv4 address by itself with this URL. To publish your
> PC's IPv6 address instead (for example with DS-Lite), use
> `https://dyndns.kasserver.com/?myip={ip6}` as the update URL.
