# Review published procedure changes during idle time

Use a procedure watch when a particular duty depends on a small set of
company procedures. For example, a loan registrar can check a newly issued
transit rule and quote the current approval requirement for the team owner.
A watch creates a private research task. It does not approve a shipment,
update the handbook or publish an answer.

## Set up the seat

1. Publish a role with a named duty, evidence criteria and one discovery
   rule. The role is portable; the installation chooses the actual collection.
   This example deliberately has no application capabilities.

```json
{
  "schema_version": 1,
  "role": "loans",
  "title": "Registrar",
  "mission": "Review transit rules.",
  "duties": [
    {
      "id": "transit",
      "description": "Check transit changes.",
      "evidence": ["Quote the current requirement."]
    }
  ],
  "capabilities": [],
  "discovery": {
    "source": "procedure_changes",
    "duty": "transit",
    "cadence_minutes": 10,
    "horizon_minutes": 240,
    "daily_limit": 2
  }
}
```

2. Deploy a non-replay seat. Set its regular daily model budget, the company
   budget and a primary model with an approved per-call ceiling. The model
   must be available to this seat and allowed to receive `human.request`,
   `knowledge.search` and `knowledge.collection.<collection UUID>`. Company
   controls must permit those sources and the search capability.
3. Choose a **locally published** knowledge collection dedicated to this duty.
   Give the seat principal read access. The person enabling the watch must
   independently have read access and be a team owner or company admin.
   An admin role alone cannot open the source. Publish documents with
   `authority: "procedure"`; references, messages and transaction records do
   not start reviews.
4. In [Worker research](worker-research.md), select the same duty and
   collection at a checkpoint. This is a separate authorization. A research
   policy can cover several collections; this watch can select only one.
   Neither wider research nor deep search widens the watch.
5. In **AI employees** open **Manage** for the employee, then **When idle**.
   Check the duty, evidence, lookback and daily limit. Select one collection
   and choose **Enable procedure reviews**. Identical names have a short
   identifier next to them. Nothing is selected automatically. Stopping the
   watch does not undo any previous work. After an uncertain reply, choose
   **Check setting** before making another change.

   If no collection is offered, check both people's source permissions and
   the employee's research scope. If the current selection is unavailable,
   the app withholds its name. Check access or stop reviews. A new grant
   does not by itself reauthorize an old selection.

   API clients can instead read
   `GET /api/v1/seats/{seat}/discovery`. Check the current `rule`, `duty`
   and eligible `collections` (each has `id` and `name`). Use the returned
   digest and a listed collection ID in `PUT /api/v1/seats/{seat}/discovery`:

```json
{
  "role_digest": "<current role digest>",
  "enabled": true,
  "collection_id": "2af24bb0-7f4b-4322-8fd5-b98fdbb779bf"
}
```

To stop the watch, PUT the current `role_digest` and `"enabled": false`;
omit `collection_id`. A role using `open_commitments` also takes no
collection ID. There is one discovery rule per role, disabled by default.

## What runs and when

- The executor scans a due seat only when it has no lease or open task.
  Waiting for a decision counts as open work. Paused, disabled, replay and
  release-pending seats do not scan. At claim time, higher priority wins;
  an ordinary assignment wins a tie with a discovered task.
- `cadence_minutes` is 5 to 1,440. After an eligible scan, the next scan is
  scheduled from the current time. A long outage does not create a burst
  of missed scans. `horizon_minutes` is a publication lookback of 1 to
  10,080 minutes. The first scan can pick up a recent publication from
  before opt-in. A watch is not a complete changelog: a short lookback or
  extended busy period can leave older changes outside the window.
- Each scan can start one review, oldest eligible publication first.
  `daily_limit` is 1 to 24 starts per seat per UTC day. Closing a review,
  restarting an executor or toggling discovery does not clear that count.
  The same seat cannot rediscover the same object revision. A later
  publication with a new revision can qualify.
- Only the latest effective, readable revision qualifies. The whole
  procedure must fit in one to six indexed passages and 12,000 bytes of
  combined text, titles and locators. Paired governing and superseded
  passages need a separate [precedence review](governing-passages.md).
  For large procedures or a historical comparison, assign a human-directed
  research task instead. Synchronized and live collections are not watch
  targets; the review does not ask a connector to refresh unrelated matches.
- The scan checks regular capacity for one primary model call. Only ordinary
  task planning can reserve spend. Budget and source checks still apply at
  execution. The watch does not preauthorize spending from a priority reserve.
  Before sending a prepared discovery call, the executor rechecks current
  company and employee limits and the task's current priority. Lowering the
  regular limit below the reserved total can stop a pending review even if
  urgent capacity remains. The original reservation still counts; the check
  does not add a second charge.

When assigned work arrives after a review is queued, the next claim still
prefers the assignment at equal priority. A task waiting for a person can
allow separately authorized [study](onboarding.md) but prevents a new
procedure scan. A new assignment interrupts the study even if that
assignment closes before a model can start.

An `open_commitments` rule watches the seat's own promises instead of a
knowledge collection. The same regular budget check applies, including
for a zero-cost model: configure both limits. The primary model must be
available and permitted to read `human.request` and `commitment.record`.
If a scan skips a promise, it remains open for the next scheduled check.
The new task references a specific promise revision.
The executor checks the current promise and responsible seat again before
starting a model call. Withdrawing or replacing it after planning stops
that call. Closing the task does not mark the promise fulfilled.

Both types of watch remember who approved them. Repeating the same
settings as that owner keeps the approval. Stopping and restarting the
watch, changing its owner or removing that owner's team authority ends
the old approval. Reinstating an owner does not restart a stopped watch.
A change to the worker's team, role version, mode or identity also
requires a new opt-in.

**Upgrade to schema 166:** drain the old executors before upgrading.
Earlier commitment follow-ups have no record of which watch started them.
They keep their history, count toward the original daily limit and cannot
start a new call or action on a later approval. Review open follow-ups,
reconcile any previous attempts, then close or assign the remaining work
separately. The same promise revision will not be rediscovered. Existing
procedure reviews already record their approval and keep it.

## Review and recovery

Open the task's **Recent activity** as an authorized reviewer to see
whether an idle check found a changed procedure or a commitment due for
follow-up. The entry shows the time and reason only. It does not expose
the source text, relationship code or names of other employees.

`enabled` means a watch is configured for this role version. Check
`binding_current` too. `collection_id` is returned only for a currently
valid binding visible to the caller. If a reader grant changes or the
research policy is saved again, verify the duty and grants and explicitly
select the collection again. Replacing a grant does not revive an earlier
approval. Losing team ownership withdraws the owner's watch. Check
`next_scan`, `started_today`, open work and spend before treating an idle
seat as stuck.

The task is titled **Review a changed procedure**. The intake and discovery
history do not copy source text. Planning resolves the exact revision under
the worker's current rights. The model can prepare a draft or escalate
uncertainty. A nonempty `requirement` must be copied verbatim from a cited
passage. The worker cannot expand this assignment into another search or
an external action. Check the cited passage against the actual duty before
accepting any recommendation. A matching quote does not prove the worker
chose the right requirement.

A replacement revision, withdrawal, changed access or a seat policy change
can stop dispatch or invalidate a late answer. If a source rule blocks or
redacts a required passage, the worker cannot quote the altered text as
the published requirement. Re-enabling a stopped watch does not revive the
old task's authorization. Inspect the held task and resolve or close it
before expecting new idle discovery. A previous model reservation can still
count against spend. No publication is rolled back by disabling the watch.

## Evidence

The PostgreSQL tests in `crates/store/src/discovery/procedure_tests.rs`
exercise grants, cadence, competing executors, priority, daily limits,
revision changes and proof checks. The application test in
`crates/app/src/api/procedure_discovery_tests.rs` uses the authenticated
API and executor with a loopback model. Its quote and token counts are
synthetic. These checks do not establish model judgment or live connector
behavior.

The sustained queue case submits eight pairs of ordinary and urgent requests,
including duplicate submissions. It changes the research policy halfway
through and explicitly re-enables the watch. The old review cannot reserve
a model call under that new approval. A final urgent assignment interrupts
study, and competing scans can start only one more review before the
configured daily limit of two. The test advances the due timestamp locally
and uses a second store on the same database; it does not simulate lost
database writes.
