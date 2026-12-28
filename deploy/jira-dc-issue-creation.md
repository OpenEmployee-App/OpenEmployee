# Review a Jira Data Center issue

Use this workflow for a direct, plain-text task, team queue assignment
or selected Slack or Teams request on a customer-managed Jira Data Center site.
The worker keeps its existing assignment. No task content is copied to Jira.
For Atlassian-hosted sites, use [Jira Cloud](jira-cloud-issue-creation.md).

## Connect one destination

Upgrade all services through Core migration 175 before publishing a role.
An administrator registers a team-owned connection using
`POST /api/v1/connections/preset` with the local `team_id`, a clear
`label`, `preset` set to `jira_data_center_issue_publisher`, and an
approved root `endpoint` such as `https://tracker.example.org` or
`https://tracker.example.org/jira`. Provide the posting user's approved
personal access token as the credential. Keep it outside the role pack.
Use a separate connection for each intended project and issue type.

The account must have **Browse Projects** and **Create Issues** in the
project and be able to see the created issue. Verify that Summary,
Description and Labels can be set at creation, no additional required
fields are needed, and the selected issue type is not a subtask.
Use the stable directory key, not a username, email or Cloud account ID.
The server needs to report the same base URL used by OpenEmployee.

An administrator can register the publishing grant at
`POST /api/v1/bindings`. Replace all example IDs and the site:

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "tracker.jira.data_center.issue.create",
    "resource": "10003",
    "require_review": true,
    "include_children": false,
    "arguments": {
      "jira_dc_site": ["https://tracker.example.org/jira"],
      "author_id": ["jira-key:JIRAUSER142"],
      "project_key": ["OPS"],
      "issue_type_id": ["10001"],
      "issue_type": ["Task"]
    }
  }
}
```

The resource is the immutable project ID. The site must match the
canonical connection base, without a trailing slash. The `jira-key:`
prefix marks a Data Center directory key. A renamed login with the same
key remains the same author. A reused login with a new key does not.

In **Role studio > Issue drafts > Jira Data Center issues**, choose
**Only for tasks I choose**. Publish the role version, then deploy it
with the matching binding. Both supervised and autonomous mode require
explicit approval. Importing a role, configuring a reader, and recording
a browser guide do not authorize publication.

## Draft for new assignments

Under **Jira Data Center issues**, choose **For each direct assignment** or
**Direct and queue assignments**. Enter text suitable for the whole Jira
project. Publish and deploy with one eligible Data Center project, issue type
and author. A team owner, reviewer or company admin must approve each
issue in Work Desk. A request or a chat reply cannot authorize it.

For a role pack, keep `tracker.jira.data_center.issue.create` and use:

```json
{
  "issue_publication": {
    "mode": "jira_data_center_tasks",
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

Choose **Selected chat requests** under **Jira Data Center issues**,
select Slack, Teams or both and enter a literal public title and description.
For a manifest, keep the Data Center create capability and add this rule:

```json
{
  "issue_publication": {
    "mode": "jira_data_center_chat",
    "include_teams": true,
    "public_title": "New operations request",
    "public_body": "Follow up with the operations coordinator."
  }
}
```

Publish and deploy with one eligible Data Center project, issue type
and author. A Cloud grant cannot substitute. One tracker can draft
automatically; the others can remain available for manual tasks.
Direct and queue requests do not trigger this rule. A blocked or masked
source, or more than one eligible destination, leaves work local.

Review the exact fields in **Review inbox** in Work Desk. Only the role's
public text, delivery label and approved project and type go to the server.
Chat cards cannot approve Jira posts. A changed actor mapping, route or
requester permission stops the send, including during the last checks.
Duplicate chat events do not create another issue. A reviewer can check
an uncertain outcome through the original Data Center grant.

## Review and recover

Open **Tasks > Manage task > Issue tracker** and choose **Draft a Jira
Data Center issue**. When more than one tracker is configured, choose
**Draft an issue** and select the destination. Check the project key,
issue type and connection. Enter a title of up to 200 UTF-8 bytes and
a description of up to 64 lines and 2048 bytes. Data Center gets a text
string, not a Cloud document. Check local Jira rendering and automation
rules before using wiki markup. Only enter content suitable for the
project audience.

Choose **Request approval**. Inspect the exact text, visible recovery
label, and **Posting account and IDs** before choosing **Approve issue**.
OpenEmployee checks the server, current user, project, issue type and
permissions before sending one create request. The receipt requires a
separate read by numeric ID, including the issue's own URL, author,
creation time, key, project, issue type, label and exact text.
**Decline issue** returns unposted work to the queue. Even after the
connection is revoked the reviewer can release the held assignment
without restoring posting rights.

If the acknowledgement or readback is inconclusive, use **Check result**.
It searches the approved project for the generated label through REST
v2. Only a single complete search result and a fresh, matching issue
read can verify the outcome. A changed server, incomplete page, missing
issue or conflicting record leaves the result unresolved. Allow for
indexing delay before checking again. Never issue a replacement to
resolve an uncertain write. New imports in the project can wait until
reconciliation. A second reader of the same site cannot import the
published issue as another assignment.

## Compatibility

| Target | Evidence | Qualification |
| --- | --- | --- |
| REST v2 under the configured Data Center base | Synthetic loopback service, including a `/jira` context | Local contract checks only |
| Jira Data Center server and cluster releases | No authorized server run | No product version qualified yet |
| Jira Cloud | Separate [REST v3 workflow](jira-cloud-issue-creation.md) | Not a compatible endpoint |

Before adding a live version, record the product build, server version,
base URL behavior behind any proxy, deployment type, token permissions,
issue create screen and label indexing across nodes. This path requires
`serverInfo` to identify the exact base URL and `Data Center`, and
canonical REST v2 self URLs. It does not fall back to another server
or API version. Provider checks and writes cannot be atomic.

For local verification use a network-disabled disposable Postgres
container with a private Unix socket and a debug Core binary:

```sh
python3 -B evaluation/jira_dc_creation.py \
  --binary "$OE_BINARY" --postgres "$OE_FIXTURE_DB" --postgres-socket \
  --browser "$OE_CHROME" --screenshots --directory "$OE_PRIVATE_RESULTS"

python3 -B evaluation/jira_issue_chat.py \
  --binary "$OE_BINARY" --postgres "$OE_FIXTURE_DB" --postgres-socket \
  --browser "$OE_CHROME" --screenshots --directory "$OE_PRIVATE_RESULTS/chat"
```
