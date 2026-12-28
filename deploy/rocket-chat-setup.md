# Rocket.Chat: accept requests in one channel

Community receives new `!openemployee` commands from linked employees
through Rocket.Chat's [outgoing integration](https://docs.rocket.chat/docs/integrations#outgoing-integration).
Use a dedicated private channel whose members can see the requests. The
receiver has no Rocket.Chat API or bot credentials. It cannot join rooms,
read history, publish results or approve an action.

## Connect a request channel

1. Have a workspace administrator confirm the exact HTTPS workspace origin
   (Rocket.Chat's Site URL), permanent channel ID, and permanent user ID
   for the dedicated **Post as** account. Choose one private channel, not
   a DM, an alias or a wildcard. Use local user and channel IDs of 8-64
   ASCII letters and digits. Review membership independently. The server
   may require channel membership or both outgoing integration permissions.
2. Prepare a fresh outgoing-integration token in the company's secret
   manager: 32 random bytes represented as 64 lowercase hexadecimal
   characters. Never reuse a login, REST or personal access token. The
   workspace sends the token inside the webhook JSON. Restrict access to
   outgoing integration history and avoid logging request bodies.
3. In **Administration > Chat apps**, choose **Set up apps** if shown,
   then **Rocket.Chat**. Enter the team,
   workspace URL, Work Desk HTTPS origin, channel ID, Post as user ID
   and webhook token. Use an origin without a path, query or trailing slash.
   The workspace origin can include a nondefault port. During setup the
   browser sends only the token checksum and clears the token field.
   Review the destination and **Save Rocket.Chat receiver**. If the reply
   is lost the desk checks the saved record before moving on. If still
   unconfirmed, reload Chat apps and inspect the connection first.
4. In Rocket.Chat's **Manage > Workspace > Integrations > New > Outgoing**,
   set **Message Sent**, the specific `#channel` corresponding to the reviewed
   ID, the exact webhook URL shown in Work Desk, and the trigger word
   `!openemployee`. Set **Post as** to the corresponding existing username.
   Use the same dedicated integration token. Disable **Impersonate User**,
   **Script Enabled**, **Word Placement Anywhere** and **Run On Edits**.
   Enable bounded retries that fit within five minutes. Review this
   configuration before enabling it; OpenEmployee never calls the
   integration-management API.
5. The worker owner must first allow the employee to make requests. Under
   **Connect a conversation**, select this connection and verify the fixed
   channel. Match the employee's permanent Rocket.Chat user ID with the
   company directory, then select the employee and worker. **Review links**
   and **Connect conversation**. If confirmation is lost, **Review links**
   reads back both links without another write. Repeat for each employee.
   The Post as account cannot be linked.
6. Send a new plain message, for example `!openemployee Check the dispatch date.`
   Check its requester and owner in Work Desk. Rocket.Chat receives
   `200 {}` after durable processing. This is intentionally silent: an
   empty HTTP body can trigger a retry and a response containing text or
   attachments can post to the room.

## Webhook contract and recovery

The HTTPS callback is `POST /api/v1/ingress/rocket-chat/{connection_id}`.
It accepts the **unscripted** Rocket.Chat 9.1.0 Message Sent shape. The
[provider's message mapping](https://github.com/RocketChat/Rocket.Chat/blob/e206626ed35f1f72b23fc00418ae5054187b3340/apps/meteor/server/lib/integrations/lib/triggerHandler.ts#L273)
supplies the workspace `siteUrl`, channel ID, user ID, message ID, timestamp,
message text and bot flag. The [integration adds the token and trigger](https://github.com/RocketChat/Rocket.Chat/blob/e206626ed35f1f72b23fc00418ae5054187b3340/apps/meteor/server/lib/integrations/lib/triggerHandler.ts#L542).
The token authenticates the sender of the HTTP request; it is **not** a
signature or independent directory lookup. Trust only a controlled workspace,
its integration administrators and the TLS path. A person holding this
token could submit a webhook. Do not reuse it on another service.

The receiver checks the exact origin (one optional trailing slash), token,
channel, employee link and current requester grant. Use the supported
8-64 character alphanumeric ID format for messages, users and channels.
The exact trigger and a space must begin the text. Notices marked as bots,
aliases, edits and thread replies cannot start work. Commands must be new
since linking, no older than five minutes, no more than five seconds ahead
of the receiver, and contain at most 4096 bytes of request text. Keep
clocks synchronized. The JSON body limit is 128 KiB. A successful delivery
is not proof that a command was eligible.

Retries with the same workspace, channel and message ID are consumed once,
even across webhook replacement. A denied command cannot be revived with
a later grant. Inspect the existing task before asking for another request.
To stop intake, revoke the connection and disable the integration in
Rocket.Chat. Use a fresh token and receiver for a replacement. Recheck
company accounts and recreate the links after an employee's departure or a
backup restore. Existing work retains its history.

The HTTP, PostgreSQL and Chrome checks use synthetic events. Before a live
rollout, verify the installed Rocket.Chat version, exact payload and IDs,
account ownership, channel privacy, history access, proxy configuration,
silent response and retry behavior with an authorized workspace. The CLI
check below is independent of the receiver and cannot qualify these steps.

## Check an existing inactive bot

Community can check that an existing, inactive Rocket.Chat account has
only the built-in `bot` role and no reported room subscriptions. Use this
before deciding whether the account is suitable for a future integration.
This operator check does not install or activate an account.
It needs no OpenEmployee server, database, worker or license key.

## Review the destination offline

Get the canonical HTTPS origin, your administrator user ID, the dedicated
bot's user ID and its exact local username from the workspace administrator.
Use a DNS name with no credentials, path, query, fragment or trailing slash.
A nondefault HTTPS port is allowed. Both IDs must be distinct, with 8-64
ASCII letters or digits. Usernames must start with a letter or digit and
contain only ASCII letters, digits, dots, underscores or hyphens (64 maximum).
Do not include a leading `@`. Replace these example values:

```sh
openemployee chat-setup rocket-chat verify-bot \
  --approved-server https://chat.example.org \
  --operator-id OperatorUser12345 \
  --bot-id InactiveBot123456 \
  --username desk.bot
```

Without a token this prints `review_required`, an exact plan and
`review_sha256`. Confirm the server independently: this is where the
administrator credential will go. Review both account identifiers and
the four GET paths. A digest binds that review to these inputs; it does
not validate a server or grant permission.

## Verify with the administrator account

Use a personal operator token from the approved workspace. Store one
token in a private regular file (0400 or 0600, no links, 4096 bytes
maximum). Never supply a bot password or put the token in a command line.
The operator must be an active local user with the `admin` role and no
roles besides `admin` and optionally `user`. The workspace must permit
viewing full user information and other users' room subscriptions
(`view-full-other-user-info` and `view-other-user-channels`).

Repeat the reviewed arguments with the token file and the digest from
the offline step:

```sh
openemployee chat-setup rocket-chat verify-bot \
  --approved-server https://chat.example.org \
  --operator-id OperatorUser12345 \
  --bot-id InactiveBot123456 \
  --username desk.bot \
  --token-file /private/rocket-chat-operator.token \
  --confirm '<review_sha256>'
```

The command checks [the authenticated profile](https://developer.rocket.chat/apidocs/get-profile-information)
and reads that administrator by ID. It then calls
[users.info](https://developer.rocket.chat/apidocs/get-users-info) by
bot ID and by username, requesting `includeUserRooms=true` on both reads.
A matching local account must be inactive, have type `user` or `bot`,
have exactly the [global bot role](https://docs.rocket.chat/docs/roles-in-rocketchat)
and return an explicit empty `rooms` array. A missing list is not an
empty list. Redirects, automatic retries and HTTP proxies are disabled.

A successful `verified_inactive_bot` result includes the reviewed plan,
digest and check time. Keep this result private. On failure, inspect the
account, role assignments, permissions and memberships in the workspace.
Review again if any identifier changes. The command does not change any
account, issue a credential, add a room member, send mail or post messages.
The reads are not atomic, and cannot prove past delivery, past membership,
account ownership or the permissions currently assigned to a custom
configuration of the bot role.

## Why creation is separate

Rocket.Chat's [Create User](https://developer.rocket.chat/apidocs/create-user)
API documents `active`, `roles`, `joinDefaultChannels` and `sendWelcomeEmail`.
In the [9.1.0 API handler](https://github.com/RocketChat/Rocket.Chat/blob/e206626ed35f1f72b23fc00418ae5054187b3340/apps/meteor/server/api/v1/users.ts#L403),
saving the user comes before applying the inactive state. A failure
between these steps can leave an account behind.
[Deactivation](https://github.com/RocketChat/Rocket.Chat/blob/e206626ed35f1f72b23fc00418ae5054187b3340/apps/meteor/server/lib/users/setUserActiveStatus.ts#L139)
can also send mail under `Accounts_Send_Email_When_Deactivating`, even
when welcome mail is disabled. The CLI therefore does not submit
`users.create`. There is no registration attempt to reconcile or retry.

Rocket.Chat's [bot setup guide](https://developer.rocket.chat/docs/bots-development-environment-setup)
marks the legacy bot integration deprecated and recommends Apps-Engine for
new applications. This command is for an existing dedicated account only.
The API contract was checked against the documentation and local HTTP
fixtures, not a live workspace. Verify the deployment's role configuration,
field visibility and server version separately.
