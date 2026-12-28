# Post a reviewed comment on an assigned Linear issue

A worker can propose one comment on an imported task. The reviewer
sees the exact text, issue and connection in Work Desk. Approving a
comment does not close the task or change who owns the issue.

## Set up the employee

1. Register a new `linear_issue_commenter` connection at
   `https://api.linear.app` for one OpenEmployee team. Use a company
   OAuth bearer credential for an active, non-app user permitted to
   read the issue and its comments and create comments. Existing
   readers and [issue publishers](linear-issue-creation.md) do not
   acquire this capability.
2. In **Administration > Linear assignments**, [verify the reader,
   workspace, team and key](issue-import.md#linear). The reader is
   the posting account. The assignee is the person responsible for the
   issue and may have a different Linear user ID.
3. Add `tracker.issue.read` and `tracker.linear.issue.comment` to the
   role manifest. Publish it and authorize two bindings on the same
   connection and exact issue key. For the read grant, set
   `include_children` and `require_review` to false and omit argument
   restrictions. For the comment grant, use `POST /api/v1/bindings`
   with your actual IDs in place of these examples:

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "tracker.linear.issue.comment",
    "resource": "OPS-7",
    "require_review": true,
    "include_children": false,
    "arguments": {
      "workspace_id": ["00000000-0000-4000-8000-000000000003"],
      "team_id": ["00000000-0000-4000-8000-000000000004"],
      "team_key": ["OPS"],
      "author_id": ["00000000-0000-4000-8000-000000000005"],
      "assignee_id": ["00000000-0000-4000-8000-000000000006"],
      "issue_id": ["00000000-0000-4000-8000-000000000007"]
    }
  }
}
```

The outer `team_id` is the OpenEmployee team. Each argument contains
one exact Linear value. Use the permanent issue UUID for `issue_id`
and its current display key for `resource`. The `author_id` must
match the verified reader.

Deploy the worker with both bindings. Map the current Linear assignee
to that employee, then [import the issue](issue-import.md) from Tasks
or with `POST /api/v1/issue-imports`. Run `tracker-poller` to keep the
assignment current. A poll must have succeeded in the last 90 seconds.

## Review the comment

Open **Review inbox** and check the issue, connection and comment.
Expand **Posting account and IDs** to compare the author, assignee,
workspace, team, issue and comment IDs. The worker proposes the
message (up to 2,048 UTF-8 bytes); OpenEmployee allocates the comment
UUID. Anyone with issue access may read the comment. Consider links,
mentions and subscriber notifications before choosing **Approve comment**.
Approval is required even in autonomous mode. Chat cards link back to
the signed-in Work Desk for this decision.

At approval and again before sending, OpenEmployee checks the current
Linear user, workspace, team, open issue and assignment, plus local
permissions and the active seat. If a check fails, review what changed
and wait for a current poll. A new owner needs its own grants. Linear
can still change the assignment between the final read and the write.

## Check a missing result

The executor sends one `commentCreate` and reads the comment by the
approved UUID. The receipt records the identifiers and a hash of the
text. If the reply is lost, choose **Check result**. This only reads
the comment. It never resends the write or searches for a similar
message. Recovery checks the original issue, workspace, team, author,
text and creation time even if the issue has since been reassigned.
A changed or archived comment, an ambiguous response or unavailable
read access cannot verify the result. Check with the posting account
before resolving a discrepancy. Do not post a replacement.

Once verified, a second comment is unavailable for this task. The worker
can cite the receipt in its outcome. A human still verifies the outcome.

## Local acceptance

Use a debug Core binary, a disposable network-disabled Postgres container
with a bind-mounted Unix socket, Python with Playwright, Chrome and a
private output directory outside the checkout:

```sh
python3 -B evaluation/linear_issue_comment.py \
  --binary "$OE_BINARY" --postgres "$OE_FIXTURE_DB" --postgres-socket \
  --directory "$OE_PRIVATE_RESULTS" --browser "$OE_CHROME" --screenshots
```

The fixture uses a loopback GraphQL service, a scripted model and a
signed synthetic Slack request. It checks refusal after assignment
or access changes, keyboard review and read-only recovery. Qualify
the actual OAuth permissions, GraphQL responses, client-supplied
`CommentCreateInput.id`, Markdown normalization and notifications in an
authorized Linear workspace before relying on this in production.
