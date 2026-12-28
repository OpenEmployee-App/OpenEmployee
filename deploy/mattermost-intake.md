# Receive private Mattermost requests

Community can turn a linked employee's new, plain-text direct messages
into tasks. This receiver does not post messages, add people, issue tokens,
handle approvals or give a worker a Mattermost tool. The ordinary requester
and team rules still apply.

## Before connecting

Use an existing Mattermost server and a dedicated bot. The separate
[operator command](chat-apps.md#mattermost-bot-registration) can create
the bot account. In Mattermost, an authorized administrator must arrange
its access token and membership in the employees' team. Keep the ordinary
`system_user` role. Do not use a human token or grant system administration.
Keep the OpenEmployee and Mattermost clocks synchronized.

Verify the exact HTTPS base and the 26-character bot user ID and team ID
with the Mattermost administrator. A canonical deployment base such as
`https://chat.example.org` or `https://intranet.example.org:8443/chat`
works. Omit a trailing slash, user information, query and fragment.
Only use a server you trust with this bot credential. Certificates must
validate. The receiver does not follow redirects or proxy settings.

## Register and link

1. As a company administrator, open **Administration > Chat apps**.
   Choose **Set up apps** if shown, then **Mattermost**.
   Name the receiver, enter the approved base and both
   Mattermost IDs, and select the OpenEmployee team that owns the worker.
2. Select **Review Mattermost receiver**. Check the exact server, team
   and bot before entering the bot token. **Verify and save Mattermost
   receiver** reads the bot and its membership from that server and saves
   the token encrypted under your provider credential key. One active
   receiver per bot and server. There is no provider registration write.
3. Obtain the employee's user ID and the ID of their existing one-to-one
   channel with that bot. Verify the employee against company records.
   Under **Connect a conversation**, select the connection, enter the two
   IDs, and choose the employee and worker. The employee must already have
   requester permission. Select **Review links**, check both mappings,
   then **Connect conversation**. Old messages are not assignments.
4. Run the poller against the same company database and provider key as
   the API, using the deployment's ordinary environment:

```sh
openemployee mattermost-poller
```

Use `--once` to check one due conversation and exit. With Compose, use
the same image, network and configuration as the other intake processes.
The API alone does not poll. A paused worker can queue requests but does
not execute them until resumed. Send a new plain-text direct message, then
look for **Request from Mattermost** under Tasks. Refresh Chat apps to
inspect the channel's checkpoint and failures.

Only ordinary, unedited top-level messages are eligible. Do not use thread
replies, attachments, integration posts, formatted cards, forwarded context
or system messages. A provider edit or deletion cannot reverse an accepted
task. Send a separate correction and use the normal review process.

## Access and recovery

The receiver reads the exact active bot and employee, team, channel and
two-person membership. It repeats those checks after opening candidates.
Mattermost direct channels do not themselves establish team membership.
The only HTTP POST to Mattermost is the **read-only**
[`GetTeamMembersByIds`](https://github.com/mattermost/mattermost/blob/master/api/v4/source/teams.yaml)
query with one or both IDs. It excludes removed memberships even when
Mattermost masks other users' role fields. The bot needs normal team,
member, channel and post visibility. Unknown or third-party audiences,
remote or guest identities and mismatched posts do not create work.

The poller normally checks each channel every 30 seconds. It uses up to
four newest-first pages of 100 posts and a five-minute overlap, with at
most 16 fresh requests verified per batch. It rereads each post by ID
and commits the tasks, deduplication records and checkpoint together.
If more requests remain in the window it drains them before advancing.
This tolerates reordering and bounded late arrival. A post that first
appears more than five minutes behind the checkpoint can be missed;
there is no complete historical import guarantee. The
[posts API](https://github.com/mattermost/mattermost/blob/master/api/v4/source/posts.yaml)
warns that a timestamp-only query can return nonconsecutive records.

Timeouts, throttling and provider outages retry without advancing.
An authorization gap, inconsistent evidence, inaccessible history, a
window too large to scan or a restored backup can pause intake. Recheck
the requester, both accounts, team, direct channel and missing work.
After handling missed requests separately, open the affected channel
and select **Restart with new messages only**. Confirming starts a new
cutoff and permanently skips older unprocessed messages. Restoring an
access grant alone does not restart a route held for withdrawal.

Revoke a connection using the usual administrator connection revocation.
This removes its locally stored credential and prevents new intake.
Revoke the bot token separately with Mattermost if required.

## Authenticated API

All routes are under `/api/v1` and require a current administrator session.
The same provider key must be loaded by API and poller.

- `GET /chat-setup/mattermost` lists receiver and route health without
  tokens or message bodies.
- `POST /chat-setup/mattermost/preview` takes `id` (fresh UUID), `label`,
  `team_id` (OpenEmployee team UUID), `approved_server`, `remote_team`
  and `bot_id`. Use the returned `review.plan` and `digest`.
- `POST /chat-setup/mattermost` takes `plan`, `digest` and `bot_token`.
  Supply the credential through a protected request body.
- Use `/chat-setup/intake/preview` and `/chat-setup/intake` for the
  [reviewed employee and conversation links](chat-apps.md#connect-a-conversation).
- `POST /chat-setup/mattermost/{connection}/restart` takes the exact
  `conversation`, current `revision` and `skip_backlog: true`. It cannot
  bypass current requester checks.
