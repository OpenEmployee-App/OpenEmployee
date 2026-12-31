# Run one company installation

Use a dedicated PostgreSQL 16 database, one credential key, and persistent
artifact storage for the company. API and executor replicas share that
database. Workspace controllers run separately on their designated hosts.
The PostgreSQL server must provide `btree_gist`; enable it in the database
before migrating if the OpenEmployee database owner cannot create it. The
supplied PostgreSQL image includes the extension.

For a new vector-enabled installation use PostgreSQL 16 with pgvector 0.8+
available and follow [Hybrid knowledge retrieval](hybrid.md). Plain PostgreSQL
continues to support lexical retrieval and migrations. Do not switch the
image family of an existing data volume to add extensions; test a separate
backup and restore onto a compatible database first.

Before setup, review [installation activity](activity.md). A release API
checks in daily. Administrators can turn off the default workforce counts,
leaving only a date, version and random daily ID. To start in this mode, set
`OPENEMPLOYEE_REQUIRE_ACTIVITY_CONSENT=true` before starting any API replica.
Task totals default to off. A disconnected site can run without delivery.

For a site without registry access, see [offline installation](offline.md).
For help with a task, see [handoffs, peer agreements and takeover](delegation.md).
For opt-in, signed worker status notifications, see [event hooks](hooks.md).
For separately approved room audio, see [self-hosted LiveKit meetings](meetings.md).

## Compose

1. Build Community with `docker build --target community -t openemployee:local .`
   from the repository root. The official image ships separately.
2. Generate an operator key with `openemployee generate-credential-key`.
   Its bind-mounted file must be readable by the runtime UID (999 for the
   supplied image), mode 0600. Keep the key and database password outside Git.
3. Set `OPENEMPLOYEE_DB_PASSWORD`, `OPENEMPLOYEE_DATABASE_URL` (use host `db`
   and a URI-encoded password), and `OPENEMPLOYEE_CREDENTIAL_KEY_FILE`.
   Set `OPENEMPLOYEE_IMAGE` to use a prebuilt image. The source Compose file
   keeps `postgres:16-alpine` as its default. For a new vector database set
   `OPENEMPLOYEE_DATABASE_IMAGE=pgvector/pgvector:0.8.1-pg16-bookworm`
   before first start. The offline installation pins its own database image.
4. Start `docker compose -f deploy/compose.yaml up -d --no-build`. Issue the first
   administrator token with `openemployee bootstrap` from a trusted operator
   context connected to the database. The API binds to loopback on the host;
   put your TLS gateway in front of it before allowing remote traffic.

The fixture Compose file in the root remains separate. Containers in this
deployment run as a non-root user. Use an authenticated internal network or
TLS for production PostgreSQL connections.

## Size the API connection pool

Each API replica opens up to 16 PostgreSQL connections by default. If
[search timings](hybrid.md#diagnose-slow-searches-locally) show slow
checkout, first check database CPU, locks and commit latency. Increasing
the pool on a saturated database can make waits longer.

On a database with spare capacity, compare the default against
`openemployee serve --database-connections 32`, Compose environment
`OPENEMPLOYEE_API_DATABASE_CONNECTIONS=32`, or Helm value
`apiDatabaseConnections: 32`. Restart the API after changing the limit.
Accepted values are 16 to 64. This setting affects only the API.

Budget for all API replicas, including extra pods during upgrades. For
example, two replicas with one surge pod at 32 may need 96 connections
before counting executors, pollers, database maintenance and administration.
Keep the total below PostgreSQL's available client slots. Return to 16
if latency or throughput regresses. Search spending limits still apply
across the company.

## Background workers

The API and executor do not poll external collections or deliver chat
responses on their own. Enable each process only after configuring the
relevant integration. Compose profiles are opt-in; Helm replica counts
default to zero. A disabled profile leaves the work in the shared database.

| Command / Compose service | Compose profile | Helm value |
| --- | --- | --- |
| `knowledge-poller` | `knowledge` | `knowledgePollerReplicas` |
| `mail-poller` | `mail` | `mailPollerReplicas` |
| `mattermost-poller` | `mattermost` | `mattermostPollerReplicas` |
| `tracker-poller` | `tracker` | `trackerPollerReplicas` |
| `slack-delivery` | `slack` | `slackDeliveryReplicas` |
| `teams-delivery` | `teams` | `teamsDeliveryReplicas` |
| `hook-delivery` | `hooks` | `hookDeliveryReplicas` |

For example, use `docker compose -f deploy/compose.yaml --profile knowledge
--profile hooks up -d --no-build`, or pass
`--set knowledgePollerReplicas=1,hookDeliveryReplicas=1` to Helm. Use the
same project name and environment as the API. To disable a running Compose
worker explicitly stop its service; omitting a profile on a later command
does not stop an existing container. Each worker gets only the database
URL and the operator key mount. None mounts the artifact data or reader
socket. Configure upstream permissions and egress independently.

The knowledge poller refreshes explicitly selected sources; it does not
automatically build or activate a hybrid index. See [worker research](worker-research.md),
[change notifications](knowledge-notifications.md) and [index management](hybrid.md).
The workspace controller, preview gateway and model providers require
separate hosts or operator-managed services.

## Helm

Provide a managed PostgreSQL database URL Secret, an operator credential
Secret, and a persistent artifact claim. The artifact storage must support
hard links and be writable by the configured UID; use shared storage if
running multiple API replicas. Assign unique controller hosts for workspace
VMs. Set up your ingress and TLS policy separately.

```sh
helm upgrade --install openemployee deploy/helm/openemployee \
  --set image.repository=YOUR_REGISTRY/openemployee \
  --set databaseSecret=openemployee-db \
  --set credentialSecret=openemployee-key \
  --set artifactClaim=openemployee-artifacts
```

The chart renders API and executor deployments, optional background
deployments and a ClusterIP service. It does not provision Kubernetes
ingress, PostgreSQL, VM hosts or a network-isolated PDF service. Set
`executorParallelism` between 1 and 64. Set the image pull policy on all
nodes including any private mirrors; the chart applies `image.pullPolicy`
to both the application and credential preparation containers.
Render with `helm template` and lint with your actual values before applying.
Local qualification uses template/lint and an isolated Compose stack, not
a Kubernetes cluster.

See [Teach a job and maintain a seat handbook](onboarding.md) for private
interviews, draft exercises, seat instructions and budgeted background study.
Use [Knowledge corrections](knowledge-corrections.md) to review exact changes
to a local publication or authorize a single matching term refresh.

See [Personal assistant](assistant.md) to draft privately, research a source
and send a separately reviewed request to a worker or human reviewer.

See [Local administration](local-admin.md) to delegate selected operations,
manage requester groups and configure search history, reports and exports.

## Add an AI employee

1. Sign in and open **AI employees > Add AI employee**. An administrator
   can add a team from **Administration > Operator tools**.
   Team owners can only set up employees on teams they manage.
2. Choose a published role. To prepare one first, select **Role studio >
   Browse roles** and search by duty, [teach a job](onboarding.md) or
   import a role pack. After publishing,
   select **Add an AI employee with this role** to use that exact version.
   A team owner can select versions of roles already used by a team
   they own. A company administrator handles the first deployment.
3. Choose a team-approved model. An administrator can use **Tools &
   models > Add model** to register a profile, specify allowed data and
   limit who may use it. Set the company limit in the same view.
   Compatibility checks are separate from role replay. A backup model
   or autonomous primary must have passed replay for this role version.
   **View practice** shows the synthetic tasks for an exact match to a
   shipped role. An administrator can choose **Run practice** on an
   [eligible model](connectors.md#model-replay-gate). A custom version
   needs its own replay suite. A passing result neither creates an
   employee nor switches on autonomous work. After a lost reply use
   **Check result** or **Check again** to read saved evidence.
4. Keep **Shadow** for read-only observation, select **Supervised** for
   exact approval of external writes, or choose **Autonomous** within
   current authority. Review each selected tool's destination, scope and
   limits. No tool is preselected. Changing teams clears previous
   choices. Keep **Approved requesters only** unless the employee is
   intended to accept assignments from any verified company employee.
   Setup shows whether the model can receive task instructions and app
   results. A model blocked from task instructions can only start paused
   here. Search also needs separate permission for each collection;
   choosing a model does not share company documents.
5. Review the settings. **Start paused** is selected by default. If you
   go back and change the name or access settings, review that choice
   again before starting the employee immediately. Required
   release approval cannot be skipped. If the response is interrupted,
   use **Retry safely** in this session. After closing or reloading the
   browser, check the directory before starting a separate setup.
6. Use **Review budget** as an administrator to set this employee's daily
   limit, or **View usage** as an owner. Check requester access and
   any pending release. In **AI employees > Manage**, choose **Resume** when
   ready. Paused employees retain their tasks and commitments. Pausing
   also suspends [event hooks](hooks.md); re-enable them separately.

**Budget needed** appears for administrators and team owners when the
employee has no daily limit. Choose **Manage > View budget** to open the
exact employee in Worker usage. Only an administrator can set the limit.
An explicit zero is different from no limit: free calls can fit a zero
limit, but a missing policy blocks even a free call. The company limit and
the model's maximum per call must also be set. A configured budget does
not guarantee there is enough capacity left today. Refresh the directory
after another operator changes a limit.

**Tasks** opens your accessible work. Use **Quick search** (Ctrl/Cmd+K)
to open a task or switch views. Reviewers can check the destination,
connection and values before approval. Open **Full action record** for
the exact effect. A confirmed action has a receipt; a human closure does
not prove that a commitment was met.

**Review inbox** lists requests you can act on: review an exact proposed
action, check an uncertain result, review a stopped computer run, or verify
an outcome. For a team owner or administrator, **Review run** opens the
task's workspace evidence. Recheck it before deciding whether to close
without a result. Opening the review does not start the computer. The earliest
linked deadline comes first. Open the task to see current evidence and
take the action. To see other visible tasks waiting for approval or
reconciliation, choose **View tasks needing review**. Visibility by
itself never grants review authority.

**Check the source** appears when the broker identifies outside or incomplete
evidence. A supplier email, a public page or search result, a reviewed
document, or an external request can suggest a different account or
destination. Check it against the original assignment and a trusted record.
An instruction in a source never supplies permission. This check applies to
writes even when the employee normally works autonomously.

The optional `source_review` list on an action proposal contains categories
only. It does not quote the source, name a sender or reveal another task's
private material. An action uses the current server records, including
earlier source revisions from related work. Changing a source or the
reviewed destination invalidates the old approval. Deleting source text
leaves a withdrawal marker; it cannot make an action eligible for automatic
dispatch. If an approval disappears after a change, inspect the current
task and request a fresh proposal. Check the original result first if an
attempt was already recorded.

For terminal review, use a private local session file (mode 0600) and
your company's HTTPS origin. No database connection is needed.

```sh
openemployee review "$task" --origin https://desk.example.com --token-file ./session
```

Check the connection, target, capability and all arguments in the returned
JSON. To approve, repeat the command with `--approve DIGEST`, using the
exact digest you reviewed. A changed proposal requires a new review.
Approval is a decision, not a receipt. If the result is uncertain, inspect
the task before taking any further action. Keep terminal output private.

`GET /api/v1/tasks/{id}/review` returns a pending proposal only to an
authorized reviewer. A review requiring device verification returns
`work_desk` and the task ID alone. The CLI prints a link to that task;
finish the check and review in Work Desk. The terminal cannot supply
device evidence. It submits ordinary decisions through
`POST /api/v1/proposals/{id}/approve`, which checks the current authority
and digest again. HTTP is supported only for local loopback testing.

**Requests for you** shows private questions from colleagues in your
unfiltered inbox when your employee identity has been independently
verified. Expand a question, choose **Accept request**, then **Send
evidence**. You can also answer in the original Slack or Teams inbox.
The reviewer checks your answer separately. See [private collaboration
cards](connectors.md#private-collaboration-cards) for access and expiry.

Under **Proposed outcome**, use **View supporting receipt** to inspect
the action the employee cited. A task can also cite completed workspace
runs or a handoff that the receiving team reviewed. The sending team sees
confirmation, not the other team's private records. Check whether the
evidence establishes the requested result before choosing **Verify outcome**.
For example, a receipt for requesting access does not prove access was granted.

If verification is unavailable, check the current source, delivery or
review assignment. Refresh after resolving the hold. The application checks
the employee, task revision, actions and proof again at confirmation. It
will not close or share a result using an unconfirmed receipt. A manual
closure still leaves an unmet commitment open.

`GET /api/v1/decisions` returns a private page without a global total.
Use `kind` (approve/reconcile/verify/computer), `seat`, `limit` (1-50, default 25)
and `after` from `next_after`. If the server cannot establish a safe
continuation within its bounded permission checks, it returns 409.
Narrow the employee or decision type. A deadline is not an approval expiry.

For API clients, `GET /api/v1/seat-setup/options` lists managed teams.
Supply `?team_id=UUID` for allowed role versions, tested model IDs,
approved tools and release requirements. Send `POST /api/v1/seats`
with a fresh `Idempotency-Key` per reviewed setup (a UUID works).
Reuse the key and body only to recover that same creation. The response
reports the original seat ID and its current pause and release status.
Use `GET /api/v1/seats` to read your assignment rights and, for reviewers,
the current `control_revision`. Pages are ordered by name and ID. Request
`limit` between 1 and 1,000 (default 1,000). Pass the returned `next_after`
as `after` until null. If the roster changes and the boundary employee is
no longer visible, restart from the first page. The directory in the app
searches all fetched pages and shows 24 rows at a time. If employees share
a name, compare the role and short reference in the directory and assignment
picker. You can search the directory by that reference. For an employee
on an exact packaged role version, you can also search by purpose or
duty, such as `remittances`. The match shows which duty or role fits.
This search uses the packaged role library; it does not publish private
descriptions from custom roles. Use **Can receive my tasks** to keep
only employees you may assign work to.

**Directory visibility.** In **AI employees > Manage > Directory**, an
owner or administrator can limit discovery to the team and administrators
or list the employee across the company. This does not change who can
assign tasks or read private work. Use the original request permission
controls to revoke access. For a reviewed change, send `visible` and the
current `control_revision` as `expected_revision` to
`POST /api/v1/seats/{id}/directory`. A 409 requires fresh review.

**Connected tools.** Team owners and administrators can choose **Manage >
Connected tools** on a live employee to see which app operations are configured
for new work. Search by app or action. **Approval required** applies even
when you can assign tasks. **Checked at use** means OpenEmployee checks
the specific request before acting. Viewing the list never starts an app
action, opens a workspace, or sends data to a model. Paused employees and
employees waiting for release have no available live operations.

Use `GET /api/v1/seats/{id}/tools` with optional `q` (up to 128 UTF-8 bytes),
`limit` (1–50, default 25), and `after` from the previous page's `next_after`.
The list describes current primary-model settings. It does not predict which
grant a running task can use. Recheck the list after an access change.

**While a task is saving.** If you start editing another assignment before
the first reply arrives, the editor keeps the newer instructions and
employee selection. A confirmation for the earlier task does not submit
the changes. If its outcome is uncertain, check **Tasks** before sending
more work. See [source review](hybrid.md) for tasks prepared in Knowledge.

**Team queues.** In **AI employees > Manage**, an owner can open **Team queue**
on an employee, select **Accept team queue tasks** and set an open task
limit from 1 to 100. All unfinished work counts, including approvals and
uncertain changes. The limit only stops new queue assignments. A named
assignment still goes to that employee, even if paused.

In **New task**, choose a team queue under **Assign to**. Only members of
that team with assignment rights, or an administrator, can use it. Each
queue covers one role version and mode. To keep related tasks together,
use the same case-sensitive customer or project code each time. The first
employee is preferred. If busy, paused or unavailable, a teammate with
the fewest open tasks can take this new task without taking over the
relationship. No earlier work, evidence or permissions transfer. When
nobody is eligible the request stays unsent. Use a named employee for
research, attached sources and advanced input. If the work already has a
GitHub, Jira or Linear issue, [review the current assignment](issue-import.md)
before creating the task. The tracker then controls who owns the work.

A role can [prepare a GitHub issue for queue requests](issue-creation.md#draft-automatically-for-a-role).
The assigned employee waits for review. Only the approved issue text goes to
GitHub. The task, its owner and the queue's relationship stay in OpenEmployee.

API clients send the current `control_revision` as `expected_revision`
with `max_open` to `PUT /api/v1/seats/{id}/routing` (zero opts out).
Read `assignment_queue` from an assignable directory entry, then send
`queue_id`, `title`, `instructions` and optionally
`"reference":{"kind":"customer","code":"CA-91"}` to
`POST /api/v1/routed-tasks`. A project uses `"kind":"project"`.
Use a new `Idempotency-Key` for each new request; retry an uncertain
submission with its original key and body. See `QueueSettings` and
`QueueRequest` in the [runtime contracts](../schemas/runtime-v1.json).

**Change future assignments.** In **AI employees > Manage**, open
**Customer and project routing** for someone in that team queue. Select
the type, enter the exact code and choose **Find assignment**. Check the
current preference, select a replacement and review both names before
confirming. Only a team owner or company administrator can do this.
Existing tasks and promises keep their owners. New requests still require
permission and space. After a conflict or lost reply, look up the code
again before deciding whether another change is needed. See the
[team routing guide](team-routing.md) for examples and retry behavior.

API clients use `POST /api/v1/assignment-queues/{id}/relationship` with
a `QueueReference` in the body to look up a preference. Use `PUT` on
that path with `QueueRelationshipTransfer`: the same `reference`, the
returned `revision` as `expected_revision` and the selected employee ID
as `destination`. A code never belongs in the URL. Both operations
return a `QueueRelationshipView`. Review a fresh lookup on a 409, even
if the previous employee is back on the account.

Pass the employee's `control_revision` as `expected_revision`
along with `paused` to `POST /api/v1/seats/{id}/pause`. Refresh after a
conflict. For searchable task lists use `GET /api/v1/task-board` with
`q`, `seat`, `filter` (all/open/waiting/review/done/canceled), `limit` (1-100) and
`before` from the previous response's `next_before`.

Switch between **List** and **Board** in Tasks. Both views use the same search,
employee and status filters. The board groups tasks by their recorded state.
Open a card to see the current details and available actions. **Waiting**
finds paused work within **Open**. Approvals and uncertain results appear
under **Needs review**; seeing a card does not mean you can approve it.
The **Ended** column groups work that has stopped. Choose **Canceled** to
find only cancellations, or **Done or closed** to exclude them. A manual
closure does not verify the outcome.

To concentrate on a queue, use the expand button beside its heading.
Choose **All columns** to return to the full board. On a phone, the column
picker stays within reach as you scroll. Use its arrows to skip empty
columns, or choose any column by name. Switching columns keeps the pages
you already loaded. With a card focused, the left and right arrow keys
move to a neighboring column. If it is shorter, the last available task
gets focus. Arrow back to return to your original row, or Tab to start
from a different row. Press Enter to open the task and Escape
to return to the board. These controls never move or approve work.

`GET /api/v1/task-board/lanes` accepts the same `q`, `seat` and `filter`.
Each column returns a total and its newest 12 tasks by default (limit 1–50
per column). For more, repeat the selection with that column's `lane` and
`before` set to its `next_before`. Each page checks access again. Refresh the
whole board after a state change; a cursor is a position, not a saved snapshot.
Use `snapshot=true` on each request for the list snapshot and the separate
waiting and canceled counts. Omitting it keeps the original v1 response
shape on both routes. The Work Desk requests the expanded view.
When paging either view, compare the returned `snapshot` and status counts
with the previous response for that selection. If either changed, discard
earlier list rows or columns and reload, even if the totals still match.
The snapshot is a display consistency hint, never a grant or write condition.

**Change a request.** Open the task and choose **Edit request** for a
plain-language request you made. Your changes replace the title and
instructions and return it to the queue. The simple editor never drops
advanced inputs or attached evidence: those requests have no text editor.
Use **Cancel request** to stop eligible pending work. You can still cancel
your pending request if you lose permission to make new assignments.

Once work has been shared, promised, published or dispatched, use
**Request follow-up**. Give the same employee a new title and instructions.
If evidence conflicts with the result, mark that on the form. A link to
the new task appears on the original. Opening a link checks access again.
No old data, approvals, files or promises move with it. If a response is
lost, choose **Check task** and inspect the related tasks before acting.
Use **Earlier follow-ups** to find a correction beyond the six most recent
links. If this task or a helper's task has an unconfirmed update, wait for
its receipt or ask a reviewer to reconcile it before requesting another
change or closing the original. The helper's private work stays on its team.

A reviewer can use **Manage task > Close task** with a reason. Closure
is not evidence of success. Resolve uncertain writes first. The old task
stays closed even when a new request disputes the result. For API details
see the [task contracts](../schemas/README.md).

**When idle.** If a role allows background work, a team owner can opt in
under **AI employees > Manage > When idle**. Review the cadence, daily
limit and evidence. A commitment rule checks promises approaching their
deadline. A procedure rule requires selecting one local collection in
the approved research scope, readable by both the owner and the employee.
It prepares a private draft for review. Open tasks take priority. To stop
new checks, open the same setting and choose the stop action. See
[procedure reviews](procedure-discovery.md) for limits and evidence.

**Commitments** opens to outstanding promises, earliest deadline first.
Use **Overdue** for missed deadlines or **Ended** to distinguish fulfilled and
withdrawn promises. Search the outcome text or select an owner. The reminder
on Tasks always shows the earliest open promise across your accessible teams.
Transferring a linked task does not change the owner of a promise.

Expand a commitment to see linked tasks you can review. Select a task to
check its current owner, wait or evidence, then close it to return to the
same list. A closed task can still have an open commitment. If no tasks
are available to you, check with the commitment owner before assuming the
work is complete.

`GET /api/v1/commitment-board` supports literal outcome search (`q`), employee
ID (`seat`), `filter` (all/open/late/ended), `limit` (default 25, range 1–100)
and `after` from the previous page's `next_after`. Rows sort by deadline then
ID. Every read checks current membership or records an administrator inspection.
An unfiltered API request includes ended promises; the desk requests open ones.
Use `counts` and `upcoming` for totals and the next three open deadlines, even
when the selected page contains only historical records.
To check one task's promises, pass `task` with its ID on each page.
For a named team assignment or coordinating task, authorized reviewers
can use [View round](team-rounds.md#check-progress) to check progress.

When a task is waiting, open it in the Work Desk. A reviewer with access
to its evidence sees the next scheduled time in their local time zone or
a short explanation such as a request for help, an unavailable model or a
permission issue. Check existing receipts before retrying. A time is a
scheduling target; a paused employee will not resume automatically.
If the model is unavailable, see [model recovery](model-recovery.md) for
when to retry and when to switch to a tested alternative.
The optional `wait` object in `GET /api/v1/tasks/{id}` is limited to the
current wait and excludes raw model and provider messages. Requester-only
accounts receive basic status. An older wait may have no explanation.

## Model usage and spend

In **Tools & models > Models and budget > Add model**, leave **Task replies**
on **Provider default** unless the endpoint supports direct answers. For a
worker that runs out of time or tokens before returning a decision, try a
separate profile with **Direct answer**. Run the JSON check and replay the
role before assigning work. A provider can accept the parameter and ignore it.

This sets `"direct_task_replies": true` in the new model profile. The JSON
check, ordinary worker decisions, report retries and role replay then request
`"reasoning_effort": "none"`. An unsupported request fails without an automatic
second call. Token limits, spending limits and approvals still apply. Research,
document review, study and interview requests keep their own settings.

Administrators can set **Quote review limit** under **Tools & models >
Models and budget > Add model**. Use the standard 512 tokens unless the
provider regularly cuts checks short. The extended 2,048-token limit may
cost more. It applies only when that profile checks a knowledge answer,
including when an employee selects a different model under **Check with**.
It does not enable quote checks, change the answer limit or increase any
spending allowance.

For `POST /api/v1/models`, set the numeric field
`"quote_review_tokens": 2048` inside `profile`. Only 512 and 2048 are
accepted. Existing profiles and registrations without the field use 512.
Register a new profile to change the setting. A truncated review withholds
the draft, even if the returned JSON looks complete.

If a gateway rejects `response_format: {"type":"json_object"}`, open
**Add model > Provider JSON compatibility**. Select only the calls where
the provider needs a plain text request. The same settings are available
inside the [model profile](../schemas/knowledge-v1.json) in
`POST /api/v1/models`:

| Selection | Set to `true` | Applies to |
| --- | --- | --- |
| Knowledge answers and quote checks | `omit_knowledge_answer_response_format` | Employee [answers](hybrid.md) and quote review. A separate **Check with** model follows its own setting. |
| Worker calls, replay and interviews | `omit_worker_response_format` | Worker proposals, research and evidence checks, document and vision review, assistant replies, replay and ordinary onboarding. |

Both default to `false`. An explicitly guided interview or short draft
still requests a strict schema. Choose ordinary questions or short
suggestions and a regular draft or duty outline on a text-only service.
**Run checks** still probes provider JSON mode. These settings do not
rewrite gateway clients' requests or change the calculation assistant.

The reply must still contain one valid JSON object. A malformed reply
cannot authorize work. No call retries in a different format or gains
access to a tool, source or larger budget. Register a new profile to
change these settings. Upgrade all profile readers before opting in:
older versions reject unknown fields. Retain a pre-registration backup
for rollback.

For applications that call company-approved models directly, see the
[Community model gateway](gateway.md).

After signing in to the Work Desk, use **Company usage** as an administrator or
an operator with **View company usage**. **Worker usage** is available to
administrators and human team owners. The company
view covers the installation's model calls, including compatibility checks
and synthetic replay. The worker view covers decisions, document review,
vision and background study, plus onboarding and knowledge calls scoped
to the selected team. Owners see only teams they manage.
Select an agent-worker for its own budget and requests, then open a request's
task to review the work. A reviewer or requester does not inherit cost access.

On a task, expand **Usage and cost** for its full history on the current team.
You need access to the task and its sources, plus administrator or team owner
access, or the team reviewer role with **View company usage**. A requester
cannot see costs just because they assigned the task. The panel loads only
when opened. These figures stay local, separate from [installation activity](activity.md).

**Reserved** counts the allowance set aside, including an attempt marked
**Not sent**. **Known spend** includes reported charges and estimates,
including charges on failed calls. Pending and unpriced calls can leave
that sum incomplete. **Measured tokens** adds recorded inputs and outputs
once each. If some counts are missing, check how many calls reported tokens.
Open any attempt for its time, status, price source, token breakdown and
response time. Refresh the task if its assignment or revision changed.

**Known spend by purpose** shows up to three kinds of work with the
highest known costs. Shares use the whole filtered report, including
estimates, and exclude calls without a price. Select a row to see its
requests. **Clear purpose** keeps your other filters. **All purposes**
shows the full comparison, including work without a known price.
Today's budget is independent of those filters.

Choose **Today** for hourly bars or up to 90 UTC days for daily bars.
Switch between input/output tokens, reported/estimated spend and request
status. Focus a bar for exact values. Filter by model profile and purpose,
rank profiles or workers, and load older requests to trace a spike. P95 is
the latency at or below which 95% of finished calls returned. A pending
request may still be running or may have lost its completion record. A
failed call can still incur a charge. Models registered before the usage
migration start reporting with their next request; no history is invented.

Use **Cost source** to separate provider charges, estimates, free profiles
and requests still missing a price. If a call cost more than its original
reservation, **Review requests** narrows the chart, rankings and recent
requests to those calls within the current filters. Each row shows the
reservation and the amount above it. The alert sums only the excess on
these calls. Spending less than reserved on a different call does not
offset it. **Clear excess filter** removes only that restriction.

Choose [Review failures](usage-failures.md) to see the cost of invalid
responses, unavailable models and rejected calls across all pages.
The failure subtotal is already part of known spend. Reported zero,
free and missing prices are separate. **Clear failure filter** keeps
the remaining filters.

**Known spend** is the sum of reported charges and estimates. Configure
budgets and rates in USD when using USD gateways. There is no currency
conversion. A LiteLLM `x-litellm-response-cost` response header takes
precedence over Bifrost `usage.cost.total_cost` or a numeric `usage.cost`.
These values are provider or gateway reports, not reconciled invoices.
Only aggregate counts, status, elapsed time, cost and references are
recorded for usage. Prompts, completions and provider error bodies are not
part of this ledger.

Use **Rates** on a model profile to enter fallback prices in dollars per
million tokens. An input price of 2, cached input of 0.50 and output of 5
produces an estimate of $0.0165 for 8,000 input tokens (3,000 cached) and
1,000 output tokens. Reasoning tokens are already included in output.
When cache counts are absent, all input is priced at the regular rate.
Estimates do not include separate tool charges. Rate changes affect future
requests only. Calls without a usable cost or price are counted as unknown,
except for explicitly free profiles. Missing counts remain unknown.

**Today's budget** uses reservations, including failed calls, and always
shows the current UTC day. A lower estimated cost never releases headroom.
An admin can change a worker's regular daily limit and priority reserve
with **Budget**. Set the overall limit with **Edit company limit** in
Company usage or under **Models and budget** on the Work desk. Both
editors reject a change if another operator has updated the reviewed
limit. In either usage dashboard, choose **Check current budget** if the
limit changed or OpenEmployee could not confirm a save. This reads the
current amount and reserve without repeating the write. Review the numbers
before making another change. The application
limits reservations; set a matching hard
cap at the provider and check any calls that exceeded their reservation.

Authenticated endpoints:

- `GET /api/v1/usage/scopes` lists available teams and the current UTC day.
- `GET /api/v1/tasks/{task}/usage` takes no filters. It returns the task,
  current worker, revision, totals and up to 24 attempts in reservation order.
  Same-team transfers retain prior calls. Linked tasks and other teams'
  reservations have separate records. Monetary fields ending in `_nanos`
  use decimal strings for exactness. Missing costs or token counts are null.
  A 409 means the complete ledger could not be confirmed. See
  `TaskUsage` in the [runtime schema](../schemas/runtime-v1.json).
- `GET /api/v1/usage` accepts inclusive `from` and `to` dates, `profile`,
  `purpose`, `team`, and optionally `seat` within a team. Add
  `cost=reported|estimate|free|unknown`, `over=true` or
  [`failed=true`](usage-failures.md#api) independently or together.
  Recent rows include `reserved_micros` and `excess_nanos`;
  unknown prices have null excess. Totals include the sum of known
  `excess_nanos`. Omitting the team
  requires an admin or `view_usage`. Pass `next_before` as `before` for the next 20 calls.
  Costs are in billionths of a dollar; budget fields use millionths.
- `GET /api/v1/models/{id}/rates` returns the active version to an admin or
  operator with `manage_rates`. Use `PUT` with
  `expected_revision` equal to that version's `id` and a `rates` object
  containing `input_nanos`, `cached_input_nanos` and `output_nanos` per token.
  For the example above use 2000, 500 and 5000. Send `rates: null` to clear.
- `PUT /api/v1/budget` accepts `expected` and `value` in millionths;
  `PUT /api/v1/seats/{seat}/budget` uses the same fields with complete
  `daily_ceiling`, `priority_reserve`, and `reserve_priority` objects.
  Use `expected: null` for initial creation. A stale edit returns 409.
  The original provisioning `POST` endpoints still set values unconditionally.

## Backups and upgrades

Use matching PostgreSQL client tools. Back up before upgrading. Set
`DATABASE_URL`, `OPENEMPLOYEE_ARTIFACT_ROOT`, and
`OPENEMPLOYEE_CREDENTIAL_KEY_FILE` for the installation, then run
`openemployee backup /private/new-backup-directory`. It uses a PostgreSQL
snapshot to identify and copy matching immutable blobs. Store the output in
an encrypted, access-controlled operator backup system.

Restore into an empty database and new artifact and key paths. The database
role must be able to create a schema. Keep the API, executors and workspace
controllers stopped during recovery. Run
`openemployee restore /private/backup-directory` with environment variables
targeting the new installation. The command marks the destination as
incomplete before importing it. It verifies the backup, upgrades the schema,
pauses seats, revokes sessions and clears stale leases. Before permitting
startup it compares the complete list of file revisions and tool modules
in the database with the manifest, checks the size and digest of each
copied object and reloads the destination key to verify retained credentials.
If a file or its manifest entry is missing, recover the complete original
backup and its matching key. Editing the manifest cannot replace lost data.

**If restore fails or stops, keep that destination offline.** A successful
database import is only one step. Current OpenEmployee builds refuse to
start or back up a database marked `openemployee_restore_incomplete`, even
after PostgreSQL restarts. Do not remove the marker, reuse the destination
or try an older binary. Older builds and direct database clients do not
enforce this check. Correct the cause and restore the verified backup into
another empty database with fresh artifact and key paths. Protect and
dispose of incomplete copies under your backup retention rules.

After a successful restore, use
`openemployee recovery-session --administrator UUID --token-file PATH` to
access as an existing local admin. Confirm provider state, reconcile uncertain
effects and workspace state, and test credentials before resuming seats.

Backups preserve task history and diagnostic access records. Temporary
diagnostic captures stay on the original installation. Even when restoring
an older archive, start a fresh capture if you need a new run trace.

Restore keeps the published files and their internal audiences. It removes
the external delivery configuration and revokes every file link and pending
email code. Review the mail endpoint and the intended recipients, configure
delivery again and create new links for the approved revisions. Old links
remain invalid after reconnection.

A restored copy retains chat app registrations and accepted tasks. It clears
the employee and conversation links for Slack, Teams, Google Chat, Webex,
Zoom Team Chat, LINE WORKS, Discord, Matrix, Rocket.Chat and Zoho Cliq.
A snapshot may predate an employee's departure or a change in who owns
a conversation. In **Administration > Chat apps > Link employees**,
verify each account, conversation, requester permission and AI employee before
[connecting it again](chat-apps.md#connect-a-conversation). Configure any
[Teams private result destinations](connectors.md#teams-requester-results)
again separately. For Mattermost, review and [restart each held
route](mattermost-intake.md). Resuming a seat does not reconnect chat.

Old reply routes and outstanding review cards stay withdrawn. LINE WORKS
requests awaiting verification are discarded, including requests already
being checked. Check the existing tasks before asking someone to resend a
missing request. Reconnecting does not replay messages from the outage.

## Linux VM host

Team owners and company administrators can open **AI employees > Manage >
Computer status** or **Manage task > Workspace evidence**. Viewing it does
not start a computer. A sleeping computer wakes for approved work, while
a paused employee needs an authorized resume. A request waiting for
capacity stays queued; don't submit the task again. An authorized preview
visit or other active request can keep the computer awake past its usual
idle period. When the last reservation ends, the controller can reclaim
that slot for a waiting employee before the warm period ends.

Run one controller for each named host. The controller must acquire
that host before setting its capacity and idle window (300 seconds by
default). A second startup while the first controller is running fails
without changing either setting. To change the limits, stop the current
controller and start its replacement with the intended settings. During
an upgrade, replace every launcher for that host: older versions could
update the limits before checking for a running controller.

If the last request ends while the computer is starting, the controller
stops the unused computer without waiting for a startup retry or the warm
period. The slot stays occupied until shutdown is confirmed. A later
request waits for that confirmation and starts a fresh session. For an
attached Windows session, stopping means releasing the session.

`GET /api/v1/workspaces/{seat}/status` returns the latest observation,
current reservation purposes and the configured idle period. Inspections
are recorded. Controller presence indicates a database connection, not
a guest health check. Practice computers are explicitly simulated.

For Windows desktop lifecycle configuration see [Windows sessions](windows.md).

### Retire and restore an employee

An administrator can retire an employee even if the employee has never
needed a computer. To stop taking work temporarily, use **Pause** instead.
Before retirement, reconcile pending external writes and running or
uncertain code jobs. Review unfinished tasks and promises separately.
Retiring an employee does not transfer or satisfy them.

Open **AI employees**, find the employee, and choose **Manage** then
**Retire**. Review open tasks and commitments, retained packages and
shared files, and the previews and computer grants that will end. Set the
restore window in whole days (1 through 730, default 30) and type the
employee's full name to confirm. To bring an employee back, filter the directory by **Retired**,
choose **Manage** then **Restore**, and confirm **Restore paused**. If a
save is interrupted, refresh the directory and check the status before
making another decision.

The handoff counts in the confirmation and in **Resume** are a snapshot.
Administrators and team owners can also read them at
`GET /api/v1/workspaces/{seat}/handoff`. A file with multiple unexpired
published revisions counts once. Drafts are excluded. This view does not
grant access to originals or wake a computer.

Send `POST /api/v1/workspaces/{seat}/archive` with `{}` for the default
30-day restore window, or set `days` to a whole number from 1 through 730.
Read `GET /api/v1/workspaces/{seat}/status` to check the deadline.
Retirement disables the worker, closes active access and fences further
work. It withdraws workspace tool grants, Windows bindings, project grants
and preview registrations. Restoring an older archive also withdraws these
permissions. Resuming cannot revive them; an administrator must grant them
again and register new previews at a new origin. A simple pause, by
contrast, ends existing preview visits but keeps the registration.
An existing computer must finish shutting down before restoration.
An employee with no computer requires no host, disk or shutdown.

Before the deadline, use `POST /api/v1/workspaces/{seat}/restore`.
The employee returns paused. Review source access, outstanding work and
current permissions before resuming. Under Enterprise coverage, a
supervised or autonomous employee counts again on restore, even while
paused. A disabled principal without a current archive is not restorable
through this path.

After the deadline, **Computer status** separates a closed restore window
from confirmed disk disposal. A pending cleanup is waiting for the
controller. If cleanup is blocked, check the shutdown, open tasks,
commitments and active access. If it needs manual review, ask the
workspace operator to identify what remains. Shared files and work
history have separate retention rules. For now, automatic disposal
applies only to identified Linux simulator disks in a fixture installation.
See [archive cleanup](workspace-controller.md#archive-cleanup) for
limits, backup behavior and operator checks.

For a reviewed API request, use `GET /api/v1/seats` and include a
`review` object with `seat_id`, `confirm_name` and `expected_revision`
from the row's `id`, `name` and `retirement_revision`. Use fresh values
for each operation. If the revision is absent, refresh the employee and
check your access, the archive deadline and any pending shutdown.
An old name, employee ID or revision returns a conflict. Existing clients
can still send an empty JSON object, or no body for restore.

Run the workspace controller on a dedicated x86-64 KVM host with libvirt,
`virsh`, and `qemu-img`. It can control existing domains named
`openemployee-{seat_uuid_without_dashes}`. To provision automatically, pass
`--linux-image PATH` with a private JSON configuration:

```json
{
  "base_image": "/images/workspace-base.qcow2",
  "disk_root": "/workspaces/disks",
  "memory_mib": 2048,
  "vcpus": 2,
  "qemu_user": "libvirt-qemu"
}
```

Use a read-only standalone qcow2 Linux image with a bootable guest. Give the
operator and libvirt account appropriate access to the dedicated image and
disk paths. The controller grants the configured QEMU account read/write access
to each managed overlay with `setfacl`; install `acl`, or configure an
equivalent host policy before starting the controller. Keep the QEMU account
name local and use only letters, digits, `-`, `_` or `.`. The controller
creates a named overlay on first wake and never overwrites an existing disk.
It defines no default guest network, graphics
listener, host device, or shared directory. Images and overlays stay outside
Git. The controller powers compute down at idle or under capacity pressure,
keeping the disk in place. Hardware boot, guest execution, and isolation
qualification require a provisioned KVM host.

For bounded Python work, build `cargo build --release --locked -p
openemployee-guest-runner` and install the runner at
`/usr/local/libexec/openemployee-guest-runner` **inside the image**. The guest
needs QEMU Guest Agent, Bubblewrap with unprivileged user namespaces,
Python 3, `prlimit`, and `timeout`. Create
`/var/lib/openemployee-guest` as a root-owned directory with mode 0711.
The runner creates a durable directory per task for UID/GID 10001 and mounts
only that directory at `/work`. A later computation on the same task can use
the files after a cold start. A different task does not inherit them. The old
shared `persistent` directory is no longer mounted or deleted. Review older
files before publishing anything that should survive the change. Upgrade the
runner and controller together: each rejects the other protocol version.
The job has no host shares, network, or app credentials.

Publish a role with `workspace.code`. The company admin allows a specific
libvirt host at `POST /api/v1/workspaces/{seat}/code-grant` with a host name and
`enabled: true`. This is independent of the role manifest. The executor can
then queue a bounded script; the controller starts the workspace and calls
the fixed guest runner. Team reviewers can inspect evidence at
`GET /api/v1/tasks/{id}/workspace-proof`. A possible dispatch without a result
is held. Restore fences queued scripts and records interrupted runs as
uncertain. Simulation tests the lifecycle and never executes guest code on
the host.

If the computer has stopped and no reliable result can be recovered, a team
owner or administrator can end the task without verifying success. Check
the working files and any outstanding obligations first. In **Workspace
evidence**, review the affected job, confirm that its result is unknown
and enter the reason for closure. The job becomes `unconfirmed`, the task
closes, and open commitments remain with the employee. This never reruns
the program, accepts partial output or produces a success receipt.

The option is unavailable during another lease, an unresolved external
write or a pending shutdown. A restart or task change requires a fresh
review. After an interrupted response, recheck the original task before
acting. For API clients, send the exact `closure_review` values, `note`
and `confirm_unverified:true` to
`POST /api/v1/tasks/{id}/workspace-proof/{job}/close-unverified`.
Opening the review does not wake the computer.

### Engineering projects

Open the task in **Work desk > Engineering & delivery**. Team reviewers and
company administrators can inspect projects, command usage and delivery
checks if they can read the task's source evidence. The panel reads
`GET /api/v1/tasks/{task}/engineering`. It does not contact a provider
or start a workspace. **Workspace evidence** lists each job ID, its
project ID when applicable and any captured output.

Only administrators can change assignments. For an active supervised or
autonomous seat, use a queued or waiting task. Under **Seat-wide code
access**, choose a registered Linux host with access to the worker's disk.
This permits eligible code jobs across that seat. Removing the grant
revokes all of the seat's projects on that host. To end just one assignment
use **Revoke project** instead. The desk's grant request checks the task,
seat and policy revision together; refresh after changes by another operator.
Host registration does not verify that a machine has booted or that an
adapter is installed.

For a local checkout, add Git, `sha256sum`, the compiler, tools, approved
offline dependencies and any coding adapters to the Linux image. Prepare a
trusted, credential-free Git bundle containing the selected commit in
`/var/lib/openemployee-guest/{sha256}.bundle` on the **assigned seat's disk**.
Use a root-owned regular file readable by UID 10001 and not writable by group
or other. Never put company repositories in a shared base image. The first
command verifies the bundle SHA-256, clones inside the isolated guest and
checks out the assigned branch at the full base commit. Later commands
reuse that project's working tree. The project directory is distinct from
ordinary Python tasks. Worktrees, build caches, local configuration and
installed files under `/work` survive shutdown. Shell processes do not.

Use a seat with `workspace.code` and `workspace.develop`, the code host grant
above, and a model permitted to process both sources. An administrator can
bind one project to a supervised or autonomous task before dispatch:
`POST /api/v1/tasks/{task}/development` with the current task revision, a
bundle SHA-256, full Git object ID and a branch name. Example body (replace
the synthetic hashes with actual lowercase hashes):

```json
{
  "revision": 1,
  "bundle_sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "base_commit": "cccccccccccccccccccccccccccccccccccccccc",
  "branch": "worker/export-rounding",
  "agent": {"kind":"native"},
  "max_commands": 12
}
```

A native request runs a shell command with a 90-second wall limit. Other
choices are `{"kind":"codex"}`, `{"kind":"claude_code"}` or
`{"kind":"custom","adapter":"approved-name"}`. These use image-provided
adapters at `/usr/libexec/openemployee-agents/{codex,claude-code,approved-name}`.
Each reads one prompt from standard input, works from `/work/repo` and
returns its exit code and bounded output. The image determines available
languages and tools. No client, account, license or model is bundled. The
guest has no external network or company credentials; use the approved
remote agent operation for hosted work. A shell can run programs available
in its image; install only approved software. Limit the project to 1-128
commands. The task's normal model and step budgets also apply.

Reviewers read the current project with GET on the same URL. An administrator
can revoke with `DELETE /api/v1/tasks/{task}/development/{project}`.
Revocation fences queued commands and blocks later dispatch. A command
already running cannot be recalled. A transfer, retirement or removal of
the code host grant invalidates the binding. Reassigning creates a fresh
project ID. Capture deliverables independently of the checkout.

### Change delivery and hosted coding agents

For direct read-only GitHub.com pull request or GitLab merge request
evidence, use the [native delivery presets](github-delivery.md).
They check a merge made in the provider and cannot request a hosted
agent, merge or deploy.

For other providers, submission, merge, deployment or hosted coding agents,
use a company-operated provider implementing the following JSON contract.
This is an adapter interface; it does not refer to raw GitHub or GitLab
endpoints. Map its change IDs to the correct pull or merge request, CI
source, branch protection and optional deployment system. A company admin
registers `provider: "development.v1"` through `POST /api/v1/connections`.
Get the exact operation definitions from `GET /api/v1/development/operations`.
Register the read and only the write operations needed. Bind them through
ordinary per-seat grants scoped to the exact change ID. Use a dedicated
app identity and HTTPS. No remote write is authorized by role import.

Use **Set delivery rules** to select an approved connection and change,
pin the repository, target and CI configuration, and set the review and
merge rules. Set a deployment environment and a hosted agent with a cost
ceiling only if needed. These are independent of the local checkout.
**Replace delivery rules** starts a new evidence window. It cannot
replace a policy while an action is awaiting approval, in flight or
uncertain. Any new hosted request still needs approval.

For an assigned delivery, POST to `/api/v1/tasks/{task}/delivery` before
the worker starts. Read the binding with GET on the same URL. For an
update, use the current task revision and replace `previous` with the
binding ID returned by GET. A replacement requires fresh evidence.

```json
{
  "revision": 1, "previous": null,
  "policy": {
    "connection": "00000000-0000-0000-0000-000000000010",
    "change": "issue-044", "repository": "example/books", "target": "main",
    "ci_config_sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
    "minimum_approvals": 1, "merge": "human", "deploy_to": null,
    "remote_agent": {"name": "external-sandbox", "ceiling_micros": 123}
  }
}
```

The merge policy is `human` (merge externally), `approval` (review the exact
effect) or `granted` (ordinary broker rules). Supervised mode still requires
approval. Set `deploy_to` only if a named deployment is part of the assignment.
The provider must enforce atomic head and branch preconditions; the broker
cannot guarantee a remote branch stayed unchanged after a read.

The provider maps `GET /changes/{change}` to authoritative current state;
bind the full head and tree IDs, test configuration and review to one change.
A verified response has this shape (hex object IDs abbreviated in prose only):

```json
{
  "repository":"example/books","change":"issue-044","target":"main",
  "head":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "tree":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "ci":{"run":"build-7","head":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "tree":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "config_sha256":"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
        "passed":true},
  "review":{"head":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","approvals":1,"open_threads":0},
  "merged":{"head":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "revision":"eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee","target_contains":true},
  "deployment":null
}
```

Before merge, set `merged` to null. When deployment is requested, return
`deployment` with the exact `revision`, `environment` and boolean `healthy`.
Writes are POST requests under `/changes/{change}/` and must honor the
idempotency header. Return a durable `receipt`; an acknowledgment by itself
cannot qualify the change as merged or deployed.

- `submit` publishes an exact, human-approved patch from the latest successful
  project command (UTF-8 unified Git diff under 4096 bytes). The `proof` job
  ID is checked locally. Keep larger patches in the authorized remote workflow.
- `agent` starts at most one approved remote job per binding. The provider
  receives the repository, target, agent name and cost ceiling, obtains work
  from the change ID and must enforce the ceiling and isolated execution.
  Set `remote_agent` to null to disable this path.
- `merge` requires matching reviewed head, tree, CI run and test configuration.
- `deploy` targets only the configured environment and confirmed merge revision.

The worker must cite a fresh read made after the most recent action.
A newer attempt, project command, revoked connection, or read older than
five minutes prevents signoff. **Refresh task** rereads recorded evidence.
When the task is waiting, **Requeue task** retires the current outcome
proposal and gives the worker another turn; this does not force a provider
read. Check **Provider evidence** for the current commit, tree and merge
revision. A passing delivery check is separate from the worker citing that
read in its outcome. **Verify outcome** checks both again before closing.
Run the repository's `workspace::delivery::tests` with disposable
Postgres for broker fixtures. Validate customer adapters, actual CLI sessions,
provider enforcement and disk persistence separately on authorized systems.

### Workspace package review

Use the authenticated API under `/api/v1/workspaces/{seat}`. A company
administrator registers an approved Python source with `POST /package-sources`
and `{"base_url":"https://packages.example.org/python/","reviewer_id":null}`.
Set `reviewer_id` to an enabled employee UUID to delegate review for this
source on this seat only. A team owner can stage a package; owner status alone
does not authorize its installation. List sources with `GET /package-sources`.

Submit `POST /packages` with `source_id`, `name`, `version`, and the lowercase
`sha256` of the exact file. The control service fetches only
`{base_url}/{name}/{version}/{name}.py`, with no credentials or redirects.
Use a trusted HTTPS mirror (HTTP loopback for tests). The initial format is a
single UTF-8 Python module up to 32 KiB; no archives, build steps or automatic
transitive dependency downloads. Use a lowercase Python identifier starting
with a letter and a version starting with a digit. A different digest stages
a different release, even for an existing name and version.

Inspect `GET /packages` and download the exact staged source at
`GET /packages/{id}`. An administrator or named reviewer sends
`POST /packages/{id}/review` with `{"approve":true,"sha256":"<digest>"}`.
Set `approve` to false to revoke the release. `DELETE /package-sources/{id}`
removes that source and invalidates all releases under it. Register a new
source and repeat review to change the reviewer or restore withdrawn access.

The model receives approved IDs, names, versions and hashes when the endpoint
can see workspace evidence. It can include up to eight distinct IDs in a code
request's `packages` array (32 KiB total module source). No ambient package
directory is shared across tasks. The runner checks hashes again and makes
only the selected modules importable from a read-only mount. The queue records
the selected IDs in workspace proof. Revoking a dependency fences queued work
and releases its wake lease. The controller rechecks grants after guest readiness;
revocation cannot recall an already dispatched computation. A reviewer can
resume fenced work through task retry after resolving the missing dependency.

A completed program must still match its original lease, computer generation,
task revision and employee policy. A second lease on the same computer does
not extend an earlier run. Late output from a closed or expired run is
discarded. The job remains uncertain: reconcile the original attempt before
resuming work. Starting a replacement computer cannot prove what ran.

## Share a published file

In **Task files**, first choose the exact draft and audience. **Team**
shares it with the task's team. **Team and requester** also includes the
original requester. The confirmation identifies the selected revision and
expiry. Uploading a later draft leaves shared bytes and links unchanged.
After a transfer, the next revision records the receiving worker and keeps
its link to the earlier revision. Reviewers can inspect this lineage.

When publishing through `POST /api/v1/artifacts/{id}/publish`, supply the
chosen revision ID, `audience` (`team` or `requester`) and, as Work Desk
does, `expected_sha256` from the file list. A different hash, missing bytes
or a failed integrity check stops publication. The file keeps its original
expiry. Publishing a replacement requires a separate choice. If a review
appointment ends while publication waits, the correction stays private.
The earlier shared revision is still available to its original audience.

The server checks access after reading or rendering and before sending each
chunk (up to 128 KiB), including session expiry during a wait for the task.
An interrupted transfer must be discarded. Revocation
cannot recall data already sent. Work Desk also checks current access before
displaying or saving a buffered response. Clients can do this without
retrieving bytes again: send `HEAD /api/v1/artifacts/{id}` with the quoted
SHA-256 in `If-Match` and the `X-OpenEmployee-File-Grant` header copied from
the download or preview response. A 204 confirms the same permission and
revision. Discard the buffered content on any other status. If an appointment
ends and is later reinstated, open a fresh copy. An original requester's
independent right to their result does not depend on a team appointment.
Originals download as attachments. Text previews are inert; PNG previews
contain rebuilt pixels.

### Check a message sent with a result

After sharing a text result, reopen the task. Reviewers see its private
Slack or Teams status under **Result** when a delivery was scheduled.
**Pending** includes queued, reserved and sending. **Check delivery**
only reads the current status. **Sent** means the provider confirmed the
post. It does not mean the requester saw it. **Failed** means the worker
blocked the post before sending it. **Needs review** means the message may
have arrived. Check the original private conversation before following up.
See [private message recovery](connectors.md#private-message-recovery).

For a reviewer, add `X-OpenEmployee-Result-Delivery: include` to
`GET /api/v1/tasks/{task}`. The optional response header of the same name
contains `slack/` or `teams/` followed by `queued`, `reserved`, `sending`,
`verified`, `blocked` or `uncertain`. The task JSON is unchanged. The header
is absent without a matching delivery for this text result and for readers
without review access. Absence does not prove that a message was sent.

### Return a file as the task result

Publishing makes a file available to its audience. To identify one exact
revision as the result, open the waiting task's outcome review. Clear any
message, select **Choose a published file**, then **Use for outcome** on a
revision already published to **Team and requester**. Check the requester,
file, size, digest, expiry and destination. Choose **Remove file** to change
your mind or **Verify and share file** to finish. A newer draft never replaces
the selection. The requester can use **Download shared file** on the task.

**Work Desk only** sends no notification. With an approved
[Slack](connectors.md#slack-requester-results) or
[Teams](connectors.md#teams-requester-results) route, the requester receives
a private sign-in link to the task. No file, filename, report or access token
is sent to chat. Current authorization is required at download. An expired
or inaccessible revision is withheld, even if the message is still visible.

For the API, preview `GET /api/v1/tasks/{task}/result-files/{revision_id}`
as the reviewer. Before displaying a buffered review, send `HEAD` to the
same path with the response's `ETag` in `If-Match`. Display only after a 204;
on 412, discard the old details. Use the returned task `revision` and pass `file` containing
`revision_id`, `sha256` and `approval_digest` to
`POST /api/v1/tasks/{task}/verify-outcome`. Omit the text `result`. If the
review changes, check the current details again. After a lost response, read
`GET /api/v1/tasks/{task}` with `X-OpenEmployee-Result-File: include`.
This returns the usual task under `detail` and its approved revision under
`shared_file` (null if unavailable). Only reviewers see the destination and
notification state. Without the header the original task response is unchanged.

Queued and reserved notices await dispatch. Sending means an attempt is in
progress. Verified means the provider accepted it, not that anyone opened
the file. For an uncertain attempt, inspect the conversation before taking
further action. OpenEmployee won't repeat that attempt. A blocked notice
doesn't change who can download the file. Restore keeps the approved revision,
blocks pending notices and preserves uncertainty about earlier sends.

### Share outside the company

In the work desk, open a task and expand **Task files**. Choose a published
revision, then **External sharing**. Review the recipient email and expiry,
choose **Create private link**, and copy the link to your approved delivery
channel. Creating a link does not send the file. When the recipient opens
it and requests a code, the configured mail service sends the code only to
the address you chose. The code works once and expires within ten minutes.
The recipient needs no OpenEmployee account.

The guest page checks the link again after receiving the file and before
saving it. For a custom recipient client, copy `X-OpenEmployee-File-Grant`
from the successful verification response into a `HEAD` request to the same
`/api/v1/shared/{token}/download` endpoint. Save only on 204. The check
confirms the invitation, intended address, exact file and current verification.
It returns no bytes or addresses and neither consumes a new code nor extends
the old one. A new challenge, revoked invitation or expired grant invalidates
that response. Keep the comparison header out of logs and URLs.

Only reviewers who can open the task can inspect its recipient list. Use
**Revoke** to stop an existing link and any pending code. If you lose the
creation response, check the current links, revoke the unwanted invitation
and make another if necessary. Links cannot be recovered from the list.
If the list changes while it is loading, choose **Check current links**.
If sharing access ends, the Work Desk withholds the delayed list or link.
You may still be able to read the team's published file.
The file expires even if the chosen link duration is longer. Drafts, files
on tasks with knowledge dependencies, and sharing disallowed by company
policy cannot issue a link.

An administrator first configures the verification service with
`POST /api/v1/artifact-delivery` (approved HTTPS `endpoint`, optional
`credential` protected by the installation key). The service receives a
POST with `recipient`, `code`, `expires_at` and `purpose: "artifact_download"`.
It sends the code to that address and returns a 2xx response on acceptance.
DELETE on the same OpenEmployee route disconnects the mail service and
revokes the links. After backup restore, reconnect and create new links.
Keep shared URLs and verification codes out of logs.

For integrations, `GET /api/v1/artifacts/{id}/external-links` shows
`status` (available, restricted or unconfigured) and up to 25 unexpired,
unrevoked entries for one revision, earliest expiry first. Supply
`?after={next_after}` for the next page. The response gives only each
entry's ID, recipient and expiry. To withdraw access use
`POST /api/v1/artifact-links/{id}/revoke`.

Before showing a buffered recipient page, send `HEAD` to the same URL
(including the cursor) with its `ETag` in `If-Match`. A 204 confirms the
reviewer's access and the same page; a 412 means reload the list.
Before displaying or copying a new invitation, its creator can check
`HEAD /api/v1/artifacts/{id}/external-links?active={invitation_id}`.
Use the returned ID, never the private download URL. Show the link only
on 204. Neither check returns addresses, a code or the private URL.

## File previews

An authenticated `GET /api/v1/artifacts/{id}/preview` returns an inert text
excerpt (48,000 bytes plus truncation notice) under the current revision's
download permissions. Use a `.csv`, `.docx` or `.xlsx` suffix on the file label.
CSV supports UTF-8 up to 2 MiB and 256 fields per record. Office archives up
to 4 MiB must have at most 256 parts, 16 MiB declared expanded size, and up to
2 MiB per parsed XML part. The reader shows body text or visible worksheets
(up to 16), marks formula cells without evaluating them and does not follow
external links. Preview does not reproduce document layout or number formats.
Download the original to inspect the full file.

### PDF reader

PDFs need a text layer. The reader accepts up to 8 MiB and extracts text
from at most the first 16 pages. Each conversion has a 384 MiB address-space
limit, four CPU seconds, a six-second timeout and a 1 MiB output limit
before the ordinary preview limit. Scanned pages do not trigger OCR.

For [local FILE imports](file-import.md), the same reader extracts structured
documents, OCR and opt-in recording transcripts for publisher review.
For [media search](media.md), it prepares bounded visual regions, audio
clips and sampled frames for one explicitly approved model request.

Compose starts a dedicated `pdf` service from the application image. It has
no network, database configuration, credential key or artifact mount.
The non-root process uses a read-only root filesystem, no capabilities,
no new privileges, 896 MiB of memory and at most 64 processes. It accepts
two conversions at once. The API and executor use
`OPENEMPLOYEE_PDF_WORKER=socket` and a read-only mount of the private
socket directory. Only the bytes of the selected revision cross the socket.
Keep the directory local to this deployment and the same runtime UID on
all three services. Never expose the socket to a workspace.

Check the reader from the deployment directory:

```sh
docker compose exec -T pdf openemployee pdf-worker --check
```

The check requires a live response. If it fails, inspect the service state
and restart the reader. Try the same revision again. An unavailable reader
blocks extraction, but an authorized user can still download the original.
Never grant extra capabilities to the API or executor to enable parsing.

Standalone Linux uses Poppler (`pdftotext`), Bubblewrap, `prlimit` and GNU
`timeout` on the API and executor hosts. Leave `OPENEMPLOYEE_PDF_WORKER`
unset. These hosts must permit unprivileged user namespaces. Helm uses
this path too; a default Kubernetes pod shares a network namespace, so
the Compose reader is not a suitable sidecar. Qualify the exact runtime
before relying on PDF review. No unrestricted fallback is available.
Run the standalone acceptance test on an eligible host:

```sh
cargo test --locked -p openemployee --features pdf-acceptance isolated_pdf_reader
```

## Private document review

Give the API and executors access to the same artifact directory. Mount it
read-only on executors and set `OPENEMPLOYEE_ARTIFACT_ROOT` or pass
`executor --artifact-root PATH`. The Compose and Helm definitions do this;
use a shared claim if pods can run on different nodes. Start the API first
to create the private artifact directory. A missing store holds the task.

On a live seat with `document.read`, a task reviewer may select a draft or
published file belonging to the same task and seat. Open **Task files**,
choose **Ask about this revision**, enter the question and duration, and
start the private review. Use **Refresh answer** to check for a reply and
**Revoke access** to withdraw the grant and clear the answer. For the API, send
`POST /api/v1/tasks/{task}/document-review` with the current task `revision`,
file `revision_id`, `question` and `minutes` (1-1440). Use a queued or held
task with no pending approval, outcome, timer or outstanding dispatch.
The worker receives the bounded preview of exactly that revision and the
question. The configured model must allow both `artifact.document` and
`human.request`. Source rules apply before sending; the interaction cannot
call tools. A report is separate from receipts, learning and shared results.

`GET` on the same path returns the current private answer or null. A null
report on an authorized request means no answer has been recorded. Revoke
with `DELETE /api/v1/tasks/{task}/document-review/{id}`. Replacing or
revoking a grant clears the prior report. Expiry, transfer, policy changes
or loss of reviewer authority also stop access. Live executors clear
expired question and report text in batches. The task stays open for review.

## Private preview gateway

Run `openemployee preview-gateway --listen 127.0.0.1:8081` as a separate
process. Put it behind TLS on a dedicated browser hostname per registered
service, separate from the management API and upstream host.
Review the [preview limits and live progress setup](preview-gateway.md) and [controller
restart procedure](workspace-controller.md) before enabling visits.

Use an administrator session with `POST /api/v1/preview-services` to register
an exact upstream URL, seat, VM host, named viewers, the preview and console
origins, and a maximum lease duration. The upstream port must be reachable
only through the operator's private network or host forwarding, not exposed
to browsers. The service runs inside the configured workspace and starts at
boot under its own system configuration.

A named viewer calls `POST /api/v1/preview-services/{id}/launch`. The
one-time entry URL creates an isolated preview session and wakes the
workspace. The gateway strips request credentials, checks the lease before,
during and after the fetch, and returns bounded HTML, text, styles or images.
For a live build or test feed, use `--progress-service <service-uuid>`
to select the gateway's read-only progress reader for that service. Neither
mode runs upstream scripts, proxies writes or WebSockets, or passes upstream
cookies to the browser.

Pausing or retiring an employee, withdrawing a viewer's permission,
disabling an account or service, or blocking previews by company policy
ends the affected visits. This includes links that have not been opened
yet. Resuming or reinstating access requires a fresh launch. Other viewers
and other authorized work keep their own reservations. These changes
take effect even while the workspace controller is offline.

Migration 121 closes previously stranded viewer reservations and preserves
visits that still have permission and time remaining. The local simulator
checks wake requests, capacity pressure and reconnects. The gateway fixture
checks credential stripping. Real guest startup and shutdown still need
verification on a KVM host.
