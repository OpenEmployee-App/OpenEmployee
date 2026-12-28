# Zoho Cliq

## Receive channel requests

For work requests, use a private [webhook extension][extension] with a
single plain-text slash command. This Community receiver covers the US
data center and one reviewed channel per extension. It is independent of
the [optional creator-only bot](#register-a-separate-private-bot).
Neither path sends results or accepts approvals.

1. In **Administration > Chat apps**, choose **Set up apps** if shown,
   then open **Zoho Cliq**. Name the connection,
   choose the worker's team and enter the public API origin, for example
   `https://desk.example.org`. Leave the page open. The displayed URL
   ends in `/api/v1/ingress/zoho-cliq/{connection UUID}`. It cannot
   receive requests until the local review is saved.
2. Have the Cliq admin create a webhook extension for this organization
   with that URL. Include only the [command][command] `openemployee`
   and its execution handler. Arrange consent to share the [user][profile]
   and [chat][chat] variables. Restrict use to the intended employees
   and channel. Do not configure a legacy outgoing webhook or supply
   any OAuth grant, bot credential or private signing key here.
3. Enter the numeric organization ID and extension ID, and the channel's
   [chat ID][chatid] (two numeric components, e.g. `CT_123456789_1234`).
   A channel ID, a thread ID and a name are different identifiers.
   Paste the first, active **public** key from the extension's Connectors
   tab, as one Base64 X.509 SubjectPublicKeyInfo value. Review the team,
   organization, extension, exact chat, public key SHA-256 fingerprint
   and callback together before saving. The fingerprint covers the decoded
   DER bytes. Confirm it separately with the extension owner.
4. Have the worker owner grant requester access. Under **Connect a
   conversation**, match the employee's [ZUID][ids] against company
   records, choose the employee and worker and review both links. The
   channel is fixed. Each employee needs a separate link.
5. In the approved channel, ask a linked employee to consent and run
   `/openemployee Check the shipment date.` Treat requests as visible
   to channel members. Check for exactly one task titled **Request from
   Zoho Cliq** for that person and worker. A successful HTTP response
   alone does not prove assignment.

### What to check before rollout

Only synthetic RSA signatures, disposable PostgreSQL and loopback HTTP
have been exercised. The formatted example in Zoho's extension guide
did not verify against its displayed key and signature and lacks the
required consent variables. It is not a replayable acceptance vector.
Confirm this exact signed profile with a customer-authorized test
installation before relying on the receiver:

- Forward the unmodified request body (up to 128 KiB) and a single
  `X-Cliq-Signature` header. The receiver checks a standard Base64
  RSA PKCS#1 v1.5 SHA-256 signature against the reviewed 2048-4096 bit
  public key (exponent 65537). Do not parse or reformat JSON in a proxy.
- The body must identify `name: openemployee`, `type: command`,
  `handler.type: execution_handler` and a UTC millisecond `timestamp`.
  Match `params.environment.data_center: US`, `params.user.organization_id`,
  `params.user.id` with `params.access.user_id`, and `params.chat.id` with
  `params.access.chat_id`. IDs are strings. The chat must be a channel
  (`chat_type` or `type`), without a parent. No fallback to display
  names, emails, administrative flags or user-supplied addresses.
- Only nonempty `params.arguments` up to 4096 UTF-8 bytes can become
  request text. No options, mentions, selections, attachments, direct
  chats or thread invocations. Require the signed `response_url` on
  `https://cliq.zoho.com/v2/extensions/{extension ID}/responses/{number}`
  with a 15-64 digit reference. It is never called. Only a digest is
  retained, not the credential or the original body. Keep headers and
  request bodies out of access logs.
- An invalid signature returns 401. Invalid signed scope returns 400.
  A valid command gets HTTP 200 with an empty JSON object after commit,
  including duplicates, unlinked users and expired requests. Commands
  older than two minutes, over five seconds ahead, or predating the
  employee link cannot create tasks. Retries with the same response
  URL and simultaneous commands from the same person in the same
  channel and millisecond are suppressed. Do not replay denied commands
  after granting access. Send a fresh request.

If the save response is lost, Work Desk checks the current receiver
against the reviewed digest and IDs. If the result remains unclear,
refresh **Chat apps** and inspect the saved connection before trying
again. If the draft tab was lost before saving, update the extension
to the new reviewed URL. After an interrupted link, select **Review
links** again. Neither operation installs anything in Cliq.

Withdraw requester access or disable the employee to stop requests.
Identity changes and restore require fresh link review. For a new key,
channel or extension, disable the old receiver, create a new connection,
update the callback and review each link again. Disable the old
extension in Cliq separately. A disabled receiver cannot be revived
by re-enabling the connection.

## Register a separate private bot

`openemployee chat-setup zoho-cliq` is a Community operator command.
It prepares a personal bot for one creator in a normal Cliq organization.
It does not connect a chat receiver to OpenEmployee. The created bot uses
Cliq's built-in Deluge type with **no scripts or handlers**. Calls and
channel participation are disabled. The command does not add subscribers,
share the bot, join channels or send messages. An external network, team
bot or organization-wide bot is outside this workflow.

## Verify the current operator

Use credentials for the intended creator and [data center][dc]. The
supported codes are `us`, `eu`, `in`, `au`, `jp`, `sa`, `ca`, and `uk`.
These are the intersection of the [Cliq hosts][roots] and published
Zoho Accounts hosts. No arbitrary API origins or network prefixes are
accepted. Choose the region before providing a token.

Use a short-lived **user** grant with [Zoho OpenID][oidc] `openid` and
`email`, plus [Cliq OAuth scopes][oauth]. `identify` needs access to
[the user's own Cliq record][user] (`ZohoCliq.Users.READ`).
`check` additionally needs `ZohoCliq.Bots.READ`. `create` needs those
permissions plus `ZohoCliq.Bots.CREATE`. No posting, channel, update or
delete grants are requested. A server or client credential is not a
user access token. Put the access token alone in a private regular file
(0600 or 0400). Never put it on the command line.

In the [Cliq profile][ids], copy the creator's numeric user ID (ZUID).
Replace the synthetic example values throughout this guide.

```sh
openemployee chat-setup zoho-cliq identify \
  --region us --operator-id 1234567 \
  --user-access-token-file /private/zoho-user
```

This sends only GETs. It calls the [Zoho Accounts UserInfo endpoint][metadata]
and reads `GET /api/v2/users/{USER_ID}` with **the same token**. The
verified email must match exactly during that exchange. The CLI checks the
active directory record's numeric ID, and outputs only the region, opaque
OpenID subject, numeric Cliq ID and `organization_id`. The organization
ID is not the `zoid` field. Do not split the opaque subject to derive
other IDs. Compare both identities and the organization with trusted
administrative records before preparing a registration.

If this grant, region or directory policy does not expose the verified email,
subject, active status and organization together, the online path stops.
The v2 reference also lists Zoho People scopes for integrated records.
Do not grant HR access just to bypass a failed check. Use the manual handoff
below instead. A successful identity check alone does not confirm permission
to create a bot.

## Review offline

Use one persistent private setup directory (0700) for all operators who
manage this bot. Keep the original preview and all adjacent journal files.
Do not rename or copy the setup into another directory to repeat an attempt.

```sh
openemployee chat-setup zoho-cliq preview \
  --region us --organization-id 671001 \
  --operator-id 1234567 --operator-subject 537.782 \
  --name "Queue Helper" --description "Private setup" \
  > /private/cliq/preview.json
```

This step makes no network requests. Review the identities, data center,
target URL, request body and digest. Cliq permits up to 20 characters for
the bot name and 300 for its description. `scope: personal` means the creator
only, although the creator can subsequently share the bot. Leave it unshared.

For manual setup without a prior API attempt, give the preview to the
authorized creator. In **Bots & Tools**, create a personal bot in the
reviewed organization with the same name and description. Select the internal
Deluge type, turn off calls and all channel capabilities, and leave all
handlers unset. Verify the creator, audience, bot ID and permanent unique
name in Cliq before further work. Do not submit the wrapper JSON to the API
or run `create` after manual registration.

## Create once and verify

```sh
openemployee chat-setup zoho-cliq create \
  --preview /private/cliq/preview.json --confirm REVIEWED_SHA256 \
  --user-access-token-file /private/zoho-user
```

The CLI recomputes the review, verifies both operator records, and checks
the complete [bot list][list] visible to that operator (up to 15 pages of
50). It refuses ambiguous names, malformed pages and repeated cursors.
This list cannot rule out another operator's concurrent registration.
Keep the bot unchanged until verification is complete.

Before calling [create][create], the CLI locks the private setup directory
and flushes a unique attempt record. The API assigns a numeric bot ID and
a permanent unique name. The CLI records both locally and requires
independent [detail][details] and [subscriber][subscribers] reads to
confirm the IDs, name, description, owner and restricted configuration.
The subscriber list must be complete and empty or contain only the creator.
These checks do not attest to later sharing or provide an inventory of
unaccepted invitations.

## If the result is uncertain

Keep the original review and the adjacent `zoho-cliq-*` records. The client
does not follow redirects or retry POSTs. Inspect **Bots & Tools** in the
same organization. In the bot profile URL, take the number after `b-`
as the [bot ID][botid]. Do not select a bot by display name alone.

```sh
openemployee chat-setup zoho-cliq check \
  --preview /private/cliq/preview.json --bot-id 53719000002124012 \
  --user-access-token-file /private/zoho-reader
```

`check` only issues GETs. It can persist a verified local identity if
the response to a previous creation was lost. If the bot is missing,
the receipt is incomplete, ownership or settings differ, or the permanent
identity has changed, stop and reconcile with a Cliq administrator. A
pending marker is not proof of creation or failure. Do not delete the
marker, switch directories, or create the bot in the console as a retry.

Verification so far covers the CLI and synthetic loopback responses, not a
live Zoho organization. Confirm that your region and consent flow provide
the identity claims and exact v3 readback fields before rolling out.

[dc]: https://www.zoho.com/developer/oauth/multi-dc-support.html
[extension]: https://www.zoho.com/cliq/help/platform/build-url-invoke-type-extensions.html
[command]: https://www.zoho.com/cliq/help/platform/commandexecution.html
[profile]: https://www.zoho.com/cliq/help/platform/cliq-objects/user-object.html
[chat]: https://www.zoho.com/cliq/help/platform/cliq-objects/chat-object.html
[chatid]: https://www.zoho.com/cliq/help/restapi/v3/glossary/#CHAT_ID
[roots]: https://www.zoho.com/cliq/help/restapi/v3/introduction/
[oidc]: https://www.zoho.com/developer/oauth/sign-in-using-zoho-oidc.html
[metadata]: https://accounts.zoho.com/.well-known/openid-configuration
[oauth]: https://www.zoho.com/cliq/help/restapi/v3/oauth/#scopes
[user]: https://www.zoho.com/cliq/help/restapi/v2/users/#retrieve-a-particular-user
[ids]: https://www.zoho.com/cliq/help/restapi/v3/glossary/#USER_ID
[botid]: https://www.zoho.com/cliq/help/restapi/v3/glossary/#BOT_ID
[list]: https://www.zoho.com/cliq/help/restapi/v3/bots/#list-all-bots
[create]: https://www.zoho.com/cliq/help/restapi/v3/bots/#create-a-bot
[details]: https://www.zoho.com/cliq/help/restapi/v3/bots/#retrieve-details-of-a-specific-bot
[subscribers]: https://www.zoho.com/cliq/help/restapi/v3/bots/#list-all-subscribers-of-a-specific-bot
