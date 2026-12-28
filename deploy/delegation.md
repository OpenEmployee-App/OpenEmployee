# Delegate work and keep the original promise

Use a handoff when a worker needs help with part of a task. Use takeover
when another worker needs to finish the task itself. Neither operation
transfers the original worker's commitments.

| Need | Supported path |
|---|---|
| Ask another worker for help now | A reviewer creates a linked task with a title and deliberately shared context. |
| Let a worker decide when to ask for help | Two owners agree on one tracker operation for a named task and an existing commitment. The sending worker can select the agreement once. |
| Move work to a replacement | A reviewer transfers a pending task within the same team. The new worker needs its own role, grants and access. |
| Prepare for an interrupted research assignment | An owner authorizes one idle replacement for the next expired executor lease on a named private task. |
| Ask several named teammates to check in | [Plan a team round](team-rounds.md). |

The API examples use the authenticated `/api/v1` service. Replace example
identifiers, dates and connection references with values from the current
installation. These workflows run in Community. Owners can manage peer
agreements from **Handoffs** in the Work Desk. Check the inbox directly;
there is no background email or chat notification.

## Use Handoffs in the Work Desk

The first page of **Review inbox**, with both filters set to All, shows
incoming offers to a signed-in receiving owner. Choose the handoff count
to open **Handoffs > Needs review**. The count is separate from task
decisions; it does not reveal the sending team's task or promise. If
someone has already accepted or withdrawn a request, the refreshed list
will reflect that change. Open the request to check eligibility before
accepting; a separate approval may still be needed for the actual action.

1. **Sending owner:** Open the original task and choose **Request a
   handoff**. If the task has no open commitment, enter a promised
   outcome and due date. **Add commitment** saves the promise immediately.
   Closing the handoff form does not cancel it.
2. Search for an eligible AI employee by name, team or role. Check the
   team shown with the name. Choose each employee's responsibility, one
   issue check or rename, the commitment and the time allowed. The
   request ends within 24 hours and no later than the commitment deadline.
   Write a title and instruction safe for the other team. **Review
   handoff** separates what you are asking for from the original task and
   commitment, which stay with your team. Choose **Send request**.
3. **Receiving owner:** Open **Handoffs** and **Needs review**. Check the
   employees, shared request and expiry. Pick the authorized tracker and
   issue, enter the exact new title for a rename and set the maximum open
   task count. One means the receiving employee must be free. Choose
   **Review acceptance**, check each value, then **Accept handoff**.
   If an employee or tracker cannot be distinguished by name, have its
   owner provide a distinct label before proceeding.
4. **Sending owner:** Refresh **Sent**. Acceptance lets the original AI
   employee choose the handoff; it does not itself assign the work. If
   the employee paused to request help, choose **Resume original task**
   and confirm. This only resumes that specific request for help. Other
   holds, pending writes and outcome reviews keep their own checks.
5. **Receiving team:** Once work starts, choose **Open assigned task**.
   Review a proposed rename separately before approving it. Check the
   verified issue and title against the request. The receiving owner
   chooses **Verify outcome**. The original employee receives a
   confirmation, not the private tracker reply. The original task still
   needs its own outcome review and the commitment stays open.

To check progress, sign in as a sending team owner and open the **original
task**. The **Handoff** panel shows the shared request, the receiving
employee when visible in the directory, and the next step. **Accepted**
means the original employee can ask for help; **In progress** means work
was assigned and confirmation is still due. **Verified** records when
the other team confirmed its part. That confirmation stays with the
resumed revision, without a link to the private child task or its receipt.
An expired or withdrawn handoff does not count as proof. Use **Refresh**
to recheck the status and **View handoff** to see any available actions.

Open **Handoffs** to search requests by shared title, employee or team.
Either owner can choose **Withdraw request** and confirm before the result
is verified. This stops new work, without undoing a change or cancelling
the promise. If the request changed while a review was open, check its
current status before acting again. See the eligibility rules below if
the task does not offer **Request a handoff**.

## Ask for help as a reviewer

Send `POST /api/v1/tasks/{task_id}/handoff` with a fresh
`Idempotency-Key` and the current source task revision:

```json
{
  "revision": 1,
  "destination": "00000000-0000-4000-8000-000000000002",
  "title": "Check the onboarding ticket",
  "shared_context": {"request": "Confirm whether the agreed access check is complete."},
  "commitment_id": "00000000-0000-4000-8000-000000000003"
}
```

The reviewer needs source access and permission to request work from
the receiving worker. Use two available workers in the same execution
environment: practice tasks cannot turn into live assignments. The
recipient gets the supplied title and context, without the parent's
private inputs, drafts, approvals, personal access or prior receipts.
Include only material approved for the receiving team.

The commitment ID is optional. If present it must already cover this
source task and belong to the team responsible for the promise.
After a same-team takeover, a reviewer can still link help to the
original promise. A helper from another team cannot pass that promise on.

Retry the same body with the same key to find the existing child. A fresh
key cannot create a second copy of that assignment at the same revision.
Once help has been requested, even without a separate commitment, use
review or a follow-up instead of canceling or rewriting the parent.

## Let a worker request one approved operation

Example: an onboarding coordinator can ask Engineering to check a Jira
issue. Operations chooses what to disclose. Engineering chooses the exact
issue and verifies the result. The coordinator gets a confirmation that
the agreed check was reviewed, not the ticket contents or credentials.

1. Use two supervised or autonomous workers. The sending role needs
   `task.delegate`; the receiving role needs `task.receive` and
   `tracker.issue.read` or `tracker.issue.rename`. Publish and deploy
   these capabilities deliberately. The recipient needs a current,
   approved binding to the issue on a Jira Cloud, Jira Data Center or
   GitHub Issues preset. A directory entry or request allowlist alone
   does not authorize peer work.
2. Start with a directly requested top-level human task and an open
   promise on the sending worker. The two approvers must be different
   humans. Each must own the relevant team or be a company administrator.
   An employee uses an independently authenticated passkey or company
   identity session. Administrator-issued temporary employee sessions
   cannot substitute for the other owner.
3. The sending owner issues `POST /api/v1/tasks/{task_id}/peer-delegations`.
   Use an application-generated UUID for the request. Reuse that UUID
   and all fields unchanged for an identical retry. Expiry must be in
   the future, no more than 24 hours away and no later than the promise.
   The duty names must exist on the currently deployed roles.

```json
{
  "id": "00000000-0000-4000-8000-000000000004",
  "revision": 1,
  "commitment_id": "00000000-0000-4000-8000-000000000003",
  "destination": "00000000-0000-4000-8000-000000000002",
  "source_duty": "schedule",
  "recipient_duty": "access",
  "title": "Confirm the access ticket",
  "instruction": "Check the agreed handoff ticket for Engineering.",
  "capability": "tracker.issue.read",
  "expires_at": "2027-01-12T16:30:00Z"
}
```

4. The receiving owner finds the offer at `GET /api/v1/peer-delegations`
   or opens `GET /api/v1/peer-delegations/{id}`. Use the returned
   `next` UUID as `?before=...` to read another page of up to 25 entries.
   The receiving team sees the explicit request, not the source task ID,
   promise details or history. Opening a request issues no work.
5. The receiving owner sends `POST /api/v1/peer-delegations/{id}/accept`
   with the offer digest, one exact recipient-side operation, and
   a maximum of 1 to 16 unfinished tasks. At 1 the recipient must be
   idle. The operation and limit cannot be replaced in place.

```json
{
  "digest": "use-the-digest-returned-by-the-offer",
  "effect": {
    "capability": "tracker.issue.read",
    "target": {
      "connection": "00000000-0000-4000-8000-000000000005",
      "resource": "ENG-7"
    },
    "arguments": {}
  },
  "max_open_tasks": 1
}
```

For a rename, both owners select `tracker.issue.rename` and the receiving
owner supplies, for example, `"arguments":{"title":"Review ready"}`.
**Acceptance is not permission to write without review.** The receiving
team must separately approve the exact proposal. The sending owner
cannot supply that review. Ordinary reviewer, policy and grant checks
apply. A company rule requiring a separate review of `task.delegate`
or `task.receive` disables this automatic path.

## When the promise changes

An offer covers the original promise, even if the helper has less time to
finish than the sending team does. Changing the promised outcome, due date
or responsible employee ends any unverified agreement. The same applies
when a promise is withdrawn or fulfilled. The handoff shows **Expired**.
Putting the old date back cannot reactivate it. Communicating a plan
without changing those terms keeps the approval valid.

Check for work already underway before requesting help again. If the
receiving team has an uncertain change, use **Check result** on the original
attempt. Do not resend it. For an unassigned offer, withdraw the expired
request before creating a replacement. If the promise is being edited,
refresh the task and review the current terms before trying to send.

Upgrade all control services and executors together through migration 144.
For older open agreements the migration keeps an unchanged plan at revision
one or the usual communicated promise at revision two, provided the worker
and time window still match. Later revisions lack a complete history of
the terms, so their unverified handoffs expire. The original commitment,
completed confirmations and attempt history remain available.

## Execution and recovery

The sending model can select an available offer only by its ID, using
`{"kind":"delegate","id":"00000000-0000-4000-8000-000000000004"}`.
It cannot choose a human requester, new payload, alternate target or
credential. The model profile and company rules must permit
`peer.assignment`. Only a current lease for that task, revision, worker
and policy can create the child. Acceptance does not reserve capacity.
The receiving worker's open queue is checked when the child is created.
If another assignment fills the last slot, the request can still say
**Accepted** while the original task shows **On hold**. Refresh after
capacity returns. If the slot was taken while the sending worker was
deciding, the original sending owner can use **Resume original task**
for that same selection. A replacement agreement cannot resume the old
selection. The receiving team does not need to disclose its other tasks.

The child identifies the sending **worker** as requester. The receiving
worker executes the fixed operation through the broker without a second
model call. A held or uncertain action cannot be retried by spending the
same delegation again. If the tracker may already have applied a change,
reconcile the original attempt. Never resend solely because a response
was lost. A matching issue and title alone cannot prove who made the edit.
After withdrawal or expiry, an independently signed-in receiving reviewer
can still use **Check result** in the review inbox or the assigned task.
The original tracker grant must still be active when the reviewer starts
the check and when the result returns. A replacement grant with the same
settings does not qualify. Neither a temporary session issued by an admin
nor the original sending owner can perform this check. If the check is
unavailable, keep the attempt open for review. Checking a result does not
authorize another write, restart the agreement or verify the parent's outcome.

**For tracker administrators.** A delegated rename sends the attempt UUID
as `X-Request-ID` on the write only. A final 200 or 204 allows immediate
verification of the exact issue and title. If that acknowledgment is lost,
the receiving team needs an adapter that records the applied attempt when
the change commits. On the same issue's GET, return a single
`OpenEmployee-Applied-Attempt` header with that lowercase UUID and one strong,
nonempty `ETag` for the resulting version. Clear or replace the marker if
someone else changes the record. Never echo a request header or use an
editable issue field as proof. The receipt stores the attempt and a digest
of the version. These headers are an adapter contract, not capabilities
assumed of native Jira or GitHub. Without proof, keep the disputed edit on
hold. This includes older attempts made before the adapter was configured.

The sending owner needs current access to the parent's pinned knowledge
to read the original task and commitment IDs. If that access ends while
the receiving team's tracker permissions are being checked, the handoff
cannot be accepted, assigned or used to authorize a new write. The
original task's handoff panel also requires current access. After access ends,
the owner list omits the sender view and a sender-only lookup returns
404. The shared handoff review remains available to a current owner for
checking status or withdrawing the request.

The receiving owner verifies the child's outcome without a shared result.
Both owners must still have the required access when the original task
is ready to resume. If that check fails, the verified tracker receipt
stays on the child. Restore approved access and review the existing
result again. Do not repeat the tracker write. A successful confirmation
wakes the original task. Its model receives a reviewed evidence ID
only; the parent still needs its own outcome review. Fulfillment remains
a separate action, after every linked task has verified completion.

Either owner can withdraw an uncompleted agreement with
`DELETE /api/v1/peer-delegations/{id}`. Expired or withdrawn permission
cannot start new work. A change of policy, role, worker, ownership or
grant can also stop execution. A withdrawal cannot reverse a confirmed
provider change. Resolve any uncertain write and explicitly close stale
work before handling a replacement. Manual closure does not fulfill a
promise. A revoked, unspent offer may be replaced; an issued child stays
in the history.

## Take over a task

Send `POST /api/v1/tasks/{task_id}/change`:

```json
{"kind":"transfer","revision":1,"seat_id":"00000000-0000-4000-8000-000000000006"}
```

Select a different active worker on the same team. The operation checks
the pinned model and known proposed or verified app effects. The receiving
worker must independently be able to reopen every pinned knowledge
revision. A failed check leaves the original assignment and lease intact.
Successful transfer invalidates the old lease and pending approval.
An authoritative tracker must be reassigned upstream. Reviewed
calculations and private invitation replies cannot simply move with
a task. A personal source grant never transfers to the replacement.

## Set a research standby

As a signed-in team owner or company administrator, open a queued or
running private research task and expand **Standby for this task**. Pick
an eligible employee and a duration from five minutes to 24 hours. Choose
**Set standby**. Use **Remove standby** before naming a different employee.
Refresh after a lost response. Do not assume a timeout means a change failed.

The rule applies to one task revision. It is for a direct research brief
without attachments or a reviewed calculation. Both employees must have the
same team, active role version, execution mode, research policy, primary
and fallback model settings. They need their own access to the same
company-published collections. The requester must be allowed to assign both.
The standby needs a budget and an empty queue. Background study yields to
the recovered assignment. Setting a standby does not reserve money. At
recovery, the next call must fit the company's remaining budget and the
standby's remaining regular limit, including any study reservations. An
assignment at or above the approved priority threshold may also use the
standby's priority reserve. If the call would not fit, the task stays with
the original employee. Planning checks the limits again before reserving
the call. Neither a reviewer alone nor
an administrator-issued temporary employee session can authorize a standby.

If the execution lease expires, recovery fences the old executor, then
checks the authorization, current access, capacity and model again.
The replacement takes ownership of the task and uses its own permissions.
The pinned model, earlier evidence and spent research allowance remain
accounted for. The original employee keeps the commitment. A failed check
leaves the task with the original employee. A deliberate pause, an expired
rule, a restored backup or a lost owner role cannot trigger a transfer.
Uncertain external effects still require reconciliation.

The authenticated API exposes `can_set_standby` in task detail. Read
`GET /api/v1/tasks/{id}/standby?q=...` for the current `revision`, rule
`version` (initially null), `rule` and up to 25 candidates. Narrow the
name query when `more` is true. PUT to the same path with the returned
`revision`, `version`, selected `destination` ID and `duration_minutes`.
DELETE `/api/v1/tasks/{id}/standby/{rule_id}` revokes that specific rule.
Refresh on conflict, including after a different owner removed a rule.

## Contributor verification

Use a disposable PostgreSQL fixture cluster and the pinned toolchain:

```sh
cargo test --locked -p openemployee -p openemployee-store --lib -- peer_delegation::tests:: collaboration::tests:: pinned_knowledge_requires_an_independent_reviewer --include-ignored --test-threads=1
```

The worker tests use a loopback model, synthetic human sign-ins and a
Jira Cloud HTTP fixture. They establish workflow behavior, not live
provider support, identity-provider qualification or complete job coverage.
There is no standing worker-to-worker authority, open-ended instruction
generation, multi-hop delegation, automatic takeover of tracker writes, or automatic
disclosure of a recipient's private records.

To check the Work Desk before going live, ask two test owners to walk
through a read-only request with an approved test issue. Check that each
owner sees only the intended context. Withdraw the request before the
other owner accepts it. Refresh both inboxes and confirm that the request
has ended, the original commitment remains open and no task was assigned.
