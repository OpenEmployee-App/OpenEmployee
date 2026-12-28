# Verify an issue link after upgrading

Schema 150 records the permanent provider ID behind an
[authoritative issue link](connectors.md#authoritative-tracker-links).
An older link recorded only an address. The first read after an upgrade
cannot establish which issue an earlier approval referred to. A project
key or issue number can be reused.

**Before upgrading**, drain old executors and tracker pollers. Retain a
private record of the original permanent IDs from independent issue
history or verified receipts. Existing links pause for review. An
authorized team reviewer must confirm the original issue before the
poller can resume. A notification, a new assignment at the old address
or an old approval cannot clear the hold.

| Provider | Permanent ID to confirm | Do not substitute |
| --- | --- | --- |
| GitHub Issues | Positive numeric issue `id` | Issue `number`, repository ID or pull request |
| Jira Cloud and Data Center | Positive numeric issue `id` | Project key such as `OPS-7` |
| Linear | Lowercase issue UUID with hyphens | Display identifier such as `OPS-7` |

Confirm only if the original identity is established. If it cannot be
established, keep the task on hold and investigate with the tracker
owner. For an unresolved write, use the original action's **Check result**
path first. Do not retry the write to clear the hold.

## In the Work Desk

Open the task, then **Manage task > Issue tracker**. For an older link,
confirm the provider and issue address. Enter the **Permanent issue ID**
from the original record. Check the confirmation box and select
**Verify original issue**. Editing the ID clears that confirmation.

If the response is lost, select **Check current link**. Check the
saved ID before doing anything else. **Waiting for verification** means
the poller still needs to confirm the assignment. An earlier approval no
longer applies, even when the same person still owns the issue.

## Reviewer API

1. Read `GET /api/v1/tasks/{id}` for the current task revision and
   `GET /api/v1/tasks/{id}/tracker` for the link. Only links with
   `requires_identity_review: true` accept confirmation. Check that the
   provider, connection and external item match the original task.
2. Send `POST /api/v1/tasks/{id}/tracker` with the task revision,
   connection ID, exact external item and the independently verified
   permanent ID **as a string**. For example, for GitHub issue number 7:

   ```json
   {
     "revision": 4,
     "connection": "00000000-0000-4000-8000-000000000007",
     "resource": "7",
     "confirm_upstream_id": "671"
   }
   ```

3. A 204 response records the ID and invalidates earlier pending
   proposals and execution leases. The worker must still have current
   read access. Wait for a new provider check. A cooldown still applies.
   Refresh before acting on a conflict; confirmation cannot change the
   issue ID after it has been set.

## Check the result

Backup restore retains the permanent identifier and retry deadline,
but clears the last assignment check. A result from a poll started
before restore cannot make the link current. Wait for a new tracker
read before expecting the employee to resume linked tasks.

The link now shows `upstream_id`. A verified read must match the
authorized address and permanent ID on the same connection. A missing
or malformed identity blocks fresh work. `issue_identity_changed` means
the address now resolves to a different issue. `issue_already_linked`
means another task acquired this issue through a different address.
Inspect the original records; do not copy the replacement ID into an
existing link. A legitimate move requires separate review of the new
address and grants. OpenEmployee does not follow a move automatically.

For new links, the first complete authorized response records the ID.
Linking does not create an issue. An unassigned or unmapped issue stops
local work until an eligible assignee returns. Separate commitments stay
with their original owner. These checks do not give a provider atomic
write or assignment preconditions it does not support.
