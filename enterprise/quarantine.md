# Review a blocked request

When a source rule blocks an employee request, the task stays on
hold. For example, if a request includes a private reference, the person who
sent it can review a replacement such as "Check [redacted] with finance."
No one needs to weaken the rule for other tasks.

Masked previews, inbox messages and document excerpts hide the whole
span covered by overlapping rules. For example, if one rule masks
`ORDER` and another blocks `ORDER-123`, the reviewer sees `[redacted]`,
with no trailing digits. Opening a copy does not release the task.

1. A company administrator opens **Enterprise > Blocked requests**.
   Identify the review by its source, short reference, AI employee and time. Expand
   **Policy details** to compare the versions in effect when the request
   was blocked. The queue does not display the title, request, detector
   literal, or replacement text.
2. Select **Keep blocked** to end this review without changing the task,
   or choose an interval and select **Offer masked copy**. The requester
   must accept within that period. The offer also ends with the current
   license term. To cancel an outstanding offer, select **Withdraw offer**.
3. The original requester signs in with their own local passkey. If the
   offer came in after sign-in, reconnect. Open **Reviews**, then **Review
   masked request**. Check that the remaining instructions still make sense.
   **Cancel** dismisses the preview without changing the request. **Accept
   and retry** replaces only that revision and queues the task. An
   administrator-issued employee session cannot accept on their behalf.
   If the offer is withdrawn while this page is open, accepting the old
   copy clears it and returns focus to **Refresh requests**. Refresh to
   check which offers are still available.
4. The administrator can use **Decision history** to check the result.
   If a reply is lost, refresh before acting again. An accepted replacement
   means the task was queued, not that its outcome was verified.

## Inspect a blocked inbox message

An external sender is not an employee requester. For an incoming
Microsoft Graph or Gmail message blocked during planning, an administrator
can offer **one masked read** to a named owner or reviewer of the AI
employee's team. That person must have an active personal passkey.

1. Open **Enterprise > Blocked requests** and find **Inbox message**.
   Choose **Keep blocked**, or select **Choose reviewer**. Pick the
   reviewer, check the time limit and select **Offer one read**. The
   administrator sees no email text. **Withdraw offer** cancels an
   unread offer.
2. The named employee signs in with their own passkey, opens **Reviews**
   and selects **Open masked email**. The desk shows a masked subject and
   excerpt as plain text. It does not show a sender field, provider
   message ID or attachments. The sender remains unverified.
3. **Close message** clears the copy. A successful read consumes the
   offer, even if the connection drops before the browser displays it.
   Refresh the decision history to check the outcome. The underlying
   task stays on hold. This inspection cannot confirm a support case,
   approve a reply, change the original mail or authorize a model call.

The offer is limited to the original message, inbox binding, seat, team,
task revision, rules and reviewer enrollment. Changed access or policy,
a withdrawn binding, restore, an effective license change or expiry can
invalidate it. Reinstating membership or reconnecting a mailbox does not
revive an earlier offer. Blocked and redacted literals are removed before
the copy is filtered again under the unchanged rules. A copy with no
usable excerpt or another blocked value cannot be offered.

## Inspect a blocked document

When a source rule blocks the text of a document review, look for
**Document excerpt** in **Enterprise > Blocked requests**. Use
**Choose reviewer** to select a team owner or reviewer with an enrolled
passkey. **Offer one read** permits a single masked inspection. The
reviewer opens **Reviews > Open masked excerpt** and closes the excerpt
when finished. The administrator can withdraw an unopened offer.

The administrator does not see the filename, question or text in the
queue. The offer covers the original immutable revision. A newer upload
does not replace it. The reviewer must already have access to the task
and revision. The service rechecks the original document authorization,
file audience, reviewer appointment, source rules, policy and retention.
The service checks the stored file again after waiting to record the
inspection. If the bytes changed, the file is missing or access was
withdrawn, the reviewer receives no excerpt and no successful read is
recorded. A failed check does not extend the offer. The offer ends when
the read deadline, document permission, file retention or active term
expires, whichever comes first.

The desk receives only bounded, filtered plain text. It supplies no
download, preview or external link. The offer does not publish a draft,
rerun the model, write a report or make the task runnable. The original
source rule stays in force. Image-specialist work, mail attachments and
tasks with separate knowledge dependencies are outside this path.

## Employee request scope and expiry

This path covers plain-text requests from a verified employee submitted
directly, by Slack app mention or through a Teams intake route. Only a
block during non-replay planning opens a case. Report-only and flag rules
do not create a block. The original text is never approved for unmasked
use. The separate inbox inspection does not authorize a task revision.
Linked trackers, attachments, other chat providers and knowledge evidence
do not qualify for this release path.

Slack and Teams requests retain their original provider and reply route.
Only the employee's words can change. The replacement must pass both
`human.request` and the original `connection.<id>` rules (the connection
UUID without hyphens), leave a useful request and preserve the title and
source tag. The queue does not include external account, room or thread IDs.
The employee reviews the replacement privately in OpenEmployee. A reply
or button in chat cannot accept it. Acceptance does not send a message.

An offer grants no model, application, source or execution permission.
Acceptance rechecks the caller, original task, source rules, worker policy,
current model, reviewer, company controls and the right to revise the
request. A previous consequence can prevent revision. Normal planning
checks authority and spend again. A change to policy, a different license
term or a restored audit stream invalidates an outstanding offer. The
ordinary source rule stays in effect during an Enterprise lapse.

The employee, channel and connection must still map to the same seat.
Moving the account or channel away and back does not restore an old
offer. Removing an employee's named requester grant also ends pending
reviews for that employee and seat, even if an administrator grants it
again. For group-based access, check the result of the whole edit. A
rename or removal from one of two eligible groups leaves the other
route intact. Losing the last route ends pending and offered replacements;
rejoining later cannot restore them. If all routes are directory grants,
the latest of their current end times caps the review. Shortening that
window can move **Accept by** earlier. Renewing a grant cannot extend a
previous review. Check **Decision history** for **Scope changed** or
**Expired**, then submit fresh work as needed.

Opening a masked request checks the deadline again, including changes
while the preview is being recorded. If the interval has shortened, the
desk updates **Accept by**. It clears the open copies and returns focus
to **Refresh requests** at the earliest known cutoff on the page. The
desk cannot recall a copy already seen. A later change in access still
blocks acceptance even if the desk has not refreshed.

An administrator can withdraw an offer while a preview or acceptance
is waiting for audit storage. If the withdrawal commits first, no new
preview or replacement is delivered. An already completed acceptance
cannot be recalled by withdrawing its offer. After acceptance the planner
checks the route again before using the request. The worker also checks
before starting a model call, preparing an effect or dispatching an
approved write. A change after an external write starts still requires
the usual receipt or reconciliation.

## API and audit

Requests are relative to `/api/v1/enterprise/quarantine` and require an
active term. Lists return at most 25 rows, with `source` set to `direct`,
`slack`, `teams`, `mail` or `file`. Pass the returned `before` cursor for the next page.

| Request | Caller and effect |
| --- | --- |
| `GET` or `GET ?history=true` | Administrator: active reviews or past decisions. |
| `POST /{id}/decision` | Administrator: `{"action":"keep_blocked"}` or `{"action":"offer_mask","minutes":10}`. Use 1 to 30 whole minutes. |
| `POST /{id}/withdraw` | Administrator: send `{}` to cancel an offer. |
| `GET /mine` | Requester: list only their own active offers. |
| `POST /{id}/preview` | Requester: send `{}` to inspect the exact replacement. Use `expires_at` and `checked_at` from the final grant check; never extend an earlier cutoff. |
| `POST /{id}/accept` | Requester: send only `digest` and `task_revision` from the current preview. |
| `GET /mail/{id}/reviewers` | Administrator: eligible employees for this pending case. Continue with `?after=` and the returned cursor. |
| `POST /mail/{id}/decision` | Administrator: `{"action":"keep_blocked"}` or `{"action":"offer_read","reviewer_id":"<employee UUID>","minutes":10}`. Use 1 to 30 minutes, capped at the active term. |
| `POST /mail/{id}/withdraw` | Administrator: send `{}` to withdraw an offered inspection. |
| `POST /mail/{id}/read` | Named employee: send `{}` for one masked `message`, `expires_at` and `checked_at`. A second read is refused. |
| `GET /file/{id}/reviewers` | Administrator: eligible team reviewers for a document. Continue using `after`. |
| `POST /file/{id}/decision` | Administrator: use the same decision shape as mail. The offer cannot extend document permission or retention. |
| `POST /file/{id}/withdraw` | Administrator: send `{}` to cancel an outstanding document inspection. |
| `POST /file/{id}/read` | Named employee: send `{}` to receive one masked `excerpt`, `expires_at` and `checked_at`. |

The queue holds references, revisions, decisions and digests. It does not
store copies of the original or replacement text. The original task remains
subject to its own permissions. Successful review actions record the actor,
task and event in the Enterprise audit copy. Use the task and time to
correlate `quarantine.mask_offered`, `quarantine.mask_previewed`,
`quarantine.mask_accepted`, `quarantine.kept_blocked` and
`quarantine.mask_withdrawn` with the source detection and policy history.
For inbox cases, see [the mail event and receiver map](../docs/audit-coverage.md#blocked-inbox-messages).
The successful read or acceptance is task-scoped. Withdrawal is an
administrative decision on the offer, so it can commit while the task
read or revision is waiting. The withdrawal's local history identifies
the case; external audit receivers get the administrator and event,
without a task or case ID.

## Local verification

Run `cargo test --locked --manifest-path enterprise/Cargo.toml -- --include-ignored api::quarantine::`
against a disposable PostgreSQL cluster. The Teams cases start at the
trusted intake boundary and cover masking, role separation, source and
policy changes, exact thread preservation, and the Enterprise audit copy.
For a local signed Slack event, run `enterprise/tests/quarantine_browser.py`
with `--slack`, a disposable `oe-restore-fixture` build, Chrome and a private
output directory. Use `--postgres CONTAINER --postgres-socket` for an
isolated PostgreSQL Unix socket or specify its loopback `--port`.
Omit `--slack` for a direct request. Add `--withdraw` to either run to
exercise a withdrawal from a second window before the requester submits
the open copy. Alternatively use `--shorten` to exercise a synthetic
directory grant shortened between listing and preview. The fixture waits
for the real shortened deadline and checks the audit copy and held task.
Use a new directory for each run. Neither fixture contacts a real chat
workspace or invokes a model.

For a compiled [inbox exercise](tests/mail_quarantine_browser.py), use the
[private demonstration build](README.md#saml-20-sign-in), an isolated
PostgreSQL 16 fixture and a new private output directory. Use
`--postgres-socket` instead of `--port` for a network-disabled fixture
with a dedicated Unix socket:

```sh
python3 -B enterprise/tests/mail_quarantine_browser.py \
  --binary "$OE_TEST_TARGET/debug/openemployee" --browser "$OE_TEST_CHROME" \
  --postgres "$OE_TEST_POSTGRES" --port "$OE_TEST_PORT" \
  --directory "$OE_TEST_TMP/mail-review"
```

With this verifier, add `--demo-verifier` to the direct and Slack
exercises above. Never distribute either test build. At `eb3498e0`
all 17 Enterprise quarantine cases passed against PostgreSQL 16.12.
Chrome 155 exercised the Graph poller, content block and one-time
inspection plus the original direct and Slack workflows at 320, 375
and 1360 CSS pixels. The [Gmail cases](src/api/quarantine/tests/mail.rs)
start at the inbox page boundary. No real mailbox, live audit indexing,
attachment or model is covered by these exercises.

For file coverage run the same browser command with `--file` and a new
private directory. It uploads a private CSV through the real artifact
API, requests a document review and runs the executor until the source
rule holds it. The named reviewer receives only a masked plain-text
excerpt. Closing the panel clears the text; the file is still a draft,
the task is still waiting and no model was invoked.

The [file cases](src/api/quarantine/tests/files.rs) cover changed bytes
of equal length, a newer upload, reappointment, revocation, retention
expiry during the audit insert, concurrent inspection and withdrawal.
See [document audit events](../docs/audit-coverage.md#blocked-document-excerpts).
At `dd4f9e42`, all 23 quarantine cases passed against PostgreSQL 16.12,
including six file cases. Chrome 155 exercised both the CSV and Graph
fixtures at 320, 375 and 1360 CSS pixels.
