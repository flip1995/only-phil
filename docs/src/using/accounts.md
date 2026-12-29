# Accounts, points and predictions

Friends can create accounts on the viewer page and collect points while they
watch. They also need one for [notifications](notifications.md).

## Predictions

Under **Predictions** in the control panel you start a multiple-choice
prediction (2 to 6 answers), close betting, and pick the winning answer; the
winners share the pot by stake. **Cancel** gives everybody their points back.
At most 3 predictions run at once. Predictions need a running stream: without
one, **Start prediction** is off, and when the last stream stops, betting
closes on every open prediction (you can still resolve or cancel them any
time).

## Ranking

Friends with an account see a list button next to the bell, with the monthly
ranking: the top five, their own place, and who won last month. Points from watching and
predictions count, gifts and what you **Give** don't. A refunded prediction no
longer counts. Everybody can take themselves out of it.

## Managing friends' accounts

Friends can also buy a prediction for 1,000 ★ and resolve or cancel it
themselves. If someone abuses that, **Refund** under **History** undoes a
resolved prediction (stakes back, winnings taken back, never below 0), and
under **Users** you can untick **May predict** for them or delete the account.
**Password link** makes a one-time link (7 days) for a friend who forgot their
password: send it to them, they set a new password themselves. You never see or
set friends' passwords. **Give** adds points to a friend's account (a minus
takes some away, never below 0); they get a notice. **Gifts** lists every gift
between friends and every **Give** (as "Dashboard"); if a gift looks like abuse
(e.g. points farmed on a second account), take them back with **Give** and a
minus.

## Where it is kept

Everything (accounts, points, every prediction and gift, logins, Wrapped) is in
one SQLite file, `%LOCALAPPDATA%\only-phil\only-phil.sqlite` (passwords and
login cookies only as hashes), or in Cloudflare D1 with
[hosting](../setup/hosting.md).
