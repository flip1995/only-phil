# Install on your PC

These steps are the same for every setup.

## 1. Download and start only-phil

1. Download `only-phil.exe` from the [latest release](https://github.com/flip1995/only-phil/releases/latest).
2. Put it in a folder, for example `Documents\only-phil`, and double-click it.
3. If Windows says *"Windows protected your PC"*, click **More info**, then
   **Run anyway**. (The app isn't signed with a paid certificate.)
4. If Windows asks about the firewall, click **Allow**.

The control panel opens in your browser at <http://127.0.0.1:8090>. You can
also open it from the only-phil icon in the taskbar tray.

## 2. Install VB-CABLE

VB-CABLE lets you mute a stream for yourself while your friends still hear it.

1. Download **VB-CABLE** from <https://vb-audio.com/Cable/> and unzip it.
2. Right-click `VBCABLE_Setup_x64.exe`, choose **Run as administrator**, then
   click **Install Driver**.
3. Restart your PC.

only-phil finds the cable by itself. To check that everything works, run the
[self-test](../using/troubleshooting.md#self-test).

## 3. Install Google Chrome

Browser streams (**New Chrome window**) use Google Chrome. If you don't have it,
install it from <https://www.google.com/chrome/>.

## 4. Set the viewer password

In the control panel, under **Viewer password**, enter the password for your
friends (at least 4 characters) and click **Save password**.

Friends stay logged in, also when only-phil restarts. Changing the password
logs out everyone. After 5 wrong passwords, a visitor has to wait (30
seconds, longer each time).

Now give your PC a web address with the [setup you chose](choose.md).
