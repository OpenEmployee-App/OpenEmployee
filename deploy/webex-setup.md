# Receive private work requests through Cisco Webex

Use a dedicated commercial Webex bot. A company administrator can register
its incoming webhook from **Administration > Chat apps**. Choose
**Set up apps** if shown, then **Webex**. Only
linked employees can send requests, and only in a direct conversation with
the bot. Group spaces, file intake, replies and approvals are outside this
integration.

## Prepare the bot

1. [Register a bot with Cisco](https://developer.webex.com/messaging/docs/bots)
   in [My Webex Apps](https://developer.webex.com/my-apps). Keep its bot
   token private. Do not use a personal token or an organization service app.
2. Have a Webex administrator independently verify the organization ID
   of the **employees** who may request work. The bot may belong to a
   different organization. Names and email suffixes cannot establish this.
3. Configure the installation credential key on the API and make its HTTPS
   origin reachable by Webex. Preserve the original request body and
   signature headers at the reverse proxy. Exclude credentials, headers
   and bodies from request logs. Allow the API to call
   `https://webexapis.com/v1` directly. Keep server clocks synchronized.
4. Use **Look up bot person ID** with the bot token if necessary. This
   reads [the current identity](https://developer.webex.com/admin/docs/api/v1/people/get-my-own-details).
   Verify the returned bot **person ID**, not the developer application ID.
   The lookup does not save the token or register a webhook.

## Review and register

Give the connection a name. Set its team, employee organization ID and bot
person ID. For **Webex callback origin**, enter a public HTTPS origin such
as `https://work.example.org`, with no port, path or query. Choose **Review
Webex webhook**. Preview is local. Verify all IDs and check these values:

| Setting | Expected value |
| --- | --- |
| Target | `https://work.example.org/api/v1/ingress/webex/CONNECTION_UUID` on your site |
| Resource and event | `messages` and `created` |
| Filter | `roomType=direct` |
| Owner | The creator bot, never an organization-wide subscription |

Enter the token again and select **Create Webex webhook**. The server
checks the bot identity and reserves the attempt. It encrypts the token
and a random signing secret under the installation key. It checks existing
webhooks before submitting one [creation request](https://developer.webex.com/docs/api/v1/webhooks/create-a-webhook).
The credential is used for the verified reads below. The connection has
no worker tool operations. Only a matching active webhook read from Webex
makes the receiver ready.

## Connect a direct room

Have the employee start a private chat with the bot. Obtain the employee's
Webex person ID and the direct room ID through authorized Webex records.
Use the Webex API identifiers for the same conversation, not the displayed
name or meeting number. Verify the person independently. There is no
in-chat ID command on Webex.

Use [Connect a conversation](chat-apps.md#connect-a-conversation) with the
verified person, employee, direct room and worker. The worker must accept
that employee already. The pair cannot be reassigned through this flow.
Send a **new** plain text message after linking. Check the requester and
worker on the resulting task. Unlinked messages are not queued for later.

OpenEmployee checks the [signed notification](https://developer.webex.com/messaging/docs/webhooks),
bot, webhook, author, creation time and conversation. It reopens the
message with the bot token and checks the sender's Webex person type and
organization ID before accepting work. Messages more than ten minutes old
or over one minute ahead of the server, edits, deleted items, files, voice
clips and cards are ineligible. Employee, worker, route and permissions
are checked again before saving. A duplicate delivery cannot create another
task. A successful Webex callback alone does not mean a task was accepted.

## If the receipt is missing

Refresh **Chat apps** and inspect the original attempt. **Check Webex
registration** only reads the provider. It checks the bot identity, looks
up the registered name and destination, and compares the active webhook's
ID, creator scope, event, filter and signing secret against the saved
request. An absent, ambiguous or masked value cannot establish success.
Keep the attempt for investigation. Do not submit a second creation
request to test whether the first one worked.

Revoking the connection in OpenEmployee removes local credentials and
stops intake. It does not delete a Webex webhook or rotate the bot token
at Cisco. Resolve those separately with the bot owner.

## Administrator API

Use the authenticated base `/api/v1/chat-setup/webex`. GET lists up to
100 recent registrations. POST `{"bot_token":"..."}` to `/identity` for a
read-only lookup. POST `id` (new UUID), `label`, `team_id` (UUID or null),
`org_id`, `bot_id` and `origin` to `/preview`. Check `review`, then POST
`plan` from `review.plan`, the returned `digest` and `bot_token` to the base.
To reconcile a pending or uncertain attempt, POST without a body to
`/{id}/reconcile`. Never put tokens in URLs. Use the separate intake API
for employee and room mappings.

Local fixtures use synthetic credentials and loopback HTTP. Before
production rollout, verify callback delivery, the bot's access to employee
organization and person type, timestamp precision, identifier formats and
the [webhook detail response](https://developer.webex.com/docs/api/v1/webhooks/get-webhook-details)
in an authorized Webex tenant.
