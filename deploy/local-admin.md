# Local administration

An administrator can grant one operation without making its operator a
company administrator. These settings belong to one company installation.
Local groups do not synchronize a directory and local role assignments
do not change an application's permissions.

## Your sign-ins

Every employee and administrator can open **My sign-ins** in the Work Desk.
The first entry is the sign-in you are using. Compare the short references,
issue times and expirations before choosing **End sign-in** for another
entry. Older entries can have an unknown issue time. Multiple windows using
the same token represent a single sign-in.

Local tokens, including administrator-issued employee tokens, can manage
only other local sign-ins for that account. An independently verified chat
or OpenID Connect sign-in can also manage the account's other chat and SSO
sign-ins while its proof remains valid. These are OpenEmployee sessions:
ending one does not sign out the upstream provider, cancel tasks or withdraw
an independent delegation. The current sign-in stays active.

When company sign-in is configured, choose **Sign in with your company**.
If your administrator made both methods available, choose **Company sign-in
(OpenID Connect)** or **Company sign-in (SAML)** as directed. A SAML
sign-in can manage other local tokens, but it does not grant personal app
consent, manage other company sign-ins or authorize passkey enrollment.
For an account that already has a passkey, use the enrolled sign-in path.

To end all other sign-ins in scope, check the total across **all pages** and
confirm. If the list has changed, refresh it and review the new set. A
withdrawn sign-in cannot authenticate on another API replica. If the result
of a request is uncertain, refresh before taking any further action.

- `GET /api/v1/local/sessions` returns `current`, `independently_verified`,
  up to 20 `others`, `total_others`, `next_after` and `revision`. Supply
  `?after=UUID` to continue. Use the full opaque IDs in API calls.
- `POST /api/v1/local/sessions/revoke` accepts `{"scope":"one","id":"UUID"}`
  or `{"scope":"others","revision":"VALUE_FROM_THE_LIST"}`. A successful
  response includes the number `ended`. A stale bulk review returns 409.
  A missing, expired, current or out-of-scope target returns 404.

## Connect a personal knowledge account

Use **Knowledge > Connected sources**, choose a connection and check the
organization and permissions. If asked, open **My identity** and verify
your account with the private chat code, or use your independently verified
OpenID Connect session. An administrator-issued session, a local passkey
alone or a SAML sign-in does not establish personal consent.

1. Choose the provider sign-in button, then follow the link in a new tab.
   Use the intended work account and return to the original Work Desk tab.
2. Select **Check sign-in**. Check the organization, account and exact
   permissions. A provider response only stages the account for review.
   Choose **Connect this account** or **Cancel sign-in** in the same
   session within ten minutes. If your source access changed, start again.
3. **Disconnect my account** stops local use. For an expired manual
   credential, disconnect it before entering a replacement. For
   **Reconnect required**, disconnect and sign in again. To withdraw the
   provider's own grant, also remove the app at the provider.

Choose **My connected accounts** under **Connected sources** to review
everything you have connected personally. It is available even if nobody
shares a collection with you anymore. A **No longer shared** entry shows
the service, connection date and a short reference without reopening the
private source. Choose **Disconnect** and check the exact entry before
confirming. An expired account does not confer read access.

The verified reader can also use `GET /api/v1/knowledge/identities`
and pass `?after=UUID` with the previous page's `next_after` to see
the next 25 personal accounts. The list never includes another employee's
accounts or a worker's credentials. Use
`DELETE /api/v1/knowledge/identities/{identity}` to disconnect one.

Provider sign-in covers your own read access. It does not give a worker
your identity, change a collection membership, or configure indexing,
mail polling or [workplace actions](connectors.md). The displayed expiry
is the current credential's, not a promise that the provider will renew it.
**Renew on next use** appears during the two-minute renewal window or
after the short-lived credential expires while consent is still current.
**Renewing** means one attempt is in progress. **Reconnect required**
means a new sign-in is needed. Checking the status never renews a grant.
Interactive reads and searches of synchronized collections can renew a
short-lived credential for up to 30 days after confirmation. If renewal is
already running, check again shortly. If the provider response is lost,
OpenEmployee requires fresh consent rather than repeating a possible
credential rotation. Manual credentials never renew automatically.

For API clients, `GET /api/v1/knowledge/sources` includes `personal_read`:
`public`, `verify`, `disconnected`, `pending`, `review`, `connected`,
`expired`, `renewable`, `renewing` or `reconnect`. A pending or staged
sign-in is visible only in the initiating session. The personal account list
and configured sign-in details return `purpose: personal_read`. These are
local status reports; the actual read also checks current collection access,
source policy and provider authorization.

### Choose a collection

If you own a connection that supports browsing, open **Select a collection**
and choose **Discover collections**. Compare the provider IDs when names
match. **Already selected** marks an existing collection on this connection.
Use **Next page** even if the current page has no available items. The saved
collections and any open sync status stay in place while you browse.

Choosing a result fills the form. Review its ID, display name and retrieval
mode before choosing **Select collection**. Switching connections clears the
draft. For Notion, use the [page picker](notion.md) instead.

For connections with the same name, compare the destination next to the
short reference. **Live only** reads on demand. With **Index with
read-back**, **Preview first batch** checks the collection using your
current personal account, or public access for a public source. Only the
connection owner with administrator access can preview an unselected
collection. The preview never falls back to the indexing account.

The preview shows a count and the size of the normalized text in the
first batch. It does not predict total storage. More batches or different
access for the indexing account can change the result. The preview and
ordinary scan do not call a model. The provider may charge for reads.
Separately configured processing and AI answers have their own budgets.

For an API client, send `POST /api/v1/knowledge/sources/{connection}/preview`
with the exact `external_id` and the current `identity` from the selected
source (null for a public source). A successful response contains only
`items`, `text_bytes` and `more`. The preview saves no content or cursor.
The whole provider batch has a 15-second deadline. A timeout returns
HTTP 504 without partial counts. Start a new preview to try again.
If the reader changes, refresh the source list before trying again. Once
the collection has been saved, use **Sync status** for actual counts.

### Register a reader app

Use a separate confidential web app for each knowledge connection.
Configure the installation credential key on all API replicas and serve
the desk over HTTPS. In the provider's console, allow the exact redirect
`https://desk.example.org/api/v1/knowledge/oauth/{provider}/callback`,
substituting the desk origin and the provider ID from the table. Forward
the original browser origin, cookies and callback query to the API. Omit
callback queries, credentials, request bodies and cookies from logs.

| Provider ID | Knowledge source endpoint | Tenant | Requested permissions |
| --- | --- | --- | --- |
| `google.drive` | `https://www.googleapis.com/drive/v3` | Workspace domain, lowercase | `openid`, `email`, `https://www.googleapis.com/auth/drive.readonly` |
| `google.gmail` | `https://gmail.googleapis.com/gmail/v1` | Workspace domain, lowercase | `openid`, `email`, `https://www.googleapis.com/auth/gmail.readonly` |
| `microsoft.graph` | `https://graph.microsoft.com/v1.0` | Directory UUID | `User.Read`, `Mail.Read`, `offline_access` |
| `linear` | `https://api.linear.app` | Organization UUID | User `read` |

From an authenticated administrator API client, send
`PUT /api/v1/knowledge/sources/{connection}/oauth` with JSON fields
`provider`, `endpoint`, `tenant`, `client_id`, `client_secret` and
`redirect_uri`. Use the exact source endpoint and inject the secret
privately. Registration rejects browser-origin requests. Keep the returned
`registration` UUID. The employee's review uses the provider's stable
account ID and tenant; an email label alone cannot establish identity.

To replace or remove a registration, send
`DELETE /api/v1/knowledge/sources/{connection}/oauth/registrations/{registration}`.
This ends the linked OAuth identities locally. Register the replacement
and have affected employees reconnect. Manual accounts are separate.
These profiles have local protocol tests. Verify consent, read access,
renewal and withdrawal in an approved tenant before relying on them.

## Sign in with a passkey

Available in Community and the official build. Passkeys are opt-in. They
require a secure browser with WebAuthn JSON support and a discoverable,
user-verifying authenticator. The server receives a public key and proof
of verification; device PINs and biometric data stay on the device.

1. Serve one workspace behind HTTPS on a dedicated DNS name. Set
   `OPENEMPLOYEE_PASSKEY_ORIGIN=https://desk.example.org` on every API
   replica, or set the Helm value `passkeyOrigin`. Include a nonstandard
   HTTPS port if used. Do not add a path or trailing slash. Forward
   `Origin`, `Sec-Fetch-Site`, cookies and the `X-OpenEmployee-Desk` header.
   Exclude these headers, authorization and authentication request bodies
   from logging. Restart the APIs. An invalid configured origin prevents
   startup. The verifier uses the exact origin, not the request host.
2. Use a fresh local bootstrap or recovery administrator sign-in. Employees
   use a fresh OpenID Connect sign-in or verify their own account in
   **Knowledge > My identity** with the private Slack or Teams code.
   A local token issued to an employee by an administrator cannot enroll
   them. For an employee without these options, see invitations below.
3. Within five minutes, open **My sign-ins > Set up a passkey**. Name the
   device, confirm using the device prompt and save all six single-use
   recovery codes outside that device. Codes appear once; the database
   retains only digests. The credential change ends existing sessions.
4. Select **Sign in with a passkey**. If the first enrollment used OpenID
   Connect, always start with that company sign-in and then confirm the
   passkey. A local passkey alone does not establish upstream identity
   or grant access to a personal app.
5. Sign in and add a second authenticator under **My sign-ins**. Keep at
   least two independently held methods. Up to eight keys are allowed.
   To remove a device, sign in with a different key and choose **Remove**
   next to the old one. You cannot delete the key used to sign in.
   Adding or removing a key requires a fresh sign-in and ends all sessions.

Enrolled accounts cannot use ordinary tokens alone. Removing the origin
setting is not a reset: enrolled users cannot sign in again until the same
origin returns. Keep that hostname available during restore and upgrades.
The new browser flow uses a Secure, HttpOnly, same-site cookie and an
independent in-memory request proof. Neither part works alone. Reloading
requires a new sign-in. Passkey sessions expire after eight hours or
approximately 30 minutes idle, or earlier if the SSO session ends.
The passkey and other Rust library notices and source links are at
`/assets/passkey-notices.txt`.

### Invitation or recovery code

When the employee has no connected chat or SSO identity, a trusted
database operator must first independently verify the recipient. From
the installation host, set the same origin and database used by the API.
Supply the responsible administrator's and employee's principal IDs. The
command writes a new, owner-only file. Send the code privately to the
verified recipient, then remove the temporary file. Never use a shared
message, a URL or an employee session issued by an administrator.

```sh
openemployee passkey-invitation --administrator ADMIN_UUID --employee EMPLOYEE_UUID \
  --token-file /private/employee-invitation
```

An invitation is valid for ten minutes. Issuing another supersedes the
previous one. There is no invitation HTTP endpoint. A database operator
cannot use this command to replace an active enrolled employee's passkeys.
After account suspension or backup restore, enabled employees need fresh
invitations and replacement passkeys. Prior challenges and codes cannot
be resumed from backup. A requirement for company SSO is retained.

Select **Invitation or recovery code** on the sign-in screen to register a
passkey. An invitation or code is consumed when the device prompt opens,
even if you cancel. Recovery replaces all prior passkeys and recovery
codes only after a new credential passes verification. Use a different
device or remove the stale entry from the device's passkey manager first.
A code can never be used as a session token.

After recovery, the next authenticated request in an old tab returns you
to sign-in and clears any open editor or review. Sign in again and check
the current setting or task before repeating a change. The desk does not
resubmit pending edits when you sign in.

If the local recovery administrator loses all authenticators and codes, the
offline operator can run the existing `recovery-session` command with
`--administrator ADMIN_UUID --token-file /private/admin-recovery`.
For an enrolled administrator this produces a ten-minute replacement code,
not a bypass session. Use it with the same HTTPS origin. Unenrolled
administrators retain the previous bootstrap and recovery token flow.

Do not enroll a CLI-only administrator until separate operator access is
available. This implementation protects interactive Desk sign-ins; it does
not perform a WebAuthn ceremony in the terminal. It does not attest device
management, send external identity-change alerts or replace a provider's
MFA policy. Record emergency recovery decisions outside the recovered host.

## Check your own access

Open **My sign-ins > My access**. You do not need the Administration tab.
Expand a permission to see the role assigned directly to you or through
one of your groups, and the expiry of each assignment. Administrators
receive their local permissions through the company administrator role.
Expired or disabled assignments do not appear. If you lose group membership,
a separate direct role can still give you the same permission.

- **Granted** means you hold the local permission. The action still checks
  the relevant team, task, resource and other conditions when you use it.
- **Restricted** means a local role grants the permission, but a further
  requirement is missing. For example, **Export search history** also needs
  **Read search history** and exports enabled in **History settings**.
  Reading saved text is subject to current source access.
- **Not granted** means no active local role gives you that permission.
  Ask an administrator to check your assignment, membership and expiry.

Use **Refresh access** after changes. The time shown is when the server
checked your account. This view covers the nine local operator permissions
below. It does not enumerate access to individual teams, workers, knowledge
sources or connected apps. Independent identity proof appears separately:
it is a prerequisite for personal delegation and does not grant a worker
access by itself.

`GET /api/v1/local/my-access` accepts no parameters. It returns only the
signed-in account's `admin`, `independently_verified`, `checked_at` and
`permissions`. Each permission includes `granted`, `blocked_by`, the
number of active assignments (`source_count`) and up to five `sources`,
starting with assignments with no scheduled expiry and then the latest
expiries. A null `group` means a direct role. A stale explanation can
return 409; refresh the view. This snapshot cannot authorize an operation.

## Manage collection access

In **Knowledge**, choose a collection you own under **Search in** and
open **Collection access**. The first view lists existing grants. Choose
**Add people** to look up an employee or AI employee by name. Check the
team or role, especially if two people have the same name. You can expand
**Check account ID** before saving. Reading is the default. AI employees
cannot publish or delegate. For a connected source, collection access
does not replace the source application's own permissions or personal
consent.

Employees can find colleagues with a shared team and workers visible
to them in the directory. A company administrator who owns a collection
can look up enabled company accounts. If you already know the intended
recipient's exact ID, **Add by account ID** remains available. A profile
that is no longer visible appears without its private name on a previous
grant. You can still remove the grant.

Choose **Edit** to change permissions or set an end time, or **Remove**
to withdraw access. A changed directory selection or collection revision
requires a fresh review. If a save was interrupted, check current access
before repeating it.

### Hand over a published collection

Complete the handoff **before** closing the owner's account. A pending
offer leaves the original owner responsible. Only a collection published
in OpenEmployee can change hands this way. For a connected source, arrange
the change in the source application and review its connection separately.

1. As the owner, open **Knowledge > Search in**, choose the collection,
   and open **Collection access**. Find an existing human publisher with
   no scheduled end date. Check the name, team and account ID. A hidden
   directory entry, reader, temporary publisher or AI employee cannot take
   ownership.
2. Choose **Offer ownership**, review the effects, then choose **Offer
   ownership** to confirm. Stay signed in while the other person reviews
   it. There can be one open offer per collection. To withdraw it, choose
   **Review offer > Cancel offer**.
3. The publisher uses their own sign-in, opens **Knowledge > Search in**,
   chooses the same collection, opens **Collection ownership**, and
   chooses **Accept ownership** or **Decline**. They have at most 15
   minutes. A temporary employee session issued by an administrator
   cannot offer, accept, decline or cancel. Use a passkey or company
   sign-in; a local administrator can act only as themselves.
4. If the reply is lost, choose **Check handoff status** and **Refresh
   collection**. Confirm that the new owner can manage access before
   closing the old account. If the offer expired or either account,
   sign-in, collection access or selected directory entry changed, check
   current access before making a new offer. Restoring a backup ends open
   offers.

Acceptance removes the previous owner's access and revokes the publishing
keys they issued for this collection. The new owner should replace any
keys still needed for automatic publishing. Active passage precedence
decisions and automatic handbook term updates end. Submit pending
corrections for fresh review. Documents, history and other people's
independent grants remain. Personal app permissions, credentials and
consent never transfer. Declining or canceling leaves ownership unchanged.

**API.** `GET /api/v1/knowledge/collections/{id}/ownership` returns the
current `generation`, `owned`, `verified` and the caller's open `offer`
or null. Verification here is for company operations, independent of
personal source consent. Other publishers cannot see the offer.
Send `POST` to that path with `action: "offer"`, a fresh UUID in `id`,
the current `generation`, the publisher's principal UUID in `recipient`,
and their exact `selection` from the collection directory. For `accept`,
`decline` or `cancel`, send only `action`, the offer `id` and the offered
`generation`. Retry the identical request after a lost response. The
receipt includes `id`, `state`, `generation` and `expires_at`; acceptance
increments the collection generation once. A conflict requires fresh
review. An ended offer ID cannot be reused.

## When someone leaves

Company administrators can open **Administration > Employee accounts**.
Search by name or account ID and use the status
filter to find the right record. People with identical names have an
identifier beside their name. Check the full account ID before continuing.

1. Review the person's outstanding work with the responsible team. Closing
   an account preserves tasks, commitments, receipts and work history.
2. For an active **Local account**, check the confirmation and choose
   **Close account**. Cancel to leave the account active. Closure is
   permanent. It ends sign-ins, withdraws pending approvals, ends personal
   source delegations and blocks pending chat results. A send already
   attempted still needs its own confirmation.
3. Remove upstream access at the provider. OpenEmployee cannot end a
   session in another application. For **Managed separately**, use the
   originating directory or identity process. There is no local override.
4. For a returning employee use **Add employee**. The new local record
   needs its own sign-in setup, team access, app bindings and personal
   consent. Matching a former employee's name grants no access.

For the same person returning through a directory, review team assignments,
local group membership and custom roles separately. Disabling the account
removes all three. Old group and role edits require a refresh. A company
administrator can appoint a new team owner even if the former owner was
the only one. A separately approved direct requester entry can still let an
enabled employee ask for work. Review those entries before reactivation.
They do not grant team access or a reviewer's authority.

Recheck the employee's app identifiers before [linking chat again](chat-apps.md#connect-a-conversation).
Their external file invitations and outstanding email codes stop working.
The published file and other reviewers' independent invitations remain.
On a restored installation, refresh open reviews for groups, roles, chat
links and collection access. Check the restored assignments against the
current directory before allowing sign-in.

Disabling a person also ends their knowledge collection memberships and
their authority to manage existing collections and connected sources.
Reactivating the same directory account does not restore them. A current
collection owner can grant a returning reader access again. The reader
must repeat the search: the new grant cannot reopen the old evidence,
reuse a previous answer for a follow-up or reveal previously saved query
text. Query metadata follows the normal retention policy.

Schema 162 also ends personal review exceptions and removes their saved
reports and source revisions when consent is withdrawn, the employee
disconnects the personal source identity or the employee leaves. The
upgrade applies the same cleanup to earlier withdrawals. Reconnecting or
reactivating the employee cannot restore a report. A new review needs
new personal consent. A worker's independent source grant stays separate.

Departure leaves published records and other people's independent grants
in place. A publisher can still update the records they were authorized
to maintain. A historical owner ID does not let a returning owner issue
grants, and company administrators do not inherit the collection.
[Hand over a published collection](#hand-over-a-published-collection)
before disabling a sole owner; there is no automatic succession.
On upgrade, schema 122 also withdraws grants for disabled employees and
uses recorded directory departures to distinguish older grants from later
explicit grants. Review any departure predating the available records.

Schema 140 ends pending collection ownership offers. Accepted transfers
remain in place. Send a new offer after reviewing the recipient again.
For previously disabled accounts the upgrade removes older local group,
custom role and team assignments. It keeps later assignments when a full
group or role save or an explicit team appointment establishes them. It
requires fresh chat links for those accounts because older records do not
consistently record when an individual mapping was verified.

Only a company administrator sees the employee list and local lifecycle
revisions in `GET /api/v1/local/access`. For an active local record,
`PUT /api/v1/local/employees/{id}/departure` takes exactly
`expected_revision` (the current `local_revision` UUID) and
`confirm_name` (the exact stored name). After a timeout, reload the
directory before deciding what to do. A stale review cannot apply to
another account. On upgrade, only records with a prior local creation
event are eligible. A permission to create employees does not allow closure.

## Delegate a responsibility

1. Connect to the Work Desk as an administrator. In **Administration >
   Operator tools**, create any missing employee or team. Creation does not
   issue a session, add team members or make the creator an owner.
2. Open **Local groups**. Name a group, select employees and optionally
   select workers to whom they may assign tasks. Save the group. A requester
   sees their own shared results, not all of a worker's tasks.
3. In **Custom roles**, select individual employees and/or groups. Grant
   only the required operations, optionally supply a UTC expiration, and
   save. For example, a cost analyst needs **View company usage** alone.
   An employee who only needs to see search counts needs **View search
   analytics** alone. The employee can reconnect to refresh navigation.
4. To change a grant, select the existing record, review its assignments
   and save. Clear **Enabled** to suspend it. An expired role must receive
   a new expiration or have the date cleared before reactivation. Disabling
   one assignment leaves independent grants intact. Recheck all group and
   individual grants before concluding that an employee has no access.

You can remove a group member while a worker is reviewing another task.
You do not need to disconnect and reconnect the worker. If a scheduled
round loses its last authorized route, it stays on hold even after you
restore access. Review the schedule before resuming it.

| API permission | Allows |
| --- | --- |
| `create_employees` | Create employee records. |
| `create_teams` | Create teams. |
| `publish_roles` | Publish worker role packages in Role Studio. No deployment or tool grants. |
| `view_usage` | Read company model usage and budget status. No task details or budget edits. |
| `manage_rates` | Read and edit model rates. No company or seat budget changes. |
| `view_query_analytics` | Read daily company search counts and latency. |
| `read_query_history` | Read operational search records, subject to visibility settings. |
| `read_query_content` | Include eligible saved phrases in authorized history reads. |
| `export_queries` | Export readable records when the administrator enables exports. |

Under `/api/v1/local`, authenticated `GET /access` returns effective rights;
only administrators receive the assignment directory. Use a new UUID and
`expected_revision: 0` to create via `PUT /groups/{id}` or `PUT /roles/{id}`.
For edits, send the displayed revision and the complete replacement. Both
bodies require `label` and `enabled`. Groups take employee UUIDs in `members`
and seat UUIDs in `requester_seats`. Roles take UUIDs in `people` and
`groups`, a `permissions` array, and optional RFC 3339 `expires_at`.
On HTTP 409, reload and review the current record before retrying.

## Search history and retention

By default, search records store time, actor and collection references where
available, result count and latency. Operator reports hide actor identities.
No search phrases are captured and exports are disabled. Use
**Administration > History settings** to change these defaults.

Only active, manually published collections where the administrator can
publish are selectable. To save a single eligible phrase, select that
collection in **Knowledge**, enter the phrase, check **Save this search
phrase in history**, then select **Search**. Editing the phrase or submitting
clears the checkbox. As a client, check `GET /api/v1/local/query-options`
and opt in on the individual `POST /api/v1/knowledge/search` or
`POST /api/v1/knowledge/hybrid/search` using `X-OpenEmployee-Save-Query: 1`.
The server requires matching results within that collection and a single
source binding. Empty results, long phrases, suspected credentials, connected
sources, automatic searches and questions sent to **Ask** are excluded.

**Knowledge > Search history** shows your own activity. A saved phrase is
available only while the original binding and access to every cited passage
remain valid. To read it in an operator report, the viewer also needs source
access and both history and content permissions. Even administrators need
independent source access. Visibility settings apply to existing records.
Deselecting a collection removes its saved phrases. Shortening a retention
limit shortens existing lifetimes; lengthening it does not restore records
or extend already assigned deadlines.

Metadata has no automatic expiry by default. Set 1 to 3650 days, or leave
blank. Text defaults to seven days and accepts 1 to 90 days, capped by
metadata retention. Expired rows stop appearing immediately. The executor
removes expired rows in bounded batches; retain a running executor for
physical cleanup. Backups and files already exported have separate lifetimes.
Administrators use `GET` and `PUT /api/v1/local/query-policy`; send the
complete current record including its `revision`.

## Rate a search

In **Knowledge**, choose **Rate this search** above the results. Choose
**Helpful**, **Missing information**, **Not relevant** or **Out of date**.
With no results, only **Missing information** applies. Use **Search
history** to change a rating or choose **Clear rating**. Rating does not
opt into phrase capture, grant access, correct a document or train a
worker. It adds only a category and revision to the search record. They
expire with that record.

Keyword and hybrid responses include `X-OpenEmployee-Search-Id`. The
response body stays the same. Only the original authenticated employee
can update the record. Send `PUT /api/v1/knowledge/history/{id}/feedback`
with `{"revision":0,"rating":"helpful"}`. Other choices are `incomplete`,
`irrelevant`, `outdated` and `clear`. A successful update returns
`{"revision":1,"rating":"helpful"}`; clearing returns a null rating. Retrying
the last update is safe. On conflict, refresh `GET /api/v1/knowledge/history`
and use the row's current `feedback_revision` and optional `feedback`.

## Read an operational report

**Administration > Search activity** defaults to the last seven UTC days.
Choose up to 90 inclusive days. Daily P95 is the latency at or below which
95% of that day's searches finished. **Export page as JSON** fetches a
fresh authorized page, so changes since viewing can affect its contents.
It includes only fields the viewer can currently read.

**Search feedback** shows the latest ratings grouped by original search
date in UTC. Unrated searches are excluded from the ratings table. Daily
analytics include `rated`, `helpful`, `incomplete`, `irrelevant` and `outdated`.
Per-search operator records and exports do not include the employee's
rating. Analytics alone do not grant permission to view search history.

Use `GET /api/v1/local/analytics`, `/api/v1/local/queries` or
`/api/v1/local/queries/export` with optional `from` and `to` dates
(`YYYY-MM-DD`). For records and exports, repeat the same dates and pass
`next_before` as `before` for each subsequent page of up to 100 rows.
Every request rechecks access. This export is an operational snapshot;
Enterprise compliance delivery and managed retention are separate.
