# LINE WORKS bot registration and private requests (Community)

Use `openemployee chat-setup line-works` to register a bot in a tenant and,
after another review, register it in **one domain**. These are separate
LINE WORKS changes. Neither step creates an OpenEmployee receiver, links
employees, grants members access, sends messages, or installs a signing
secret. Skip registration if your organization already has a suitable bot.

## Prerequisites

Use an authorized administrator's [User Account OAuth access token][oauth].
The token needs `user.read` and `bot` for writes. For `check`, use
`user.read` and `bot.read`. The provider's `bot` scope can do more than
this command; use a dedicated short-lived setup token. The CLI never
issues, refreshes or saves it. Keep the access token alone in a regular file
with mode 0600 or 0400. Do not pass it on the command line.

Confirm the intended tenant, primary domain ID and operator's user resource
ID in the customer's administrative records. The [LINE WORKS appendix][ids]
defines domain, user and bot IDs as unique across tenants. The CLI calls
[`GET /users/me`][me] with that same token and requires the
[profile][user] to match **both** reviewed IDs and identify an active domain
administrator. Pending, awaiting, suspended, deleted or incomplete profiles
stop setup. A service account cannot use `me`; an email, tenant label, secondary
domain membership or arbitrary tenant number is not a substitute.

Use one persistent operator directory (0700) for both reviews and all
attempt and identity records. Keep all operators on the same copy. The CLI
locks this directory during each provider operation. Do not change the bot
concurrently from the console, scripts, or other directories. LINE WORKS
documents a limit of 300 bots per tenant.

## Review and register the tenant bot

The examples use synthetic identifiers. Replace each value with your
verified setup details. Supply a public HTTPS profile image (recommended
640 by 640 PNG). The bot name and description each have a 100-character
limit. Omit `--callback-url` to disable callbacks. To receive requests,
use the URL from [receiver setup](#receive-private-requests) or supply your
own HTTPS service prepared to validate [LINE WORKS callbacks][callback].
No callback credential is provisioned. Do not put secrets in either URL.

```sh
openemployee chat-setup line-works preview \
  --domain-id 12345678 --operator-id admin-42 \
  --bot-name "Queue Desk" --description "Private requests" \
  --photo-url https://desk.example.org/bot.png > /private/line-works/tenant.json
```

This works without credentials or a network. Check the exact origin,
identity and `review.request` before using its `sha256`. It names the
operator as sole bot administrator and allows only the reviewed domain.
Group joining is disabled. Only text message events are selected.
For a manual handoff, give the review file to the responsible administrator
and have them compare these settings in Developer Console. Do not upload
the whole review to the API: only `review.request` is the request body.

```sh
openemployee chat-setup line-works register \
  --preview /private/line-works/tenant.json --confirm TENANT_SHA256 \
  --user-access-token-file /private/operator-access
```

The client checks all [bot-list pages][list] for existing and localized
name conflicts. It journals an attempt before [creating the bot][register].
It pins the returned numeric bot ID, compares the [bot details][details]
with the review and verifies the bot has no registered domains. The
`tenant_only` result includes the ID to use next.

## Review and enable one domain

Use the verified numeric bot ID. Keep the domain preview in **the same
private directory**. This review is also offline. It contains the full
required bot settings plus a new request and a distinct digest.

```sh
openemployee chat-setup line-works domain-preview \
  --registration /private/line-works/tenant.json --bot-id 2000001 \
  > /private/line-works/domain.json
```

Check the ID and domain in the request URL and confirm that `visible` is
false and `allowToSelectedMember` is true. In LINE WORKS the latter defaults
to false, which would allow everyone. The CLI never relies on that default.

```sh
openemployee chat-setup line-works enable-domain \
  --preview /private/line-works/domain.json --confirm DOMAIN_SHA256 \
  --user-access-token-file /private/operator-access
```

Before [domain registration][domain], the client verifies the pinned
identity, settings and absence of existing registrations. It confirms success
only when the [domain list][domains] contains exactly the reviewed hidden
domain with restrictions enabled, and the [member list][members] is empty.
The result is `hidden_selected_only_no_members`. No later membership changes
are authorized by this review. Arrange any required member access separately
in LINE WORKS.

## Receive private requests

1. Open **Administration > Chat apps** as a company administrator over
   HTTPS. Choose **Set up apps** if shown, then **LINE WORKS**.
   Configure the installation credential key
   first. Choose a team, enter the public HTTPS origin, and keep the
   connection ID. Copy the displayed callback URL into the tenant preview
   with `--callback-url`, or configure that exact text callback on an
   existing bot. Keep group joining off.
2. Enter the primary domain ID and bot ID. Review the callback address.
   Save the bot-specific **Bot Secret** and a separate customer-issued
   directory access token with `bot.read` and `user.read`. These are
   encrypted at rest. Use **Replace read token** before it expires.
   Do not use the registration grant, a refresh token or a private key.
3. Select the intended employees in LINE WORKS. A newly registered hidden
   bot has no members. Arrange visibility or first contact separately.
   In Chat apps link each approved human requester to the correct AI
   employee. Use the primary-domain user resource ID for both the sender
   and the direct conversation, not an email address or display name.
4. Send a private, single-line text request of up to 220 characters.
   Confirm it appears in Tasks. The receiver does not read history,
   send replies, accept group messages or process approval buttons.

LINE WORKS does **not** retry failed callbacks. A successful acknowledgment
can mean a signed request is queued, not that a task exists. The API stores
eligible text encrypted and checks the exact bot, callback, sole domain,
selected membership and active primary account before creating a task.
Leave, suspension, a revoked link or a disabled employee prevents intake.
Each check allows five seconds and up to ten pages of 100 members.
Temporary failures get at most six attempts within five minutes. Check the
last 24 hours of pending and unconfirmed counts in Chat apps before
asking anyone to resend. Restoring a backup discards pending requests.

The signed timestamp must be within five minutes. Keep clocks synchronized.
There is no provider delivery ID. The connection, sender and signed
millisecond identify one delivery; conflicting text for the same pending
delivery stops processing. Check Tasks before manually resolving a conflict.

## If a response is lost

Do **not** repeat creation. Keep every review and `line-works-*` file. The
client creates and flushes a separate attempt file before each POST. It
never retries, follows a redirect, changes an existing registration, or
calls an API to issue a bot secret. A marker can exist even if the request
did not reach LINE WORKS. Another directory cannot see that marker.

```sh
openemployee chat-setup line-works check \
  --preview /private/line-works/tenant.json \
  --user-access-token-file /private/operator-reader
```

Use `domain.json` instead for an unresolved domain step. The check sends
only GETs. With the original tenant preview it can record the ID of a
single existing bot that exactly matches the plan, including a manually
registered one. A name match alone never suffices. Compare the returned
ID against the console before approving a domain step. A replaced ID,
incomplete list, provider-normalized settings that cannot be verified,
additional domain, visibility change or nonempty member list requires
manual review. Never remove the journal to work around an uncertain write.

The test suite uses a loopback provider and synthetic identities. Live tenant
permissions, image URL handling and actual provider responses still require
qualification using an authorized test account.

[oauth]: https://developers.worksmobile.com/jp/docs/auth-oauth
[ids]: https://developers.worksmobile.com/jp/docs/appendix#about-resourceid
[me]: https://developers.worksmobile.com/jp/docs/api-call#me-keyword
[user]: https://developers.worksmobile.com/jp/docs/user-get
[callback]: https://developers.worksmobile.com/jp/docs/bot-callback
[list]: https://developers.worksmobile.com/jp/docs/bot-list
[register]: https://developers.worksmobile.com/jp/docs/bot-create
[details]: https://developers.worksmobile.com/jp/docs/bot-get
[domain]: https://developers.worksmobile.com/jp/docs/bot-domain-register
[domains]: https://developers.worksmobile.com/jp/docs/bot-domain-list
[members]: https://developers.worksmobile.com/jp/docs/bot-domain-member-list
