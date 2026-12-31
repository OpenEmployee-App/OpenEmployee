# Worker research and synchronized sources

For owner-confirmed source order in a local published collection, see
[governing passages](governing-passages.md).

A connection's scan account is for indexing. The employee who asks a question
and the worker who performs a task must each have their own authorized path.
A blueprinted role, a collection membership or an approval cannot substitute
for an upstream read. The worker does not inherit its manager's account.

For faster synchronization and immediate holds on access changes, configure
[signed change notifications](knowledge-notifications.md) for indexed sources.

1. In **Knowledge > Connected sources**, register the approved application
   endpoint and, for private indexing, a separate scan credential. Choose a
   collection with **Index with read-back**. Run the knowledge poller.
2. In **Worker research**, choose a worker and copy its principal ID. As the
   collection owner, open **Collection access** and add the principal with
   read access. Workers cannot publish to or delegate a collection.
3. For a private connection, the administrator who owns the source opens
   **Connected sources > Worker source accounts**, selects a worker, and
   enters a service account name, access credential and expiry. Do not use
   an employee's personal access. The credential is sealed with the local
   installation key. The account list never returns it. Anonymous sources
   do not ask for an account.
4. A team owner selects the current role duty and shared collections in
   **Worker research**. Save at a checkpoint. The role digest, current
   company controls, source connection, and both the collection and model
   data rules must permit the work. A new role version needs new settings.
5. As an employee, verify your own session and connect your own app account.
   Select the indexed collection, search, and check the returned source.
   **Ask** uses approved evidence. **Prepare assignment** copies an opaque
   citation, not credentials, into an ordinary task. Up to six distinct
   references are allowed. A revised assignment needs fresh checks.
6. Disconnect the worker account to revoke it before replacement. Previous
   source proofs stop working immediately. Earlier approvals cannot resume
   just because the replacement identity sees the same item. Disconnecting
   an employee's account is separate from revoking a worker's access.

### Check the purpose of a connection

In **Connected sources**, the source administrator can open **Connection
details** to see whether an indexing account is configured. An indexing
account does not enable worker actions or mailbox polling. Check the tool
grants and mailbox setup separately. Use the collection's **Sync status**
for the result of an actual scan.

Under **Worker source accounts**, select one worker. Check both rows:

| Row | What to check |
| --- | --- |
| Service account | **Configured** means an unexpired account is on file. If it expired, disconnect it before entering a replacement. |
| Worker research | **Collection selected** means at least one synchronized collection is shared, current and selected for this role. Otherwise, share a collection, select it in **Worker research**, resume it or wait for a fresh sync as indicated. |

The account can remain on file after its last share ends. It stays visible
to the source administrator for removal. A credential and a selection are
local settings, not proof that a provider will return an item. Signing in
with a personal account does not supply either setting.

For the administrator who owns the source,
`GET /api/v1/knowledge/sources/{connection}/workers` reports
`purpose: worker_research`, `account_state` (`configured`, `expired` or
`disconnected`) and `scope` (`selected`, `paused`, `refresh_required`,
`not_selected` or `unshared`). The response contains no credential or item
content. Reopen the section to check for changes.

## Private reviews and account changes

A worker can read the same item in two different ways. For ordinary research
it needs its own source account. For a private review it uses the consenting
employee's account, only for the agreed item, purpose, duty and duration.
The employee must verify their own session. An administrator-issued session
cannot authorize or open the private review.

Request a private review as a new task addressed to that worker. Keep
ordinary research, calculations and tool actions in separate tasks. A private
review cannot use the worker's account to fetch extra sources or perform an
action. If an older queued request combines these instructions, cancel it
and request a new private review with fresh consent.

Consent and model permissions are checked again before sending the private
document to the model. Withdrawing consent before dispatch blocks that call.
If it was already sent, OpenEmployee withholds the returned report.

For example, if a worker's service account is disconnected while you open
your private review of invoice 19, your report remains available if your own
account, consent and the worker's collection membership still permit it.
Replacing the service account requires a fresh worker read. Withdrawing your
personal consent blocks that review without taking away the worker's own
access. Ending the worker's collection membership stops both paths. Re-adding
either account or the membership does not revive an invalidated exception.

Starting with schema 162, withdrawing consent, disconnecting the personal
account or disabling the employee ends the associated task exception.
OpenEmployee clears the private report and its source revision, including
reports ready for delivery. A read already in progress cannot restore
them. The assignment and its history remain. To repeat the review, verify
the account, grant fresh consent and request a new read.

A task correction or retry cannot restart a private review. Its consent
belongs to one request revision. To change the purpose or item, submit a
new private review. Canceling the old request or replacing it with ordinary
work clears the old report and does not restore a spent one-use permission.

Finish or drain in-flight reads and upgrade all API servers and executors
together. Migration 141 preserves only currently valid worker membership
bindings. If an older worker account rotation already ended an exception,
the employee needs to authorize a new one.

## Recover a source registration

If the connection drops after **Register source**, select **Check registration**
in the same tab. That check only reads the result. If the save succeeded,
the desk opens the existing connection. If the source list could not load
after a confirmed save, **View connection** tries the list again.

When no registration was found, review the restored fields and re-enter the
index credential if used before submitting again. The tab keeps the same
request ID. After a reload or sign-out, check **Connected sources** before
starting a new registration. Do not register a replacement just because
the original is unavailable.

API clients can send one nonzero UUID as `Idempotency-Key` on
`POST /api/v1/knowledge/sources`. Reuse it only for that exact request.
The same administrator can check
`GET /api/v1/knowledge/source-registrations/{request_id}` for the connection
ID; `{"id":null}` means no committed receipt was found. The check cannot
rule out a delayed request reaching the server later. A changed submission,
lost ownership, or a disabled or removed connection conflicts (409). A
non-administrator cannot check a registration. Older clients without a key
still create a new registration on each submission. Upgrade all API
replicas through migration 134 before relying on registration recovery.

## Check an employee answer with another model

In **Knowledge**, open **Ask AI**, choose **Answer with**, enable **Check
claims against quotes**, and choose **Check with**. The default reuses the answer
model. A different profile can review the question, numbered claims and
their exact quotes without receiving the complete passages. Changing the
answer model clears the review selection. A reviewer can withhold a draft;
it cannot replace a claim or perform an action.

After the answer arrives, the collection, model and review choice stay
above the answer with a cost preview for the next question. Choose **Edit**
to change those settings, then **Done**. This makes no model call.
Clear **Use evidence from the last answer** to start a separate question.
Publishing, file import and collection access appear below the result
for people who can use them.

Both profiles must be authorized for every original input, including
uncited records and their connected sources. The same team applies to
both. The application checks the selected reviewer before drafting. A
nonempty draft requires a separate reservation and fresh access check
before review. An unavailable reviewer, an expired session or a withdrawn
source blocks the answer. No second call is made for an empty draft.
Selecting another profile does not establish that the two endpoints
use different underlying models.

For `POST /api/v1/knowledge/ask`, send the ordinary question and optional
review settings. Use a new request ID for each new question. Omit
`check_profile` to use the answer profile for review.

```json
{
  "request_id": "0dca57b9-0265-41fb-b257-e4ed529de31f",
  "profile": "94565cb5-ff2c-4740-9c64-80c3c44c35b6",
  "question": "Who must approve a renewal?",
  "check_support": true,
  "check_premise": true,
  "check_profile": "3c587a75-8655-46ea-90e6-5604d7335e5e"
}
```

Select **Also check the question’s assumptions** to require the reviewer
to check each premise separately from its answer. For example, an order
date does not establish when the goods arrived. The optional
`check_premise` flag requires `check_support: true` and uses the same
review call. Missing or malformed decisions fail the request. A model
review cannot authorize an action or verify a real-world outcome.

When the reviewer declines any claim the response has `support_checked:
true`, `insufficient: true` and an empty `claims` list. The evidence reference
is still scoped to the employee. Open the original before relying on an
answer for a consequential decision.

## Verification and limits

The service asks the index for candidate IDs and reads the exact items again
under the reader's identity. It compares the collection, item, revision and
digest of normalized content including the title and fields. A restricted
or changed result grants no access to the indexed copy. Verification lasts
at most five minutes from the start of a read. A later check invalidates
its predecessor before network I/O. A late response cannot revive a denial.

Reading the same item directly or through a personal delegation also
suspends the employee's previous search proof. Only a matching read can
restore that proof, with its original expiry. A changed item can be read
live, but the earlier citation is withheld. A failed or interrupted read
leaves the old proof unavailable. After access returns, select that
synchronized collection and search again, or use its lookup API.
Synchronize first if the record changed. Other readers keep their
own independent checks.

For a private source, the newest read for that employee, app account,
collection and item takes precedence, including across tasks. This also
applies to live-only items and employees who have never searched the index.
If the provider denies a newer read, an older delayed response cannot
deliver the report. Request a fresh read after access returns. A different
item or a different reader has a separate check.

Migration 142 stores only an opaque digest, a request ID and a five-minute
deadline for ordering concurrent checks. It stores no document text or item
names. Completed checks are consumed once. Abandoned checks expire and are
cleaned up in batches on subsequent reads. Backups omit these pending rows,
and restore discards them.

When a lookup spans several items, the final response includes only
revisions still readable by the requester. A denial during a later
provider call can therefore remove an earlier match from the same batch.

A provider search can also report a changed item before the next index
scan. A differing hit withdraws that reader's old indexed proof. A
provider search cannot grant access to the index, and a missing search
hit is not a deletion. Only a completed scan can mark an item absent.
If the item later returns with identical content, every reader must
verify it again. A read started before removal cannot restore access.
When the collection's reader list changes during a scan, a pending
page cannot commit under the old permissions. The poller can retry from
the last committed cursor without waiting for the discarded lease.
Provider retry deadlines still apply.

Direct employee reads require independently verified identity for private
sources. The current proof is also checked during citation resolution,
model use, review and delivery. Service-account checks are bound to the
current seat and task lease, and the executor rechecks dependencies after
model calls and on resume. If a required record can no longer be confirmed,
hold for review and inspect the source and permissions before restarting.

The worker searches locally. The connector receives an item ID, not the
employee's question or other indexed text. Each lookup considers up to
eight new upstream candidates. Rechecks, retries and denials consume a
persisted ceiling of 96 upstream reads per task revision and policy, or
384 with deep research. Other configured task and processor limits still
apply. Live-only connectors are not made persistent by this workflow.
For a personal exception use the separate verified private review flow.

For a research brief, initial selection combines the title with the
permitted question. It checks up to 16 different number-bearing references
such as `SHIP-785` against exact source IDs, even in a long question. A
question of at most 512 bytes after spacing is normalized also contributes
text matches. Synchronized sources require an indexed ID or full-term
match before read-back. Repeating a reference does not add another read.
The initial lookup produces one metadata receipt for the combined matches
and leaves the worker's deliberate searches available. The small case file,
if requested and used, still costs one search. Assigned records and kept
sources come first. Redaction of the question suppresses automatic title
and question matching. A procedure watch uses only its pinned procedure;
a reviewed calculation keeps its own required evidence.

Authenticated management endpoints under `/api/v1/knowledge`:

- `GET /sources/{connection}/workers` lists worker names, principal IDs and
  any bound identity ID and expiry for that source owner.
- `POST /sources/{connection}/bind` takes `principal_id`, `subject`,
  `credential` and a UTC `expires_at`. Rotate with
  `DELETE /identities/{id}` and a new binding.
- `POST /collections/{collection}/lookup` takes a `query`, performs upstream
  read-back, and returns current items. Use `POST /search` with
  `collection_id` to obtain citations for the checked records.
- `GET /seats/{seat}/research` returns the role version, duties and visible
  collections. PUT the returned `revision` and `role_digest` with a
  `policy` containing `duty`, `collections`, `deep` and optionally
  `brief_reply_tokens` (1024, 4096 or 8192), or null to disable research.
  Omission means 1,024 tokens per brief call. Existing policies with
  `longer_brief_replies: true` retain 4,096 tokens. Do not combine that
  flag with a numeric limit. The setting does not enable deeper search
  or enlarge the company budget. The executor's configured research
  timeout applies to the primary reply. The independent evidence check
  has its own shorter window within the same lease. The provider may
  still charge for replies that arrive after a timeout.
  Optional `policy.direct_brief_replies: true` asks a compatible endpoint
  for `reasoning_effort: "none"` on brief lookups and findings only.
  It defaults to off. The separate quantity review always retains the
  model's usual behavior. A rejected request is not resent in another mode.
  Optional `policy.guided_brief_replies: true` selects **Guide the format of
  research replies** independently. The worker's endpoint must support
  strict JSON schemas, including nested alternatives and nullable values.
  Only available lookups, a private draft and a request for help can be
  offered. Numbered slots keep custom field names, questions and record
  text out of the schema. The authorized model still receives those
  details in its normal messages. This setting is off by default and
  never applies to the separate quantity review.
  Optional `policy.review_packet_findings: true` requires one extra metered call
  to the same model before accepting an eligible small case-file draft. Select
  direct answers, guided replies and the 8,192-token limit first. Requesters
  select **Assess a small case file** under **Research goal** in Work Desk.
  Choosing **Read a small case file first** on a draft or reconciliation
  alone does not request this extra call. The option
  applies to a complete, unfiltered published packet of up to eight requested
  fields without a prescribed purpose, derived fields or explicit support
  checks. Other assignments retain their existing review paths. Both calls
  share the original lease, source permissions, deadline and spending limits.
  If the second call cannot run or cannot produce a valid reply, the first
  draft is not accepted. A second model reading cannot clear an escalation,
  authorize an action or replace human review.

If a draft is rejected, the reviewer sees a fixed reason such as an invalid
decision or missing citations. A retry requires reviewer access and uses
fresh evidence. The worker receives the reason, not the rejected text.

This covers synchronized sources with read-back support. The GitHub Issues
protocol, identity separation, revocation and application UI were exercised
with synthetic records and a loopback provider, not a live company tenant.
