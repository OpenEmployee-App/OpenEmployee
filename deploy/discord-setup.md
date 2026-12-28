# Install a private Discord bot in one server

Community can prepare a Discord install link for an **existing** application
and check its membership afterward. The CLI makes read-only requests with
the existing bot token. The operator makes the installation decision in
Discord. The CLI does not create credentials, subscribe to messages or
register commands. After installation, [connect a signed command
receiver](#receive-employee-requests) in Administration.

## Prepare the target

Use a dedicated company application. In the [Developer Portal](https://discord.com/developers/applications)
select Guild Install only. Disable Public Bot, Requires OAuth2 Code Grant
and privileged Gateway intents. Use no custom install link, interaction
endpoint or event webhook. Keep default permissions zero and scopes limited
to `bot` and `applications.commands`. Remove existing commands through a
separately authorized process, or use another app. The installer needs
permission to install this private app and **Manage Server** in the target.

Choose a restricted server. Check its owner, `@everyone` permissions and
channel overrides before installing. The pre-install bot cannot necessarily
read this information. A zero permission request adds no role permissions
but cannot remove inherited rights. The verifier requires zero guild-level
permissions for `@everyone`; many ordinary servers will not pass. Use a
suitable dedicated server instead of changing permissions for unrelated users.

Collect the client/application ID, bot user ID, app owner and server
(guild) ID and its owner user ID independently. Use exact 15-20 digit
Discord IDs. The bot and app IDs can coincide. For a team-owned app use
`--team-id`; for an individually owned app use `--owner-id` instead.

## Preview offline

Replace these sample identifiers:

```sh
openemployee chat-setup discord preview \
  --application-id 100000000000000001 --bot-id 100000000000000001 \
  --team-id 100000000000000002 --guild-id 100000000000000003 \
  --guild-owner-id 100000000000000004
```

Review the IDs, scopes, fixed Discord origin and requested permissions in
the plan. Keep its `review_sha256` and the plan's `install_url_sha256`.
The latter covers the exact URL without quotes or a trailing newline.
Changing any reviewed ID requires a new preview. The digest checks the
plan, not who accepted it.

## Get the link

Use a private regular file (0400 or 0600, no links, at most 4096 bytes)
containing the existing bot token without a `Bot` prefix. Do not provide
a human token, client secret or token on the command line.

```sh
openemployee chat-setup discord install-url \
  --application-id 100000000000000001 --bot-id 100000000000000001 \
  --team-id 100000000000000002 --guild-id 100000000000000003 \
  --guild-owner-id 100000000000000004 \
  --bot-token-file /private/discord.token --confirm '<review_sha256>'
```

The CLI reads [the application](https://docs.discord.com/developers/resources/application#get-current-application),
[the token's bot user](https://docs.discord.com/developers/resources/user#get-current-user)
and [global commands](https://docs.discord.com/developers/interactions/application-commands#get-global-application-commands).
The application must report the reviewed team or owner, a guild-only
installation context and the restricted settings above. If Discord omits
required configuration or intent flag information the check stops.

Open `install_url` only after verifying the app and server in Discord.
The [bot authorization flow](https://docs.discord.com/developers/topics/oauth2#bot-authorization-flow)
sets `scope=bot`, `permissions=0`, `integration_type=0`, `guild_id` and
`disable_guild_select=true`. Discord includes `applications.commands` with
the bot scope. This command registers no commands and requests no user
OAuth token or redirect. The fixed server picker is a UI control. Someone
could edit a link or use a different one. The operator must check the
actual prompt; the link is not proof of installation or an exclusive
server restriction.

## Verify after Discord approval

```sh
openemployee chat-setup discord verify \
  --application-id 100000000000000001 --bot-id 100000000000000001 \
  --team-id 100000000000000002 --guild-id 100000000000000003 \
  --guild-owner-id 100000000000000004 \
  --bot-token-file /private/discord.token --confirm '<review_sha256>'
```

This repeats the application checks and reads the
[guild](https://docs.discord.com/developers/resources/guild#get-guild),
the [bot's own membership](https://docs.discord.com/developers/resources/guild#get-guild-member),
[guild channels](https://docs.discord.com/developers/resources/guild#get-guild-channels)
and [guild commands](https://docs.discord.com/developers/interactions/application-commands#get-guild-application-commands).
It requires the exact guild and owner, a non-pending bot member, and no
commands. Besides `@everyone`, the bot may have no role or one role
managed by Discord for that bot with zero permissions. Every returned
channel must identify the approved guild and supply its permission
overwrites. Any explicit allow for the member, its role or `@everyone`
fails the check, even if another rule might later deny that permission.

`guild_membership_checked` is a snapshot of those reads, not proof of who
installed the bot, of prior permissions or of an exact OAuth grant. The
[permission model](https://docs.discord.com/developers/topics/permissions)
can change between reads. The check cannot establish that every channel
was returned. The guild channel endpoint omits threads. The CLI cannot
exclude a separate Gateway process or activity elsewhere. It never reads
message history, edits roles or removes the app. If a check fails, inspect
the installation in Discord before deciding on any change. Retry a read
after a rate limit, not the installation.

Authenticated reads use the fixed `https://discord.com/api/v10` origin.
No proxies, redirects or automatic retries. Responses are limited to
512 KiB per read. Loopback fixtures verify request shape and rejection
paths. Actual provider field visibility, permission behavior and approval
remain unverified without an authorized Discord server.

## Receive employee requests

Complete the installation check **before** adding a command or interaction
endpoint. The CLI checks for a clean app and will flag those changes later.
A saved connection and a successful Discord endpoint challenge are separate
from server installation, employee identity and permission to request work.

1. Have the app owner register a [guild command](https://docs.discord.com/developers/interactions/application-commands#create-guild-application-command)
   on the reviewed server. Keep the returned command ID. Use the command
   definition below. Limit it to the intended text channel and people in
   the server's integration settings. OpenEmployee never registers the
   command or changes channel permissions.
2. Open **Administration > Chat apps**. Choose **Set up apps** if shown,
   then **Discord**. Enter the team, public
   HTTPS origin (no path), application ID, server ID, command ID and the
   **Public Key** under General Information in the Discord Developer Portal.
   The receiver needs no bot token, private key or OAuth token.
3. Select **Review Discord receiver**. Check the public key, app, server,
   command, callback and team. Choose **Save Discord receiver**. If the
   response is lost, repeat that save without editing the form or inspect
   **Chat connection** after refreshing. A conflicting registration cannot
   replace the first one.
4. Set the app's **Interactions Endpoint URL** to the saved HTTPS URL
   ending in `/api/v1/ingress/discord/{connection UUID}`. Discord sends a
   signed ping and expects a pong. Preserve both signature headers, the
   exact body bytes and accurate server time. Keep the endpoint close
   enough to PostgreSQL for Discord's three-second response window.
5. Under **Connect a conversation**, choose the saved Discord receiver.
   In Discord Developer Mode use **Copy User ID** and **Copy Channel ID**
   on the verified account and server text channel. Check the person
   independently against company records. Link the employee and worker
   using **Review links** and **Connect conversation**. The employee must
   already be allowed to request work from the worker.
6. Ask the employee to use `/openemployee` with `request: Confirm the
   shipping date` in the linked channel. An ephemeral acknowledgment
   confirms intake only. Check the requester and worker under Tasks.

```json
{
  "name": "openemployee",
  "type": 1,
  "description": "Ask your linked AI employee to do a task",
  "options": [
    {"name": "request", "description": "What needs to be done?", "type": 3, "required": true, "max_length": 1024}
  ]
}
```

Only the signed text option becomes a request. The receiver checks the
interaction timestamp and creation ID, command, application, guild
installation, server text channel, user and current local mapping. It
rejects DMs, threads, bots, pending members, user-installed apps, extra
options and message commands. There is one approved channel per linked
account on an app. People sharing the channel each need their own link.
The receiver cannot read history, post results, approve work or change
access. If the acknowledgment is missing, check Tasks before submitting a
new command. A redelivery of the same interaction is deduplicated; a new
command has a new ID.

Disabling an employee or restoring a backup removes the employee link.
Review the new mapping and send a fresh command. Revoking the connection
stops intake. Use a dedicated application for each server. A revoked
application ID cannot be silently reused by a replacement connection.

Company administrators can use `POST /api/v1/chat-setup/discord/preview`
with `id` (a new UUID), `team_id`, `label`, `origin`, `application_id`,
`guild_id`, `command_id` and `public_key`. Use string IDs and a 64-character
hexadecimal public key. Review the response and send `{"plan":...,"digest":...}`
to `POST /api/v1/chat-setup/discord` using the exact `review.plan` and returned
digest. Finish with [the standard link review](chat-apps.md#connect-a-conversation).

Local fixtures sign synthetic interactions and check the operator path.
They do not establish live Discord installation, payload compatibility,
server permission behavior or latency.
