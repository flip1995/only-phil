# Cloudflare relay

By default, your PC sends every stream to every friend directly. The Cloudflare
relay helps in two cases:

- You have many friends watching and not enough upload.
- Some friends can't connect directly, for example because their internet has
  IPv4 only and yours is DS-Lite.

It works with every setup and needs a free Cloudflare account.

## Choose what it does

Under **Streaming** in the control panel:

- **Streams go: Through Cloudflare** sends each stream to Cloudflare once.
  Cloudflare forwards it to all friends. No port needs to be open for the
  streams.
- **Relay IPv4-only friends** keeps streams direct. Only friends whose direct
  connection fails go through Cloudflare.

Cloudflare's first **1,000 GB per month are free**. After that, Cloudflare
charges for the traffic. only-phil reads your usage from Cloudflare and
**stops relaying when your monthly limit is reached**. Without the analytics
token (step 3 below) it doesn't relay at all.

## Set it up

Do this once in the Cloudflare dashboard:

1. **Account ID:** open the [Cloudflare dashboard](https://dash.cloudflare.com/).
   The Account ID is the 32-character code in the address bar right after
   `dash.cloudflare.com/`.
2. **Realtime app:** open
   [**Realtime → Serverless SFU**](https://dash.cloudflare.com/?to=/:account/realtime/sfu),
   create an app and copy its **App ID** and **App Secret**. The secret is
   shown only once.
3. **Analytics token:** open
   [**My Profile → API Tokens**](https://dash.cloudflare.com/profile/api-tokens),
   click **Create Token**, then **Create Custom Token**. Add the permission
   **Account → Account Analytics → Read**, choose your account under
   **Account Resources**, create the token and copy it.
4. *Optional:* **TURN key**, for friends behind strict firewalls: open
   [**Realtime → TURN Server**](https://dash.cloudflare.com/?to=/:account/realtime/turn),
   create a key and copy its ID and secret.
5. In the control panel, under **Cloudflare**, paste the values. Check
   **Monthly limit (GB)** (950 by default) and **Billing period starts on day**.
   Click **Save**.

The **Traffic this month** box shows your usage. Cloudflare reports it a few
minutes late. As a second safety net, set a budget alert in Cloudflare under
**Manage Account → Billing → Billable Usage**.
