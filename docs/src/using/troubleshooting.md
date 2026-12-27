# Something doesn't work?

Start with **Run test** under **Test connection** in the control panel. It shows
what works and what is missing.

## Opening the page

| Problem | What to do |
|---|---|
| Friends can't open the page | Click **Run test** under **Test connection**. Check the steps of [your setup](../setup/choose.md). With DynDNS, also check [Open the port](../setup/ports.md). |
| Friends get "502 Bad Gateway" | In Cloudflare, set the tunnel route's **Service URL** to `http://127.0.0.1:8080`. Check that only-phil is running. |
| The tunnel status says the token isn't accepted | Copy the token again from [**Networking → Tunnels**](https://dash.cloudflare.com/?to=/:account/tunnels). |
| "Too many attempts, try again in …" on the login page | Someone entered a wrong password 5 times. Wait the time shown, then use the right password. |

## Picture and connection

| Problem | What to do |
|---|---|
| The page opens, but streams stay black | Allow **UDP** 443 in your router, including the IPv6 firewall ([Open the port](../setup/ports.md)). |
| A friend sees "Your connection can't reach Phil's PC directly" | Their internet may have IPv4 only, or your router blocks incoming IPv6. Test from your phone on mobile data. Open UDP 443 in the IPv6 firewall, or set up the [Cloudflare relay](../options/relay.md) and turn on **Relay IPv4-only friends**. |
| A friend sees "traffic limit is used up" | Your monthly Cloudflare limit is reached. Raise it under **Cloudflare** or wait for the next billing period. Direct streams keep working. |
| Friends see "Paused: Phil minimized this window" | Restore the window. Covering it is fine, minimizing isn't. |
| Netflix, Disney+ and similar are black | These services block screen capture. This can't be changed. |

## Sound

| Problem | What to do |
|---|---|
| A stream has no sound, or says "All PC sound" | Pick the app under **Sound from**. Store apps often play sound from another process than their window. Per-app sound needs Windows 10 version 2004 or newer. |
| The 🔈 button doesn't work | Install VB-CABLE ([how](../setup/install.md#2-install-vb-cable)) and restart only-phil. Then run the [self-test](#self-test). |
| An app stays silent after only-phil was killed or crashed | Wait a few seconds: only-phil puts the app back on your speakers by itself. If it stays silent, start only-phil again. Or open **Settings → System → Sound → Volume mixer** and set the app's output device to **Default**. |

## Chrome windows

| Problem | What to do |
|---|---|
| A stream's Chrome window is logged out or misses an extension | Set up the [stream browser](browser.md), close its window, then start the stream again. |
| "Close the stream browser setup window first" | Close the stream browser's setup window, then try again. |
| "Install Google Chrome to use browser streams" | Install Google Chrome ([how](../setup/install.md#3-install-google-chrome)) and try again. |

## Hosting, admin page and calendar

| Problem | What to do |
|---|---|
| **Hosting** says it can't reach D1 | Check your internet. only-phil keeps the changes and sends them once D1 answers. If it says the token lacks permissions, create a new token with the four permissions from [setup 3](../setup/hosting.md#1-create-an-api-token) and set up hosting again. |
| `/admin` says "Not logged in with Cloudflare Access" | Access doesn't cover the page, or the team name or AUD tag in D1 is another one. Check steps 2, 4 and 5 of the [admin page](../options/admin.md). |
| A league says "The last update failed" | It keeps the games it had, and the next night tries again. With "too many requests", wait two minutes, then click the league's **Update**. |
| A friend gets no notifications | The bell only shows while they are logged in to their account. They click it, then **Send a test**. If it says "Sent" but nothing shows up, the phone or PC itself blocks them: check its notification settings for the browser, battery saving and "do not disturb". After a new viewer or account password they have to log in again. |
| The bell says the browser blocks notifications | The browser refuses them for this site or, more often, for all sites, and then never asks. In Firefox the friend presses Ctrl+I on the page, opens **Permissions**, unticks **Use Default** at **Send Notifications**, chooses **Allow** and reloads. If it still says so: in `about:config`, `permissions.default.desktop-notification` must be 0, not 2. |
| The calendar's games don't update at night, or no reminders come | In Cloudflare, open the Worker `only-phil` → **Settings** → **Trigger Events**: there should be two Cron Triggers, `*/3 3 * * *` (games) and `* * * * *` (reminders). **Update the site Worker** under **Hosting** sets them again and says why if it can't. |

## Starting only-phil

| Problem | What to do |
|---|---|
| only-phil shows "couldn't start" | The message names the problem and the settings file. A damaged settings file is renamed to `settings.toml.broken`, and only-phil starts with default settings. |

## Self-test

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
