# Create a Linear issue from a task

A reviewer can compose an issue for a direct, plain-text assignment.
A role can also draft issues for direct assignments, team queue work
and selected Slack or Teams requests.
The issue and the OpenEmployee task have separate owners. Creating
the issue does not assign it to anyone or finish the task.

## Authorize a destination

1. Upgrade all services through Core migration 173. Use a new
   `linear_issue_publisher` connection for one local team. Existing Linear
   readers and GitHub roles do not acquire a write permission. Use a
   company OAuth bearer credential for the intended active, non-app user
   with permission to create and read issues in that Linear team. Keep it
   in the configured credential store. The preset uses
   `https://api.linear.app/graphql`.
2. In **Administration > Linear assignments**, verify the exact workspace,
   user, team UUID and team key following [Linear setup](issue-import.md#linear).
   The verified reader is also the posting user. An assignee mapping
   is unnecessary. A connection with different credentials or a different
   team requires a new verified binding.
3. Add `tracker.linear.issue.create` to the role's capabilities. As an
   authorized administrator, register a grant for the owning team using
   `POST /api/v1/bindings`. Use your actual IDs in place of these examples:

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "tracker.linear.issue.create",
    "resource": "00000000-0000-4000-8000-000000000003",
    "require_review": true,
    "include_children": false,
    "arguments": {
      "workspace_id": ["00000000-0000-4000-8000-000000000004"],
      "author_id": ["00000000-0000-4000-8000-000000000005"],
      "team_key": ["OPS"]
    }
  }
}
```

The outer `team_id` is the local team. The grant's `resource` is the
Linear team UUID. The `author_id` must equal the verified reader UUID.
Select this binding when deploying the worker in supervised or autonomous
mode. Both require human approval of every issue. The worker model
never receives a tool that can create one.

## Draft for new assignments

In **Role Studio > Issue drafts > Linear issues**, choose **For each
direct assignment** or **Direct and queue assignments**. Enter a public
title and description. Select Slack or Teams only if those requests
should also trigger reviews. Publish and deploy with one eligible Linear
team and posting account. A team owner, reviewer or company admin must
approve each draft before sending.

For a role pack, keep `tracker.linear.issue.create` and use this example:

```json
{
  "issue_publication": {
    "mode": "linear_tasks",
    "include_routed": true,
    "public_title": "Review a support request",
    "public_body": "Check the operations queue for the next step."
  }
}
```

Omit `include_routed` for direct assignments only. Both `include_slack`
and `include_teams` default to false. See the [shared eligibility rules
and local exercise](issue-creation.md#which-assignments-qualify).

## Choose chat requests for review

In **Role Studio > Import or edit a role pack**, open **Issue drafts**.
Under **Linear issues**, choose **Selected chat requests**, then select
**Slack requests**, **Teams requests**, or both. Enter the public title and
description. Publish the role version and apply it to the worker with
exactly one eligible Linear publisher. Use **Only for tasks I choose**
for manual drafts without a chat rule.

Both channels start off. Only one tracker can prepare drafts automatically.
To switch from GitHub, change its automatic setting to manual or off
first. Check the public text and channels again for the new audience.
Neither setting grants permission to post.

For a role pack in Git, add `tracker.linear.issue.create` to its
capabilities and use this rule for Slack only:

```json
{
  "issue_publication": {
    "mode": "linear_chat",
    "include_slack": true,
    "public_title": "Review a new support request",
    "public_body": "Open the private support queue and check the next step."
  }
}
```

Add `"include_teams": true` for Teams. The rule does not select direct
tasks or team queues. It uses exactly the two public strings, with no
substitution from the employee's message, name, thread, files or evidence.
An eligible request waits in the **Review inbox**. Check the destination
and public text, then approve or decline that issue. A duplicate chat
delivery does not reopen the decision.

Only a verified employee with current permission to request work can
trigger a review. The channel, employee mapping, source restrictions
and posting grant are checked again before a write. Moving the route
or reassigning the chat account withdraws the original request's route
even if the mapping later changes back. Blocked or masked requests,
missing destinations and ambiguous destinations produce no draft.

## Review and verify

In **Tasks**, choose the queued task and open **Manage task > Issue
tracker**. Choose **Draft a Linear issue** (or **Draft an issue** if
multiple providers are available). Check the team, account and workspace.
Only enter information the audience in Linear may read. The composer
starts blank. It does not copy task instructions, files, evidence,
requester names or private notes.

Choose **Request approval**. The Work Desk shows the team, connection,
title and description first. Open **Posting account and IDs** to verify
the posting user, workspace, team and new issue UUID before approval.
After publication, open **Verified receipt** for the issue UUID.
**Decline issue** returns the assignment to the queue.
**Approve issue** authorizes this proposal only. The executor rechecks
the grant, current account and team before sending one fixed
`issueCreate` mutation. It reads the resulting issue by that UUID and
checks the current team, creator, identifier and exact text before
recording a receipt. The receipt contains field hashes, not the text.

If there is no reliable acknowledgement, use **Check result**. This
issues a read-only GraphQL query for the approved UUID and checks the
creation time against the journaled attempt. It never resends the mutation,
searches for a similar title, or adopts another user's issue. A changed
description, team or account, an archived issue, missing data, duplicate
JSON fields or GraphQL errors leave the result unconfirmed. A conflicting
identity in the team check stops the request before posting. Check with
the original posting user before resolving a discrepancy. Do not create
a replacement.

The review endpoint and decline and approval requests are shared with
[GitHub issue creation](issue-creation.md#select-and-review). A Linear
destination has a `linear` object with `workspace_id`, `team_id`,
`team_key` and `author_id`. A published Linear issue has its display
identifier in `number` and immutable UUID in `issue_id`.

## Scope and verification

Manual composition is limited to direct requests. Chat and team queue
work require explicit role settings. Linked trackers, handoffs, research
and files are excluded. An outgoing issue cannot become a second assignment through
another reader of the same workspace. Provider-side changes between
preflight and mutation are not atomic. Local tests use a synthetic
GraphQL service with a controlled UUID. Verify the current Linear
API's acceptance of client-supplied issue IDs, OAuth scopes, and handling
of text normalization in an authorized test workspace before making
production claims.

To exercise the local workflow, point the fixture at a debug Core binary
and a disposable, network-disabled Postgres container with its own
bind-mounted Unix socket. Use a private output directory outside the
checkout. The fixture uses synthetic identities and a loopback GraphQL
server. It does not need a Linear token or model access.

```sh
python3 -B evaluation/linear_issue_creation.py \
  --binary "$OE_BINARY" --postgres "$OE_FIXTURE_DB" --postgres-socket \
  --directory "$OE_PRIVATE_RESULTS" --browser "$OE_CHROME" --screenshots
```

The fixture checks a revoked requester during preflight, a lost reply,
partial data, changed text and identity, conflicting author and issue IDs,
a second reader encountering the outgoing issue, and exact read-only
recovery in the Work Desk.

For signed synthetic Slack and Teams events, run
`evaluation/linear_issue_chat.py` with the same options and a separate
results directory. This also requires PyJWT with its cryptography extra.
It exercises duplicate deliveries, changed mappings, withdrawn access,
blocked requests, ambiguous destinations and read-only recovery.
