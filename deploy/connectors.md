# Typed workplace connections

For new chat connections, start with [chat app setup](chat-apps.md).
It covers Slack registration, Microsoft Teams packages, Google Chat add-on
configuration and the remaining provider-specific steps.

[Personal knowledge sign-in](local-admin.md#connect-a-personal-knowledge-account)
is separate. A Google, Microsoft or Linear account connected there does
not supply credentials to job presets, mailbox pollers or indexing workers.
Administrators still configure and rotate those credentials separately.

An administrator can register a preset with
`POST /api/v1/connections/preset`, specifying the preset, a label, an optional
team and approved base URL, and a customer-issued bearer credential. Enable
only the app permissions needed for the operations you bind. Register an
approved binding for each team and permitted resource; a seat owner selects
those bindings when deploying. The credential itself stays outside model and
tool inputs. An operation definition is immutable; revoke and replace a
connection to change its endpoint, credential, or operations.

| Preset | Initial operations | Provider authorization |
|---|---|---|
| `microsoft_graph` | Read a mailbox message, opt in to Inbox delta intake, read event or file metadata, rename an event, [schedule](#schedule-a-microsoft-graph-meeting), [move](#move-a-confirmed-invitation), [check guest replies](#check-guest-replies) or [check for cancellation](#check-whether-a-meeting-was-cancelled). | Delegated account with appropriate `Mail.Read`, `Calendars.Read` or `Calendars.ReadWrite`, and `Files.Read` scopes. Scheduling also checks mailbox zones with `User.Read`. |
| `google_gmail` | Read one message under `users/me` or opt in to Inbox intake. | `gmail.readonly` for its approved mailbox. |
| `google_calendar` | Read or rename an existing event, [schedule](#schedule-a-google-calendar-meeting), [move](#move-a-confirmed-invitation), [check guest replies](#check-guest-replies) or [check for cancellation](#check-whether-a-meeting-was-cancelled). | `calendar.events.readonly` or `calendar.events` for existing events; see scheduling scopes below. |
| `google_drive` | Read file metadata by ID in My Drive or a shared drive. | `drive.metadata.readonly` or a narrower app grant. |
| `slack` | Read channel metadata; separately configure signed app mentions. | Slack app credential with conversation metadata access. For intake, register its signing secret, workspace, channel routes and verified employee mappings. |
| `teams` | Read channel metadata using `team-id/channel-id`. | Graph `Channel.ReadBasic.All` or equivalent authorized app context. |
| `linear` | [Import an assigned issue](issue-import.md#linear), read or rename an issue. | OAuth bearer grant with issue read access. Import requires a verified reader, workspace and team. Renaming requires write access. |
| `linear_issue_publisher` | [Create a reviewed Linear issue](linear-issue-creation.md) from a task. | Verified team and posting account with issue creation and read access. |
| `linear_issue_commenter` | Import a specific assigned issue and [publish a reviewed comment](linear-issue-comment.md). | Verified team and posting account with issue and comment read access and comment creation permission. |
| `jira_cloud` | [Import an assigned issue](issue-import.md#set-up-the-employee), read or rename issues via REST v3. | Approved Atlassian URL and bearer grant. Import uses the cloud ID and assignee account ID and needs read access only. |
| `jira_cloud_issue_publisher` | [Review and create a Jira Cloud issue](jira-cloud-issue-creation.md) using REST v3. | One project, issue type and posting account. Requires a separate OAuth grant for project, account, issue creation and verification. |
| `jira_cloud_issue_commenter` | [Post a reviewed Jira Cloud comment](jira-cloud-issue-comment.md) on an assigned issue using REST v3. | Exact Cloud site, project, issue, assignee and posting account. Requires separate read and comment grants. |
| `jira_data_center` | [Import an assigned issue](issue-import.md#jira-data-center), read or rename issues via REST v2. | Company-managed instance URL and authorized personal access token. Import checks the stable directory key. |
| `jira_data_center_issue_publisher` | [Publish a reviewed Jira Data Center issue](jira-dc-issue-creation.md) via REST v2. | Dedicated company server, directory key, project and issue type. This uses a separate publishing grant and does not enable Jira Cloud. |
| `jira_data_center_issue_commenter` | [Review a comment on an imported Data Center issue](jira-dc-issue-comment.md) via REST v2. | Exact server, project, issue and two stable directory keys. Requires read access, comment permission and human review. |
| `github_issues` | [Import an assigned issue](issue-import.md), read or rename issues in one approved repository, [create a reviewed issue](issue-creation.md) from a selected task or publish a reviewed comment to a linked issue. | Base URL includes `/repos/OWNER/REPO`; the token needs appropriate Issues permissions for that repository. See [comment permissions](#publish-a-github-issue-comment). |
| `github_delivery` | [Verify one pull request](github-delivery.md) against its head, workflow, reviews, status checks and target branch. | GitHub.com repository prefix. Separate read access to Contents, Pull requests, Actions, Checks, Commit statuses and applicable rules. No writes. |
| `gitlab_delivery` | [Verify one merge request](github-delivery.md#gitlab-merge-requests) against its diff, pipeline, reviewer, discussion and merge evidence. | Explicit GitLab project API URL, read access to repository, merge requests, approval state, pipeline jobs and statuses. No writes. |

For the additional job presets, see [bounded business operations](job-actions.md).

Scoped operation contracts were checked in local tests with fake credentials.
The Jira Cloud v3 and Data Center v2 path shapes are verified locally;
no live Cloud account or Data Center version is qualified yet. OAuth account
registration, refresh, comprehensive sync, writes beyond the listed
operations, and chat cards need further integration work. If a provider
returns incomplete write proof, the executor holds the task rather than
sending an additional write.

The local workplace matrix runs the same three role versions against
Microsoft Graph or Gmail, Calendar and Drive, with each of Jira Cloud,
Jira Data Center, Linear and GitHub Issues. It uses a scripted model,
PostgreSQL and local HTTP providers. Linear confirmation requires a
successful GraphQL response for the registered issue ID or identifier.

| Assignment | Interruption and recovery | Verified outcome |
| --- | --- | --- |
| Billing | The remittance is absent or only a draft. An operator retries once the message arrives. | The message identifies the requested invoice. It does not prove settlement. |
| Customer Success | An owner transfers work while the tracker edit awaits approval. The old proposal is refused. | The new seat updates the intended issue after fresh approval. The original seat keeps its commitment. |
| Internal Operations | The checklist is removed, in the trash or a shortcut. An operator retries after restoration. | The returned revision selects one of two requested calendar titles. This checks a label, not a meeting time. |

The 24 assignments require 16 operator retries, eight transfers, 16 write
approvals and 24 outcome reviews. Thirteen disputed writes each use three
read-only checks: a different record, a matching title without attribution,
and an attributed version. The operator records and fulfills
each commitment separately. The requester sees the approved result but
no proposed outcome or private receipts. An unrelated employee has no
task access. The matrix checks 48 broker attempts (16 rejected reads,
32 distinct receipts) and 80 metered model calls with synthetic token
counts. Five additional refused-write probes are outside those totals.
These checks do not establish live delivery, whole-job coverage or
independent model performance.

For message, file and calendar reads, the returned item ID must exactly
match the requested ID. A delayed response about a different message or
event cannot satisfy the task.

**Direct calendar reads** check current access to the selected Graph
or Google Calendar event before the request and again before saving
the receipt. A withdrawn grant or restricted source puts the read on
hold. An operator can retry after restoring access. A read does not
authorize an invitation, reschedule or edit.

**Direct email reads** require a non-draft message. Graph must report
`isDraft: false`. Gmail must return the message's label list without
`DRAFT`. Missing or contradictory state puts the task on hold, even if
the text matches the expected reply. Check the original message before
retrying. These reads can include archived and sent copies. Reading a
copy does not prove delivery, authenticate the sender or show that a
customer replied. The worker checks access before reading and again before
saving the result. A withdrawn grant, disabled connection or newly restricted
source puts the read on hold. [Inbox intake](#dedicated-mailbox-intake)
checks its own folder and label requirements separately.

Calendar and Jira title changes require the
correct item ID or Jira key on both the first read-back and **Check result**.
A final 200 or 204 permits immediate verification of the current target
and title. An explicit conflict such as HTTP 409 cannot be credited from
another writer's matching title. After a timeout, interrupted verification
or ambiguous acknowledgment, leave the change on hold unless the approved
adapter can prove which attempt produced the current version. Checking
the result does not resend the edit.

For Jira, GitHub Issues, Google Calendar and Microsoft Graph title changes,
the write sends the attempt UUID as `X-Request-ID`. The later GET does not.
To settle an uncertain change the adapter must return a single
`OpenEmployee-Applied-Attempt` matching that UUID and a single nonempty
strong `ETag` on the complete record. The receipt keeps the verified target,
title, attempt ID and digest of the version. The adapter must link the
marker to the committed version and replace or clear it on a later change.
Native APIs are not assumed to provide these headers. Older attempts
without that proof remain unresolved. Drain older executors before upgrading.

**File details** on Microsoft Graph and Google Drive require a named file
with a media type. The worker checks the file directly: Graph must return
the file facet and Drive must confirm it is not in the trash. A folder,
package, remote alias, shortcut (including a third-party Drive shortcut),
removed file, partial page or conflicting metadata puts the task on hold. Restore
or verify the original file and retry the read before continuing. The
receipt keeps the ID, name, media type and any returned byte size and
revision. It omits permissions and temporary download links. Metadata
alone does not prove the file's contents or approval status.

For a checklist in a Google shared drive, bind the original file ID to
the worker and give the connected account access to that file. The
[Drive v3 file request](https://developers.google.com/workspace/drive/api/reference/rest/v3/files/get)
sets `supportsAllDrives=true` for existing and new bindings. This option
does not list drives or grant access. A file appearing in your own
**Shared with me** view does not give the worker access. If a read fails
after a move, check the file ID and the connected account's permissions
before retrying. OpenEmployee does not substitute a same-named file or
follow a shortcut. The Graph preset reads an item in the connected
account's default drive and refuses remote aliases.

On a repeat read of the same file by the same seat on the same task,
an older Drive version, a missing previously observed revision or
conflicting details for one revision requires review. The original
receipts stay available. Graph tags identify revisions but do not order
them. An omitted byte size does not conflict with a known size. Check
the original and retry once the provider agrees. If the connection or
access to the source was withdrawn during the read, the worker cannot
save the new result.

For GitHub Issues, set the approved API prefix to the canonical
repository URL, for example `https://api.github.com/repos/OWNER/REPO`.
Use the issue number as the target. The worker reads the target before
editing and checks the repository URL, issue URL and number against the
connection. A pull request or a title already present does not authorize
an edit. Read-back and **Check result** require the same issue identity
and the requested title. A missing or mismatched result stays unresolved;
checking again does not resend the edit. An uncertain edit requires the
attributed version described above. GitHub does not provide an atomic
title revision check on this path.

### Publish a GitHub issue comment

Publication is off by default. A worker can propose one comment per linked
task, and a reviewer must approve the exact text, including the delivery
reference, even in autonomous mode. People with access to the issue can
read the comment. GitHub may notify subscribers and mentioned users.
Only include information that can be shared with this audience.

1. Register the current `github_issues` preset at
   `https://api.github.com/repos/example/desk` using a GitHub.com user
   credential with Issues read/write for this repository and access to
   `GET /user`. Use a new registration for an older read/rename preset.
   Installation-only credentials cannot identify the user on this route.
2. Include `tracker.issue.read` and `tracker.issue.comment` in the role.
   Authorize two bindings on the same connection and issue number. Give
   the reader an exact, unreviewed grant with no argument restrictions.
   For the comment grant, use the connection ID and **string** IDs from
   the API: the issue's immutable `id` (not its `number`) and the posting
   account's `id` from `GET /user` (not the assignee).

   ```json
   {
     "capability": "tracker.issue.comment",
     "connection": "00000000-0000-4000-8000-000000000007",
     "resource": "7",
     "include_children": false,
     "require_review": true,
     "arguments": {
       "repository": ["example/desk"],
       "issue_id": ["671"],
       "author_id": ["29"]
     }
   }
   ```

3. Map the issue's sole assignee by login to the worker. Link the task to
   that issue and run the tracker poller as described below. The worker can
   propose a `body` up to 2,048 UTF-8 bytes with the three approved scope
   values. Review the comment in Work Desk. If the tracker observation
   expires, wait for a fresh poll before approving. The delivery reference is an
   HTML comment appended before approval; it identifies the attempt on
   read-back without disclosing the task ID.

Before sending, the executor checks the posting account and verifies the
open, unlocked issue, its repository, ID, number, URL and current assignee.
GitHub has no atomic assignee precondition on comment creation. The executor
checks the returned comment again by ID and verifies the parent issue.
The receipt keeps the identifiers and body hash. The approved text remains
in the private action record.

If the reply is lost, **Check result** only reads. It requires one matching
comment on a complete, unpaginated response (up to 100 comments), checks
the sender and re-reads that comment. A changed, missing or ambiguous match,
a moved issue or an incomplete list stays unresolved. Inspect the original
issue before taking further action. This workflow does not create issues,
post on pull requests or mirror every status change.

For a private practice run, `evaluation/issue_publication.py` uses the
compiled application, disposable Postgres, Chrome and a loopback model
and tracker. Supply `--binary`, `--browser`, `--postgres` (the test
container name), `--port` (its loopback port) and a private `--directory`
outside the checkout. The test covers linking the issue, keyboard review, exact publication,
read-back and receipt display; it does not qualify a live GitHub account.

## Schedule a Google Calendar meeting

The Internal Operations Coordinator can propose a single timed meeting
on the connected Google account's primary calendar. Register the current
`google_calendar` preset with an approved delegated OAuth credential.
Older connections with only read and rename operations need a new
registration to schedule meetings. A rename grant cannot send invitations.

Use `https://www.googleapis.com/calendar/v3`. Under the Google OAuth
prefix `https://www.googleapis.com/auth/`, request
`calendar.calendars.readonly` to verify the primary calendar,
`calendar.events.freebusy` for availability and `calendar.events.owned`
for the owned event and readback. The account must be able to check
availability for every invited calendar. Verify the customer's sharing
rules and authority to send an invitation to each address.

For example, grant a team permission to propose onboarding with a
specific new hire. Use `POST /api/v1/bindings` with the actual team and
connection IDs. The nested array means one approved guest list.

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "calendar.event.create",
    "resource": "organizer@example.org",
    "include_children": false,
    "require_review": true,
    "arguments": {"attendees": [["newhire@example.org"]]}
  }
}
```

Bind that grant to the seat and ask it to schedule onboarding. Review
the proposed organizer, title, time, zone and exact guests together.
The effect takes the following arguments:

```json
{
  "title": "Onboarding",
  "start": "2045-01-17T09:00:00-05:00",
  "end": "2045-01-17T09:30:00-05:00",
  "time_zone": "America/New_York",
  "attendees": ["newhire@example.org"]
}
```

Use lower-case individual email addresses, one to twenty guests, a
future start, explicit offsets consistent with the named zone and
whole minutes. Meetings can last one minute to eight hours. The broker
requires human review even for an autonomous seat. Its availability
check stops on occupied calendars, unknown results or groups. Google
does not reserve a free slot during this check; another organizer
could still schedule a competing event concurrently.

Before sending, the broker records the scheduling commitment. It requests a
private event with guest forwarding and guest-list visibility disabled
and `sendUpdates=all`. It then reads the exact event back, including the
journal marker, organizer, guest list and time interval. The receipt
proves the provider event, not delivery to every inbox or guest acceptance.
If the result is uncertain, reconcile the original attempt from the
task. Reconciliation only reads the event. Never repeat the creation
request merely because the first response was lost.

For Google and Microsoft calendars, OpenEmployee reserves the organizer
and each guest locally across connected calendars. Before sending, it
rechecks that the same task still owns the planned invitation, the deadline
still matches the approved start and everyone still has a slot. If another
connection reports that a cancelled event is back on the calendar during
the availability check, the competing invite stops. The existing meeting
keeps its place. A timeout after a possible send keeps the slot reserved
until the result is known. Local reservations cannot prevent someone working
directly in the calendar from booking the same time.

This workflow has been exercised with PostgreSQL and a loopback provider.
The [Google Calendar discovery document](https://www.googleapis.com/discovery/v1/apis/calendar/v3/rest)
listed these scopes at revision 20261209. Real tenant behavior and
delivery remain unqualified.

## Schedule a Microsoft Graph meeting

The Internal Operations Coordinator can use the same
[`calendar.event.create` grant and meeting arguments](#schedule-a-google-calendar-meeting)
with the current `microsoft_graph` preset. Use that connection's ID,
the exact owner address of the default Outlook calendar, and the approved
list of individual attendees. Select a delegated work account on
`https://graph.microsoft.com/v1.0` with `Calendars.ReadWrite` and
`User.Read`. No mail or file scope is needed for this operation.
Existing registrations do not acquire a scheduling operation on upgrade.

Graph checks the default calendar's owner and the account's
[supported IANA time zones](https://learn.microsoft.com/en-us/graph/api/outlookuser-supportedtimezones?view=graph-rest-1.0).
Use UTC or an exact supported IANA name. Graph receives local wall
times and the named zone. A repeated wall time at the autumn clock
change cannot identify the approved instant there; choose another time
or re-propose both endpoints in UTC. A nonexistent time or an offset
that disagrees with the zone is refused before approval.

The broker checks [availability](https://learn.microsoft.com/en-us/graph/api/calendar-getschedule?view=graph-rest-1.0)
for the organizer and each guest, then rechecks authorization before
creating one private event with hidden attendees and no online meeting.
The availability check does not reserve a slot. Graph sends invitations
when it creates the event; the receipt does not establish inbox delivery or
guest acceptance.

Every [creation request](https://learn.microsoft.com/en-us/graph/api/user-post-events?view=graph-rest-1.0)
uses the journal attempt UUID as its `transactionId` and a private
[extended property](https://learn.microsoft.com/en-us/graph/api/singlevaluelegacyextendedproperty-get?view=graph-rest-1.0).
Recovery searches for that one marker and rereads the immutable event ID
on the default calendar. The response must match both IDs, the original
zones, UTC boundaries, organizer, guests, subject and privacy choices.
Missing properties, a normalized zone that no longer matches, duplicate
matches or partial response pages leave the invitation unconfirmed.
Reconcile the original attempt rather than sending another invitation.
These paths have only been tested against a loopback Graph fixture.

## Move a confirmed invitation

Use this when the **same seat** needs to move a private, one-time meeting
it previously scheduled using **the same connection**. For example, if
the new hire's first day changes, move the existing onboarding invitation
instead of sending a second one. Ask the reviewer to check the old and
new times, time zone, organizer, title and exact guests. Moving a meeting
can notify all participants.

The current preset and role must both include `calendar.event.reschedule`.
Grant it separately, with the same organizer, guest list, scopes and
mandatory review as [creation](#schedule-a-google-calendar-meeting).
The original creation grant alone cannot move an appointment. Existing
connections are immutable. Do not recreate a connection to move one of
its old events: the new connection cannot inherit the old receipt.

For Google, change the creation grant's capability to
`calendar.event.reschedule` and leave its other fields intact. For Graph,
a company administrator must first verify with a test mailbox that the
tenant rejects stale `If-Match` values, preserves the immutable event ID
and transaction ID, and applies the new times and private marker together.
Graph documents [event updates](https://learn.microsoft.com/en-us/graph/api/event-update?view=graph-rest-1.0)
and [extended properties](https://learn.microsoft.com/en-us/graph/api/singlevaluelegacyextendedproperty-post-singlevalueextendedproperties?view=graph-rest-1.0),
but we have not established conditional update behavior in a tenant.
Until those checks pass, leave the move grant unbound. After verification,
the Graph grant's argument restrictions must include both entries:

```json
{
  "attendees": [["newhire@example.org"]],
  "conditional_updates_verified": [true]
}
```

To request a move, supply the new meeting arguments and the **complete**
verified creation or most recent move receipt as `previous`. Reuse the
receipt as issued, including the proof of the preceding move if present.
Here is an illustrative Google effect. The example IDs and tag cannot
substitute for a recorded receipt.

```json
{
  "title": "Onboarding",
  "attendees": ["newhire@example.org"],
  "time_zone": "America/New_York",
  "start": "2045-01-18T09:00:00-05:00",
  "end": "2045-01-18T09:30:00-05:00",
  "previous": {
    "event_id": "oe3b449f0847def1b38464e83849cb9cb3fcc991773413968a025055898df7dc93",
    "attempt": "00000000-0000-4000-8000-000000000003",
    "organizer": "organizer@example.org",
    "title": "Onboarding",
    "attendees": ["newhire@example.org"],
    "time_zone": "America/New_York",
    "start": "2045-01-17T09:00:00-05:00",
    "end": "2045-01-17T09:30:00-05:00",
    "status": "confirmed",
    "etag": "\"g1\""
  }
}
```

For Graph the effect also requires `"conditional_updates_verified": true`
and the actual Graph receipt, including its immutable event ID, original
`transaction_id`, `etag` and `change_key`. The effect field alone cannot
replace the administrator's binding. Receipts without a usable provider
version remain valid evidence of creation but cannot authorize moves.

Both time windows must be in the future and must not overlap: free/busy
cannot distinguish the original meeting from another conflict. The
organizer, title, zone and complete guest set must stay the same. The
broker checks the provider copy, the approved version and availability
again. A competing edit, including a guest response that changed the
event version, can stop the move. Handle changed or unsupported meetings
in the calendar rather than trying to bypass the version check.

Check task events if the broker stops before the change:

| Event | Next step |
|---|---|
| `calendar.original_invitation_not_verified` | Inspect the original event, including guest changes and responses. |
| `calendar.availability_not_confirmed` | Check guest calendar visibility, held or reinstated bookings and the proposed time. |
| `calendar.concurrent_update` | Compare the current provider copy with the approved one. The provider refused the stale update. |
| `calendar.authorization_changed` | Have the owner verify the seat's current authority, approval, linked invitation and due time. |
| `calendar.owner_not_verified` or `calendar.time_zone_not_verified` | Check the connected account, default calendar, supported zone and read scopes. |
| `calendar.start_time_passed` or `calendar.provider_declined` | Review the times and app permissions before proposing another action. |

Only the start, end and private attempt marker are patched. Google uses
[conditional updates](https://developers.google.com/workspace/calendar/api/guides/version-resources)
with `sendUpdates=all`. Neither provider reserves the time during the
availability check. If a write is uncertain, reconcile the original
attempt. Recovery reads the known event ID and checks the new time,
unchanged audience, fresh provider version and new marker. It never
repeats the update. Only a verified move replaces the old open promise;
the earlier receipt stays in history. The scenarios use local provider
fixtures, not live calendars. They do not confirm notification delivery,
attendance, recurring meetings, room bookings or cancellation notices.

## Check guest replies

Ask the Internal Operations Coordinator to check who has replied to the
onboarding invitation. It reads the organizer's copy of that meeting and
records a private snapshot. **An accepted invitation does not establish
attendance, inbox delivery, or personal consent.** This operation sends
no reminders, accepts no proposed time and makes no changes to the event.

Use the current `google_calendar` or `microsoft_graph` preset. Add a
separate `calendar.event.responses` binding for the organizer and one exact
guest list. For example, the grant inside a Google team binding is:

```json
{
  "connection": "00000000-0000-4000-8000-000000000002",
  "capability": "calendar.event.responses",
  "resource": "organizer@example.org",
  "include_children": false,
  "require_review": false,
  "arguments": {"attendees": [["newhire@example.org"]]}
}
```

Set `require_review` to true if a human should approve each read. Granting
this operation does not grant scheduling permission. Use the **same seat
and connection** that created or most recently moved the meeting.
An old connection lacking this operation cannot inherit it by changing the
seat's role; a new connection cannot inherit an old invitation receipt.

For Google, the read requires access to the primary calendar identity and
the [organizer's event](https://developers.google.com/workspace/calendar/api/v3/reference/events/get),
such as `calendar.calendars.readonly` and `calendar.events.owned.readonly`.
For Microsoft Graph use a delegated work account with `Calendars.Read`,
including access to the [private event marker](https://learn.microsoft.com/en-us/graph/api/singlevaluelegacyextendedproperty-get?view=graph-rest-1.0).
The existing scheduling scopes also cover reads. Graph checks the default
calendar owner and the event's organizer status, even when the calendar
does not allow editing.

Pass two operation arguments: `attendees` (the approved individual
addresses) and `previous` (the complete, versioned creation or latest
move receipt, as in [the move example](#move-a-confirmed-invitation)).
Never use a reply snapshot in place of the invitation receipt. A reply
can advance the provider version, but the event ID, organizer, meeting
details, private marker, visibility and guest set must still match.

| Snapshot value | Google `responseStatus` | Graph attendee `status.response` |
|---|---|---|
| `pending` | `needsAction` | `none` or `notResponded` |
| `tentative` | `tentative` | `tentativelyAccepted` |
| `accepted` | `accepted` | `accepted` |
| `declined` | `declined` | `declined` |

The snapshot records `responses` by guest address, `observed_at` in UTC,
the event ID, invitation and read attempt IDs, and the observed provider
version. It excludes comments, display names and suggested times. A guest
list hidden **from guests** is expected. If even the organizer cannot
see every expected guest and status, the check stops with
`calendar.responses_not_verified`. A missing status is not a pending
response. Check the organizer account, roster, private marker and
[Graph response settings](https://learn.microsoft.com/en-us/graph/api/resources/responsestatus?view=graph-rest-1.0).

Only authorized reviewers can inspect the snapshot and private report
while the seat still has access to the invitation. Reviewers can share a
separate result with the requester, for example, "One reply is pending."
Use a new check for later changes. The fixture tests do not establish live
tenant support, guest authentication or real-world attendance.

## Check whether a meeting was cancelled

Ask the Internal Operations Coordinator to check the organizer's copy of
one meeting it previously scheduled or moved. This read cannot cancel
the meeting, send notices, identify who changed it or settle the original
commitment. Keep that promise visible until an authorized person reviews
what happened and decides what to do next.

Use the [guest reply setup](#check-guest-replies), including its read
scopes and exact organizer and guest list, but grant
`calendar.event.cancellation_status` separately. The preset and current
role must include this operation. Use `require_review: true` to require
human approval of each read. Supply only `attendees` and `previous`: the
latter is the complete, current creation or move receipt, from the same
seat and connection, with its linked commitment. A reply or status
snapshot cannot replace that receipt or authorize a move.

The organizer, event ID, private marker, title, guests, times, zone and
privacy settings must still match. Graph must also return the original
transaction ID. A private receipt records the read time, event and
attempt IDs, provider version and one of these states:

| Result | Required evidence |
|---|---|
| `scheduled` | Google `status: confirmed` or Graph `isCancelled: false`. The version is unchanged or has advanced. |
| `cancelled` | Google `status: cancelled` or Graph `isCancelled: true`, with a changed ETag. Graph's change key must also change. |

**A missing meeting is inconclusive.** An event lookup returning 404 or
410 holds the task with `calendar.invitation_not_visible`. Check the
organizer's current access and the calendar directly. Sparse deleted
records, incomplete pages, inconsistent versions, changed guests or
a denied event read cause `calendar.cancellation_status_not_verified`.
Neither hold produces a receipt. Only current authorized reviewers may
inspect a successful snapshot and private report.

[Google may retain only an event ID](https://developers.google.com/workspace/calendar/api/v3/reference/events#status)
after deletion, and [Graph cancellation](https://learn.microsoft.com/en-us/graph/api/event-cancel?view=graph-rest-1.0)
can remove the organizer's copy. Neither a missing copy nor an accepted
cancellation request proves a particular change reached the intended
guests. The local fixtures exercise complete records and these ambiguous
cases; live tenant behavior still needs verification.

## Dedicated mailbox intake

Use a dedicated customer-facing Inbox. Intake covers **every eligible message**
in that Inbox, with no sender allowlist. Register a Graph or Gmail preset
with the delegated read scope above, the approved team and the mailbox
credential. Treat each connection as one upstream identity. The registration
alone does not start a reader or grant an agent-worker a general mail tool.

Deploy a seat with a published role declaring both `mail.message.read` and
`mail.inbox.intake`. The included Billing role can use the `exception` duty.
In the Work Desk, a company admin opens **Mailbox intake**, selects the
connection, agent-worker, duty and lookback, then confirms **Enable intake**.
Check the model access notice before enabling a restricted profile. The
connection and destination pickers use `GET /api/v1/mail-intake` and
`GET /api/v1/connections/{connection}/mail-intake/choices`. Both accept
`before` and `limit` and return `next_before` for pagination.

The binding includes the exact seat, role digest and duty. For example,
send this body to `POST /api/v1/connections/{connection}/mail-intake`:

```json
{
  "seat_id": "00000000-0000-4000-8000-000000000001",
  "role_digest": "fcea00782eadf5f09567d139e19517f28b13bc5a3d77835fe4ebecb8672b2907",
  "duty": "exception",
  "lookback_hours": 24
}
```

Run `openemployee mail-poller` with the same database and credential key
as the API; `--once` claims at most one due page. Run the executor separately.
The first scan and any resync start within the chosen 1 to 168 hours.
Graph uses Inbox delta with immutable message IDs. Gmail captures the
profile history ID before listing the Inbox and reads selected headers and
the snippet when available. It checks current labels before accepting a
message. Attachments and full bodies are outside this intake grant.
The poller uses a 70-second page deadline, at most 50 messages a page
and a minute between completed scans. Each committed page advances an
encrypted cursor and deduplicates messages for that connection.

The task belongs to the seat. Email supplies evidence, never employee
identity, approval or a reply destination. A restricted model needs
`human.request`, `mail.message` and `connection.<connection UUID without hyphens>`.
Source filters run before planning. Live writes need an exact human review
even in autonomous mode. Published role changes unbind the Inbox. Removing
and recreating a binding cannot authorize existing work or replay old
message IDs on that connection.

Task reviewers can open **Email evidence** in the Work Desk to inspect the
subject, unverified sender, receipt time and excerpt. Each opening calls
`GET /api/v1/tasks/{task}/mail-evidence`, rechecks the original source and
seat, applies current source rules and records the inspection without the
message text. A blocked message is withheld. Closing the panel clears its
contents. The response is plain data, with no active links or embedded media.

Use `GET` on the same path for binding ID, next check, last success,
failure code, resync count and pause state. A provider delay is respected up
to a day. Expired cursors trigger a bounded rescan; messages older than the
new lookback may require manual review. A repeat expiry within an hour, an
expiry without a cursor, 20 consecutive continuation pages or a restore
pauses intake for review. **Refresh inboxes** reads stored status without
calling the provider. **Pause polling** (`POST .../mail-intake/{binding}/pause`)
stops future intake, including in-flight pages, while keeping the cursor and
access for current tasks. **Resume polling** (`POST .../mail-intake/{binding}/resume`)
continues from the saved position. **Remove access**
(`DELETE .../mail-intake/{binding}`) withdraws the intake grant. A
restored installation also needs its seats resumed separately. Keep
provider credentials current; automated OAuth refresh is not yet available.

## Shared record updates

Writes reserve the whole canonical resource within a connection by default.
An administrator registering a custom PATCH can opt in to
`independent_patch: true` if the provider applies the patch to exactly one
field without replacing other fields. The operation must name one top-level
field and prove its value by reading back the same record. Use the same
connection and canonical resource ID for related operations. Different fields
can proceed concurrently; an uncertain result keeps its scope reserved.
Built-in presets keep whole-record locking until provider behavior has been
qualified.

A custom PATCH can also name a required text argument with `etag_argument`
when its provider supports strong ETags and `If-Match`. Bind an exact
provider ETag from an approved read. The executor rechecks it before writing
and sends `If-Match` with the patch. A stale version stops the write. An
explicit refusal such as HTTP 409 or 412 holds the task for review even on
an independent edit that does not use versions. Another writer's matching
value cannot turn that refusal into a receipt.

For either option, GETs ask caches to revalidate (`Cache-Control: no-cache`).
The record must be complete (HTTP 200, no `Content-Range`) and the field must
match the approved value. Versioned operations also require one strong ETag
on each read, with a tag different from the approved version after the edit.

**Recovering a disputed edit.** A final HTTP 200 or 204 from the PATCH
allows immediate verification against that record. A timeout, pending
response or crash loses that assurance. Even a fresh version with exactly
the right value could belong to someone else. To support **Check result**:

1. Set `idempotency_header` to `idempotency_key` or `request_id` on the
   registered operation. The PATCH sends the journal attempt UUID as
   `Idempotency-Key` or `X-Request-ID`, respectively.
2. The provider or trusted connector must record the UUID **when the edit
   commits**, bound to that resource and version. On the same record's GET,
   return it once as `OpenEmployee-Applied-Attempt` in canonical lowercase
   UUID form. Never use a request log, a pending job ID or an editable field
   as this evidence. Replace or remove the marker if another writer wins.
3. Test a lost response and a competing writer before enabling live use.
   The GET never sends the attempt ID. A contradictory or repeated marker
   blocks verification even after a successful PATCH. Readback never
   resends the PATCH.

Drain old executors before upgrading. Existing uncertain edits without a
configured attempt ID no longer offer a result check. A configured ID
without matching provider evidence leaves the edit on hold and blocks
overlapping writes. Have the team inspect the upstream history; do not
retry the edit. This header is an OpenEmployee connector contract, not
a feature assumed of third-party APIs.

## Authoritative tracker links

If you are upgrading an existing installation through schema 150,
[verify older links](tracker-identity.md) before resuming linked work.
New links record the permanent issue ID on the first complete read.
Changing the issue behind a reused address stops the assignment.

If the task does not exist yet, [import the assigned issue](issue-import.md).
That flow verifies the current assignee before creating the task and link
together. The steps below attach an issue to a task you already have.
Existing Data Center links use their original username mappings. Imports
use `jira-key:` mappings. Existing Linear links do not acquire the new
workspace and team binding; set up a separate connection for imports.

For Jira Cloud, Jira Data Center, Linear and GitHub Issues, an administrator may map
the provider's assignee ID to an eligible local seat at
`POST /api/v1/connections/{id}/tracker-assignees`. A team reviewer links an
existing task with `POST /api/v1/tasks/{id}/tracker`, naming the current task
revision, connection, and exact issue resource. Use a read binding that does
not require per-call review and set the connection as authoritative only for
the task you link.

Run `openemployee tracker-poller` with the same database and credential key.
The poller reads the registered issue, waits for no model output, and fences
the old executor before a transfer. Mapped destinations need their own grant;
an unmapped, ungranted, or cross-team assignment stops local execution while
retaining the upstream assignment. A stale observation blocks dispatch, and
an unresolved effect blocks takeover until it is reconciled. Commitments
remain with their original seat.

For GitHub, an issue number alone cannot identify an assignment. The
poller also checks the exact API URL and repository URL, and rejects pull
requests. An incomplete or inconsistent record invalidates freshness and
stops new actions without changing the recorded owner. Correct the source
or connection and wait for the next full response. An issue moved to a
different repository does not automatically move the task there.

For Linear, use a user UUID for `external_actor` and an issue UUID or identifier
such as `OPS-7` for `resource`. The preset uses a fixed read-only GraphQL
query over POST. Partial responses, missing assignee fields and mismatched
issues cannot refresh the assignment. A null assignee explicitly suspends
work. Existing connections with only the rename operation need a new Linear
preset registration and read grants. The poller never imports arbitrary queries.

Reviewers can read `GET /api/v1/tasks/{id}/tracker` for the linked record,
last known assignee, suspension, freshness, failed checks and next attempt.
Unlinked tasks return null. A successful poll resets failures. A temporary
outage does not extend the 90-second freshness limit. Missing, unauthorized
or mismatched records invalidate freshness immediately. Retry intervals
start at 30 seconds and double to 15 minutes. A throttled connection or
unavailable service with `Retry-After` enforces a shared cooldown across
linked tasks. Provider delays are capped at one day. No failure response
body is stored.

Open **Issue tracker** in the Work Desk to link an existing issue. The picker
uses `GET /api/v1/tasks/{id}/tracker-choices` and includes only eligible exact
read grants for unlinked issues. Linking fences work and waits for the first
verified assignment. **Refresh status** reads server state; it does not pull a
provider record early or override a cooldown.

### Signed refresh notifications

An admin can enable earlier reads of linked issues with
`POST /api/v1/connections/{id}/tracker-notifications`. Supply `source_id`
as a string and a distinct `signing_secret` of at least 16 bytes. Set the
provider to deliver JSON to `POST /api/v1/ingress/tracker/{id}`. Keep the
poller running. Store a new secret at the same API to rotate it or use
`DELETE` to stop receiving notifications. The API needs the credential key.

| Provider | Source ID | Delivery and authentication |
|---|---|---|
| Linear | Organization UUID | Issue events; Linear-Delivery, Linear-Signature and a webhookTimestamp within 60 seconds. |
| Jira Cloud | Project ID | Issue events with issue.fields.project.id; X-Atlassian-Webhook-Identifier and X-Hub-Signature (sha256). |
| GitHub Issues | Numeric repository ID | Issues webhook with X-GitHub-Delivery and X-Hub-Signature-256. |

The server authenticates the raw body before parsing. Delivery IDs and body
digests deduplicate callbacks; no webhook text or actor is treated as a
command. A matching notification invalidates the cached assignment and
fences an older poll response. The new read respects provider backoff.
Unlinked issues do not create tasks. Jira Data Center uses polling.

## Bounded tool transforms

A role can declare a tool module with a SHA-256 digest. For the current
transform ABI the role needs `compute.transform` and the module itself
must declare exactly `["compute.transform"]`. See the [worked example,
replacement and rollback guide](tool-modules.md). An administrator stages
the binary through `POST /api/v1/modules` with query parameters `role`,
`role_digest`, and `name` and the raw Wasm body. Staging validates the binary
and stores its exact bytes without running it.

Approve the same digest at `POST /api/v1/modules/approve` with a `release`
object, `expected_sha256`, and `checks` containing `input` and `expected`
integers. A passing replay records the approval for that role version. A
team reviewer invokes an approved module through
`POST /api/v1/tasks/{id}/transform` with `name` and `input`. Revocation
through `POST /api/v1/modules/revoke` blocks future invocations.

A transform exports `transform(i64) -> i64`. It has no imports, ambient
credentials, network, files, or startup function. The interpreter caps
instructions, memory, and tables. This ABI is for pure transforms. Browser,
desktop, and persistent code tools need a workspace provider and their own
policies. Private backups include staged and approved module blobs.

## Slack requester results

Set `deliver_results: true` on the Slack ingress configuration and run
`openemployee slack-delivery`. The app credential needs `chat:write`,
`im:write`, and access to read private conversation metadata. A reviewer
can choose a text result or [return a published requester
file](README.md#return-a-file-as-the-task-result). For file notices, configure
the authenticated Work Desk URL in [card settings](#private-collaboration-cards).
Chat approvals may remain off. Without that URL the file stays in Work Desk.
Delivery verifies the mapped Slack requester and checks that the channel is
that person's direct conversation. It uses the original thread when it can
verify the thread's direct-message audience. For a public origin it opens a
private conversation for that requester and checks its membership. A failed
check of an existing direct conversation never opens a replacement. For a
file, the message contains only a generic notice
and sign-in link to the task. It does not upload a Slack attachment.
See [private message recovery](#private-message-recovery) for both channels.

## Local source rules

An owner can configure per-seat rules through
`GET/POST /api/v1/seats/{id}/source-rules`. Supply the current
`expected_revision` and rules with an ID, a source such as `human.request`,
`human.feedback` or `connection.UUID_WITHOUT_DASHES`, and a literal to detect
in text values. The default `report_only` records a finding without changing
the request. `flag` annotates the model context, `redact` removes the matching
literal, and `block` withholds the source. Blocking required request content
holds the task; blocked optional evidence is omitted. Source access and
effect authority still apply independently. No hosted detector is required.

All matching rules see the original text. Overlapping redactions produce
one mask over their full span, regardless of rule order. For example, if
one rule masks `ref-987` and another masks `87-X`, the whole `ref-987-X`
becomes `[redacted]`. A shorter redaction cannot hide a blocking match.

## Model compatibility checks

In the Work Desk, company admins can use **Models and budget** to configure
the daily ceiling, register a model and run the checks. Form amounts use
currency units with up to six decimals; the API uses millionths of the
same unit. `GET /api/v1/budget` reports the UTC day, ceiling, and task and
probe reservations separately. These are reserved maximums, not invoices.
New profiles in the form default to synthetic probe and replay inputs.
Specify individual team or seat UUIDs to restrict eligibility.

Use `POST /api/v1/models/{profile}/probe` with an administrator session and a
new `Idempotency-Key` for each intentional run. `GET` at the same path
returns the latest run. The profile and company rules must permit
`model.probe`. Set the company daily budget and the model's per-call ceiling.
Four concurrent synthetic requests reserve four times that ceiling against
the same company cap as task execution. A retry with the same operator,
profile and key returns the existing run. An interrupted run keeps its
reservation and may have no completed results.

Select **Check guided responses for Role Studio** (API:
`POST /api/v1/models/{profile}/probe?include_schema=true`) to add a fifth
sample. The reservation is five times the per-call ceiling, shown before
submission. Reuse the same request key only for the same set of checks.
The model must return a nested object with the exact value specified in
the schema. An HTTP success or a plain JSON reply is insufficient. The
optional `results.json_schema` verdict is absent on older and standard runs.
Only the latest completed guided check supplies `schema_probe` on the
visible model profile. It grants no additional access.

The checks request an exact JSON response, a single inert tool call,
retrieval of a random marker preceding 16 KiB of padding, and identification
of four random solid-color images. No task content or tool execution is
involved. A verified result describes this sample only. Rejected means
the endpoint rejected that request shape; unavailable means a transport or
service failure. Other nonmatching responses are inconclusive. Results do
not authorize a fallback or replace role replay.

## Image specialist

For image questions, publish a role with both `document.read` and
`document.image`. Register a separate model profile that can use
`model.probe`, `artifact.image` and `human.request`. The latest compatibility
check must have verified both JSON and image input within the last 30 days.
An owner or admin binds it with `POST /api/v1/seats/{seat}/vision-specialist`
and `{"profile_id":"<UUID>"}`. Use `GET` to inspect the binding or `DELETE`
to revoke it. The primary and fallback profiles cannot serve as specialists.

In **Task files**, open **Image specialist** to select a tested profile.
Expand a PNG's preview to inspect the normalized pixels. The question form
names the recipient model and sends its exact ID. The PNG preview API
returns JSON with a re-encoded PNG data URL in `image`; other previews
return plain text.

Use the [private document review API](README.md#private-document-review)
with the additional field `specialist_id` set to the bound profile UUID.
The revision must be a non-animated PNG up to 1 MiB and 1024 pixels on
each side. The executor composites transparency onto white and re-encodes
RGB pixels without metadata (360,000 bytes maximum). Only those pixels
and the filtered question go to the specialist. The task keeps its primary
model pin, incurs one specialist reservation, and waits for human review.
The specialist cannot invoke tools or send the answer to the requester.
This path does not perform OCR filtering. An image source rule that requires
blocking or redaction disables the path.

## Model replay gate

Post a synthetic suite to `/api/v1/models/{id}/replay` as an administrator.
`fixtures/replay/billing.json` shows the request and expected decisions. The
suite needs at least one case for each duty and at least one effect within
the fixture scope. Replay uses a fake connection ID and dispatches no app
operations. The current checker requires an explicitly zero-cost profile
with no credential that allows the `role.replay` source.

The checker sends synthetic input to the configured model and compares its
typed decisions with the expected results. A passing suite records evidence
for that exact model profile and role digest. Only a new task can select a
fallback with matching evidence. An active task remains pinned through an
outage. Once the task has reached a safe checkpoint, an authorized
reviewer can use `POST /api/v1/tasks/{task}/restart-model` with its current
`revision`, `expected_model`, and the alternate `model` profile ID. The task
detail shows `pinned_model` to reviewers. A restart needs passing replay
for the exact role and alternate, invalidates pending approvals, and keeps
existing receipts, commitments, and spend reservations.

## Optional web search

In **Tools & models > Web search**, a company administrator can choose
**Add provider**. Name the connection and choose the team. Use:

- **SearXNG** with the base URL of an existing compatible instance or
  the private service below. Leave off `/search`. SearXNG may forward
  searches to the engines enabled by its operator.
- **Brave Search** for the [managed web API](https://api-dashboard.search.brave.com/app/documentation/web-search/get-started).
  Configure the installation credential key first. The form uses Brave's
  fixed origin. Enter the subscription key on the review screen only.

Review the destination, team and approval requirement, then save. Setup
does not contact a search engine or test a subscription. A lost response
offers **Check saved provider**, which checks the selected connection
without resending the key. **Ready to assign** means there is a local
binding. The count of employees with saved access does not establish
current model availability or passing role checks.

Publish a role with `web.search` and select the connection when setting up
an AI employee for the approved team. Each query requires review, even
for an autonomous employee. Check the exact query, provider, connection
label and ID before approving. Changing a seat's egress rules invalidates
pending authority. **Revoke access** disables the connection for all linked
workers and removes its stored credential. A replacement is a new
connection; an existing approval cannot be reused for it. Search approval
binds the destination, operation and credential version. Pending queries
from before this check need a fresh proposal and review after upgrade.

### Private service and presets

Register the `searxng` preset with its approved base URL and bind
`web.search` for the exact resource `public`. The optional
[private service](search/README.md) has separate setup instructions for the
image, server secret, engine list and readiness check. The example keeps only
DuckDuckGo; change the list before first use if it is not approved. An
executor running directly on the same host can use the loopback service.
Use a trusted HTTPS endpoint for a container or remote execution host.

Search sends a query to the selected provider. The broker requires exact
review and applies the seat's `egress.web.search` rules before sending it.
Both adapters store up to eight normalized results. Neither follows result
URLs or silently chooses another provider. For managed search register
the `brave_search` preset with the customer-issued subscription token as
`credential`. Its default base is `https://api.search.brave.com`. The executor
sends the key only as the subscription header to the registered endpoint.
Use the same `web.search` capability and `public` resource for either provider.
Older custom operations using this reserved capability or a managed search
profile pointing to a third-party host require a new registration. Direct
loopback origins remain available for local fixtures. The executor rejects
partial responses, follows no redirects and records the provider and
connection ID alongside the normalized result addresses, titles and excerpts.
Results are untrusted evidence. Reading a result page requires its own tool.

### Search results and retries

The task receipt identifies the approved provider and connection. For new
searches, `returned` counts entries in the provider's result list, not a
search engine estimate. Only the first eight entries are considered;
`filtered` counts addresses omitted from that window. **No matches returned**
requires an explicit empty list. A previous receipt without counts cannot
establish that the provider returned zero entries.

If a search stops, the Work Desk distinguishes these cases:

- **Access denied** (`access_denied`): a seat rule blocked or would have
  changed the proposed query before review. No search was sent. Review the
  task and the permitted wording before trying again.
- **Incomplete reply** (`search_incomplete`): the response was partial,
  too large, malformed, missing results, or had no usable addresses. A
  mismatched query echo, nonempty SearXNG `unresponsive_engines`, or a
  provider error, partial or truncation flag also prevents a receipt.
  Duplicate JSON keys invalidate the full reply, even inside nested entries.
- **Rate limit** (`search_rate_limited`): wait for the provider's quota to
  reset before requeuing. The worker does not retry automatically.
- **Unavailable** (`search_unavailable`): check the registered service,
  endpoint and connectivity. Redirects and outages never select another
  destination.
- **Access refused or changed** (`search_denied`): check provider access,
  the employee's grants and source rules. Access is checked again before
  saving a response; a query already received by an engine cannot be recalled.

These cases hold the task without saving a search result. When it is safe
to continue, requeue the task and review the next proposed query. An earlier
approval cannot authorize another request. Raw provider error messages,
engine diagnostics and retry headers are not included in the hold reason.

### Reviewed search API

As an administrator, post a plan to `/api/v1/connections/search/preview`:

```json
{
  "id": "00000000-0000-4000-8000-000000000001",
  "team_id": "00000000-0000-4000-8000-000000000002",
  "label": "Research",
  "search": {"provider":"searxng","endpoint":"https://search.example.org"}
}
```

Use a fresh connection UUID and a current team ID. For managed search set
`search` to `{"provider":"brave_search"}` with no endpoint. Send the exact
`review.plan` as `plan` and the returned `digest` to
`POST /api/v1/connections/search`. For Brave only, supply `credential` in
this final encrypted-transport request. Never put tokens in the label, URL,
preview or role manifest.

Use `GET /api/v1/connections/search?connection_id={id}` to recover a save.
The same administrator can compare the review digest. The list endpoint
accepts `?after={next_after}` and returns up to 25 connections per page.
Inventory exposes the origin only, with no endpoint path or saved key.
The complete address is available during setup review. To disable a provider,
use `POST /api/v1/access/connection/{id}/revoke`.

The local checks exercise the setup UI and synthetic loopback providers.
They do not verify a live subscription or the engine configuration of a
customer-hosted service.

## Public page reading

Register the `public_web` preset without an endpoint or credential and give
the seat `web.read` on one exact lowercase hostname. A broader grant with
resource `public` permits unfamiliar public hostnames. Revoke the connection
or grants to disable reads. Each proposal supplies a single string argument,
`url`. The broker applies `egress.web.read` to the URL and decoded values
and requires approval of the exact proposal.

The static reader accepts HTTPS on the standard port. It verifies DNS results,
pins those addresses to a fresh client with no proxy, cookies or application
credentials, and does not follow redirects. It accepts UTF-8 HTML or plain
text up to 256 KiB and records the URL, content digest, type and up to 32,000
bytes of untrusted text. It does not execute JavaScript or fetch embedded
resources. Use the isolated browser path for interactive portal work.

## Selected OpenAPI operations

Register an inline OpenAPI 3 document at `POST /api/v1/connections/openapi`
with a separately approved endpoint and explicit selections. Each selection
names the path, method, capability, optional resource parameter, selected
query/body arguments, and verification contract. Use an inline scalar
schema for selected inputs. The compiler rejects omitted required inputs,
ambiguous parameters, and references in selected operations. It does not
fetch a schema or use a server URL from the document.

Select strings for query and path parameters. JSON body fields can
also be integers or booleans. `enum` and `const` restrict allowed values;
a constant must agree with its type and any enum. The importer rejects
read-only inputs and constraints it cannot preserve, such as patterns,
formats, ranges or combined schemas. A required body needs at least one
selected field even when each individual property is optional. An
unselected optional property's constraints do not add inputs or grants.
Existing connections retain the compiled definition, not the original
document. Review older selections against that document and replace
connections if their compiled limits are insufficient.

Use the returned connection to create resource and argument bindings as
for a built-in adapter. `fixtures/openapi/invoice.json` is a synthetic
document with a status update. The `http.openapi` provider requires the
selection endpoint; do not send a precompiled operation to the generic
connection endpoint. For the invoice document, include this entry in
`operations`:

```json
{
  "path": "/invoices/{invoice}",
  "method": "patch",
  "capability": "billing.reconcile",
  "resource_parameter": "invoice",
  "body_arguments": ["status"],
  "verification": {
    "kind": "readback",
    "path": [{"kind": "literal", "text": "invoices"}, {"kind": "resource"}],
    "pointer": "/status",
    "argument": "status"
  }
}
```

For `readback`, declare a GET at the same path with compatible path
parameters and no additional required inputs. Select one resource parameter
and a body argument to match. Use a pointer through up to eight named
properties, separate from the top-level `id`. The GET must return 200,
no partial representation, the same string `id` as the requested record,
and an exact match for the approved value. Only that ID and matched field
are retained. This verifies the current state, not which actor changed it.
If a possible write is unconfirmed, reconcile by reading the approved
record. Do not resend it. A definitive refusal cannot be credited from an
unrelated matching state.

For selected writes, OpenEmployee checks the approved connection and
current permissions again when saving a receipt. If access ends while
the tool is responding, the task needs reconciliation. The worker must
not act on the late reply or automatically repeat the write.

OpenAPI and MCP approvals bind the compiled operation, endpoint and sealed
credential version. An updated connection, re-encrypted token or pre-upgrade
approval without this binding requires a fresh proposal and review. Never
redirect reconciliation to a replacement connection. Resolve uncertain
older effects against the original system before starting new work.

If you map a custom read to `mail.message.read`, `file.metadata.read` or
`calendar.event.read`, return a complete response with a top-level string
`id` matching the requested resource exactly. A missing ID, number or
different record cannot be used as evidence. Keep a distinct capability
for a custom response that uses a different record format.

To exercise the compiled broker with synthetic invoices, run:

```sh
python -B evaluation/openapi_interop.py --binary "$OE_BINARY" \
  --postgres "$FIXTURE_CONTAINER" --port "$FIXTURE_PORT" --directory "$OE_EVIDENCE"
```

Supply a new private output directory outside the checkout and a disposable
PostgreSQL fixture as described below. This checks rejected selections and
grants, a withdrawn connection, and a replacement with a new destination,
credential, schema, employee and approval. Only the replacement receives
the reviewed PATCH and its verification GET.

## Approved MCP tools

Community supports custom MCP servers. Register the server, approve a scope
for a team, then assign that scope to a specific AI employee. Each step is
separate. Setup does not contact the server or import tools it advertises.

### Register a server

1. As a company administrator, open **Tools & models > MCP servers > Add
   server**. Choose one team or **Company**. A company server still needs
   separate approvals for each team.
2. Choose **Download example** for an invoice update
   (`fixtures/mcp/invoice-connection.json`) or **Lookup example** for an
   order status (`fixtures/mcp/order-lookup.json`). Replace the example host
   with the approved HTTPS base URL. Paste the JSON or choose **Upload
   JSON** (up to 256 KiB). Leave credentials and team IDs out of the file.
3. Choose **Review server**. Check the full destination, tool names, input
   types and verification paths. If needed, enter the bearer token in its
   separate field. Choose **Register server**. To replace the endpoint,
   token or tool contract, register a replacement and revoke the old one.
4. On the tool, choose **Set up access**. Confirm the team, enter one exact
   resource such as `invoice-42` and optionally set an expiration in local
   time. Choose **Review access > Approve team access**. The browser
   excludes children and requires approval on every use.
5. Under **AI employees > Manage > MCP tools**, choose the scopes for an
   employee whose role declares that capability. Review and save the
   selection. A team approval alone never equips an employee.

### Withdraw or replace MCP access

Choose the smallest change that covers what you need to stop:

- **One employee:** as the team owner or administrator, open **AI employees >
  Manage > MCP tools** and select the server. For one tool, choose **Edit
  scopes > Review changes > Save access** to remove selected resources, or
  **Turn off tool > Confirm turn off** to remove them all. Team approvals
  and other employees' selections stay in place.
- **One team approval:** as an administrator, open the server under
  **Tools & models > MCP servers**. Expand the row under **Team access**
  and choose **Revoke team access**. Check the team, tool, capability,
  resource and binding ID, then **Confirm revocation**. This withdraws
  that approval from every employee using it. Other approvals can still
  allow the same tool or resource.
- **Whole server:** choose **Revoke server** and check the connection ID
  before confirming. All tools on that connection become unavailable
  across teams, and the stored credential is removed.

To restore access, register a replacement if you revoked the server.
Approve the exact resource again, then assign the new binding to each
employee who needs it. Reusing the same resource name does not restore
old assignments. Refresh an open employee editor before changing scopes.
Revocation cannot undo a call already sent.

### Tool contract

Set `provider` to `mcp`. List 1 to 128 operations with distinct capabilities.
Use Streamable HTTP POST with protocol `2025-06-18` or `2025-11-25`.
The executor appends literal path segments to the base URL. In the example,
`mcp` means `https://ledger.example.invalid/mcp`. Do not repeat the path in
the base URL. Use no query, fragment, credentials in URLs, dynamic segments,
custom request body or idempotency header.

The example maps `billing.reconcile` to `update_invoice`. For `invoice-42`
the broker supplies `record: "invoice-42"` and accepts a required text
`status` of `matched` or `needs_review`. Only set `resource_argument` if the
server accepts that input. Without it, the resource limits local access
but is not sent to the tool.

Choose proof **inside** the JSON-RPC `result`. A `receipt` pointer such as
`/result/structuredContent/receipt` must resolve to a durable ID (a nonempty
string up to 512 bytes or an unsigned integer). Alternatively, replace the
example's `verification` with this check for a string receipt and an exact
match to the required `status` argument:

```json
{
  "kind": "response_match",
  "receipt": "/result/structuredContent/receipt",
  "pointer": "/result/structuredContent/status",
  "argument": "status"
}
```

Neither the echoed request `/id` nor `/result` itself proves the write.
Review older definitions too. The broker withholds tools with a dynamic
path or proof outside `/result/...` from the model and denies dispatch,
even for a previously approved action. An invalid definition can prevent
the server details from loading. Revoke and replace that connection;
hiding a definition does not delete its existing grants.

### Return selected fields from a single record

For a lookup, choose a server that returns an object in
`result.structuredContent`. The **Lookup example** binds
`orders.lookup` to `lookup_order`. The broker supplies the approved
resource as `order_id` (for example, `ORD-42`). The model cannot supply
or override that argument. This rule checks the ID and retains only
the revision and the three requested fields alongside it:

```json
{
  "kind": "mcp_record",
  "resource_field": "order_id",
  "receipt_field": "revision",
  "fields": ["status", "packages", "delayed"]
}
```

Set `mcp.resource_argument`. Choose distinct top-level names for the
returned record ID, receipt and 1–16 fields. The record ID must be a
string equal to the exact requested resource. Use a stable ID or revision
as the receipt (nonblank text up to 512 bytes without control characters,
or an unsigned integer). Every selected field must be present and contain
text up to 4096 bytes without NUL, a 64-bit integer or a boolean. The
projected receipt must fit in 16 KiB. For this rule, the worker and the
stored receipt get `resource`, `provider_receipt` and `fields`. Extra
properties, duplicate text content and server metadata stay out of both.
This restriction does not apply to `response_match`, which retains the
complete matching response.

The server still has to enforce access to the underlying system. A record
match checks the server's reply; it does not prove the server was read-only
or independently verify a mutation. Use the same review and write rules as
for other MCP tools. A mismatched ID, missing field or unconfirmed result
requires reconciliation after a possible call. Do not automatically repeat it.

### Administrator API and recovery

Use `POST /api/v1/connections` with the same definition. In the authenticated
request only, add an optional `team_id` and, if needed, `credential` (the
token without the `Bearer` prefix). Use the returned connection ID in
`POST /api/v1/bindings`. This example further limits the team to one status:

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "billing.reconcile",
    "resource": "invoice-42",
    "include_children": false,
    "require_review": true,
    "arguments": {"status": ["matched"]}
  }
}
```

Save the returned binding ID. If either save response is lost, use **Check
settings** or read the local inventory before submitting anything else:

```http
GET /api/v1/connections/mcp?limit=25
GET /api/v1/connections/mcp?connection_id=00000000-0000-4000-8000-000000000002&limit=25
```

The first request lists servers. The second returns the server, its tools
and a page of team bindings, including inactive ones. Keep the same query
and append `&after={next_after}` until the cursor is null (default 25;
limit 1-100). Use the server cursor for servers and the binding cursor
for that server's bindings.
Compare IDs, origin, team, capability, resource and expiry. The inventory
omits private paths, tokens and allowed values; resolve any ambiguity
before retrying. An active binding is not an employee assignment.

To revoke one approval or the entire server through the administrator
API, use the matching inventory ID:

```http
POST /api/v1/access/binding/{binding_id}/revoke
POST /api/v1/access/connection/{connection_id}/revoke
```

Both return 204 on success. If a response is lost, the browser checks
the original ID without repeating the request. If it cannot confirm the
change, choose **Check settings** and look for **Revoked** on that ID.
In the API, check for `enabled: false` on the binding or server itself.
An inactive approval may just have expired.

For a **tool call**, OpenEmployee checks the negotiated version and
rechecks authority before each startup request and before `tools/call`. Every MCP
call counts as a write. If proof is missing after a possible call, check
the upstream record and reconcile it; do not resend blindly.

### Reproduce the local lookup

`evaluation/mcp_interop.py` runs a Python MCP SDK 1.30.0 FastMCP server
and a scripted model on loopback. It checks browser registration, two
supervised employees, exact approval, the returned fields in the receipt
and model context, revocation between approval and dispatch, fresh scope
assignment and a wrong-order response held without a retry. A separate
order tests removal during initialization, replacement of team approval
before the call, and withdrawal while a tool is returning a result.
Replacing the server during initialization changes the credential, tool,
capability, input name and permitted output. The new server receives
nothing until a fresh employee selection and review. The fixture
uses stateful SSE with `2025-11-25` and stateless JSON with `2025-06-18`.
Use an isolated Python environment with `mcp==1.30.0`, Playwright and
jsonschema. Supply a local Chrome executable and a disposable PostgreSQL
fixture container (user `openemployee`, password `openemployee_fixture`,
port published only on `127.0.0.1`). Choose a new private output directory
outside the checkout:

```sh
python -B evaluation/mcp_interop.py --binary "$OE_BINARY" --browser "$CHROME" \
  --postgres "$FIXTURE_CONTAINER" --port "$FIXTURE_PORT" --directory "$OE_EVIDENCE" --screenshots
```

This exercises an SDK server with synthetic orders. Before using a real
service, verify its permissions, handshake, receipt and recovery with an
authorized test record. It does not qualify a vendor or customer tenant.
For either local tool exercise, `--postgres-socket` can replace `--port`
when the isolated fixture uses a private bind mount at
`/var/run/postgresql` and Docker networking is disabled.

## Teams intake

For an intake-only receiver, [connect a bot in the Work Desk](teams-app-setup.md#connect-a-bot-and-download-its-zip).
For a connection with separately approved Graph access, register the Teams preset and configure
`POST /api/v1/connections/{id}/teams` with the exact tenant, Bot Framework app
ID and service URL. The gateway verifies the Bot Framework RS256 token,
including issuer, audience, service URL and channel endorsement. It then
checks the activity's tenant and actual Entra object ID. An administrator
can [review and connect both links](chat-apps.md#connect-a-conversation)
or use the connection's separate `/teams/actors` and `/teams/routes`
endpoints for intentional reassignments. Requester permissions still apply
per seat.

Use `/api/v1/ingress/teams/{id}` as the app's webhook endpoint. Duplicate
activities create one durable task. The reply route is stored from the
received activity separately from request text. A loopback RSA-signed
fixture covers this intake path.

## Teams requester results

Teams intake and result delivery use distinct authorizations. For outbound
delivery, register a delegated Microsoft Graph credential for the approved
sender on the Teams connection. It needs permission to read its own user
ID, read the chat and its members, and send a chat message (`User.Read`,
`Chat.ReadBasic` or a higher authorized chat read scope, `ChatMember.Read`,
and `ChatMessage.Send`). The Bot Framework callback token is not used for
Graph calls. Create the private Teams chat through Teams and bind it with
`POST /api/v1/connections/{id}/teams/result-routes`:

```json
{"object_id":"REQUESTER_ENTRA_ID","sender_id":"SENDER_ENTRA_ID","chat_id":"PRIVATE_CHAT_ID"}
```

Run `openemployee teams-delivery` with the database and credential key.
When a reviewer verifies an outcome and chooses a text result or a
[published requester file](README.md#return-a-file-as-the-task-result), the
worker checks the current local identity binding and Graph sender. It sends plain
text only if Graph verifies a one-to-one chat for the exact same-tenant
requester and sender. Requests from a public channel use that private chat.
File notices require a Work Desk URL in [card settings](#private-collaboration-cards);
chat approvals may remain off. They contain a generic sign-in link to the task
and do not copy the document to Teams or grant access to it.
Without a verified destination the result remains on the task. Remove the
binding with `DELETE /api/v1/connections/{id}/teams/result-routes/{object}`.
A missing write receipt is held as uncertain without posting again.

Local HTTP fixtures cover result delivery and an unexpected audience. Live
Teams app registration and token refresh remain pending.

## Private message recovery

The Slack and Teams workers keep the reviewed result on the task even if a
notification cannot be delivered. A file notice shows its own delivery state.

- **Queued**: no result post has started. A temporary failure during the
  private destination check waits at least 30 seconds. A single, valid
  `Retry-After` on a throttle or server failure can extend this wait. The
  worker repeats the checks when due, including after a restart.
- **Blocked**: the provider refused the audience check, returned contradictory
  or incomplete proof, or supplied an unusable retry delay. Resolve the
  account or audience issue before arranging another delivery.
- **Uncertain**: a post was journaled but no matching receipt was confirmed.
  This includes a lost reply, a throttle after dispatch, or a worker that
  stopped during the post. The next poll after its send lease expires
  records the uncertainty even if no other messages are due. Check the
  original private conversation. The worker never repeats that post.
- **Verified**: a complete provider reply identified the expected private
  conversation and message. This confirms the post, not that the person read
  the result or opened the file.

## Private collaboration cards

Configure the app's ingress and employee links first. Cards are off by default.
An admin enables them with `POST /api/v1/connections/{id}/cards` and
`{"desk_url":"https://desk.example.org","approvals":false}`. The URL must be the
root of the authenticated Work Desk. Set `approvals` to true only for apps
approved to display the full proposed effect to named reviewers. Replacing the
settings or sending `DELETE` to that path withdraws all pending cards.

- Slack: point the `/openemployee` slash command and interactivity requests at
  `/api/v1/ingress/slack/{id}/cards`. Run `/openemployee inbox` for an ephemeral
  response. Open it again after accepting to enter evidence and complete.
- Teams: register a messaging extension action command `openemployee_inbox`
  with `fetchTask` enabled. Its bot uses the existing Teams ingress URL. Open
  the private dialog again after accepting to complete with evidence.

On a waiting task, open **Manage task → Employee requests**. Search by
name or exact chat ID and select the employee on the intended connection.
The reviewer can withdraw an outstanding request here. An employee's
completed evidence stays in history.

The task list and board show reviewers who was asked, who accepted or
whether a reply is ready to review. The assigned AI employee still owns
the task. If several requests are outstanding, the one that expires first
is shown with the number open. A request deadline is separate from a
scheduled task restart. Opening the task shows that deadline and a shortcut
to **View request** or **Review reply**. Expand it for the instructions and
any evidence. **Ask for more help** opens a new request. Use **Refresh
history** to check for new replies without resending a request or
discarding a draft.

The optional `employee_help` field on a task returned by the task board,
its lanes or task detail contains only the display name, state, expiration
and counts of current open requests and replies. It excludes approvals,
prior revisions, invalid routes and expired open requests. An answered
request has no remaining deadline. A requester without review access
cannot see this field. A reply does not automatically resume or complete
the task.

If a send is interrupted, the desk first checks whether the server recorded
it. **Request recorded** means a request exists, not that the employee saw
it. Review its current state in **Request history**. While the result is
unknown, check again or explicitly retry the original request. The recipient
and the exact instructions or proposed action stay fixed. A refresh of the
history preserves a draft while this page is open.

The recipient can also open **Review inbox** with an independently verified
employee identity. The unfiltered first page lists ordinary requests in
order of expiry. The recipient sees only the shared instruction and who
asked, not the private task or team files. An administrator-issued local
session alone cannot read or respond to these requests. The employee can
still use the original private Slack or Teams inbox.

Accept before submitting evidence. A reply from chat or the desk uses the
same request; only one completion can win. If a response is lost, refresh
before acting again. The reviewer checks the submitted evidence separately.
These requests never approve an action or verify the parent task. Changing
the chat mapping, withdrawing the request or removing access can make a
previously displayed request unavailable.

For the API, `GET /api/v1/tasks/{id}/card-recipients?q=...` returns up to 30
eligible mappings. `POST /api/v1/tasks/{id}/cards` with `connection` (UUID),
`external_actor` (Slack user ID or canonical Teams object UUID), `employee_id`
(the selected internal employee UUID), and task `revision`. The server checks
the mapping again. `DELETE /api/v1/tasks/{id}/cards/{card}` withdraws a request.
Send a fresh UUID `Idempotency-Key` on each new POST. To recover a lost
acknowledgement as the issuing reviewer, use
`GET /api/v1/tasks/{id}/cards/issued/{key}`. The response's `id` is the
recorded UUID or `null`. A null answer alone cannot rule out a delayed request.
Use the same key and body to retry. The server returns the original ID
even if the request was withdrawn. It never renews the expiry on replay.
An old client sending no key still creates a distinct request each time.
For a waiting task include only an `instruction` to share, up to 1,200 bytes.
For a pending approval instead supply `proposal_id`. The recipient must already
be a reviewer; effects above 2,000 serialized bytes require the Work Desk.
Approvals expire after 15 minutes; ordinary requests expire after seven days.
`GET` on the task cards path shows reviewers the last 100 requests and evidence.
The Details link conveys no authority. Its destination still checks login and
access. The inbox presents one current request at a time in expiry order.

The callback checks provider authentication, employee mapping, settings, issuer,
seat, task, policy and expiry. Exact approvals use the same transaction as the
work page and the broker still checks authorization at dispatch. Completing a
request records the employee's evidence only. Review it before verifying the
parent outcome. Restore and identity reassignment withdraw outstanding requests.
The private response formats and retry behavior have loopback HTTP coverage;
actual Slack and Teams client rendering and registrations require live testing.
