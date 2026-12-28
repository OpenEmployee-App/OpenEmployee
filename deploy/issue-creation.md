# Publish one task as a GitHub issue

See also [Linear issue creation](linear-issue-creation.md),
[Jira Cloud issue creation](jira-cloud-issue-creation.md) and
[Jira Data Center issue creation](jira-dc-issue-creation.md).

A reviewer can create one issue for a direct assignment or a task assigned
through a team queue. The reviewer chooses the repository, writes the
title and body, and then reviews the
exact outgoing text. The task keeps its local owner. GitHub assignments and
comments do not drive this task. A role can also prepare a review from
an eligible Slack or Teams request using only the public text in the role.
To follow external assignments instead,
[link an existing issue](connectors.md#authoritative-tracker-links).

## Enable a destination

1. Register the current `github_issues` preset at
   `https://api.github.com/repos/example/desk` using the repository's
   canonical owner and name. The configured user credential needs repository
   metadata and Issues read/write access, and must identify its user on
   `GET /user`. Installation-only credentials do not support this check.
   Older registrations do not acquire a write operation when you upgrade.
2. Add `tracker.issue.create` to the published role. Authorize a binding on
   that connection for the team and select it for the worker. Use the
   posting user's numeric GitHub ID as a decimal string, not their login or
   the ID of the person requesting work.

   ```json
   {
     "capability": "tracker.issue.create",
     "connection": "00000000-0000-4000-8000-000000000007",
     "resource": "issues",
     "include_children": false,
     "require_review": true,
     "arguments": {
       "repository": ["example/desk"],
       "author_id": ["29"]
     }
   }
   ```

3. Use an active supervised or autonomous worker. A destination is hidden
   if more than one posting identity is eligible for the same connection.
   Both modes require approval. The model never receives a create tool.
   The grant permits a repository and account check, one reviewed write
   and the reads needed to verify that publication. It does not enable
   general issue search, edits, assignment, comments or pull requests.

## Draft automatically for a role

In **Role studio > Import or edit a role pack**, load a role and check
its duties and requested tools. **Issue drafts > GitHub issues** has
four settings:

- **Off** removes GitHub issue creation from the role's tool requirements.
- **Only for tasks I choose** adds the requirement and lets a reviewer
  choose individual tasks. The pack has no automatic draft.
- **For each direct assignment** adds the requirement and the public
  title and description you enter. Each eligible assignment opens a
  separate review. The reviewer can decline it without closing the task.
- **Direct and queue assignments** also opens a review for each new
  request assigned through the employee's team queue. Only the selected
  employee prepares the draft. The review counts toward queue capacity.

For either automatic setting, check **Slack requests** or **Teams
requests** to include requests from that channel. Both start off.
Selecting **Off** or **Only for tasks I choose** clears both. A chat
request cannot be selected for a manually composed issue.
Only one tracker can prepare drafts automatically. To use Linear, Jira
Cloud or Jira Data Center instead, choose **Off** or **Only for tasks I
choose** for GitHub first. Manual choices are independent of the automatic
publisher.

Check the requested tools and choose **Publish version**. Apply that
version to the employee separately. No setting grants access to GitHub
or changes an existing connection.

Roles are selective by default. Omit `issue_publication` or set it to
`{"mode":"selective"}` to keep the existing role digest and choose issues
individually. To ask for a review on every eligible new direct assignment,
add `tracker.issue.create` to the role's capabilities and include this
property in the role pack:

```json
{
  "issue_publication": {
    "mode": "all_tasks",
    "public_title": "Review the new onboarding request",
    "public_body": "Check the approved onboarding queue and confirm the next step."
  }
}
```

These fields are literal. They cannot pull in the task title, instructions,
sender, evidence, or files. Do not put private information in the role.
To include requests from the team queue, add `"include_routed": true`
inside the `all_tasks` rule. Omit it or set it to false to exclude
queue assignments. The queue's customer or project reference is never
copied to GitHub. To include Slack or Teams independently, add
`"include_slack": true` or `"include_teams": true` to the same rule.
Existing versions keep their previous scope.
Upgrade all services before publishing a role with this new field.
Publish the new version and give the worker exactly one eligible repository
and posting account. The role itself grants no access.

The original task waits for a team owner, reviewer or company admin to
approve or decline the draft. Requesting work or joining a queue does not
confer that permission. Both
the pending review and issue status show `role_draft: true`. Declining,
revising or retrying the request does not produce another automatic draft.
Publishing a verified issue returns the original assignment to the worker.

### Which assignments qualify?

The following rules apply to role drafts for GitHub, Linear and both Jira
editions. Only new assignments submitted directly or through the configured
team queue qualify here. Linear and Jira require a title and plain
instructions (`input` is empty or contains only a string `request`).
GitHub's existing `all_tasks` mode also accepts structured direct input.
Blocked or redacted requests, imported work, follow-ups, handoffs and
specialist workflows stay out. Only enter literal
text safe for everyone who can see the destination. Credentials, private
examples and real client details do not belong in a role pack.

Queue intake needs `include_routed: true`. The original employee must
still be enrolled in that queue, with permission to serve the requester.
The requester must still belong to the team or be a company admin. The
worker checks these conditions again before sending. If a response was
lost, a reviewer can still check the existing attempt against the original
destination with a current posting grant. Recovery never resends an issue.

Linear and both Jira editions also have a **Selected chat requests**
setting. Opening and saving a chat-only pack does not enable direct or
queue intake. To add direct assignments, publish a new role with the
corresponding `*_tasks` mode and explicitly select the desired sources.
Existing assignments are not backfilled.

To check these three publishers locally, use the isolated Postgres and
Chrome setup in the [Linear guide](linear-issue-creation.md#scope-and-verification).
Choose a new output directory. The fixture covers duplicate requests,
source selection, withdrawal before sending, ambiguous projects, recovery
and keyboard approval. It uses synthetic loopback services only.

```sh
python3 -B evaluation/assigned_issue_drafts.py \
  --binary "$OE_BINARY" --postgres "$OE_FIXTURE_DB" --postgres-socket \
  --browser "$OE_CHROME" --screenshots --directory "$OE_PRIVATE_RESULTS/assigned"
```

### Requests from Slack and Teams

Only a new plain request from a verified employee on the configured
Slack or Teams intake route qualifies. The posting grant still applies
to a single repository and posting user. Exactly one review is prepared
with the role's literal public fields and an opaque reference. Nothing
from the channel, sender, message, thread or task is copied into those
fields. Creating the issue does not move the original reply destination.

Both request and connection source rules apply before preparing the
review. A block or redaction leaves the request for normal local handling;
accepting a masked replacement does not start a draft. A source denied by
company policy is also ineligible. Check the original assignment and its
connection if a review becomes unavailable. Current requester, route,
posting authority and policy are checked again before a write. Redelivery
of the same event does not create another review, even after decline or
publication. New messages are separate requests.

An unavailable or ambiguous destination leaves the work queued locally.
Reviewers can read `role_draft_skipped` on the issue status for the reason
at assignment time: `no_destination`, `ambiguous_destination` or
`ineligible`. Correcting a grant does not backfill older work. Follow-ups,
handoffs, personal research, meeting and assistant requests,
existing tracker links and other provider notifications do not trigger the rule.

## Select and review

Open **Tasks**, choose the task, then open **Manage task → Issue tracker**.
Choose **Draft a GitHub issue**. Check the repository and posting account
before writing the title and description. The form starts blank. Changing
the destination discards the text after confirmation. **Request approval**
opens a review; it does not post the issue. An authorized reviewer can
expand **Delivery reference and full action** before choosing **Approve issue**.

If a connection drops, choose **Check approval status**. When the request
was saved, review the existing proposal. If it was not saved, the open
drawer can recover the draft after rechecking the task and destination.
Closing the task or leaving the app discards an unsent draft.

Choose **Decline issue** to let the task continue without posting. If the
posting grant was withdrawn, open **Manage task → Issue tracker** to
decline the unavailable draft without viewing it. Only a current reviewer
can do this. The previous proposal stays in the history. A replacement
requires a new draft, a new task revision and a fresh approval.

The task must be queued, due, unclaimed, and free of open proposals,
uncertain effects or tracker links. Child assignments, prerequisite
knowledge records, delegated or private document review, and development
delivery use separate workflows. No issue is created for them.

A reviewer can inspect `GET /api/v1/tasks/{id}/issue-publication`. Each
entry in `choices` identifies the connection, label, repository and
posting user. Compose only information that may be shared with everyone
who can read the repository. GitHub may notify subscribers and mentioned
users. No task text, private evidence or files are attached automatically.

Send `POST` to that same path:

```json
{
  "revision": 1,
  "connection": "00000000-0000-4000-8000-000000000007",
  "title": "Review the delivery date",
  "body": "Confirm the new date with dispatch."
}
```

Use the current task revision. The title is one line, up to 200 UTF-8
bytes; the body can contain line breaks and is limited to 2,048 UTF-8
bytes. Both fields are required, with no surrounding whitespace, control
characters other than body line feeds, or HTML comment delimiters.
A successful request returns 204 and opens a review. It does not contact
GitHub. If the reply is lost, refresh the task before trying again.

Inspect the current task's review. `github_issue: true` identifies the
built-in operation. Check the repository, author, title and complete
`effect.arguments.body`. The final HTML comment is an opaque publication
reference added by OpenEmployee before approval. It does not contain the
task ID. Approve that proposal using its exact digest. Approvals expire
after 15 minutes. A different task, changed text or changed policy does not
inherit that approval.

While the issue is awaiting review, the publication status includes a
`pending` reference with `id`, `revision` and `digest`. To decline, post that
exact object to `/api/v1/tasks/{id}/issue-publication/decline`. The task
returns to the queue at its next revision. A stale decision returns 409.
If approval wins a concurrent decision, or any attempt has started, this
operation cannot cancel or undo it. Recheck task status before acting.

## Check what happened

The executor rechecks authority before sending and reads the issue back
by number. Its repository URL, issue URL, immutable ID, number, author,
title and body must match. GitHub does not provide an atomic repository or
posting-account precondition on issue creation. Never rename or transfer
a repository while an approved write is pending.

After verification, `published` contains the connection, repository, number,
issue ID and posting user ID. The receipt also carries hashes of the
published fields. The approved text stays in the private proposal. An
authorized worker can see the receipt without receiving the draft in its
observations. The original assignment continues; publishing is not proof
that its broader outcome has been achieved.

If the response is lost, **Check result** only reads. It looks for one
issue with the exact reference in a complete list of open and closed
issues, then reads that issue independently. When the repository list
spans pages, the executor makes one narrower request to the same
repository for the verified posting account's recently updated issues.
It uses the journaled attempt time even after a restart. A candidate
must have been created within five minutes of the attempt. Updating an
older issue does not make it eligible.

Each list is bounded to 100 entries and each read to 1 MiB. The narrower
list must be complete and must agree with any match in the first page.
Missing or inconsistent identity or time evidence, another page of
filtered results, a partial response, changed issue, pull request,
missing reference or multiple matches leave the write unresolved.
Review the original attempted publication with the repository owner;
do not submit a replacement while the first result is uncertain.
Recovery cannot recreate the issue.

While a create is in flight or its result is uncertain, new assignment
links on that GitHub connection wait for reconciliation. This also applies
when confirming an older link and when a pending manual link first learns
its permanent issue ID. Existing verified assignments keep polling. An
outgoing issue cannot become an assignment source by moving to another
number: the poller checks its permanent ID against publication receipts.

Local verification uses synthetic accounts, a loopback HTTP provider and
a disposable PostgreSQL database. A live GitHub.com trial requires a
separately authorized test repository and posting user.
