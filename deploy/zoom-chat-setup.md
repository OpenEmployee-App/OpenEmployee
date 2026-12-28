# Zoom Team Chat: accept private requests

A linked employee can type a plain command to a bot and create a task for
one worker. In **Administration > Chat apps**, choose **Set up apps**
if shown, then **Zoom Team Chat**. This is
Community functionality. No Zoom client secret, bot OAuth token, meeting
recording access, result delivery or approval permission is required for
the receiver.

## Connect an app

1. Configure the installation credential key and serve Work Desk over HTTPS.
   Use an administrator session. In **Zoom Team Chat**, choose a team, enter a
   connection name and set the public origin, for example
   `https://desk.example.org`. Use a DNS name without a port or path. Keep the
   generated connection UUID. The **bot endpoint** is
   `https://desk.example.org/api/v1/ingress/zoom-chat/<connection-uuid>`.
   Forward POSTs with their original body and Zoom signature headers. Do not log
   the request body or credentials. Synchronize clocks.
2. Use an existing Marketplace General app or prepare an unlisted development
   app with `openemployee chat-setup zoom manifest --help`. For the latter,
   pass this exact URL as `--customer-bot-endpoint`. The separate
   `--oauth-redirect-uri` must go to your own HTTPS installation handler on
   that origin. The OpenEmployee receiver is **not** an OAuth redirect. To
   reuse an endpoint from a saved manifest, enter its UUID in the form.
   See the [Marketplace registration workflow](chat-apps.md#zoom-team-chat-registration).
3. In Zoom Marketplace, use **Features > Surface > Team Chat > Chat
   Subscription**. Set a command name and the bot endpoint. Zoom uses
   `imchat:bot` for bot messages; OpenEmployee does not use it to post.
   Obtain this environment's **Bot JID** and the account ID of the employees
   who may send work. Verify the IDs with your Zoom account owner. Do not use
   email, a display name, a client ID, a Marketplace app ID or an account number.
4. Enter both exact values and choose **Review Zoom receiver**. Check the
   team, account, bot and public URL. Supply only this app's **webhook secret
   token** from **Features > Access** and select **Save Zoom receiver**. The
   token is encrypted in the local connection. Saving a receiver does not
   install an app or prove that Zoom can deliver to it.
5. Finish endpoint validation in Zoom if required. Obtain the appropriate
   local test installation and consent in Zoom Marketplace. Keep installation,
   credentials, redirect handling and promotion to production under your own
   administrator's control. Do not reuse development credentials in production.

## Link one employee

First grant the employee permission to request work from the intended
worker. In **Connect a conversation**, select the saved connection. Confirm
the Zoom account and bot. Enter the case-sensitive **Zoom user ID** and the
exact **personal Zoom JID**. Verify these independently with the company
directory and trusted Zoom administration records. A user JID has the form
`USER_ID@xmpp.zoom.us`; Zoom also shows examples with a lower-case local
part. The receiver checks both exact saved strings. A channel JID is not
valid. Select the matching employee and worker, then review both links.

Ask that employee to send a new, short request directly to the bot. Look
for **Request from Zoom Team Chat** in Work Desk. A successful webhook
acknowledgement is not proof of a task: authentic group or unmapped messages
are ignored without revealing account data. A paused worker can receive
work but cannot start it until resumed.

## Delivery contract and recovery

- Zoom's [Chatbot webhook reference](https://developers.zoom.us/docs/api/chatbot/events/#tag/webhook/postbot_notification)
  defines `bot_notification`. The [direct chat example](https://developers.zoom.us/blog/unsplash-chatbot-for-zoom-team-chat/)
  and [JID conventions](https://developers.zoom.us/docs/chat/send-edit-and-delete-messages/#getting-to_jid-account_id-and-user_jid-values)
  show the personal route: `payload.toJid` must exactly equal
  `payload.userJid`. A nonempty channel name, a different user, the bot's
  own JID or an explicit non-authorized status is ineligible. Display names,
  command text and mutable tracking headers cannot select a route.
- Only [signed Zoom requests](https://developers.zoom.us/docs/api/webhooks/#verify-webhook-events)
  with a fresh request timestamp are admitted. URL validation uses the signed
  challenge and creates no task. Commands must have a fresh millisecond
  `payload.timestamp` and match the configured account, bot and reviewed
  employee pair. If supplied, `event_ts` also must be fresh. The window is
  five minutes; commands predating the employee link do not qualify.
- Zoom does not guarantee a message ID in this event. OpenEmployee deduplicates
  per connection, user ID and command millisecond. Redelivery cannot create
  a second task. A different command in the same millisecond returns HTTP
  409; review the first task before intentionally sending a new command.
  The saved route is private evidence and does not enable replies.
- To stop intake, revoke the connection. This disables it and clears the
  encrypted secret; it does not uninstall the app in Zoom. Reusing the same
  bot JID for another connection or replacing credentials in place is blocked.
  Coordinate planned credential changes before revocation. Reconfirm the
  app, employee and role permissions before enabling a replacement bot.

## API and fixtures

For scripted local registration, submit the following shape to
`POST /api/v1/chat-setup/zoom/preview` with an authenticated company admin
session. The UUID is generated locally and kept constant.

```json
{
  "id": "17d4d6b4-0e59-4bb2-8ac7-12ccad488bf5",
  "label": "Queue Desk",
  "origin": "https://desk.example.org",
  "account_id": "Demo_Account",
  "bot_jid": "deskbot@xmpp.zoom.us",
  "team_id": null
}
```

Review the response and submit its `review.plan` as `plan`, its `digest`
and the app's `webhook_secret` to `POST /api/v1/chat-setup/zoom`. Use
`POST /api/v1/chat-setup/intake/preview` with `connection`, `actor`,
`employee`, `conversation` and `seat`; submit `route` and `digest` to
`POST /api/v1/chat-setup/intake` after review. Keep secrets out of shell
arguments, history and request logs.

The local tests use synthetic challenges and direct-message fixtures, a
loopback HTTP server and a disposable PostgreSQL database. Live installation,
provider delivery, regional variations and callback timing need verification
in a customer-approved Zoom account.
