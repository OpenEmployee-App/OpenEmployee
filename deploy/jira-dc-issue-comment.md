# Review a comment on an assigned Jira Data Center issue

A worker can propose one progress update on an imported assignment. An
eligible human checks the exact comment in Work Desk. Posting does not
close the task or transfer responsibility. For hosted Jira, see the
[Cloud workflow](jira-cloud-issue-comment.md).

## Connect one assignment

1. Register a team-owned connection at `POST /api/v1/connections/preset`
   using `jira_data_center_issue_commenter`, the local `team_id`, a
   recognizable `label`, the approved user's personal access token as
   `credential`, and a dedicated server root or `/jira` context such as
   `https://tracker.example.org/jira` as `endpoint`. Keep the token out of
   role packs. Neither an existing reader nor an issue publisher gains
   commenting permission.
2. Verify **Browse Projects** and **Add Comments** for the issue and
   confirm that the account can read its own identity, permissions,
   issue, project, comments and server information. Choose a software or
   business project. Do not use a service desk or restricted comments.
3. Add `tracker.issue.read` and `tracker.jira.data_center.issue.comment`
   to the role. Register a read binding without argument restrictions,
   child resources or review. On the same connection and exact issue
   key, add the following separate binding at `POST /api/v1/bindings`.
   Replace every example ID and the server URL:

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "resource": "OPS-7",
    "capability": "tracker.jira.data_center.issue.comment",
    "require_review": true,
    "include_children": false,
    "arguments": {
      "jira_dc_site": ["https://tracker.example.org/jira"],
      "project_key": ["OPS"],
      "project_id": ["10003"],
      "issue_id": ["671"],
      "author_id": ["jira-key:JIRAUSER142"],
      "assignee_id": ["jira-key:JIRAUSER103"]
    }
  }
}
```

Use the permanent numeric project and issue IDs. The exact server URL
has no trailing slash. Each person needs the `jira-key:` prefix followed
by a stable directory key. The author is the posting user. The assignee
is the person mapped to the worker. A renamed login with the same key is
accepted; the same login with another key is refused.

Deploy with both bindings, map the assignee and [import the
assignment](issue-import.md#jira-data-center). Older manual links use
usernames and are not eligible. Run `tracker-poller`; a successful check
is required within the previous 90 seconds.

## Approve a comment

Open **Review inbox**. Check the connection, issue and complete message.
The final line, `OpenEmployee reference: ...`, is visible to everyone
who can read the comment. Expand **Posting account and IDs** for the
server and directory keys. Select **Approve comment** only if the
message belongs on the issue. Jira may notify subscribers. Chat cards
link to the desk and cannot approve the comment directly.

The proposed text is limited to 2,048 UTF-8 bytes and 64 lines before
the reference. Data Center can interpret wiki markup, so square brackets,
braces, exclamation marks and prewritten OpenEmployee reference labels
are rejected. The posting operation sends the reviewed string to REST
v2. No Cloud document, property, attachment or visibility override is sent.

The server must report the registered base and Data Center deployment.
The account, permissions, active assignee, permanent issue and project
IDs, issue key and open status are checked both at approval and before
posting. A provider can still change between the last read and the write.

## Resolve an uncertain response

Use **Check result**. It looks for the reviewed reference in a complete
page of at most 100 comments on the original issue. Exactly one match
must have the correct directory key, unchanged text and creation time,
and canonical REST v2 URL. The app reads that comment by numeric ID and
checks the original issue again. A copied reference, incomplete page,
changed server or missing access leaves the attempt unresolved. Consult
the Jira administrator before taking further action. Do not repost.

## Qualification

This is a local REST v2 contract fixture, including a server under
`/jira`. No Jira Data Center release has been qualified on a live server.
Verify the actual cluster version, proxy base URL, deployment type,
stable keys, project and comment self URLs, timestamps, permission
responses, rendering and notifications before production use.

Use a debug Core binary, a disposable network-disabled Postgres container
with a private socket mount, Playwright, Chrome and a new private output
directory outside the checkout:

```sh
python3 -B evaluation/jira_dc_comment.py \
  --binary "$OE_BINARY" --postgres "$OE_FIXTURE_DB" --postgres-socket \
  --directory "$OE_PRIVATE_RESULTS" --browser "$OE_CHROME" --screenshots
```
