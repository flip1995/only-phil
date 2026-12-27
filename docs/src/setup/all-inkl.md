# Domain at ALL-INKL.COM

Every click for a domain at [ALL-INKL.COM](https://all-inkl.com). You need only
one of the two parts:

- [Move your domain to Cloudflare](#move-your-domain-to-cloudflare), for a
  Cloudflare Tunnel (with or without hosting)
- [DynDNS](#dyndns)

Menus at Cloudflare and all-inkl change now and then. If a button has a
slightly different name, pick the closest match.

## Move your domain to Cloudflare

For step 1 of the [Cloudflare Tunnel](tunnel.md) setup. Takes about 30 minutes,
plus waiting.

Your domain's DNS moves to Cloudflare (free). **Your website and email stay at
all-inkl.** Cloudflare only answers DNS queries for your domain and points
them back to all-inkl.

### 1. Note your DNS records at all-inkl

1. Log in at <https://kas.all-inkl.com>.
2. Click **Tools → DNS-Einstellungen**, then **Bearbeiten** next to your domain.
3. Keep this tab open for step 2. Note:
   - your **KAS login**, the username you just logged in with (like `w0123456`),
   - the **MX** records (email),
   - the **TXT** records: **SPF** (starts with `v=spf1`), **DMARC** (name
     `_dmarc`) and **DKIM** (name starts with `kas` and ends with `_domainkey`).

> **DNSSEC:** if DNSSEC is on for your domain, turn it off before the move, or
> your domain can become unreachable. It is off unless you turned it on. To
> check, open <https://dns.google/resolve?name=YOURDOMAIN.com&type=DS>. If the
> answer has no `"Answer"` section, DNSSEC is off.

### 2. Add your domain to Cloudflare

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

### 3. Switch the nameservers at all-inkl

1. Log in at <https://members.all-inkl.com> (the Members Area, not KAS).
2. Click **Domainverwaltung → Domainliste**, then **Bearbeiten** next to your domain.
3. Click **Nameserver ändern**.
4. Enter the **first** Cloudflare nameserver and click **WEITER**. The second
   one is filled in for you. Click **SPEICHERN**.
5. Wait. all-inkl says 3 to 4 hours, Cloudflare says up to 24 hours.
   Cloudflare emails you when your domain is **Active**.

Then check that your website still opens, and send yourself a test email.

If you created a DynDNS entry or a subdomain with the same name at all-inkl
before, delete it.

Then continue with [Create the tunnel](tunnel.md#2-create-the-tunnel).

## DynDNS

For step 1 of the [DynDNS](dyndns.md) setup. Takes about 10 minutes.

> **Your tariff needs DynDNS.** It's included in *PrivatPlus*, *Premium* and
> *Business*, but not in *Privat*.

### 1. Create a DDNS user in KAS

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

### 2. Find the DDNS username

Go back to **Tools → DDNS-Einstellungen**. Copy the **Benutzername** of your
new entry.

### 3. Note the values for only-phil

These go into the control panel, under **Web access**:

| Field | Value |
|---|---|
| Address | your subdomain, e.g. `stream.example.com` |
| Update URL | `https://dyndns.kasserver.com` |
| Username | the **Benutzername** from step 2 |
| Password | the password from step 1 |

> all-inkl detects your IPv4 address by itself with this URL. To publish your
> PC's IPv6 address instead (for example with DS-Lite), use
> `https://dyndns.kasserver.com/?myip={ip6}` as the update URL.

Then continue with [Open the port](dyndns.md#2-open-the-port).
