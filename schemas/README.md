# OpenEmployee v1 schemas

Use `role-pack-v1.json` to validate a portable role manifest. The loader
also checks cross-references inside the pack. A role never grants credentials
or runtime authority by itself.

Use `ModelProfile` in [knowledge-v1.json](knowledge-v1.json) for the `profile` inside
`POST /api/v1/models` and catalog entries. It describes canonical lists of
distinct source names and audience IDs. Keep the credential separate. The
server checks the endpoint and counts UTF-8 bytes for text limits. See
[model settings](../deploy/README.md#model-usage-and-spend) for the defaults
and scope of the two Knowledge options.

`runtime-v1.json` contains named definitions for the authenticated API's seat,
task, commitment, target, capability grant, action proposal, approval,
receipt, task detail, workspace lease, module declaration, and artifact
revision, and coverage report. Select the appropriate `$defs` entry for each payload. These are
resource contracts; authorization, dispatch, and state transition
requirements still apply after a payload validates.

Use `WorkspaceProof` for the array returned by
`GET /api/v1/tasks/{id}/workspace-proof` and `WorkspaceProofEntry` for each
code or spreadsheet job. Only an uncertain code entry with no result can
include `closure_review` (`WorkspaceClosureReview`). Use its exact revision
and generation in `CloseUnverifiedCode` only after reviewing why the
stopped job has no verified result. The API checks the reason's encoded
length (up to 2,000 UTF-8 bytes). JSON Schema's `maxLength` counts characters;
clients must also check bytes. A successful submission returns 204.
After an interrupted request, read the task again before taking any action.

Use `SeatPage` for `GET /api/v1/seats` and `Seat` for each item. Pass
`next_after` as `after` to load another page. The assignment flag and
optional pause revision belong to the current viewer. `SeatSetup` and
`SeatSetupReceipt` describe a reviewed request to `POST /api/v1/seats`
with an `Idempotency-Key` and its response. Use `SeatPause` with the
current `control_revision` as `expected_revision`. Use `TaskBoard` for
`GET /api/v1/task-board` and `TaskDetail` for an individual task.
Use `TaskLanes` for `GET /api/v1/task-board/lanes`. These default shapes
keep the original four counts. For new integrations, send `snapshot=true`
on every page and use `TaskBoardSnapshot` or `TaskLanesSnapshot`.
Both include `counts.waiting` and `counts.canceled`; the expanded list
also has a `snapshot` like the board. Keep each column's
`next_before` with its own `lane`, title search, employee and status filter.
Restart the list or all columns if the selection's `snapshot` or counts
change. Discard previously loaded titles and employee help before reloading.
The original instructions can be absent even when the task is visible.
Optional `TaskDetail.recent_activity` contains up to 12 visible milestones,
newest first in the task's journal order. A requester sees basic status;
action milestones and idle work reasons (`task.procedure_watch` and
`task.commitment_watch`) require current review and evidence access. A recorded
attempt is not proof of dispatch. Only the matching receipt verifies an
action, and verification of the overall outcome is a separate step.

Use `TaskResultDetail` for `GET /api/v1/tasks/{id}` with the request header
`X-OpenEmployee-Result-File: include`. The response contains the same
`TaskDetail` under `detail` and a separate `shared_file`. The latter is null
when no authorized, current reviewed file is available. A text result never
implies a file. Use the exact revision ID to download; access is checked again.
Omit the header for the original `TaskDetail` response.

Both response formats may include the private response header
`X-OpenEmployee-Brief-Check: governing_changed` for a waiting draft. A
current reviewer can still read every exact source revision, but a recorded
precedence decision no longer matches. The old draft stays hidden and
`can_review` remains false. Treat this as a prompt to check the current
records, never as permission to act. Discard the hint on every new read;
its absence makes no claim about the reason for a hold.

For a current, privately reviewed case file, either response format may
include `X-OpenEmployee-Brief-Citations`. The second reading named an
uncited source for a populated field (`fields`), the recommendation
(`decision`) or both (`fields_and_decision`); a record identifier was absent
from the sources named for that field (`identifier`); a cited record or reference
names a different ID of the same type as the one in the request, without
the requested ID (`other_record`); or a citation was not
assigned to a field or recommendation (`unassigned`). These are review
prompts, not source verification. Clear the notice on each read. Never
infer completeness, approval or whether the first reader agreed from
the presence or absence of the header.

Optional `TaskDetail.request_actions` describes controls for the current
person and up to six independently visible links. Recheck the task before
acting. The desk's text editor is for plain requests only. A client that
owns the complete structured input can revise an eligible pending task
using `POST /api/v1/tasks/{id}/change` with `kind: "revise"`, `revision`,
`title` and the full replacement `input`. The server validates the new
request and attached evidence; omitted fields are not carried forward.
The `personal_research` field requires a new direct submission from the
verified employee. A revision cannot add or reuse it. Replacing a private
review with ordinary work clears its report and ends its access; it does
not make a one-use consent available again.
A requester can send
`TaskFollowUp` with a fresh `Idempotency-Key` to
`POST /api/v1/tasks/{id}/follow-ups` when `follow_up` is available.
The response is a `Task` (202). Keep the key, original revision, seat,
conflict flag and both text fields identical on retry. An exact retry can
recover an existing correction after the original request closes if the
same employee still owns the original and current access permits it.
It cannot create a new correction against the old revision. No prior evidence,
approval, file, assignment right or open promise is transferred.

If `request_actions.next_before` is present, fetch earlier links with
`GET /api/v1/tasks/{id}/follow-ups?before={next_before}` and validate
`TaskFollowUpPage`. Continue with the returned cursor until null. Each
page checks the source task and linked tasks independently. A missing
or no-longer-visible cursor gives an empty page; reload the original.

Use `DecisionPage` for `GET /api/v1/decisions` and `EmployeeTools` for
`GET /api/v1/seats/{id}/tools`. Keep each `next_after` with the original
identity and filters. Listing a pending decision or deployed operation
does not authorize an effect. Retrieve fresh task details before review.
For a `computer` decision, read the task's `workspace-proof` again. The inbox
does not supply the job ID, proof, or computer generation needed for closure.
On the first unfiltered page, an eligible receiving owner can also get
`incoming_handoffs`, the positive count of unexpired incoming offers.
It has no source task IDs or offer text. Open the `review` tab of
`GET /api/v1/peer-delegations/inbox` to reload current requests and
review the terms separately. An offer is not permission to write.

The first unfiltered page may include up to three `round_checks` for
the signed-in escalation owner, ordered by due date, creation time and ID.
`attention` counts assignments needing attention in that round, not
all unfinished work. No child IDs, questions, roster or evidence are
included. The task cursor does not page these reminders. Use
`GET /api/v1/rounds/{id}` to check the latest status under current
permissions and `GET /api/v1/rounds` for the full authorized history.

On the same unfiltered page, an independently verified employee can
receive up to five private `employee_requests`, ordered by expiry. When
`more_employee_requests` is true, pass the last request's own ID as
`after` to `GET /api/v1/employee-requests` (`EmployeeRequestPage`).
Start over if that request is no longer current. Use `EmployeeResponse`
with a distinct UUID `Idempotency-Key` for each acceptance or completion at
`POST /api/v1/employee-requests/{id}/respond`. A 204 acknowledges the
response only. There is no approval action or implicit task access.

The issuing reviewer uses a separate UUID `Idempotency-Key` when posting
help or approval requests to `/api/v1/tasks/{id}/cards`. The read-only
lookup at `/api/v1/tasks/{id}/cards/issued/{key}` returns an
`EmployeeRequestReceipt`. It confirms recording only. See
[private collaboration cards](../deploy/connectors.md#private-collaboration-cards)
for recovery, current status and expiry.

Use `CommitmentBoard` for `GET /api/v1/commitment-board`. Pass `next_after`
as `after` with the same search, seat and status. The first three open
deadlines in `upcoming` and the visible counts ignore pagination and status.
Overdue commitments are a subset of open commitments at `as_of`.
With `task=<id>`, only that task's linked commitments are considered.
The caller needs current task review and evidence access as well as
independent access to the commitment owner's team. Apply the task filter
on every page. A transfer does not reassign the promise; manual closure
does not fulfill it.

For the reverse lookup, use `GET /api/v1/commitments/{id}/tasks?revision=N`
with the commitment's current revision. `CommitmentTasks` returns up to five
tasks in ID order. Pass `next_after` as `after` on subsequent reads. Every
read checks the commitment owner's team and each task's current review and
evidence permissions separately. An empty page means no available tasks
on this page, not that the commitment was fulfilled. Refresh the board on
a stale revision (409) or unavailable commitment (404).

On a task-filtered page, optional `round_links` describes team rounds
that independently authorize the current reviewer. Join by
`commitment_id` to `items` only. `assignment` distinguishes a named
assignment from the coordinating task. Merely sharing a commitment
does not create a round link. A link is omitted when the roster cannot
be shown. An absent link never means zero outstanding checks. Open
`GET /api/v1/rounds/{round_id}` for current assignments before acting.

For [read-only work](../deploy/research-briefs.md), validate the complete
task `input` with `ResearchBriefInput`, or just its `research_brief` member
with `ResearchBriefRequest`. The full input checks attachment rules:
`review_packet` (default false) excludes attached sources and calculations;
field support of `calculation` requires a reviewed calculation. The optional
requester `purpose` can limit the result to a draft or require reconciliation
against one named verbatim field in a current business record. For an explicit
purpose the server supplies `research_brief.review` with the requester's
choice and the original worker proposal. Use `decision` for the resulting
disposition. Neither value verifies a completed outcome. The
reviewer-only finding in `TaskDetail` can map individual facts to a verbatim
citation, a unique numeric source span (`source_number`) or a reviewed calculation.
Numeric offsets describe the filtered passage, not the original file.
Use `derived` to request up to eight server calculations on checked fields.
Each successful calculation adds fixed-decimal text to the draft's `facts`
and its operation to `support`. Follow `left` and `right` back to the
two checked source fields. The 24-field limit includes these outputs.
The server checks field names, non-null
values, cited passage membership, proof ownership and exact values against
the authorized evidence. JSON validation alone cannot establish those links.

For [team rounds](../deploy/team-rounds.md), use `Plan`, `Round` and
`Page` in `team-rounds-v1.json`. Seat uniqueness, role checks, permissions,
time zone and the order of the two instants are checked on the server.

For [handoffs and delegation](../deploy/delegation.md), use `Handoff`,
`Offer`, `Acceptance` and `OwnerPage` in `peer-delegation-v1.json`.
`SenderView` and `ReceiverView` describe an owner with access to only
one side. `OwnerView` also permits both projections together when the
caller owns both teams. Acceptance still requires a different person.
The server checks actual ownership, byte limits, scope, capacity, current
grants, offer digest and the deadline on the original promise.

`skills-v1.json` defines the suggestion, evidence reference, version history,
and pin payloads for replayed seat-local methods.

`knowledge-v1.json` defines publication, membership, retrieval, citation and
cited answer contracts. Use the named `$defs` entries. In addition to JSON
validation the server enforces byte limits, effective dates, collection access,
revision checks and processor eligibility.

For reviewed files, request `X-OpenEmployee-Source-Position: include` on
`GET /api/v1/knowledge/citations/{id}` or its `/file` route to include
`FileLocation.extracted` when available. See the
[coordinate conventions](../deploy/file-import.md#checking-an-extracted-position).
Omit the header for the original v1 shape. Both routes check the current
reader and exact revision before returning private, non-cacheable data.

`organization-v1.json` defines entity resolution, aliases, and cited entity
and relationship writes. The server checks both endpoint revisions, source
visibility and collection ownership before accepting verified claims.

`event-hook-v1.json` describes signed, per-worker challenges and status
notifications. Verify the original bytes and issue a signed acknowledgement
as described in [Event hooks](../deploy/hooks.md).

`release-gate-v1.json` describes the offline release evidence manifest. The
CLI performs additional cross-field checks, including binding provenance and
explicit authorization to the exact reviewed revision; schema validation
alone is not release approval.
