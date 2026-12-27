# Setup 2: DynDNS

Friends connect straight to your PC, for the page and for the streams. No
Cloudflare account is needed. only-phil tells your DNS provider your current
internet address and gets an HTTPS certificate by itself.

**You need:** only-phil [installed on your PC](install.md), an address with
DynDNS (dynamic DNS) from your provider, and a **public IPv4 address**. With
DS-Lite, only friends with IPv6 can open the page; use
[setup 1](tunnel.md) instead.

## 1. Get the DynDNS values from your provider

Create a DynDNS entry for your address (for example `stream.example.com`). You
need its **update URL**, **username** and **password**.

Every click for one provider: [Domain at ALL-INKL.COM](all-inkl.md#dyndns).

## 2. Open the port

[Open **TCP and UDP** port 443](ports.md) in your router.

## 3. Enter the values in only-phil

1. In the control panel, under **Web access**, choose **DynDNS + port
   forwarding**.
2. Fill in **Address**, **Update URL**, **Username** and **Password**. Click
   **Save**, then **Test** in the **DynDNS** box. It should say **ok**.
3. Restart only-phil once. It then gets the HTTPS certificate for your address.

If the provider refuses the update (for example a wrong password), only-phil
stops sending updates until you change the settings or click **Test**.

## Check that it works

1. In the control panel, click **Run test** under **Test connection**.
2. Open your address on your phone, with Wi-Fi off, and log in with the viewer
   password.

Setup is done. Continue with [Going live](../using/going-live.md).

## What you can add

- The [Cloudflare relay](../options/relay.md), if your upload is too small or
  some friends can't connect. It needs a free Cloudflare account.

Hosting, the admin page and the "PC is off" page need a
[Cloudflare Tunnel](tunnel.md).
