# Recover work during a model outage

A task keeps its model across retries, interruptions and provider recovery.
Open its details as an authorized reviewer to check the current wait, assigned
AI employee and model. Check for pending approvals or uncertain writes before
changing anything.

### Recover a report after an action succeeded

When the task says the action was verified but the report failed, check
the receipt and **Usage**. Choose **Retry report only** to let the same
AI employee write a new private draft from that receipt. This can use one
more billable model call. It cannot run the action again. Review the new
draft before accepting or sharing the result.

Open **Verified receipt** to see when OpenEmployee recorded it.
An upstream record's update time is a different event. A report based on
an earlier receipt cannot establish what is current now. Request a new
authorized check if the state may have changed.

This option requires a direct text request, exactly one verified receipt,
the original model and worker configuration, current review and source
access and no unresolved effects. A timeout or interrupted call may
already have been billed. After a lost response, refresh the task before
making another decision. A failed or interrupted recovery waits for a
reviewer. Once report recovery is selected, use a linked follow-up for
different work, another model or a new action.

On an eligible task, `GET /api/v1/tasks/{id}` includes
`retry_report_receipt` for reviewers. Send that exact value as `receipt`
with the current task `revision` to `POST /api/v1/tasks/{id}/retry-report`.
HTTP 204 means queued, not completed. A second submission at the old
revision cannot queue another draft. If the task, evidence or permissions
change, read the task again.

### Recover ordinary work

For a task paused by an outage, missing model access or interrupted usage
tracking, choose **Review model options**. If the
current model has recovered, **Retry current model** keeps the same
assignment. To change it, choose **Review switch**, check the current and
proposed models, then **Switch and retry**. Cancel returns to the choices
without sending anything. If the reply is lost, **Check current task**
reads the result without submitting another change.

| Situation | What to do |
| --- | --- |
| A model call failed | Check the endpoint. The regular executor temporarily marks a profile unavailable after a transport failure, HTTP 429 or a server error. A held task stays on that profile. |
| Model access unavailable | Ask an administrator to restore access to the configured model on the execution host. Keep credentials out of the task and its notes. The blocked request did not start. |
| Usage tracking unavailable | The worker could not record the start of this request, so it stopped before sending it. Restore usage tracking before choosing a retry. The reservation still counts toward the budget. |
| Usage needs checking | Check the provider's records and the task's usage before retrying. A request may have gone through even if its final cost is missing. A new attempt can incur a second charge. |
| The endpoint recovered | Retry the held task with its current revision. During the 30-second cooldown a retry can remain held without making another model call. The timer does not retry the task for you. |
| New work needs to start | On first selection, a new task can use its configured backup if the primary is unavailable. It keeps the selected profile when the primary recovers. The backup must be distinct, accessible and tested against the exact role version. |
| The backup failed after the primary recovered | The task stays on the backup. To switch back, verify the primary against the current role and review the switch. Restoring the endpoint or passing replay alone does not move the task. |
| The role changed while work was on the backup | Have an administrator run the current role's replay against the backup. Retry after it passes. The previous role's result cannot authorize this version. |
| A budget or source rule prevented work | Resolve the limit or access issue. A cheaper backup is not an automatic substitute for an excluded or over-budget request. |
| The original task needs a different model | Review the task and explicitly request a restart on a tested alternative at a safe checkpoint. Do not resubmit an uncertain external action. |

A reviewer can inspect `GET /api/v1/tasks/{id}/model-recovery` without
restarting anything. It takes no query parameters. The response includes
the task revision and the display names and IDs needed for a decision:

```json
{
  "task_id": "388c24db-a531-4c58-8293-49a827628244",
  "revision": 7,
  "current": {"kind": "primary", "label": "Office", "id": "b4c2d3a3-1277-41c1-b535-ecbb31677ca3"},
  "alternative": {"kind": "backup", "label": "Reserve", "id": "430d32c0-e2cb-4956-9a4a-4cf35841909c"},
  "blocked": null
}
```

The current model may be a backup or a previous assignment's model. When
both configured models differ from it, the first eligible choice is the
primary. This check uses stored availability and replay evidence. It sends no
data to a model, reserves no budget, and cannot establish endpoint health.
Reviewers without current access to the task, referenced sources or calendar
replies get 404, as do requests for closed, unpinned or replay tasks.

When `alternative` is null, `blocked` explains why switching is unavailable:

| Code | Next step |
| --- | --- |
| `checkpoint` | Wait for active work or reconcile an uncertain result before switching. |
| `handoff` | Resolve the named delegation first. |
| `not_configured` | Ask the owner to configure a distinct alternative. |
| `unavailable` | Check whether the alternative is enabled and its cooldown has ended. |
| `replay_required` | Run the role's current replay against the alternative. |
| `access` | Check employee, team and source permissions. Do not copy restricted material to another model. |

For a [procedure review](procedure-discovery.md), the alternative needs the
watched collection and knowledge search. Check that the original watch,
source revision and reader grants are still current. Stopping and re-enabling
the watch does not authorize switching an earlier review. Only a follow-up on
a promise needs `commitment.record` for that discovery source.

To keep the pin, submit the current `revision` to `POST /api/v1/tasks/{id}/retry`.
For outages, model access and metering holds, retry also rechecks source and
calendar reply access. Losing access after opening the options prevents the
retry. A requester without review rights sees the general hold, without the
model, diagnostic details or recovery controls.
To replace it, submit `current.id` as `expected_model` and `alternative.id` as
`model` to `POST /api/v1/tasks/{id}/restart-model`:

```json
{
  "revision": 7,
  "expected_model": "b4c2d3a3-1277-41c1-b535-ecbb31677ca3",
  "model": "430d32c0-e2cb-4956-9a4a-4cf35841909c"
}
```

Use the actual task revision and profile IDs. The replacement must be a
configured, available alternative with a passing replay for the employee's
current role. The restart rechecks review rights, access to existing sources,
model data rules and pending work. It rejects active leases, unsettled writes
and outstanding named delegations. A successful restart returns 204, increments
the task revision, discards pending proposals and queues the task for planning.
Previous approvals do not carry over. After a lost response or conflict, read
the task again before deciding what to do.

For a user with usage access, `GET /api/v1/tasks/{id}/usage` shows the
existing reservations and calls. A failed request may still cost money.
Neither retry nor model restart refunds a reservation or resets the task's
call limit. A profile can currently qualify through role replay only if it is
credential-free, has a zero per-call ceiling and can receive replay data.

On reviewer task details, a `usage_unavailable` wait can include
`dispatch_attempted`. Only `false` confirms that this particular request
stopped before dispatch. A value of `true` records an attempt, not provider
acceptance or a confirmed charge. Older holds omit the field. Treat those
calls as potentially billable. Neither a missing cost nor a failed request
establishes a zero balance. Previous calls are independent.

### Image review

An image specialist reads only the approved image for the current task
revision. Its request uses the worker's spending limit and keeps the
original task model pinned. Before sending, OpenEmployee checks the
specialist, the current document approval, the task priority and both the
worker and company limits. If the approval expires or the reserved amount
no longer fits, the call stops. An unsent reservation still counts toward
the daily limit. Review the task's usage and request a new review if needed.

### Upgrading workers with requests in progress

Before applying migration 0155, stop intake and drain all executors. Stop the
old services before starting the upgraded installation. Do not run old and new
executors together: older binaries do not check which lease prepared a request.
Follow the same procedure for migration 0171. It stops older executors from
claiming a report retry as unrestricted work. Replace all workers before
resuming intake; an old worker may keep failing to acquire the task.

After the upgrade, an unused reservation from an earlier installation remains
visible and counts against the budget, but cannot start a call. The same rule
applies when a worker loses its lease or the task or policy revision changes,
even if the next worker uses the same model. Review **Usage** before retrying:
new planning needs its own allowance. A call already sent can still record
its final usage after a handoff. A pending call is not proof of failure;
check the provider's records before deciding whether to repeat the work.

The regression exercise uses a synthetic
loopback endpoint and a disposable database. It tests the executor's decisions
and accounting, not an external gateway's availability or invoice accuracy.
