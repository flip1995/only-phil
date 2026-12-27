# Open the port for streams

Streams go straight from your PC to your friends, so your router has to let
them in on port **443**.

1. Open your router's settings page (often <http://192.168.0.1>,
   <http://192.168.178.1> or <http://fritz.box>).
2. Allow incoming port **443** to your PC:
   - with a Cloudflare Tunnel ([setup 1](tunnel.md) and [3](hosting.md)):
     **UDP** only,
   - with [DynDNS](dyndns.md): **TCP and UDP**.
3. If your router has an **IPv6 firewall**, allow the same port there too.
   Direct streams use IPv6 when they can.

In the control panel, click **Run test** under **Test connection**. It shows
what works and what is still missing.

With a Cloudflare Tunnel, you can skip this page if **all** streams go
[through Cloudflare](../options/relay.md): then no port needs to be open.
