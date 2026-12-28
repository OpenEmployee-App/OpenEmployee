# Personal decision inbox

The authenticated inbox shows work the signed-in person can review right
now. Requesting a task, seeing it in the directory, or belonging to its
team is not enough. Each result opens one task for inspection. Reading
the inbox never calls an external app, approves work, rechecks a remote
record or verifies an outcome.

## List decisions

Open **Review inbox** in the sidebar. Filter by decision type or employee.
Open a row to review the current action and evidence. **View tasks needing
review** switches to the wider task status filter; it can include work you
requested but cannot approve.

After you approve an action, close the details panel to move to the next
available decision on the same page. **Refresh** and **Try again** check that page
against current permissions. **First page** returns to the earliest
decisions. Use it to check for newly urgent work or when the page is empty.

The unfiltered first page can also show incoming handoffs, requests from
colleagues and team rounds needing attention. Open a handoff or round to
review it in context. Respond to a colleague’s request in the inbox.

```http
GET /api/v1/decisions?kind=approve&limit=25
```

```json
{
  "items": [
    {
      "task_id": "21129711-8358-422a-b848-648db67e7255",
      "seat_id": "dabb6a91-930f-4b66-8da4-688b12cb034b",
      "title": "Confirm the access ticket",
      "revision": 1,
      "kind": "approve",
      "requested_at": "2027-01-06T14:30:00Z",
      "due_at": "2027-01-06T16:00:00Z"
    }
  ],
  "next_after": null
}
```

All query parameters are optional. Filter by `kind` (`approve`, `reconcile`,
`computer` or `verify`) or `seat` (an AI employee's UUID). The default page size is 25;
an unsigned `limit` is bounded to 1 through 50. Use the opaque `next_after`
value as `after` on the next request with the same filters. Stop at null.
Restart from the first page when filters or access change.

The earliest open commitment linked to the task in the same team sorts
first. For a received handoff, the offer's expiry can shorten that window.
Undated items come last. Within a deadline the older request comes first,
using the task's most recent state update, then task ID for ties. Each
request reads a fresh snapshot; scheduled work and approvals can change
between pages. A deadline is not the validity period of an approval.

The inbox has no global total. Each request checks up to 128 scoped
candidates, stopping once a visible successor is known. Some pages can be
short. If the scan limit prevents safe pagination, HTTP 409 asks you to
narrow the request by employee or kind. A cursor is never derived from a
hidden row. Responses are private and must not be cached.

## Open the current task

Fetch `GET /api/v1/tasks/{task_id}` using the same identity. Recheck the
task revision, the action still offered and the current evidence. Discard
the old entry if access changed or another reviewer already acted. The
inbox does not include action arguments, approval digests, private reports,
provider receipts or the source team's task ID for a received handoff.

| Kind | What to inspect | Existing operation |
| --- | --- | --- |
| `approve` | The exact pending proposal, target, evidence and digest | Explicitly approve that proposal through the existing task review. |
| `reconcile` | An uncertain attempt with a supported independent check | Check the original attempt's result. Never repeat the write to find out whether it happened. |
| `computer` | Evidence from an uncertain run on a stopped computer | Review the run and decide whether to close the task without verification. Closing it does not retry the run. |
| `verify` | The current report and its verified evidence | Verify the outcome at that task revision. Sharing a result requires separate permission. |

For a page review, **Expected** is the state in the proposal, not a fresh
read of the external page. Compare it with **Proposed**, including any review
reference or status group. **Full action record** shows the complete target
and arguments. If the change is unfamiliar, the review lists each argument.
An approval applies to that exact proposal for up to 15 minutes. Required
verification can shorten the window. If your sign-in or verification expires
before the decision is saved, sign in or verify again, then review the
current action. Changing the proposal requires another approval.

An expired chat card can't save a new acceptance, completion or approval,
even if you clicked while it was still valid. Request a fresh card or open
the task to review it. A response already saved in time still counts.

**Check result** reads the original record. If the record doesn't confirm
the change, work stays on hold. **Check again** repeats only that read.
If access or the task changes, refresh before taking another action.
For a proposed outcome, inspect **View supporting receipt** and use
**Back to outcome** to return. Only put information intended for the
requester in the optional shared result. Check **Open commitments** for
outstanding promises, their owners and deadlines. Approving an action
doesn't fulfill those commitments.

Source rights, team role, current bindings and the specific decision's
checks still apply. A received [handoff](delegation.md) also needs a
separately authenticated reviewer other than the sending owner. Only a
receiving owner can verify its outcome; verification does not forward the
recipient's private evidence. Admin inspections record the displayed task
IDs. Opening the inbox does not create a new authorization.

Generic holds and unsupported recovery paths remain on the affected tasks.
An empty inbox does not mean all outstanding work is complete.
