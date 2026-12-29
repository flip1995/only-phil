# Going live

1. Start `only-phil.exe`. Friends can now open the page and log in.
2. In the control panel, under **Streams**, pick a window and click
   **Add stream**. Or pick **New Chrome window (with its own sound)** to open
   a new Chrome window that is streamed with only its own sound. You can enter
   a start page for it.
3. Send your friends the link and the password.
4. To stop a stream, click **Stop**. To end everything, click
   **Quit only-phil** (or use the tray icon).

Friends who want to know get a [notification](notifications.md) two minutes after
your first stream starts. For a test, untick **Notify friends when I go live**
first.

Tip: under **App**, turn on **Start with Windows**. only-phil then starts with
only the tray icon, and the page is up whenever your PC is on.

## Settings of a stream

Each stream in the control panel has these settings:

- **🔈 and the slider:** mute or turn down the stream **for you only**. Your
  friends still hear it. This needs VB-CABLE.
- **👁 N watching:** who has the stream open right now (friends without an
  account are "someone"). The top of the control panel shows who is online.
- **Category:** what your friends see on the stream's tab (and what Wrapped counts).
  Pick one from the [list](calendar.md#categories), or type a new one and press
  Enter. A second stream with the same category gets a number on its tab.
  Leave it empty to show the window title.
- **Sound from:** where the stream's sound comes from. *Automatic* takes the
  window's app. If the sound is missing or wrong, pick the right app. ♪ marks
  apps that play sound right now. **↻** refreshes the list.
- **Quality:** the largest resolution (720p, 1080p, 1440p or **Window size**),
  30 or 60 fps, and the bitrate. **Auto bitrate** is about 6 Mbit/s at 1080p
  and 30 fps. Changes apply right away. New streams start with your last choice.

**Don't minimize a streamed window.** Windows sends no picture of minimized
windows, so your friends see a pause screen. Covering the window with other
windows is fine.

## Upload

Every friend gets every stream they watch from your PC. For example, 5 friends
watching 3 streams at 6 Mbit/s need 90 Mbit/s of upload. Lower the quality or
use the [Cloudflare relay](../options/relay.md) if that's too much.
