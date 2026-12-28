# Post a reviewed comment on an assigned Jira Cloud issue

For a customer-managed Jira instance use the separate [Data Center
workflow](jira-dc-issue-comment.md).

Use this when a worker needs to send a progress update to everyone who
can read an existing software or business issue. Each task can publish
one verified comment. A comment does not change the assignment, create
an issue or verify that the task is complete.

Do not use this for service desk or restricted comments. A request
intended for a specific group can reach more people on the issue.

## Set up the employee

1. As a company administrator, create a team-owned connection with
   `POST /api/v1/connections/preset`. Set `preset` to
   `jira_cloud_issue_commenter`, use the approved team's `team_id`, a
   recognizable `label`, an OAuth bearer `credential`, and the endpoint
   `https://api.atlassian.com/ex/jira/{cloudId}`. Use the canonical
   lowercase Cloud UUID. This is a new connection, separate from issue
   creation, ordinary Jira readers and Jira Data Center.
2. Check the active posting account with the site administrator. It must
   be able to read its own identity, issue permissions, issue status and
   assignment, read comments with their properties, and add comments
   with a property. Verify the classic OAuth scopes `read:jira-user`,
   `read:jira-work` and `write:jira-work`, the **Browse Projects** and
   **Add Comments** permissions, and any issue visibility restrictions.
   The posting account need not be the assignee.
3. Publish a role with `tracker.issue.read` and
   `tracker.jira.cloud.issue.comment`. Authorize separate bindings for
   reading and commenting on the same connection and issue key. For
   reading, omit argument restrictions and set `include_children` and
   `require_review` to false. For commenting, post the following shape
   to `/api/v1/bindings`, replacing every example ID:

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "resource": "OPS-7",
    "capability": "tracker.jira.cloud.issue.comment",
    "require_review": true,
    "include_children": false,
    "arguments": {
      "cloud_id": ["00000000-0000-4000-8000-000000000003"],
      "project_key": ["OPS"],
      "project_id": ["10003"],
      "issue_id": ["671"],
      "author_id": ["557058:5b58f26f"],
      "assignee_id": ["worker:41"]
    }
  }
}
```

Each argument accepts one exact value. Use the permanent numeric IDs for
the project and issue, and Jira Cloud account IDs for both people. Map
the assignee to the seat, deploy both bindings, [import the assigned
issue](issue-import.md#set-up-the-employee) and run `tracker-poller`.
The assignment must have been checked within the last 90 seconds.

## Review an update

Open **Review inbox** in Work Desk. Check the connection, issue key,
exact comment and audience. Expand **Posting account and IDs** to compare
the site, project, permanent issue ID, author, assignee and delivery
reference. Choose **Approve comment** only when the message is intended
for everyone with issue access. Chat cards take reviewers to the desk.
Even autonomous seats require this approval.

Only plain text is accepted, up to 2,048 UTF-8 bytes and 64 lines. The
broker creates a plain Atlassian document and attaches a random delivery
reference as the `openemployee.comment` property. The worker cannot choose
the reference or send rich content. Jira may notify subscribers.

The app checks the current assignment, permission and account both at
approval and just before posting. The issue must be unresolved, in a
new or in-progress status category. A move, changed owner or expired
grant stops the send. Jira can still change state between the last read
and the write. The write always targets the permanent issue ID.

## Check an uncertain result

Select **Check result** to look for the delivery reference. This never
repeats the POST. The app requires one complete page of at most 100
comments with properties, exactly one matching reference and an
independent read of that comment by ID. An incomplete page, changed
author, edited text, missing property, different project or ambiguous
response keeps the attempt unresolved. Verify with the Jira administrator
before taking further action. Do not send a replacement while the first
attempt remains uncertain.

## Local acceptance

Use the debug Core executable, a disposable network-disabled PostgreSQL
container with a private socket mount, Python with Playwright, Chrome,
and a new private results directory outside the checkout.

```sh
python3 -B evaluation/jira_cloud_comment.py \
  --binary "$OE_BINARY" --postgres "$OE_FIXTURE_DB" --postgres-socket \
  --directory "$OE_PRIVATE_RESULTS" --browser "$OE_CHROME" --screenshots
```

The exercise uses only a local REST v3 service, a scripted model,
synthetic Slack and the compiled app. Confirm actual OAuth permissions,
project fields, comment property creation and expansion, document
normalization, timestamps and notification behavior on an authorized
Cloud tenant before production use.
