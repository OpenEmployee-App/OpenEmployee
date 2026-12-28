# Create a reviewed Jira Cloud issue

For a self-managed Jira installation, use the separate
[Data Center workflow](jira-dc-issue-creation.md).

Reviewers can prepare one Jira issue for a queued, directly assigned
plain-text task. A role can draft issues for direct assignments, team
queue work and selected Slack or Teams requests. The worker keeps its
task. An issue is not a transfer
of ownership or evidence that the original work is finished.

## Set up one destination

Upgrade the control service and executors through Core migration 174.
Existing readers and Jira Data Center connections do not acquire write
permissions. Use the Jira Cloud REST v3 OAuth gateway:
`https://api.atlassian.com/ex/jira/{cloudId}`, with the canonical
lowercase Cloud UUID. No site-relative URL or REST v2 endpoint is accepted.

Have the administrator register a **team-owned** connection using
`POST /api/v1/connections/preset`, with `preset` set to
`jira_cloud_issue_publisher`, the local `team_id`, a clear `label`, the
gateway `endpoint`, and the approved bearer credential. Use an active
Atlassian user. Keep the token out of role packs, logs and requests to
the worker. The app needs to read its current user, project, issue types
and permissions, create issues, search and read the resulting issue.
The classic OAuth scopes to verify are `read:jira-user`,
`read:jira-work` and `write:jira-work`. The account must hold
**Browse Projects** and **Create Issues** in the selected project.

Check the project ID and key, issue type ID and display name, and
posting account ID with the site owner. Choose a non-subtask issue type
whose creation screen accepts Summary, Description and Labels without
other required fields. Use a separate publisher connection for each
choice. As a company administrator, create one binding with
`POST /api/v1/bindings`. Replace these synthetic IDs:

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "tracker.jira.cloud.issue.create",
    "resource": "10003",
    "require_review": true,
    "include_children": false,
    "arguments": {
      "cloud_id": ["00000000-0000-4000-8000-000000000003"],
      "project_key": ["OPS"],
      "issue_type_id": ["10001"],
      "issue_type": ["Task"],
      "author_id": ["557058:5b58f26f"]
    }
  }
}
```

Here `resource` is the numeric Jira project ID. The returned connection
must belong to the same local team and Cloud site. In **Role studio >
Issue drafts > Jira Cloud issues**, choose **Only for tasks I choose**
or add the capability to the role pack. Publish that version and select
the binding for the worker. Both supervised and autonomous workers
require explicit review. The model and browser guide cannot invoke
this operation.

## Draft for new assignments

Under **Jira Cloud issues**, choose **For each direct assignment** or
**Direct and queue assignments**. Enter text suitable for the whole Jira
project. Publish and deploy with one eligible Cloud project, issue type
and author. A team owner, reviewer or company admin must approve each
issue in Work Desk. A request or a chat reply cannot authorize it.

For a role pack, keep `tracker.jira.cloud.issue.create` and use:

```json
{
  "issue_publication": {
    "mode": "jira_cloud_tasks",
    "include_routed": true,
    "public_title": "New operations request",
    "public_body": "Follow up with the operations coordinator."
  }
}
```

Omit `include_routed` for direct assignments only. Both `include_slack`
and `include_teams` default to false. See the [shared eligibility rules
and local exercise](issue-creation.md#which-assignments-qualify).

## Optional drafts from chat

Set **Jira Cloud issues** to **Selected chat requests** and choose Slack,
Teams or both. Enter text suitable for everyone who can read the project.
For a manifest, keep the Cloud create capability and add this rule:

```json
{
  "issue_publication": {
    "mode": "jira_cloud_chat",
    "include_slack": true,
    "public_title": "New support request",
    "public_body": "Follow up with the support coordinator."
  }
}
```

Publish the role and deploy it with exactly one eligible Cloud destination.
Only one tracker can draft automatically. Other trackers can remain manual.
Direct assignments and team queue work do not trigger this rule.
The role supplies the public title and description literally. Chat text,
sender, channel and thread stay out of the issue. Requests needing a
source block or redaction do not produce a draft.

Open **Review inbox** in Work Desk to approve or decline. Chat cards link
to the desk and cannot authorize a Jira posting. A changed sender mapping,
route, requester permission or destination stops the pending action.
A duplicate message cannot reopen a declined issue. If delivery was
uncertain, a reviewer with current Jira access can still check the result
without posting again.

## Review and check the outcome

Open **Tasks > Manage task > Issue tracker**. Choose **Draft a Jira
Cloud issue** (or **Draft an issue** and select a destination). Confirm
the connection, project and issue type. Start with a blank title and
description. Use only information appropriate for everyone with access
to the issue. No request text, names or files are copied automatically.
Titles must fit on one line and in 200 UTF-8 bytes. Descriptions allow
up to 64 plain-text lines and 2048 bytes. Each line becomes a paragraph
in Atlassian Document Format. No formatting, mentions, attachments,
assignee changes or custom fields are sent.

Choose **Request approval**. Review the content and generated
`oe-pub-` label. Expand **Posting account and IDs** to verify the
underlying site, project, type, connection and account. The public label
is an opaque reference, independent of the text and the requester's
identity. **Decline issue** returns the task to its queue. **Approve
issue** permits this one request after the live checks pass.

Before posting, OpenEmployee rechecks the grant, actual posting user,
project, issue type and project permissions. A read by the returned
numeric issue ID must confirm the key, creator, project, type, time,
label, exact summary and document. A verified receipt contains IDs,
the recovery label and field hashes.

If the response is lost or ambiguous, choose **Check result**. This
uses read-only JQL for the exact project and approved label. A single
complete search hit must pass a separate read by ID. A missing,
changed, paginated or duplicate result leaves the write unconfirmed.
Search indexing may lag: wait and check again. Do not create a
replacement. New issue imports in the same Cloud project can wait
until the uncertainty clears. A confirmed outgoing issue cannot be
imported as a second assignment through another reader on that site.

## Verification boundary

The manual composer excludes chat, routed team work, linked tasks and
document workflows. A Cloud rule does not enable the separate Jira
Data Center adapter. Provider changes between the final checks and POST
are not atomic. Confirm actual OAuth scopes, issue creation screens,
field normalization, label search visibility and indexing delay with an
authorized test tenant before relying on them in production.

Use an isolated, network-disabled Postgres fixture with its own
bind-mounted Unix socket, a local Core binary and a private directory
outside the checkout. No live service or model is needed:

```sh
python3 -B evaluation/jira_cloud_creation.py \
  --binary "$OE_BINARY" --postgres "$OE_FIXTURE_DB" --postgres-socket \
  --browser "$OE_CHROME" --screenshots --directory "$OE_PRIVATE_RESULTS"

python3 -B evaluation/jira_issue_chat.py \
  --binary "$OE_BINARY" --postgres "$OE_FIXTURE_DB" --postgres-socket \
  --browser "$OE_CHROME" --screenshots --directory "$OE_PRIVATE_RESULTS/chat"
```
