# Admin page on the web

Your site has an admin page at `/admin` that works with your PC on or off: see
and delete accounts, choose who may start predictions, make password links,
give or take points, read the gifts and predictions, plan the
[calendar](../using/calendar.md), and change the viewer password. A running
only-phil takes over changes within about 30 seconds. Streams and all other
settings stay in the control panel.

**You need:** [hosting](../setup/hosting.md).

## Set up the login

Only you may open it, so it stays closed until you set up its login,
Cloudflare Access (part of Cloudflare **Zero Trust**, free for up to 50 users).
You log in with a passkey, which can live in your password manager:

1. In [**Zero Trust**](https://one.dash.cloudflare.com/), pick a team name if
   you're asked for one. Under **Integrations → Identity providers**, add
   **Passkeys**. (**One-time PIN**, a code by email at every login, works too.)
2. Under **Access controls → Applications**, create a **self-hosted**
   application. Add your address twice, once with the path `admin` and once
   with `admin/*`.
3. Add one policy: action **Allow**, include **Emails**, and only your own
   address. Don't include **Login Methods**: that would let in anyone with a
   passkey. Turn off **Accept all available identity providers**, pick only
   **Passkeys** and create the application.
4. Open the application again and copy its **Application Audience (AUD) Tag**
   under **Additional settings**. Your team name is the first part of
   `<team>.cloudflareaccess.com` in the Zero Trust settings.
5. In Cloudflare, open the D1 database `only-phil`, then **Console**, and run
   this with your two values:

   ```sql
   INSERT INTO site (key, value) VALUES
     ('access_team', 'your-team'),
     ('access_aud', 'your-aud-tag')
   ON CONFLICT (key) DO UPDATE SET value = excluded.value;
   ```

## Check that it works

Open `https://stream.example.com/admin` (your address). The first time,
choose **Don't have a passkey? Set one up**: Cloudflare sends a code to your
email address and then saves the passkey. Also check in a private window that
`/admin` asks for a login and your normal page doesn't.

To close the page again, delete the two values or the application.
