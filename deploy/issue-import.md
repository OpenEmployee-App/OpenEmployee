# Import an assigned GitHub, Jira or Linear issue

Use this when an issue already exists and its assignee should own
the work. To attach an issue to an existing task, use
[the tracker panel](connectors.md#authoritative-tracker-links) instead.
To publish a new issue from a task, see [issue creation](issue-creation.md).

## Set up the employee

1. Register one of the presets below with an identity allowed to read
   the issue. Import needs no posting permission.
2. Publish a role with `tracker.issue.read`. Select an approved binding
   for that capability, connection and exact issue address, for example
   `"resource":"7"` or `"resource":"OPS-7"`, with `include_children`
   and `require_review` false.
   Polling requires an effective read grant without a review on every read.
   The employee must be active, outside replay, with no release hold.
3. As a company administrator, [set up Linear and map its assignee](#linear).
   For the exact GitHub login, Jira Cloud `accountId` or
   [Data Center directory key](#jira-data-center), use
   `POST /api/v1/connections/{id}/tracker-assignees` with
   `{"external_actor":"desk-agent","seat_id":"<employee UUID>"}`.
4. Use a team owner or reviewer who can also assign tasks to that employee,
   or a company administrator. Assignment permission alone is insufficient.

| Connection preset | Base URL | Issue address |
| --- | --- | --- |
| `github_issues` | `https://api.github.com/repos/example/desk` | A positive decimal issue number without leading zeros. |
| `jira_cloud_issue_commenter` | `https://api.atlassian.com/ex/jira/{cloudId}` | An exact issue key as for Jira Cloud below. [Comments](jira-cloud-issue-comment.md) require a separate, reviewed grant. |
| `jira_data_center_issue_commenter` | `https://tracker.example.org/jira` or the dedicated server root | [Comment on an imported Data Center assignment](jira-dc-issue-comment.md) using directory keys. Legacy username links cannot post. |
| `jira_cloud` | `https://api.atlassian.com/ex/jira/{cloudId}` | An exact key such as `OPS-7`. Use a 2-10 character uppercase project key beginning with a letter, followed by letters or digits, and a positive decimal issue number without leading zeros. |
| `jira_data_center` | Your approved HTTPS server root or `/jira` base, for example `https://jira.example.org/jira` | An exact key using the same format as Cloud. The connection, API version and account mapping are separate. |
| `linear` | `https://api.linear.app` | A key such as `OPS-7` from the verified team. Use 2-10 uppercase letters or digits starting with a letter, and a positive decimal issue number without leading zeros. |

For Jira Cloud use the canonical lowercase, hyphenated cloud UUID for the
approved site and an OAuth bearer grant with issue read access. Check
the site's Browse Projects and issue visibility rules with the owner.
The review calls [Get issue](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issues/#api-rest-api-3-issue-issueidorkey-get)
with `fields=project,summary,updated,assignee,status,resolution`. It needs
the exact project and key, permanent numeric issue and project IDs,
a nonempty summary, a timestamp, an unresolved status in the `new` or
`indeterminate` category and an active Atlassian assignee. A display
name, email or Jira Data Center username is not an account ID.

### Jira Data Center

Use the built-in **REST v2** operation and an approved personal access
token for the company-managed instance. Check Browse Projects and issue
visibility on that instance. The compatibility target is the Jira Data
Center 10.3 LTS v2 response profile below. Only the protocol fixture has
been tested. No Data Center installation, patch level or proxy is
qualified yet.

Ask the directory administrator for the assignee's exact **user key**.
For a key of `JIRAUSER103`, register this mapping on the Data Center
connection, with the intended worker's seat ID:

```json
{"external_actor":"jira-key:JIRAUSER103","seat_id":"00000000-0000-4000-8000-000000000003"}
```

Keep the `jira-key:` prefix and the original case. Key values may contain
up to 128 ASCII letters, digits, periods, underscores, hyphens or `@`.
Login names cannot authorize these imports. Existing manually linked
tasks still use their original username mappings; the prefix is reserved
for imported assignments. Do not replace a username mapping to enable
import. Add the verified directory key separately.

Review and confirmation each read `GET /rest/api/2/issue/{key}` under
the configured base with the same six fields as Cloud. The issue's
`self` must be exactly that base plus `/rest/api/2/issue/{numeric-id}`.
Reverse proxies must preserve the configured public base. The server must
return an active assignee with `key` and `name`, not Cloud account fields.
The review binds the key, the login, the issue's permanent ID, project,
status, summary and update time. A change during review requires another
preview. The login, summary and private issue content stay out of the task.

After confirmation, polling asks only for `project,assignee` and checks
the site, issue ID, key and project before using the directory key.
A renamed account keeps its assignment. A different account with the old
login gets no authority from that name. If the key changes, work follows
the new mapping only after a fresh read and a check of the destination
worker's exact grant. An unmapped or unassigned issue suspends work.

### Linear

Register a **new** Linear preset for one OpenEmployee team. Use a
company-approved OAuth bearer token with read access as an active
non-app user of the intended workspace. A raw personal API key uses
different authorization and is not supported here. Keep the credential
in the connection. Worker grants are still limited to individual issues.
Use separate connections for separate teams.

Ask the Linear workspace owner for the workspace ID, reader user ID,
team ID and team key (for example, `OPS` in `OPS-7`). The three IDs
are different UUIDs. The reader is the account on the approved
connection. It can differ from the person assigned to an issue.

1. As a company administrator, open **Administration > Linear assignments**.
   Choose **Set up** beside the connection for the correct OpenEmployee
   team. On a phone, use the Administration section menu.
2. Enter the four values and choose **Review setup**. Check both team
   identities. Expand **Connection details** to distinguish similar names.
   Reviewing the form does not contact Linear.
3. Choose **Verify and link**. The app checks the reader and team with
   Linear before saving. This grants no employee access to issues.
   If the response is interrupted, **Check saved setup** reads the saved
   values without submitting again. If the connection is marked **Waiting**,
   try again later. Choose a **Linked** entry to inspect it.

For automation, `GET /api/v1/connections/linear-assignments` lists eligible
connections for a signed-in company administrator. Use `after` with
`next_after` to continue, or `connection_id` to check one connection.
The response contains `actor_id`, `next_after` and `items` with the connection
`id` and `label`, its owning `local_team` ID and `team` name, plus `bound`
and `waiting` flags. The list does not contact Linear. Send the selected
local team ID and expected Linear values to
`POST /api/v1/connections/{id}/linear-assignment`. For example:

```json
{
  "local_team": "00000000-0000-4000-8000-000000000001",
  "workspace_id": "00000000-0000-4000-8000-000000000002",
  "reader_id": "00000000-0000-4000-8000-000000000003",
  "team_id": "00000000-0000-4000-8000-000000000004",
  "team_key": "OPS"
}
```

`local_team` is the team that owns the connection in OpenEmployee.
`team_id` is the upstream Linear team. Setup sends a fixed
[GraphQL query](https://linear.app/developers/graphql) to `/graphql`
for the viewer and that team. The reader must be the current user.
The workspace, team identity and key must match, and the team cannot
be archived. Nothing is saved if the reply is partial, contains errors
or disagrees with the expected values. A rate limit delays setup and
issue reads on that connection. Wait before retrying.

To recover a lost setup reply, `GET` the same endpoint as an administrator
and compare all five values. This returns the saved binding without
contacting Linear. An identical `POST` verifies it again. You cannot
replace a saved binding or enable one on an existing manually linked
connection. Existing manual links retain their original behavior.

#### Map a Linear assignee

From the linked connection, choose **Find assignee**. Ask the Linear owner
for the assignee's **user UUID**. It may differ from the reader ID. Enter
that value and choose **Check mapping**. This is a local lookup, not a
directory search or a call to Linear. An existing mapping shows its owner
even if the employee has since been paused. A first-time save cannot
replace that owner.

For a new mapping, select an AI employee on the displayed team. The
example issue shows that the employee has an exact local read grant for
this team. It does not prove that Linear will allow a read. Expand
**Check IDs** to compare the employee, connection, workspace, team and
reader. Verify the assignee ID and choose **Save mapping**. Nothing is
preselected. If the employee is missing, check the conditions in step 2.

A mapping applies to **all issues for this assignee on this connection**.
It grants no issue access, creates no task and does not change anything
in Linear. Existing linked tasks can change owner after a fresh check.
Separate commitments stay with their existing owners. A saved mapping
does not by itself verify the upstream identity: the issue read must
confirm the active assignee in the correct workspace.

If the reply is lost, choose **Check saved mapping**. If another owner
is listed, review that mapping before proceeding. No save is retried
automatically. If no mapping exists, inspect the current list and review
again. If the connection is unavailable, refresh Administration and
check the signed-in account and reader.

For automation, `POST /api/v1/connections/{id}/linear-assignees` is a
local lookup. Keep the assignee ID in the JSON body. The `reference`
contains the catalog's `actor_id`, the selected connection UUID as
`connection`, the exact saved reader binding as `scope`, and the
assignee's lowercase hyphenated user UUID as `external_actor`.
Send `{"reference": ...}`, adding `after` from `next_after` for additional
pages. Compare the returned reference before using an `owner` or selecting
one of the `items`. A mapped user has no choices.

To create the first mapping, `PUT` to the same path with that `reference`
and the selected item as `choice` (its `seat_id`, `name` and example
`number`). A successful create returns 204. An existing mapping returns
409 when the selection is otherwise eligible. After success, conflict
or an interrupted request, use the lookup to verify the current owner.
Do not use the generic `tracker-assignees` endpoint as a retry: it can
replace a saved owner. See `LinearAssigneeLookup`, `LinearAssigneePage`
and `LinearAssigneeCreate` in [runtime v1](../schemas/runtime-v1.json).

#### Reassign a Linear user

Find the saved mapping and choose **Reassign**. Select a different
employee with an existing exact read grant. Compare **Current owner**
and **New owner** on the review, expanding **Check IDs** if needed.
**Cancel** leaves the mapping untouched. **Confirm reassignment** changes
only the local routing for this user on this connection.

Open linked tasks need a fresh ownership check before further work.
Retry delays, closed tasks and existing commitments are preserved. The
replacement must have current permission for each issue. Reassignment
does not grant access or unpause a worker.

If another administrator changes the owner, even away and back, choose
**Check saved mapping** and start a new review. If confirmation was
interrupted, the same button checks the stored result without resending.
Check that the intended employee is shown before proceeding.

For automation, use `POST /api/v1/connections/{id}/linear-assignees/reassignment`
with the same lookup body. Review the returned `owner` (including its
`seat_id` and `name`), `generation` and `review_context`. Verify these and
the reference stay identical on every page. The current owner is not a
replacement choice. The version starts at 1 and advances only when the
stored owner changes, including through the older explicit API. Send a
`PUT` to that same path with the exact `reference`, `owner`, `generation`,
`review_context` and selected `choice`. The opaque context is specific
to this sign-in and account. Keep it out of logs.

On 204 or an interrupted reply, read back with that POST. Verify the
same reference and context, the selected owner and exactly the next
generation. After 409, **Review expired** or any mismatch, check the
saved mapping and review again. Never combine a new context or generation
with an old approval. See `LinearReassignmentPage` and
`LinearReassignment` in [runtime v1](../schemas/runtime-v1.json).

#### Verify the upstream assignment

When importing an issue, preview and confirmation recheck the viewer,
team, issue key and permanent UUID, active assignee and workspace.
The issue must be unarchived and in
a `backlog`, `unstarted` or `started` state. A title, update time, state or
assignment change requires a new review. The title is checked privately;
the issue description is never requested. Subsequent owner checks omit
the title and update time. If the reader, team or issue no longer matches,
local work stops until a valid check succeeds.

To withdraw the reader, use `POST /api/v1/access/connection/{id}/revoke`.
Removing or replacing the credential retires this binding and holds linked
tasks. Restoring the credential alone cannot revive it. Reconcile the open
work and any separate commitments before enabling replacements with a new
connection, verified binding, assignee mappings and grants.

## Assign from the desk

1. Open **Tasks > New task**, enter a title and choose the AI employee.
   Under **Type of work**, choose **Assigned GitHub issue**, **Assigned
   Jira Cloud issue**, **Assigned Jira Data Center issue** or
   **Assigned Linear issue**. When more
   than one service is available, choose **Assigned tracker issue**.
   This requires permission to review and assign work, plus an
   eligible address. Opening the form makes no external request.
2. Select the connection and issue. Add instructions, or use the
   title as the request. Select **Review assignment**. Check the local
   task text, issue address, assignee and employee. Expand **Issue details**
   to compare the permanent issue ID. For Jira check the site and connection.
   For Linear check the workspace, team, reader and connection.
3. Select **Assign task**. If the issue changed, choose **Edit task** and
   review the assignment again. A lost response offers **Retry confirmation**
   for the same request. After success, the task opens at **Issue tracker**.

The picker lists up to 128 locally eligible addresses. It does not search
the tracker. The preview checks the live state. If you need to verify
an approved address outside the list, the same review is available by API.

## Review and confirm by API

The [v1 contracts](../schemas/runtime-v1.json) describe
`IssueImportChoices`, `IssueImportRequest`, `IssueImportOutcome`,
`LinearAssignmentReaders` and `LinearAssignmentScope`. A preview and a
completed import have different response shapes. Check `status` before
using the review or task ID.

When reviewing an issue, check its contents in the tracker with your own access.
Write a local task title and instructions describing the outcome. Do not
copy restricted information into task text. Only the human's words and the
selected connection and issue address enter the request. The worker must
use its approved tools to read tracker content as evidence.

Use authenticated `GET /api/v1/seats/{id}/issue-imports` for the local
choices. Send an authenticated `POST /api/v1/issue-imports` to review one:

```json
{
  "action": "preview",
  "draft": {
    "seat_id": "00000000-0000-4000-8000-000000000003",
    "connection": "00000000-0000-4000-8000-000000000004",
    "number": "7",
    "title": "Confirm the dispatch date",
    "instructions": "Check the date on the assigned issue and report the next step."
  }
}
```

For Jira or Linear, use that connection ID and `"number":"OPS-7"`.
The provider is determined by the registered connection, not by the caller.
GitHub returns `repository`; Jira Cloud returns `jira_cloud_id` and
`project`; Data Center returns `jira_dc_site` and `project`. Linear returns
`linear` with the five verified binding values shown above. Keep the
exact issue address and assignee mapping. The single-line title
is limited to 220 UTF-8 bytes and instructions to 4,096. The response
contains the draft, source, permanent issue ID, mapped assignee, worker,
expiry, review ID and digest. Check the assignment, then post the following
to the same endpoint as the same reviewer, using the returned values:

```json
{"action":"confirm","review":"<review UUID>","digest":"<review digest>"}
```

Confirmation rereads the issue, checks the worker's policy, role, mapping,
current grant and your current permissions, then creates one task and link
together. A preview expires in ten minutes. Up to 32 can be open per person.
Expired drafts are cleared during executor maintenance or on that person's
next preview. Successful imports clear the staged draft and keep the receipt.
If confirmation loses its reply,
repeat that exact confirmation to recover the original `task_id`. Start
another preview if the issue changed or the review expired.

Restoring a backup discards outstanding previews. Start a new review
after recovery. Completed imports keep their receipt and task ID. All
linked tasks need a fresh tracker check before resuming, even if the
backup was only seconds old. The poller still observes any retry delay.

While the restored workers are paused, compare the saved connection,
reader, assignee mappings and grants with changes made since the snapshot.
For Linear, use the administrator GET above to see the saved binding
and **Find assignee** to check each known owner. Paused employees remain
visible as owners but cannot be chosen as replacements. The snapshot
retains the mapping version. Reopen any unfinished reassignment under
your recovery sign-in even if the owner and version still match.
Repeat the binding POST
to check the reader against Linear. Revoke any
connection that should no longer be used. A restore cannot discover a
local access change made on the original installation after the backup.

For Linear, use the [reassignment review](#reassign-a-linear-user).
To correct who receives work for another tracker account, repeat the
`tracker-assignees` request with its verified ID and the new seat. This
invalidates open assignments for that account until the poller checks
the issue again. Repeating the same mapping does not disturb a current
check. Removing the issue read binding or connection also invalidates
the affected check immediately. A replacement needs its own read grant
for the issue and must belong to the same team. Check the task and its
separate commitments after resuming.

## What happens next

The tracker poller must verify the assignment after import before any work
can start. Jira Cloud preset polls request only `fields=assignee` alongside
the issue's ID and key. Later reassignments follow the same [identity and transfer
rules](tracker-identity.md) as other linked tasks. Imported work skips
automatic issue creation even for roles that normally draft every assignment.
An existing link can block import, including a Jira link by numeric ID
before its first poll. For GitHub, a verified or unresolved publication
on the connection or an OpenEmployee issue marker can also block import.
Do not work around a conflicting receipt by creating another connection.

This flow reads one open issue with exactly one mapped assignee. It does
not scan projects, accept pull requests, import issue authors as
requesters, send comments or create work from webhook payloads. A transfer
to an eligible worker keeps separate commitments with the original owner.
An unmapped account holds local execution.
GitHub.com, Jira Cloud, Jira Data Center and Linear each still
require an authorized live test installation for qualification.
The local acceptance tests use loopback HTTP and disposable PostgreSQL.
