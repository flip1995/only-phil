# Which setup fits you?

only-phil always runs on your Windows PC. The setups differ in how friends
reach it, and in what they see while your PC is off.

| | [1: Cloudflare Tunnel](tunnel.md) | [2: DynDNS](dyndns.md) | [3: Cloudflare with hosting](hosting.md) |
|---|---|---|---|
| **Choose it if** | you want the simplest reliable way (recommended) | you don't want to use Cloudflare | the site should also work while your PC is off |
| Your own domain | needed, its DNS moves to Cloudflare | needed, or a name from a DynDNS provider | needed, its DNS moves to Cloudflare |
| Internet without public IPv4 (DS-Lite) | works; friends without IPv6 may need the [relay](../options/relay.md) | only friends with IPv6 can open the page | like setup 1 |
| Open in your router | UDP 443 | TCP and UDP 443 | UDP 443 |
| While your PC is off | an error page, or a ["PC is off" page](../options/offline-page.md) | nothing | log in, accounts, gifts, calendar, Wrapped |
| Where accounts and points are kept | on your PC | on your PC | in Cloudflare D1 (a database) |
| Leagues in the [calendar](../using/calendar.md) | no | no | yes |
| Cost | free | free, or what your provider charges | free |

Not sure if you have DS-Lite? Your router's internet status page or your
contract tells you. If in doubt, use a Cloudflare setup.

You can start with setup 1 and add hosting later: setup 3 is setup 1 plus one
more step. **Back to local** in the control panel undoes that step.

## Optional parts

| Part | What it adds | Needs |
|---|---|---|
| [Admin page on the web](../options/admin.md) | manage accounts, points and the calendar from anywhere | setup 3 |
| [Cloudflare relay](../options/relay.md) | helps with little upload, or friends who can't connect directly | a free Cloudflare account, any setup |
| ["PC is off" page](../options/offline-page.md) | a friendly page instead of an error | setup 1 (setup 3 includes it) |

## The way through

1. [Install only-phil on your PC](install.md).
2. Follow **one** of the three setups.
3. [Go live](../using/going-live.md).
