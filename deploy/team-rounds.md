# Team rounds

Use a round when one worker owns an outcome that depends on several
named teammates. For example, a manager can ask five coordinators to
check five shipping lanes. A late fifth check should be recognizable as
both completed and late.

## Assign a round

1. Open the manager's current top-level task in **Work Desk**. Select
   **Manage task** and then **Plan a team round**. You need current review access to the task and
   permission to request work from each selected seat. You will be the
   escalation owner. The manager keeps the commitment.
2. Describe the outcome. Choose a duty of the manager's installed role.
   Use stable project, period and work item IDs. For example, use
   `freight`, `2027-W04` and `dispatch-81`. Two requests for the same
   work in the same team should use the same IDs.
3. Enter a future check time and a later cutoff in the business time
   zone. Use an explicit zone such as `America/New_York`. The desk
   rejects ambiguous or nonexistent local times at daylight transitions.
4. Choose one to 32 different available seats on the same team. Enter a
   question and the proof required for each. Match IDs when names repeat.
   The recipient gets these instructions, the deadline and the round ID.
   The parent task's input, drafts and credentials are not copied.
5. Select **Review assignments**, confirm the intended seats and times,
   then **Assign now**. This creates the commitment and all child tasks
   together. Opening the planner and reviewing the list create no work.

Assignments enter the normal queue immediately, with each worker's own
permissions, review rules and budget. No chat messages are sent by this
operation. Replay uses only replay teammates and synthetic fixture effects.
For a fixed recurring assignment, approve a separate [schedule](#repeat-a-round).

## Repeat a round

A schedule is a standing human instruction for **2 to 52 daily or weekly
rounds**. Start with a current top-level task to select a manager and duty.
Review the outcome, every named recipient, each question, the required
evidence and the entire time window before authorizing it. You need review
access and permission to request work from the manager and every recipient.
You remain the escalation owner. Closing the source task does not end the
schedule. Pause or revoke it explicitly.

In **Plan a team round**, enter the **Business time zone**. Choose a
schedule template to fill in just the timing fields, or set **Frequency**
to **Daily** or **Weekly** yourself.

| Template | Start | Check | Due | Last date |
| --- | --- | --- | --- | --- |
| Morning check-in | Next Monday at 9 AM | 10 AM | 11 AM | Friday of that week |
| Friday roundup | Next Friday at 2 PM | 3:30 PM | 5 PM | Fourth Friday |

Both templates start on a future local date, even if today is Monday
or Friday. They preserve your time zone, duty, work IDs, questions,
evidence requests and roster. Change any time or count before review.
Daily means consecutive calendar days: extending the morning check-in
past five days includes the weekend. To recalculate the first date after
changing time zones, reapply the template.

Set the first start, number of rounds, check time and deadline in the
business time zone. Select **Review assignments** and check the calendar,
including overnight deadlines and the total number of assignments.
Only **Authorize schedule** saves the calendar. If the response is lost,
select **Retry same schedule** to recover the original authorization.

In **Round schedules**, select the outcome to inspect the approved roster
and each occurrence. **Pause schedule**, **Resume schedule** and **Revoke
schedule** appear when available to you. **Refresh schedule** reloads that
calendar; **All schedules** returns to the list. For issued dates,
**Inspect** opens the linked round and its evidence.

The first start must be in the future and within 366 days. Choose a check
after the start and a cutoff after the check but before the next local
start. The server preserves those wall-clock times in the named business
zone. If any occurrence would have a missing or ambiguous time at a clock
change, choose different hours. The local start date, such as `2027-01-29`,
is the period ID. This reserves the same project, duty, period and work item
as a one-time round. An overlap rejects the entire new schedule.

Approval saves a finite calendar. The regular executor checks for due
rounds, and the fixture executor handles replay schedules. Each issue
creates a **new manager task**, one commitment and one linked task per
named seat. No seed input, chat route, draft, credential or tool grant is
copied. The workers still use their own permissions and budgets.

If no executor issues a round before its check time, that date counts as
missed. On restart the executor records expired dates together without
issuing stale assignments. It may issue the current period only while
its check time is still ahead. Pause and hold do not move dates forward.
Previously issued rounds keep their own promises and deadlines.

- **Held:** check the owner, manager, named seats and their requester
  permissions. A missing or paused recipient does not reduce the roster.
  `prior_incomplete` means an earlier round lacks verified proof or the
  owner can no longer review all of its evidence. A worker may still
  have access after the owner loses it. Check missing outcomes and
  restore authorized access before resuming. If a pinned worker identity,
  role or execution mode has changed, revoke the schedule and approve a new one.
- **Paused:** a team reviewer or administrator stopped future work, or a
  backup was restored. Only the original owner can explicitly resume after
  current access, roster and prior evidence checks pass. To resume a paused
  or held schedule the owner must still be able to review the evidence for
  each issued round. A result submitted late does not by itself restart work.
- **Revoked:** unissued future dates are canceled. This cannot be undone.
  A reviewer can revoke an unavailable owner's schedule. Revocation does
  not reverse effects or close work already assigned.
- **Completed:** all dates have been issued or missed. Check the linked
  rounds for actual outcomes; the calendar alone does not prove performance.

## Check progress

**Review inbox** shows the next three rounds needing your attention as
escalation owner, earliest deadline first. Clear the decision and employee
filters and return to the first page to see them. Each entry shows the
promised outcome, deadline and number of assignments to check. Select
**Check round** for the current roster. If someone resolved a blocker
since the inbox loaded, the detail shows the newer result. This read
does not send reminders, approve work or move a deadline. A reviewer who
is not the escalation owner can still use **Team rounds** for their team.

Use **Team rounds** and **Refresh rounds**. The filters count the loaded
rounds only; use **Load more rounds** to inspect older ones. Select an
outcome to see the original roster and open an individual task. Reading
this view does not wake the team or call a model.

Round progress requires permission to read the evidence behind the parent
and **every named assignment**. If access changes or an assignment moves
outside the team, the affected round disappears from the list, its detail
page, the Review inbox and private chat counts. Other rounds remain visible.
The original assignments and deadlines stay in place. After access returns,
refresh to check the full roster and any proof that needs review.

You can also start in **Tasks**. Open the coordinating task or one of
the named assignments and look under **Open commitment**. **View round**
checks the latest roster before opening it. The verified count refers
to assignments, not the manager's final result. A task that only shares
the promise does not get a shortcut. The shortcut also requires access
to the round and its supporting records.

- **First picked up** is the first lease for that assignment. Queuing,
  opening or approving a task is not proof of the requested outcome.
- **Needs attention** includes blocked work, approvals, unavailable
  owners, changes of assigned seat and any unverified work at check time.
  There is one outstanding check per assignment, visible even if no
  scheduler ran. Open the desk for the full list or request private counts.
- **Delivery** describes a separate workplace result route, if any. A
  verified message is not an outcome. Reconcile uncertain delivery; do
  not send another copy to a broader audience.
- **Verified** requires the named seat's completed, reviewed outcome
  with evidence, or a verified fixture readback in replay. Access changes
  can invalidate proof. Manual closure, reassigning a child and disabling
  a worker do not shrink the expected count. A late completion clears the
  outstanding check and retains **Deadline missed**.

The child count is separate from fulfilling the commitment. The manager's
own task must also finish. A reviewer closing the promise must still be able
to inspect the manager's evidence and every named assignment. If a reviewer's
access expires after the last result arrives, the promise stays open for a
reviewer with current access. Completing it later does not erase a missed
deadline. Review an unavailable escalation owner with an authorized team
lead. A new employee with the same name does not inherit the original
worker's place.

If a directly requested manager task also needs a [cross-team
handoff](delegation.md), select the round's existing promise. The helper
can confirm the agreed operation to the manager without joining the named
roster. With four of five reports in, a helper's confirmation still leaves
one report due. If a tracker write is in doubt, the receiving team checks
the original attempt before returning its confirmation. The sending team
keeps the promise and reviews its own outcome separately.

## Ask from Slack or Teams

The escalation owner can request a private count of outstanding checks
without opening a browser. Enable chat cards, map the employee's account
and configure an intake route for the manager's seat on the exact channel
or conversation. Ask `/openemployee rounds` or `/openemployee what needs me?`
in Slack, or invoke the Teams `openemployee_rounds` task module.

The response separates assignments needing attention, open, overdue,
verified and late. The same assignment can be both open and overdue.
Counts include only the routed manager's rounds for which you are the
escalation owner, retain review rights and can still read the evidence.
Chat does not borrow access from a browser sign-in.
Work that originated in chat stays scoped to that conversation and
connection. For scheduled rounds the original request sets that boundary,
even though each new manager task has no copied reply route. Withdrawing
the original route removes those private counts from chat. A second
workspace with a matching display name cannot substitute for it. The
response contains no task text, evidence, names or approvals. Open Work
Desk to inspect a specific assignment.

### Check overlapping schedules locally

On a disposable PostgreSQL cluster, set `DATABASE_URL` and run:

```sh
cargo test --locked -p openemployee-store --lib cards::round_status::tests::overlap -- --ignored --test-threads=1
```

The Friday scenario in `crates/store/src/cards/round_overlap_tests.rs`
uses a mapped Teams requester and the real scheduling and replay paths.
Two calendars for the same work cannot both reserve Friday. The loser
is rejected in full: review its later dates before submitting another plan.
Two independent work items can start together, with five checks each.
Withdrawing one assignment's source from the reviewer leaves one visible
round and five overdue checks. Restoring access shows both full rounds again
without creating new assignments.

For the shared job, five unassigned helper results do not count toward
the named roster. Four workers supply fresh proof, including a check of
an unchanged value. After a simulated outage, the owner sees one overdue
decision. A repeated approval callback accepts it once. Proof from the
fifth worker clears the decision and preserves the missed deadline.
Two skipped periods are recorded without issuing stale assignments. The
owner explicitly resumes the held calendar for its remaining future date.

The fixture advances database times, uses private status reads and issues
one approval card explicitly. It does not post a team announcement, install
a chat app or verify delivery to a live tenant.

## API

Use the authenticated `/api/v1` prefix. See the [v1 contract](../schemas/team-rounds-v1.json).
Get `/tasks/{parent}/round-options` for the eligible duties and seats, then
POST to `/tasks/{parent}/rounds` with a unique `Idempotency-Key` header:

```json
{
  "revision": 1,
  "project": "freight",
  "duty": "exception",
  "period": "2027-W04",
  "work_item": "dispatch-81",
  "zone": "America/New_York",
  "outcome": "Resolve the carrier exception",
  "check_at": "2027-01-29T15:00:00Z",
  "due_at": "2027-01-29T17:00:00Z",
  "reports": [
    {
      "seat_id": "e481b201-6e2a-4b89-8668-a9481da9744d",
      "question": "Was the westbound consignment released?",
      "evidence": "Carrier scan and timestamp"
    }
  ]
}
```

Substitute current IDs, parent revision and future RFC 3339 instants.
Use one line per field: 220 UTF-8 bytes for the outcome and question,
512 for evidence. Project, period and work item are at most 80 ASCII
letters, digits, dots, underscores or hyphens, starting with a letter or digit.

The response is 201 on creation or 200 for an identical retry, including
a reordered roster. The server checks both the request key and the logical
occurrence. A changed plan under either identity returns 409. After a lost
response, retry with the same key and body. For an actual conflict inspect
the existing work before issuing a different request.

GET `/rounds` for up to 25 rounds, most recent first. Use `?before={next}`
when the response includes a non-null cursor. GET `/rounds/{id}` to refresh
one round. Both are restricted to authorized reviewers with access to
the parent; administrator inspection is logged.

### Schedule API

POST `/api/v1/tasks/{parent}/round-schedules` with the current parent
revision, a new `Idempotency-Key` header and the following shape. Use
future RFC 3339 instants. The example starts at 09:00 New York time, with a
10:00 check and a noon cutoff.

```json
{
  "revision": 1,
  "project": "freight",
  "duty": "exception",
  "work_item": "dispatch-81",
  "zone": "America/New_York",
  "outcome": "Resolve the carrier exception",
  "cadence": "weekly",
  "count": 6,
  "start_at": "2027-01-29T14:00:00Z",
  "check_at": "2027-01-29T15:00:00Z",
  "due_at": "2027-01-29T17:00:00Z",
  "reports": [
    {
      "seat_id": "e481b201-6e2a-4b89-8668-a9481da9744d",
      "question": "Was the westbound consignment released?",
      "evidence": "Carrier scan and timestamp"
    }
  ]
}
```

Use `daily` or `weekly`. Creation returns 201 and a schedule. An identical
retry with the same key returns 200 and the current schedule. A changed
request or overlapping occurrence returns 409.

- GET `/api/v1/round-schedules` returns `items` and a nullable `next`
  cursor. Request `?before={next}` for the next page of up to 25.
- GET `/api/v1/round-schedules/{id}` returns `schedule` and `occurrences`.
  Each date includes its period, three times, state and, after issue,
  `round_id` and `task_id`. The schedule shows the approved roster size
  (`expected`), period count (`count`), `issued`, `missed`, `next_at`,
  `state`, `reason` and available controls. Neither read issues work.
- POST `/api/v1/round-schedules/{id}/pause`, `/resume` or `/revoke`
  using the same schedule URL prefix and `{"revision":1}` with the latest
  **schedule** revision. Issuance and holds advance the revision too.
  A 409 requires a fresh read and review. On success the response is the
  updated schedule.
