# Schedule one reviewed invitation before a deadline

Use this for a single timed Google Calendar or Microsoft Graph invitation.
The seat needs the scheduling operation and a grant covering the exact
organizer and every guest. See [Google setup](connectors.md#schedule-a-google-calendar-meeting)
or [Graph setup](connectors.md#schedule-a-microsoft-graph-meeting). A read
grant, another employee's booking or a higher task priority is not permission
to contact anyone.

## Choose a time and audience

1. Ask for the meeting on the calendar of the responsible employee. Confirm
   the title, organizer, guests, start, end and named time zone together.
   Use one to twenty individual lower-case email addresses. Mixed case,
   duplicates and the organizer appearing in the guest list are rejected.
   OpenEmployee does not infer that aliases or group addresses refer to
   the same person.
2. Review the exact invitation. The start must be in the future. Use
   whole minutes, consistent UTC offsets and a duration of one minute
   to eight hours. A move also needs the previous verified invitation.
3. If an overlapping booking prevents the send, check the calendar and
   choose an available time. The task event is
   `calendar.availability_not_confirmed`. It does not name another
   appointment, team, guest or task. A different invitation needs its own
   approval. A failed local reservation creates no send attempt or promise.
4. If a send may already have happened, reconcile the original attempt.
   Do not send another invitation to test whether the first one arrived.
   A matching organizer copy, exact audience, time, event identity and
   attempt marker are required for confirmation.

Check the organizer's copy if the dates look right but the invitation is
still unconfirmed. Google can return a placeholder end time when
`endTimeUnspecified` is true. Outlook can show a draft change that hasn't
been sent to guests. Graph must return `isDraft: false`. Neither a
placeholder nor a draft can confirm the meeting, its replies or a
cancellation. For a pending move, verify the original attempt again once
the organizer has resolved the discrepancy.

All executors in the same company database reserve the organizer and
guests together when journaling an approved send. A 09:00 to 09:30 meeting
conflicts with 09:29 to 09:45, even through another calendar connection or
in a different time zone. A 09:30 start is adjacent and still needs
provider availability. To [move an existing meeting](connectors.md#move-a-confirmed-invitation),
choose a time completely outside its original interval. Moving 10:00-11:00
to 10:15-11:15 is intentionally unsupported: free/busy cannot distinguish
the original appointment from another conflict inside that overlap.

## What survives a delay

| Situation | Effect on scheduling |
| --- | --- |
| Higher priority work is ready | If the seat owner enabled interruption, a sufficiently urgent assignment can take over **before** the invitation is journaled. The invitation task keeps its proposal, approval and pinned model. Authority, approval validity, time and capacity are checked on resume. |
| Preflight refuses the invitation | The new reservation is released and the planned invitation commitment is withdrawn. A failed move leaves the old time protected. |
| A booking is reinstated during the availability check | If another connection has verified that booking, an overlapping invitation stops before sending. Review the organizer's calendar and choose another time. |
| The original invitation receipt, deadline, linked task or a guest reservation changes while checking availability | The broker checks the original dependencies again before sending. Review the current promise and participants before trying a new proposal. |
| A reply is lost or the provider copy does not match | The planned commitment and all participant slots remain attached to the original attempt. An uncertain move protects both time windows. Readback never resends. |
| A send or move is confirmed | The verified receipt records the actual attempt. The seat's scheduling commitment becomes communicated. Only a verified move releases the earlier time. Earlier receipts stay in history. |
| A guest declines, an event disappears, or a cancellation record is incomplete | Keep the reservation. A reply, missing event or sparse deletion is not a confirmed cancellation. |
| [A status check proves cancellation](connectors.md#check-whether-a-meeting-was-cancelled) | Release just that invitation's time. A subsequent verified reinstatement protects it again. Neither reading settles the promise, sends a cancellation, proves attendance or changes another appointment. |

The provider must still check availability for every participant. A local
reservation cannot lock another scheduler outside this installation. If a
separate system changes an event after preflight, inspect the organizer
copy. These controls do not establish inbox delivery, attendance or
cancellation authority.

## Separate interruption from spending

For example, an owner can let priority 80 interrupt a seat while an
administrator restricts its additional budget to priority 90. At priority
80 the work still needs ordinary capacity. At 90 the worker can use the
configured reserve only if the company hard cap also covers the call.
An interruption does not increase the budget or authorize either invitation.

The authenticated API uses these independent settings:

- `POST /api/v1/seats/{seat}/interruptions` with the previous `expected`
  threshold (or null) and the new `threshold` from 1 to 100. A null
  threshold disables interruption.
- `POST /api/v1/tasks/{task}/priority` with the current `revision` and
  `priority` from 0 to 100. Only a higher priority meeting the interruption
  threshold can displace the current task.
- `POST /api/v1/seats/{seat}/budget` with `daily_ceiling`, `priority_reserve`
  and `reserve_priority`. Monetary limits are in millionths of a dollar.
  Existing reservations still count after an interruption.

## Upgrade and verification

Drain old executors before deploying migration 131. It reconstructs future
and in-progress reservations for journaled, uncertain and verified invitations.
It keeps independently overlapping older appointments, skips rejected
attempts and superseded times, and checks the latest verified cancellation
status. Inspect unresolved sends through the original task. Never delete a
reservation or mark an invitation verified by hand.

To reproduce the local scenarios, use a disposable PostgreSQL cluster with
permission to create test databases. Run from the source checkout:

```sh
cargo test --locked -p openemployee -p openemployee-store --lib -- --include-ignored --test-threads=1 execute::jobs::tests::calendar:: live::calendar_slots::
```

The tests use synthetic model and calendar services over loopback. One test
changes the default profile directly in its fixture during an interruption
to distinguish the original model from the one assigned to new work.
No real account, provider delivery, customer calendar or external scheduler
was qualified.
