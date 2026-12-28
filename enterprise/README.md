# Official OpenEmployee build

Enterprise is a separate workspace. The Core workspace does not resolve or
compile it. An official installation uses this binary for the same Core
commands, with Enterprise routes enabled by an offline entitlement.

Build through the authorized distribution pipeline with the issuer's public
key (32 raw Ed25519 bytes, base64url without padding):

```sh
cargo build --release --locked --manifest-path enterprise/Cargo.toml
```

Set `OPENEMPLOYEE_ENTITLEMENT_PUBLIC_KEY` at build time. The optional
`OPENEMPLOYEE_ENTITLEMENT_KEY_ID` defaults to `sourcehat-1`. The signing
key and issuer tooling live outside the installation. A build without a
verification key still runs Core and cannot activate Enterprise. This
repository contains no production issuer key.

The official image carries `LICENSE` for Core, `LICENSE-MIT` for the listed
developer materials, and `ENTERPRISE-LICENSE` for the paid implementation
under `/usr/share/doc/openemployee/`. Keep the bundled Rust library and
DM Sans notices with each installer. MCP
Capital LLC, doing business as OpenEmployee, is the commercial entity.
The v1 protocol issuer remains `sourcehat`; it is independent of the
seller's name. Match the verification key and key identifier to the
authorized issuer for the distribution.

Use `openemployee license verifier` to check which **public** verifier is
compiled into a previously authenticated executable. It needs no database
and prints the protocol, key identifier and SHA-256 of the 32 public key
bytes. It fails when there is no configured verifier. This is independent
of a company's activation status.

Release operators can compare this output against the issuer's two-field
public settings and the independently authenticated build record:

```sh
python3 -B enterprise/check_verifier.py \
  --executable "$APP_BINARY" --executable-sha256 "$TRUSTED_BINARY_SHA256" \
  --descriptor "$PUBLIC_VERIFIER" --revision "$REVIEWED_COMMIT" \
  --build-record "$VERIFIED_BUILD_RECORD"
```

Supply only `application-verifier.json`, never a signing configuration.
The record must bind `product_revision`, `executable_sha256`,
`entitlement_key_id` and `entitlement_public_key_sha256`. Use
`--rehearsal` instead of the last two options to compare a private test
executable without a release record. That result always reports
`build_record_compared: false`. This check cannot establish the origin of
the record, a package signature, the runtime image identity or whether a
live issuer can sign a term. Verify each independently before release.

After company bootstrap, `openemployee license status` displays the
organization ID. Import a signed JWS file with `openemployee license import
/path/to/key` or through the authenticated administrator API. A future
renewal appears as pending and leaves the effective grant in place. The
issuer controls the validity interval independently of billing cadence.

If a new installation receives the renewal first, import the current
paid file as well. It must belong to the same organization and license,
immediately precede the pending revision, end exactly when that revision
starts and conflict with no other installed term. Choose **Refresh license**
and check both dates. A pending term alone does not permit access today.
If a correction superseded the original file, request the current file
from the order owner. Reinstalling an old term cannot undo a correction.
Changing seat quantity does not alter signed dates. Cancellation stops
future billing, not validity of an already issued offline file.

Company administrators can also open **Enterprise** in the Work Desk.
Check the organization ID, choose the signed file and click **Import license**.
The panel shows the current and next periods separately in UTC. Importing
a bad file leaves the current grant in place. Use **Refresh license** after
a CLI import. The panel rechecks the server at a term boundary; access
decisions always use the server's current grant.

If the reply is lost, the Work Desk checks the current license once. It
does not resend your file. **Import not confirmed** means the displayed
periods are the latest server state, not a receipt for your upload.
Another administrator may have changed the license. Compare the current
and pending periods and revisions before selecting a file again. If that
check fails, choose **Refresh license** to restore the view and reenable
imports. If your sign-in ended, reconnect first.

The Work Desk and administrator API record [license decisions](../docs/audit-coverage.md#license-administration)
locally, including refused and duplicate uploads. Records contain no signed
file, organization or license identifier, validity dates or seat counts.
If another decision has the license locked, refresh and retry the import.
If audit storage fails, the web request cannot change the license. An
authorized operator can still use the local CLI to recover the installation.
Renewal does not resume paused employees or clear a restore review.

Release qualification includes installed upgrades, expiry, renewal, local
recovery and audit delivery with disposable packages and a test-only verifier.
Customer-facing release evidence is maintained with the signed distribution,
not in this source tree.

## Production seat coverage

After bootstrap, a company administrator can read
`GET /api/v1/enterprise/seat-coverage` for a current installation-wide count.
The same object appears as `seat_coverage` in the administrator license
status and import responses and in `openemployee license status` and
`openemployee license import`. It remains available without an active
entitlement so an administrator can plan coverage or renew a license.

`configured_production` counts each configured supervised or autonomous
AI employee once, across all teams. **Paused employees count**, including
seats awaiting initial release approval. Hiding a seat from the directory,
stopping its workspace or having no recent work does not change coverage.
Retirement disables the agent and removes it from the count. Restoring it
counts it again, even before it resumes.

In **AI employees**, choose **Manage** then **Retire** and verify the
employee's name. The **Retired** filter shows the employees you can check
for [paused restoration](../deploy/README.md#retire-and-restore-an-employee).
No workspace host is needed for an employee that only uses app connections.
Update the subscription separately with the billing owner.

- `supervised` and `autonomous` add up to `configured_production`.
  `paused_production` is a subset, never an extra charge.
- `excluded_replay` and `excluded_shadow` count enabled test seats.
  `excluded_retired` counts disabled seat agents once, regardless of mode.
  Use the configured mode to distinguish tests; a seat named "test" in a
  production mode still counts.
- Drafts, published role definitions, personal assistants and human
  accounts are not production seats. Human operators are unlimited.
- `organization_id` and `observed_at` identify the local installation and
  the UTC time of the database snapshot. No seat or person details are
  returned. Refresh the count after a deployment or retirement.

This is an observed population for contractual coverage. It does not
apply a purchase minimum, calculate an invoice, enforce a seat limit or
modify signed entitlements. It is separate from the daily installation
activity report, which uses a different population and has no new fields.

## Appearance and white-labeling

With an active license, an administrator can open **Enterprise** >
**Appearance and white-labeling** to publish a company name, short mark
or local PNG logo, contrasting theme colors, HTTPS help link and notices.
Choose whether to show product attribution. The Work Desk includes the
sign-in screen. Shared-file pages use a distinct heading and notice; their
email verification requirement stays fixed. Treat every field as public.
Publishing does not change login methods, packaging, issuer or notices in
the distribution.

The desk tab shows the current workspace section and the published name.
The sign-in, shared-file and connected-account return pages use their own
titles. A published PNG is also the tab icon. Task names, private search
terms and file recipients do not enter these titles. The two account return
pages keep the original success or failure instructions. They never
authorize an account, run a script or carry provider callback parameters.

The optional attribution setting controls the product credit in these
page headers. Third-party notices, license information and application
identifiers remain intact. The configured email relay still receives only
the recipient, code, expiration and verification purpose; use the relay's
own template to style the email. Updating a logo or label does not rename
a registered app, change a chat command or modify a file's contents.

Use a static PNG up to 64 KiB and 512 x 512 pixels. The server decodes
and re-encodes a single frame, stripping metadata. Remote logos, scripts,
HTML templates and custom CSS are not accepted. Choose a dark primary
and light highlight with at least 4.5:1 contrast. The editor previews the
colors and mark; open the desk and a shared link in new tabs to check
the published version without interrupting the current session.

`GET /api/v1/enterprise/appearance` returns the current revision and
appearance to an authorized admin. POST the edited `appearance` with
`expected_revision`; a stale edit returns 409. Use null to restore the
standard appearance. License expiry disables changes and returns standard
pages on subsequent requests while retaining the configuration. A valid
renewal brings back the saved settings automatically. A page already open
in a browser keeps its rendered text until navigation or refresh.

## Shared role interviews

Start an interview in Role Studio. Under **Shared role interviews**, refresh
the list and open the matching session. Its original editor can choose a
team member or enter another enabled employee's ID. The picker shows up to
100 available teammates. Set a permission and a duration from 1 minute to
30 days. New invitations end no later than the current entitlement's
grant cutoff. The employee opens the same panel under their own account.
No team membership or app grant is added.
Each invitee must already have every selected collection and every source
the interview used, including evidence absent from the displayed answers.
Losing and regaining source access requires a fresh invitation. After an
invitation is replaced, reopen the interview before saving. The old tab
cannot use the new invitation, even for the same person and permission.
If either the original editor or a participant leaves and returns, remove
the old invitation and invite that person again. A reviewer with an old
identity counts as unavailable until removed. Their earlier approval cannot
authorize publication. This also applies to invitations saved before the
application recorded both identity revisions. Upgrade all API replicas
together before relying on this check.

Restoring a backup ends all outstanding interview invitations, including
question-only access. The editor keeps the workbook and its history.
Confirm the current participants and invite them again. Earlier approval
records stay in the history; they cannot publish a restored draft.

- For a temporary teacher, choose **Subject expert (selected topics)**.
  Check at least one topic. For example, select **Outputs** for the
  registrar who knows what belongs on a return slip. That expert can edit
  the outputs answer or its handbook guidance. They cannot change the
  other topics, mark a gap resolved, approve a draft or publish a role.
  Under **What they can see**, choose **Whole interview** or **Selected
  questions and answers only**. The first option includes the brief,
  discussion and draft. The second shares only the assigned questions
  and their confirmed answers, with no access to the handbook.
- A co-author can answer pending questions and correct earlier decisions.
  A correction drops dependent rounds and the draft. The original editor
  runs research and drafting in Role Studio.
- Under **Review the role, handbook and scenarios**, an editor or co-author
  can revise one operating entry without regenerating the role. This clears
  that line's old citations and the prior exercise result. The workbook
  retains its source restrictions. The original editor can resolve one
  listed gap with a change to the corresponding guidance. Use **Decisions**
  to change authority, budget or qualification answers and draft again.
- An independent reviewer can request changes or approve the exact current
  draft. Prior contributors cannot review their own work. A new version or
  replacement invitation needs fresh approval.
- The editor, if already a company administrator, or an invited administrator
  with publisher access may publish a gap-free draft once every active
  reviewer has approved and at least one independent review exists.
  The server checks reviews again before the publication commits. If the
  last approval expires while the role is being saved, no version enters
  the library. Publication grants no app access and starts no seat.
  Release signoff, replay and activation remain separate.

Use **Refresh version** to check for changes by another participant. The
publication panel counts only active invitations and current reviews,
including requests for changes. A contributor cannot approve the result.
After a change, even one that leaves the role digest unchanged, the revised
workbook needs new approval. A publisher should inspect the exact draft,
outcome checks and scenarios before selecting **Publish reviewed version**.

Use `GET /api/v1/enterprise/interviews` for the most recent 100 session IDs
and `GET /api/v1/enterprise/interviews/{id}` for the workbook, participant
permissions, evidence and recent review history. POST to the same session
with `revision`, a fresh UUID `request_id` and a tagged `action` (`invite`,
`revoke`, `answer`, `revise`, `review` or `publish`). For example,
`{"kind":"revise","entry":2,"guidance":"Record the return receipt.","resolve_gap":0}`
changes the third entry and resolves the first gap. Omit `resolve_gap`
for an ordinary correction. Invited participants must also send the
`invitation_id` from the open workbook alongside `revision`. Editors
omit it or send null. Only the participant's own invitation ID is returned to a
guest. A missing or replaced invitation ID, duplicate request or competing
edit returns 409. Select **Open latest version** and review what was
saved before making another change. Never retry an old decision under
a replacement invitation. After withdrawal or expiry, the interview
returns 404 to the former participant. If the original sign-in ends while
the request waits, the server returns 401 and discards the pending change.
Sign in again and check the current version. The owner can revoke
an invitation even when the original sources have become unavailable;
use **Remove access without opening this interview** on the list. Guests
see only their own invitation ID there. Only the editor sees the other
invitations and session revision on the list. The open view clears at
the earlier of the server's invitation and entitlement deadlines. The server
rechecks access on each request. License lapse disables shared access
without deleting the interview.

### Invite a subject expert

Use this action with the current session revision and a fresh request ID
to limit both visibility and editing:

```json
{
  "kind": "invite",
  "permission": "question_expert",
  "participant": "183b168f-13bb-40f2-aa17-b22ba57469c7",
  "minutes": 90,
  "topics": ["outputs", "exceptions"]
}
```

Choose distinct values from `responsibilities`, `outputs`, `recurrence`,
`dependencies`, `relationships`, `communication`, `exceptions` and
`escalation`. Authority, budget and qualification are excluded. Missing,
empty, repeated or unknown topics are invalid; do not supply topics for
the other invitation permissions. Only the original editor can invite
or revoke. To change the choice, revoke the old invitation and send a new
one. A change to either the expert's or editor's identity revision ends
the expert's access. Revoke the old record before inviting again.

| Permission | Read access | Edit access |
| --- | --- | --- |
| `question_expert` | `selected_questions`: standard questions for the invited topics and any confirmed answer to those questions. | Assigned answers only. |
| `subject_expert` | `whole_interview`: existing full-workbook visibility, including sources and the draft. | Assigned answers and matching draft handbook entries. |

Existing invitations retain their original visibility. To narrow one,
revoke it and issue a new invitation. The desk clears an earlier view
when a refresh detects the replacement. This cannot retract information
the person already read. Both permissions require independent source
access and use the same identity, expiry and revision checks.

The question-only response has `questions` instead of `workbook`. Each
row contains `topic`, the standard `question`, a nullable `answer`,
`pending` and `correctable`. A model's suggested question or answer can
quote company records, so neither is sent. This response omits the
interview title, other decisions, references, evidence, history,
review notes, publication information, drafts, handbook and participant
list. A question not yet open for editing has no input control.
The expert sees the confirmed text of each selected answer in full.
Only choose topics whose answers the expert should be able to read.

The whole-interview expert's open view includes `topics`, `correctable_topics`
and `access_until`. **Save assigned answers** confirms only the invited topics
in the pending round. Submit all assigned questions in that round together.
Unassigned recommendations and citations stay pending. A mixed submission
containing an unassigned answer fails in full. A recorded answer can be
corrected only when that correction leaves the other decisions intact and
there is no open round, draft or exercise to discard. Otherwise, ask the
editor. A whole-interview expert can revise a matching handbook entry on
an unpublished draft, subject to a new independent review. Earlier contributions still count if
the teacher later receives a reviewer invitation.

The [compiled desk check](tests/shared_route_browser.py) accepts
`--socket` for a disposable, network-disabled PostgreSQL fixture. Use the
same installed-recovery test verifier and private socket setup as the
[repeating campaign check](access-reviews.md#local-verification), a new
`--directory` outside the checkout, and optional `--screenshots`.
It exercises both visibility settings, including a narrower replacement
while the broader interview is still open, topic-limited correction,
withdrawal, re-invitation and version conflicts at three viewport widths.
The SQLx cases also cover partial rounds, retired identities and rejected
edits outside the stored handbook topic.

## Supervision

A company administrator with an active entitlement can retrieve
`GET /api/v1/enterprise/supervision`. Each inspection records the actor,
scope and returned seat IDs. The snapshot counts tasks, open promises,
overdue promises, pending release signoffs and actions needing
reconciliation. It omits private task content, outcomes, drafts and evidence.
Disabled or paused seats still appear with any unfinished work.

Open **Workforce supervision** in the same panel to load a snapshot.
Choose **Needs attention** to focus the seat list while keeping the company
totals visible. **Refresh snapshot** reads the latest state. Each read is
recorded. The list closes when switching identities or losing entitlement.

Use `team=TEAM_UUID` for a single team's counts, `attention=true` for rows
with late promises, approvals, unsettled effects or release signoff, and
`limit=50` (maximum 100). Pass `next_before` as `before` to continue.
Totals cover the entire selected team or company, independent of the page
and attention filter. Each request has its own `as_of` observation time.

### Reports and alerts

In **Enterprise > Reports and alerts**, select **Entire company** or one
team. Each scope has its own schedule and private history. Only current
company administrators with an active entitlement can see or change
them. These are current counts of overdue promises, tasks awaiting
approval and tasks that need reconciliation. A team selection includes
only seats belonging to that team, including paused and disabled seats.
A report contains no seat or employee name, task text, source evidence,
recipient information or model output.

1. Choose daily or a day of the week and a time in **UTC**. Set a positive
   alert level for each count you care about. Blank turns that alert off.
2. Keep **Work Desk only** for local delivery. To send a copy outside
   OpenEmployee, select an existing, approved audit destination by its
   exact ID. Review who can read the destination before sharing. The
   receiver must accept these additional events. The API must have the
   operator credential key; use the same configuration on every replica.
3. Choose **Review schedule**, check the scope, time, levels and receiver,
   then **Save schedule**. **Refresh reports** after the first check. The
   signed-in administrator takes ownership of the schedule. Changes
   require a current revision. If a response is lost, refresh before
   repeating a submission.
4. Check the report history for threshold crossings, recoveries and the
   receiver status. **Pause schedule** stops future checks. To resume,
   review and save the schedule again. Saving any revision also withholds
   pending copies for the previous revision, including retries. A send
   already in progress may have reached its receiver.

The API runs the scheduler automatically. It checks for due work every ten
seconds, up to 64 schedules per pass per replica. Each new revision records
one opening report. With alerts enabled it samples about once a minute and
reports changes across the selected levels, including when a count returns
below a threshold. A continuing condition does not generate repeated alerts.
A scheduled report and alert on the same check produce one record. Changes
between observations can be missed. After an outage one current snapshot
shows how many intervals were due, never reconstructed historical counts.

Expiry stops new reports, access to the reports and external delivery.
The database keeps settings, next checks and outstanding copies. Renewal
resumes eligible work. Disabling the authorizing administrator or receiver
pauses the schedule; re-enabling an account does not resume it. A restore
pauses all schedules and withholds pending copies. Review each scope before
resuming. Local report history survives these changes.

An approved receiver gets a separate event of type
`openemployee.supervision.v1` with a team UUID (null for the whole
company), observation time, first missed or scheduled time, intervals
covered, counts and threshold transitions. HTTPS uses the existing bearer
format with `id` and `event`. Splunk uses `openemployee:supervision` as the
sourcetype and `event_id` and `record` in the HEC event. Deduplicate on
`supervision:REPORT_UUID`, also in the idempotency header. The API handles
this opt-in queue independently of the audit sender and audit cursor.
In-flight attempts hold a 30-second destination lease, never a database
connection during network I/O. Retries use the same ID and wait 30 seconds
to one hour, honoring longer receiver delays up to one hour. The oldest
unconfirmed copy for a schedule holds back newer copies. Acceptance is
receipt by the configured endpoint, not proof a person read the report.

Use `GET /api/v1/enterprise/supervision/reports/teams` for team choices,
with `next_after` as `after` on later pages. For the rule and recent
reports, `GET /api/v1/enterprise/supervision/reports/TEAM_UUID` or use the
literal `company` in place of the UUID. Pass `next_before` as `before` for
history. To create or replace a schedule, PUT to that same scope. Use
revision 0 to create, then the revision just read. For example:

```json
{"revision":0,"enabled":true,"minute_utc":540,"weekday":1,
 "overdue":1,"approvals":5,"uncertain":1,"destination":null}
```

This schedules Mondays at 09:00 UTC. Weekdays are Monday 1 through
Sunday 7; use null for daily. Use null for disabled alerts or set a
threshold from 1 through 1,000,000. A non-null destination must be the
ID of an enabled receiver and requires the API credential key. To pause,
resubmit the last confirmed settings with `enabled:false`.

### Managed audit retention

A company administrator with active Enterprise can open **Audit retention
and holds**. The first installation copies the existing audit fields from
operational history. New events are captured in the same PostgreSQL
transaction as the source event. Only the approved metadata is included:
actor and optional task IDs, event name, sequence and UTC time, plus a
stable event UUID, stream epoch, category and recording time. No free-form
history detail, prompts, credentials or attachment data are copied. The
underlying Core history still supports tasks, diagnostics and receipts.

**Retention periods.** Keep fields blank to retain indefinitely (the
default). Enter 1 to 36,500 days for the categories to expire. A day is
24 hours after the event time, including for imported events. Events with
a task belong to **Task activity**. Of the remainder, identity, OIDC, SCIM
and employee-session issuance events belong to **Identity**; all others go
to **Company activity**. Use the policy reference for a change ticket or
legal basis identifier. Use only letters, digits, dots, dashes, underscores
and slashes, at most 64 characters. Do not put sensitive facts in a reference.

Review and save the complete replacement policy. The API starts cleanup
after one hour and checks hourly thereafter. It processes at most 500
eligible records per transaction, with a new check after 15 seconds for a
full batch. An inactive license, suspended policy owner or pending restore
review prevents cleanup. A current administrator may assume responsibility
by reviewing and saving the policy again. Changing a period never recovers
an expired record.

**Preserve evidence.** Under **Find event numbers**, choose an event or a
range from the audit export. The picker opens only for licensed company
administrators and every read is logged. Both endpoints are included. The
last number cannot be later than the latest committed event. Optionally
restrict the range by category and exact actor or task UUID. All selected
conditions must match. A case reference is required. The server refuses a
scope that matches no retained events. If another event commits late in
the same range while the hold remains active, the same conditions preserve
it. The hold does not grant access to the original task or connected app.

**Release.** Open **Active holds**, select **Review release** and check the
scope and current count. Enter the reference for release authority and
confirm before the displayed UTC deadline, in the same administrator
session. A review lasts at most five minutes and ends at license expiry
if that comes first. A change to the hold register, matching count,
policy, session or active license revision invalidates the review.
Installing a future renewal does not invalidate it until the new term
takes effect. If a license import overlaps confirmation, refresh and
review the hold again. A release does not override another hold, delete a record by
itself or abandon outstanding deliveries. Review the register under
**Released holds**. The register, references and receiver receipts have
separate lifetimes from the event copies.

When upgrading, stop older Enterprise API replicas before processing
releases. The upgrade discards pending confirmations that predate license
binding. It preserves active holds, released holds and their evidence.

**Delivery and recovery.** Cleanup requires an acceptance receipt from
every applicable receiver, including a temporarily disabled one. An
unconfirmed attempt never qualifies. With no applicable receiver, a
record can expire under the approved retention policy alone. Expired
audit copies retain their sequence and retirement time but no event
payload. The projection is never repopulated from Core history after
expiration. This is logical deletion from the audit projection; maintain
separate procedures for original sources, backups, exports, replicas
and downstream receivers.

When restoring an installation with this register, the restored database
requires a fresh review. Export, forwarding, hold release and cleanup
remain stopped. The restored administrator must check changes since the
snapshot, including later holds, required deletions, recipient permissions
and delivery gaps. Reapply necessary holds before resuming. A backup by
itself cannot establish changes after its capture. If records still need
remediation, leave the review pending. **Review resumption** requires an
external review reference and confirmation. Restored events keep their
IDs. New events receive a new epoch, and receiver idempotency keys for
these events include that epoch. The prior stream retains its original
receiver IDs. Stop prior-version senders before enabling this workflow.

**API.** `GET /api/v1/enterprise/audit/retention` returns the current policy,
summary, active holds and a `next_before` cursor. Use `?released=true` for
the release register and `before` for another page. A POST to the same path
requires the exact current revision and one change. For example:

```json
{"revision":0,"change":{"action":"policy","reference":"POL-5","identity_days":365,"work_days":90,"company_days":null}}
```

The other actions are `hold` (case `reference`, `first_seq`, `last_seq`,
optional `class`, `actor_id`, `task_id`), `review` (hold UUID as `hold`;
the response includes the UTC deadline in `result.expires_at`),
`release` (same `hold`, `result.review` as `review`, release `reference`)
and `reconcile` (restore review `reference`). Classes are `identity`, `work`
and `company`. A 409 requires fresh inspection. Recheck the register after
an interrupted change. Aggregate counts can overlap, for example when a
held record also lacks a receiver acknowledgment.

### Audit delivery

`GET /api/v1/enterprise/audit` exports company event metadata while licensed.
Configure an authenticated HTTPS receiver or Splunk HEC with
`openemployee audit configure --help`. Start a separate process with
`openemployee audit deliver DESTINATION`. Use `audit health` to inspect
backlog and retry counts; acknowledged rows remain recorded at expiry.
Delivery retries can be at least once; receivers can deduplicate by the
stable event key. A Splunk HEC response with `code: 0` acknowledges intake.
This does not certify indexing or a deployed Splunk installation.

For a point-in-time check run `openemployee audit health DESTINATION`.
Use the ID returned by `audit configure`. The report excludes the receiver
address and credential. It includes disabled destinations; an unknown ID
fails instead of looking like an empty, healthy queue.

- `cursor` is the highest accepted sequence. `complete_through` is the last
  accepted record before the first unresolved one, or null if none qualifies.
  Both apply from the configured `first_seq` and include retained sequence
  markers. Expiration never lowers the highest accepted sequence. A
  transaction committing late can move the complete prefix backward.
  Never discard evidence or skip delivery based on it.
- `gaps` counts all unacknowledged records below the highest accepted sequence.
  For example, accepting 12 while 10 awaits retry shows a gap for 10.
  A rolled-back insert that allocated 11 does not count. Pending records
  after 12 are backlog, not gaps.
- `unavailable` counts expired audit copies whose sequence is in scope for
  a receiver added later. `first_unavailable` gives the first such sequence.
  These cannot be replayed and remain gaps if a higher sequence is accepted.
  The backlog includes only copies that can still be delivered.
- `first_pending` is the lowest pending retained sequence. `oldest_pending_at`
  is the oldest unresolved event time, which may belong to another record.
  `delayed` counts retries still waiting. `next_retry_at` shows the next
  future retry time; `last_accepted_at` shows the latest acknowledgment.
  A configured destination can have no recent delivery process. A snapshot
  does not probe the receiver or establish that the process is running.
- `last_attempt_seq`, `last_attempt_at` and `last_result` describe only the
  latest attempt. The receiver can report an access denial, throttling,
  rejection or outage. A lost response remains unconfirmed. Missing,
  malformed or oversized HEC receipts do not count as acceptance. Delivery
  health contains a short classification, never a provider error body.

One sender at a time can reserve a destination. A request has a ten-second
timeout and the reservation expires after 30 seconds if the process stops.
The sender releases its database connection before network I/O. Redelivery
reuses the event ID. After a 429 or server error the sender waits at least
the normal retry delay, honoring a longer `Retry-After` up to one hour.
Stop old audit sender processes before starting the upgraded ones.

To replace a receiver token without changing the delivery ID, first read
`credential_revision` from `openemployee audit health DESTINATION`. Put
the replacement in a private file and use the configured operator key:

```sh
openemployee audit rotate DESTINATION --expected-revision 1 --token-file /private/receiver-token
```

Use the revision you actually reviewed. The command refuses an active
send, a different operator key, a stale revision, a disabled receiver or
an inactive license. If it conflicts, check health again. Rotation keeps
the destination, existing receipts, retry times and pending event IDs.
Check `rotated_at` and the next successful delivery before withdrawing the
old token at the provider. The command never changes the provider itself.

In Work Desk, a licensed company administrator can open **Enterprise >
Audit delivery**, select the destination ID from configuration and choose
**Check delivery**. The full ID appears below the picker. Use **More
destinations** to continue past 20 entries. No automatic polling occurs.
The page clears the previous result on a selection change or loss of access.
Disabled receivers retain their history. Check the delivery process and
receiver if pending events keep growing.

Use `GET /api/v1/enterprise/audit/destinations` to list IDs, formats and
enabled state; pass `next_after` as `after` for the next page. Use
`?destination=UUID` alone to get one `health` object. Both reads require a
current administrator session and entitlement. Each successful inspection
creates one local event **after** the snapshot, so a subsequent read can
show new work for the sender. The sender does not call this route.

See the [progress record](../docs/progress.md) for qualification and remaining
Enterprise work. Use the separate commercial license for this directory.

### Verify delivery over loopback TLS

From the repository root on Linux, set `DATABASE_URL` to a disposable
PostgreSQL 16 test cluster with permission to create test databases. Run:

```sh
cargo test --locked --manifest-path enterprise/Cargo.toml delivery::tests::tls:: -- --include-ignored
```

The [fixture](src/delivery/tests/tls.rs) creates its own signing keys,
entitlement, operator key and synthetic audit event. Each receiver listens
on a random port on `127.0.0.1`. Only the test client trusts the in-memory
certificate authority. The other client uses normal delivery trust. No
machine trust settings, customer tokens or external receivers are needed.

The test checks that an unknown issuer or a wrong hostname leaves the
event unconfirmed and sends no HTTP payload. It then checks a generic
HTTPS 503 and a Splunk HEC HTTP 200 with a nonzero receipt code. The
fixture advances the retry time in its own database. The sender must
reuse the original ID and body, omit private history details, and advance
the cursor only after HTTP 204 or HEC code zero, respectively.

This tests the production sender and receipt handling against local
receivers. It does not configure private trust roots in the installed
product, verify a customer's certificate chain, exercise a live Splunk
deployment or establish that an event was indexed.

## Access reviews

Use [Access reviews](access-reviews.md) for a single local appointment or
schedule up to 25 in one campaign. Each role must be assigned directly to
one employee. A named reviewer decides each item separately, signing in with
their own passkey. They can keep the current grant, shorten its lifetime
or suspend it. Administrators can suspend the role without waiting for a
decision. A review cannot grant upstream access or extend an appointment.
Owners can opt into bounded repeat cycles and in-app due reminders.
Before opening each repeat, the service checks the original appointments,
people, enrollment, recovery state and license term again.
For [local group requests](access-reviews.md#repeat-a-group-campaign),
each route can have a different reviewer, deadline and reminder. Repeat
cycles require an unchanged roster and policy; removing or withdrawing
an item ends the future schedule.
Choose an [independent reviewer](linked-reviewers.md). The picker excludes
accounts linked to the holder by a verified identity binding. If a link
appears later, request a fresh review from someone else.

## Blocked requests

Use [Blocked requests](quarantine.md) to keep a direct, Slack or Teams
employee request on hold or offer a masked version. The original requester
must inspect and accept it in OpenEmployee. The source rules and original
reply route remain in effect.

## Company policy

See [managed-device reviews](device-reviews.md) to require a passkey
and a fresh device check for selected actions. This includes a provider
contract and the independent procedure for releasing a device hold.

Use [workspace host checks](workspace-hosts.md) to restrict workspace
leases to listed machines and images with fresh controller evidence.
Plan a maintenance window before changing policy on a managed fleet.

Open **Company policy** in the Enterprise panel. Enter capability and source
identifiers, then choose **Review changes**. Check additions, removals and
the release signoff setting before choosing **Publish policy**. A concurrent
update leaves the draft uncommitted. Go back, reload the policy and review
the new revision. **View policy history** shows prior rules, authors and UTC
times. The licensed `GET /api/v1/enterprise/policy/history` endpoint returns
up to 50 revisions per page. Pass `next_before` as `before` for older entries.

Use `GET /api/v1/enterprise/policy` to read the current revision. Publish a
new version with `POST` and the expected revision. Rules may deny selected
capabilities, require review, or deny selected model data sources. A new
revision invalidates older proposals and approvals before dispatch. An
entitlement is required to publish. Core keeps enforcing saved restrictions
when the commercial component or a valid license is unavailable.

A policy can also set `require_release_signoff`. It blocks direct version
changes for existing seats. New seats are staged paused until their exact
role is signed off; the owner then resumes the seat. Existing seats
continue their current release and can be deliberately paused or resumed.

## Role releases

Open **Role releases** in the Work Desk. Choose **Select seats**, search by
team, role or name, and choose one version per seat. The selection persists
across pages. Use **Review selection** to examine the current and proposed
role packs, seat IDs and policy revisions. Enter 1-1440 minutes and choose
**Sign off release**. The previous role stays in use until **Apply release**
succeeds for the entire group. A newly signed initial seat remains paused.

Use **Release history** to inspect a signoff after reconnecting. Blocked
employees appear first. **Busy** means wait for a safe checkpoint;
**Unsettled work** means verify an outstanding action or computation.
**Replay needed** calls for a check of the new version with the primary
model. **Refresh release** or close and reopen the section to check again.
Open **Versions and policy** for the exact seat, revisions and role packs.

After an Apply attempt, the desk reads that exact decision again, even if
the reply was lost. If it cannot confirm the status, **Refresh release**
only reads the saved decision. Check history before repeating an interrupted
signoff. An applied release stays in history even when employees start new
work. **Drifted** means the original shortcut to roll back no longer applies.
If all seats still match, **Review rollback** offers a new signoff for the
previous versions. Apply it separately. No external action is reversed.

Use `GET /api/v1/enterprise/rollouts/choices?q=billing` for enabled seats
matching a name, team or role. Each row lists the current role digest, seat
policy revision and up to 20 recent alternative versions. For initial
release, sign off on the current digest. Use `GET /api/v1/enterprise/rollouts`
to list previous decisions, newest first. Both requests require a current
entitlement, log the access and support `limit` (1-100) and `before` using
the previous page's `next_before` value.

To approve a cohort, POST to `/api/v1/enterprise/rollouts` as a company
administrator with a current entitlement:

```json
{
  "minutes": 60,
  "changes": [{"seat": "SEAT_UUID", "expected_digest": "CURRENT_DIGEST", "expected_policy_revision": 3, "digest": "NEW_DIGEST"}]
}
```

Supply the observed seat policy revision to reject a change during review.
Use the same digest for both fields to sign off a staged seat. The
response includes the rollout ID and the current seat revisions. Use
`POST /api/v1/enterprise/rollouts/{id}/apply` after review. The batch
commits together after all seats reach safe checkpoints. New policy
revisions, an expired signoff, or unsettled work block application.
`GET /api/v1/enterprise/rollouts/{id}` reports stale or drifted seats. It
and the signoff response include each seat's current `checkpoint` (`clear`,
`busy`, or `reconcile`) and `replay_required` for the signed version. These
are observations, not authorization. Apply checks the cohort again under
lock, including the role, model replay and tool bindings. A pending
external effect takes precedence over active work. No task contents,
attempt identifiers or workspace commands are included.
If application returns 409, refresh the release. Review a new selection
when a seat has drifted. Wait for active work to reach a checkpoint and
reconcile outstanding effects before retrying a still-valid release.
The audit feed distinguishes drift, unresolved effects, active work and
other role validation conflicts. It does not identify the affected seat;
use the authorized release and work views for those details.
Pending signoff lasts no longer than the current signed term. A future
renewal leaves it in place until that renewal takes effect. A different
active license or revision, or restoring a backup, requires a new review.
The list and detail endpoints flag these decisions with `review_required`.
Earlier approvals without a recorded term also require fresh signoff.
Already applied releases retain their history. Stop older API replicas
before upgrading so an old process cannot apply an unbound approval.

For a completed version change, `POST /api/v1/enterprise/rollouts/{id}/rollback`
with `{"minutes":60}` approves a separate inverse batch, which must also
be applied. It preserves receipts, commitments, and prior provider effects.
Every seat must still have the version and policy revision left by the
original application. For example, changing a single seat's source rules
blocks the rollback shortcut even when the role version still matches.
Review the current settings and create a new release selecting the previous
versions for the affected seats. An expired review window or sign-in
cannot authorize a new rollback.

For a local review of a named employee's proposed Entra application identity,
see [Workload registration](workload-bindings.md). Registration does not
approve provider use, issue credentials or change the worker's access.

Use `openemployee scim-token --token-file PATH` to create or rotate the
installation's provisioning credential. The SCIM base path is
`/api/v1/scim/v2`; the supported subset provides User creation, lookup,
equality filters on `userName` or `externalId`, and a PATCH to set `active`.
Send a stable provider `externalId`. Provisioned users are local employees
without team authority by default. Deactivation revokes sessions, pending
OIDC sign-in handoffs, personal source identities and delegations.
Pending approvals expire, unfinished
cards are withdrawn, and old result destinations are withheld even if the
task completes later. Already journaled messages may still settle as sent
or uncertain. Re-enabling the employee requires a new session and explicit
group additions. It does not restore prior consent or revive an approval.
The provisioning token cannot manage the local recovery administrator,
and provisioning requires a current entitlement.
If the effective signed term changes while a credential rotation waits,
the previous credential remains in place. Check the new term and retry
with a fresh output path.

SCIM requests require the configured client and its active provisioning
identity. A missing client, disabled identity or incorrect account type
returns 401 before any user or group lookup. Rotation will not replace a
credential linked to an invalid identity. Have the installation operator
check the provisioning setup before retrying. Directory reads hold the
current client and identity while collecting the roster and its version;
rotation and roster changes wait for those reads to finish.

`/api/v1/scim/v2/Groups` supports create, list, lookup, PATCH, and delete.
Use stable `externalId`, `displayName`, and memberships referencing SCIM
employee IDs. List supports equality filters on `externalId` and
`displayName`; get the individual group to inspect its members. PATCH can
rename a group, add or replace members, and remove members by value. Local
recovery administrators and nested groups are outside this subset.

Individual User and Group responses return a strong `ETag`, also available
as `meta.version`. Read the resource before preparing a change. Send that
exact quoted tag as `If-Match` when setting `active: true` or adding or
replacing group members. This includes any patch combining grants with
removals. A missing condition returns 428; an old, weak, wildcard or
multiple tag returns 412. Unconditional deactivation, removal, group
deletion and rename remain available. A supplied tag must still match.
Tags are opaque and bound to the effective signed term. Uploading a
future renewal does not invalidate a current tag. Once a renewal or
correction takes effect, refetch even unchanged users and groups. This
also applies when upgrading from a build that used bare resource versions.
After an inactive user is reactivated, refetch **all** groups before
applying queued changes, including groups they had never joined. An older
addition or replacement might still name that employee. Recheck the source
directory before submitting the current roster. A repeated active status
does not reset other group versions. Deactivation alone changes only groups
that lost the member. No unrelated membership or user version changes.
Upgrade API replicas together and refresh group tags once after upgrade.
If an effective revision changes during a directory write, the transaction
rolls back with 409. An expired term without an active successor returns
403. Check current access before retrying.
After a conflict, read both the source directory and OpenEmployee again
and reconcile their current state. Never put a new tag on a delayed event
without checking whether that event still applies.

Clients unable to send `If-Match` cannot automate reactivation or additive
membership patches. Use a reconciler that supports the condition. The
server cannot order unversioned events inside a customer's own queue.

A company administrator can bind a group to new task requests for an
exact seat with `PUT /api/v1/enterprise/seats/{seat}/request-groups/{group}`.
Use DELETE at the same path to unbind. The SCIM credential cannot create
that binding. Verified group membership can authorize requests in the
console, Slack, and Teams. It does not confer reviewer, team, or admin
access. Removing a member stops new assignments from that grant.
When a change removes the last requester permission for a seat, that
employee's personal delegations to the seat end too. A late response
cannot be saved by adding the employee back. A separate manual, local
group, company-wide or other active requester grant keeps an otherwise
valid delegation usable while the account stays active.

Group grants end at the signed entitlement cutoff. Shorter keys can narrow
an existing cutoff. On renewal, replace the entire membership with a
versioned, authoritative snapshot or recheck the binding as a company
admin to restore group access. A rename, partial patch or unbind cannot
extend the cutoff. Manual Core grants and already accepted tasks remain.
Restore requires fresh review of pending actions and managed authority;
the restored copy also needs a new SCIM provisioning token. Keep the
directory sync stopped while reconciling the restored directory with the
identity provider. Run `openemployee scim-token --token-file PATH` in the
recovered installation and configure the directory with that new token.
Fetch users and groups again; previous version tags are invalid. Verify
the current membership before replacing a full group or rechecking its
seat binding. The provisioning actor ID and audit history remain intact.

Previously reserved messages stay blocked, and interrupted sends remain
uncertain until reconciled. Live IdP qualification is
still pending.

For OpenID Connect, register a confidential client (or a public PKCE client)
with the provider and allow the callback URL
`https://YOUR_HOST/api/v1/enterprise/oidc/callback`. Store the approved issuer,
client ID, authorization endpoint, token endpoint, JWKS URL and callback in
a private JSON settings file. Run `openemployee oidc --recovery-token-file
SESSION configure SETTINGS_JSON`, with `--client-secret-file PATH` when the
provider accepts HTTP Basic client authentication. Test that local admin
session before enabling SSO. Serve the operator desk over HTTPS.

Use `openemployee oidc --recovery-token-file SESSION bind SUBJECT
EMPLOYEE_UUID` to map an exact provider subject to an existing employee.
OIDC does not link by email or create administrators. Sign-in validates
RS256, issuer, audience, nonce and PKCE and hands the browser a short-lived,
single-use cookie. Session expiry is bounded by the active entitlement.
Importing a shorter term also shortens outstanding OIDC and SAML sign-ins,
handoffs and sessions. A later renewal does not extend those deadlines.
Each OIDC and SAML sign-in must start and finish under the same effective
license ID and revision. This includes the provider callback, one-time
handoff, issued session and any linked passkey session. A future renewal
can wait alongside the current term. When the effective term changes,
restart any sign-in in progress. Do the same after upgrading from an older
build that did not bind a challenge, handoff or session to its signed
revision. Local recovery remains available throughout the change.
If the browser shows **Sign-in interrupted**, select **Return to sign in**
and begin a new attempt. Do not reload a submitted provider form. A
rejected login or callback keeps its HTTP error status. The recovery
page uses the local sign-in layout and does not repeat provider details.
A local issuer fixture tests login and recovery. Automatic discovery
and real IdP qualification are still pending.

## SAML 2.0 sign-in

This opt-in Enterprise profile supports **service-provider-initiated browser
sign-in**. A company administrator must first prove local recovery by using
a currently valid local administrator session, independent of federated login.
Keep a tested recovery path available. SAML can sign in existing enabled
employees only. A successful login neither creates a user nor grants the
personal consent required for upstream employee delegation.

The official image recipe compiles the verifier and installs a headless Java
runtime. For a source build, install a supported, patched OpenJDK 17 or newer
at `/usr/bin/java` and compile the verifier below as part of packaging.
The runtime account must not be able to change the class or its parent
directories. Neither Java nor an IdP is required for a Community build.

```sh
javac --release 17 -Xlint:all -Werror -d /usr/lib/openemployee/saml enterprise/saml/SamlVerifier.java
```

Serve the desk over HTTPS. Obtain the public signing certificate from the
IdP administrator over a trusted channel, verify its fingerprint and validity
independently, and save that **single public certificate** in PEM format.
Set the following in `saml.json`, replacing all example identifiers and URLs
with exact values approved by the IdP administrator:

```json
{
  "idp_entity_id": "https://idp.example.test/issuer",
  "sp_entity_id": "https://desk.example.test/saml",
  "sso_endpoint": "https://idp.example.test/login",
  "callback": "https://desk.example.test/api/v1/enterprise/saml/callback",
  "authn_context": "urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport",
  "require_signed_response": true
}
```

The example context is illustrative and does not establish MFA. Configure
an exact context the provider can assert and the organization accepts.
Use canonical HTTPS endpoints without query strings, fragments or embedded
credentials. Configure the callback exactly as shown, on the desk origin.
The SP entity ID and issuer differ and are compared verbatim. No metadata
discovery, certificate download or IdP login is initiated by these commands.

```sh
openemployee saml --recovery-token-file SESSION configure saml.json --certificate-file idp.pem
openemployee saml --recovery-token-file SESSION bind PERSISTENT_NAME_ID EMPLOYEE_UUID
```

Use `GET /api/v1/enterprise/saml/metadata` to register the SP with the IdP.
Register the HTTP-POST callback; allow unsigned HTTP-Redirect AuthnRequests
and issue a persistent NameID with both `NameQualifier` (the exact IdP
issuer) and `SPNameQualifier` (the exact SP entity ID). Provision that
identity at the IdP first. Bind each NameID to a deliberate employee UUID.
Do not use an email attribute, display name or asserted group membership
to select the employee. Accounts enrolled in local passkeys cannot sign in
through this profile. Use their existing authentication path.

The desk discovers `GET /api/v1/enterprise/saml/available` (`{"enabled":true}`)
and starts at `GET /api/v1/enterprise/saml/login`. The browser needs a secure
cross-site POST state cookie. The relay value, request and browser state
are distinct. A successful POST redirects to `/#saml`, with no credential
in the URL. The desk exchanges a one-use, HttpOnly, same-site cookie at
`POST /api/v1/enterprise/saml/complete` with `X-OpenEmployee-Login: complete`.
The handoff lasts up to one minute; challenges last up to five. PostgreSQL
records consumed response and assertion ID digests across replicas for
twelve minutes. Restore discards pending logins and local sessions.

**Verification profile.** The local helper uses OpenJDK's JAXP and JSR 105
XML Digital Signature implementation. It validates exactly one signed
assertion, using the pinned RSA certificate (2,048 to 8,192 bits), RSA-SHA256,
SHA-256 digests, an enveloped transform and exclusive canonicalization
without comments. It checks any response signature using the same signer.
Leave `require_signed_response` enabled unless the qualified IdP signs only
the assertion. An assertion signature is always mandatory. The verifier
extracts only the qualified identity, correlated IDs and expiry times from
that validation; the application never reparses the XML. One audience,
one bearer confirmation, one authentication statement and one authentication
context are required. Issue times may be at most five minutes old; future
skew is capped at a minute. Assertion conditions span at most ten minutes;
there is no grace period after expiry. The clock must be synchronized.

The callback accepts up to 256 KiB of form data and 128 KiB of decoded XML.
Two bounded verifier processes per replica can run simultaneously, each
with a five-second timeout and 48 MiB Java heap; JVM native memory is extra.
At capacity, sign-in fails closed; start a fresh login. No IdP responses,
browser secrets or NameIDs are written to activity history. Session lifetime
ends at the earliest of eight hours from authentication, the IdP session
limit, certificate expiry and the signed license cutoff. Shortening a signed
grant also bounds existing SAML sessions. Entitlement expiry blocks new
Enterprise sign-in; local recovery remains available.

```sh
openemployee saml --recovery-token-file SESSION unbind PERSISTENT_NAME_ID EMPLOYEE_UUID
openemployee saml --recovery-token-file SESSION disable
```

Unbinding withdraws pending handoffs and revokes that binding's local SAML
sessions. Disabling or replacing configuration invalidates outstanding logins
and sessions. A configuration change preserves explicit mappings for the
same precise issuer/SP pair. To retire a mapping, unbind it while that pair
is selected. Disabling does not end a browser session at the upstream IdP.
Unbinding and disabling remain available to recovery after license expiry.
For certificate rotation, coordinate a cutover with the IdP administrator,
run configure again and test a fresh login. There is one active signer and
no staged overlap, automatic trust refresh or online revocation checking.

**Qualification limits.** A synthetic local IdP exercises signed responses,
the loopback HTTP routes and disposable PostgreSQL. Run this with a local
JDK and a disposable `DATABASE_URL`:

```sh
cargo test --offline --locked --manifest-path enterprise/Cargo.toml saml:: -- --include-ignored --test-threads=1
```

**Cross-site Chrome check.** From the repository root, use a separate debug
target with the public test verifier used by `evaluation/supervision.py`.
Never distribute a fixture build. The test requires Linux x86-64 with the
Debian/Ubuntu Java layout, OpenJDK 17+, OpenSSL, Bubblewrap with user
namespaces, Chrome, Python with Playwright and cryptography, and the
disposable Docker PostgreSQL fixture described in `evaluation/exercise.py`.
Use an existing private scratch directory with a short absolute path for
Chrome's local sockets. Set `OE_TEST_TARGET`, `OE_TEST_TMP`, `OE_TEST_CHROME`,
`OE_TEST_POSTGRES` (container name) and `OE_TEST_PORT` (loopback port).

```sh
OPENEMPLOYEE_ENTITLEMENT_PUBLIC_KEY=zxs36F3ACu6U8QEIs38VHio3s64qDK53Uh-DSI25xNc \
OPENEMPLOYEE_ENTITLEMENT_KEY_ID=sourcehat-1 \
  cargo build --offline --locked --manifest-path enterprise/Cargo.toml --target-dir "$OE_TEST_TARGET"
python3 -B enterprise/tests/saml_browser.py \
  --binary "$OE_TEST_TARGET/debug/openemployee" --browser "$OE_TEST_CHROME" \
  --postgres "$OE_TEST_POSTGRES" --port "$OE_TEST_PORT" --directory "$OE_TEST_TMP"
```

The fixture serves the real desk and a signed synthetic IdP on two separate
HTTPS sites on loopback. Only the temporary browser trusts the two test
certificate keys. It checks cross-site navigation and form submission,
the sign-in label, lack of personal consent, missing, expired and withdrawn
handoffs and immediate retry. It imports a signed fixture correction first
while the provider form is open and again between the provider callback
and the browser handoff. Neither interrupted login may create a session.
It enrolls a virtual WebAuthn passkey, signs
in with it and verifies that a fresh SAML response cannot bypass it. Only
the disposable database's pending ticket is altered in the expiry and
withdrawal cases. The private namespace mounts the verifier at its regular
path without changing the host. Test keys, browser data and the temporary
company are removed on exit.

The profile is deliberately narrow. The Chrome check does not qualify a
live IdP, a customer domain or proxy, other browsers or a production image.
Signed AuthnRequests, encrypted assertions, IdP-initiated login, Single
Logout, multiple providers, certificate rollover overlap, passkey pairing,
general SAML attribute mapping and SSO enforcement are not supported here.
