# Stream browser and proxy

## Extensions and logins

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

## Proxy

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
