# Review local access

Use **Enterprise > Access reviews** to review a direct local role,
[a group's administrative role](#review-a-groups-administrative-role)
or [a group's permission to send tasks](#review-a-groups-request-access)
to an AI employee. These are separate assignments.

Each **Direct roles** review covers one active role, assigned directly to
one enabled employee, with no other people or groups. Review all permissions
on that role together. A decision cannot add a permission, renew expired
access, change another appointment or grant upstream application access.
For a role held by several people, use **Administration** to inspect the
assignments. Do not suspend a shared role to remove one person's access.

## Request and decide

1. A company administrator opens **Enterprise > Access reviews**. Choose
   the employee and role. Check the permissions and the current end date.
   Choose a different employee with an enrolled passkey as the reviewer.
   The requesting administrator becomes the accountable owner.
2. Provide the business purpose and a case reference. Choose a decision
   deadline and a proposed earlier end date. Both durations start when the
   server accepts the request. Confirm the details. Give the reviewer the
   case reference through an approved channel.
3. The named reviewer signs in with their own passkey. If a request arrived
   after sign-in, reconnect to discover it. Open **Access reviews**. Check
   the employee, permissions, purpose, owner, reference and deadline.
4. Choose a decision, check its effect, enter an evidence reference and
   confirm. The employee receives no permission to edit the role or
   inspect other reviews. The owner can inspect the result in **Review
   history**.

| Decision | Result |
| --- | --- |
| Keep access | Record the review. Preserve the role, revision and existing expiry. Never extend the grant. |
| Set time limit | Keep the same permissions only until the exact earlier time shown. The time limit is the maximum duration of this temporary exception, not an additional period starting at approval. |
| Suspend access | Disable the reviewed role immediately. Other independently granted rights remain. |
| Withdraw request | The owner cancels the outstanding decision without changing the underlying role. |
| Suspend now | An administrator disables the exact active appointment without waiting for a reviewer. Outstanding decisions cannot change it afterward. |

A missed review ends the reviewer's authority to decide. It does **not**
renew or disable the original role. Give temporary roles an end date
when granting them. To shorten or suspend access during a license gap,
use the ordinary local role controls in **Administration**. Restoration
and renewal never re-enable a disabled role or extend an earlier end date.

### Check a decision after a lost reply

If the connection drops while you submit a decision, the desk checks
once for your exact decision and reference. **Confirmed your saved
decision** means the server recorded that vote. The desk never submits
the decision again. If the list fails to refresh after confirmation, use
**Refresh reviews** to load the remaining work. This works for direct
roles, group roles and group request access, including individual votes
in campaigns.

If the check cannot confirm your decision, ask the review owner to
compare your decision reference with **Review history** before trying
again. A review can also disappear from your inbox because it expired,
was withdrawn or became outdated. An empty inbox is not a receipt.

### Confirm an emergency suspension

If **Suspend now** loses its reply, open **Emergency suspensions** before
trying again. Match the case reference, employee and role. Open **Grant
details** for the original employee, role and administrator IDs and the
revision that was stopped. A repeated refusal is not a second suspension.
If an earlier review set a time limit on that exact appointment, the
receipt also shows the review reference and its scheduled end.

Only company administrators can inspect these receipts. **Back to
reviews** returns to the active assignments and the original decisions.
The time limit in a past decision is historical. A new appointment can
have a different end or be active again; check **Administration** for
current permissions. A receipt does not revoke independent permissions.

Use non-sensitive purposes and opaque case references. The owner and
assigned reviewer can see the purpose and request reference. Company
administrators can inspect all review records. Reference fields accept
1 to 64 ASCII letters, digits, hyphens, underscores, dots or slashes.
The purpose is limited to 240 UTF-8 bytes. Do not paste notes or documents
into the reference fields.

## Review a group's administrative role

Suppose a seasonal support group received **Staff administration** during
a hiring cycle. The role allows employees to create employee records and
view usage. The group still needs to request work from Billing. One team
lead also holds Staff administration directly. Removing the group from the
role leaves that direct grant and everyone's task requests in place.

1. In **Administration**, inspect the local role and its recipients.
   Under **Enterprise > Access reviews > Group roles**, select the group
   and role. This choice appears for active local roles with an enabled
   group containing at least one enabled employee. It does not cover
   identity-provider or upstream grants.
2. Check the permissions and role end date. **Also assigned** counts
   current group members who would retain this exact role directly or
   through another enabled group. Other roles can independently grant
   similar permissions. Expand **Grant details** for IDs and revisions.
3. Choose an employee with their own passkey who does not hold this
   role, even through a different group. The owner and reviewer must be
   independent of each other and of all current holders, including
   [verified linked accounts](linked-reviewers.md). A name match is not
   evidence of a linked identity. Record a purpose, case reference and
   review window. **Check request** shows the exact assignment and
   reviewer. Confirm with **Request review**. Only one live appointment
   can reserve this role and group together.
4. The reviewer signs in with their personal passkey. In **Access
   reviews**, check the group, role, permissions, impact, references and
   deadline. Choose **Keep group role** or **Remove group role**. Enter
   the decision reference and confirm. The owner can instead use
   **Withdraw request** while the appointment is pending.
5. Refresh **Review history** to verify the result. Keeping or withdrawing
   does not renew or change any permission. Removal detaches just this
   group, retaining all other assignments, role permissions and the
   original end date. It advances the role revision, so another review
   of that role needs a fresh appointment. The group's own revision and
   requester routes do not change.

The server caps the deadline at the earlier of the role's end and the
current signed term's end. An expired review cannot change the role.
Recheck after a role or group edit, a change in holders or identities,
passkey replacement, restore or renewal. Reverting a roster change does
not revive an earlier appointment. One group role review has no campaign,
reminder or option to set a new role end date. Changing a shared role's
time limit would affect people outside the chosen group.

## Review a group's request access

For example, seasonal support staff may still need to send new tasks to
Customer Success after their Billing work ends. Review the **Seasonal
support / Billing** route. Removing that route leaves Customer Success,
group membership, local roles and previously submitted work alone.

1. In **Administration**, check who belongs to the local group and what
   other grants they have. **Group requests** appears under **Enterprise
   > Access reviews** when at least one eligible route exists. It needs
   an enabled group with one or more enabled employees and a specific
   AI employee that does not already accept all company requests.
2. Choose the group and AI employee. Check the member count. Choose a
   reviewer with a personal passkey outside the group and outside
   [all linked member accounts](linked-reviewers.md). Provide a purpose,
   reference and decision window (1 to 168 hours). Check the exact
   route under **Grant details** before confirming. Only one review of
   that route can be pending at a time.
3. The reviewer signs in with their own passkey and opens **Access
   reviews**. They see the group, AI employee, member count, purpose,
   owner, reference and deadline. Membership details stay with the
   administrator. Confirm the scope through the case reference if needed.
4. Choose **Keep request access** or **Remove request access** and enter
   a decision reference. Keeping records the decision without granting
   or extending access. Removal stops new requests through this one
   route for the whole group. Direct grants, other groups and directory
   assignments can still allow requests. The owner can instead withdraw
   a pending review with a reference, leaving the route as it was.

The deadline is capped at the active license term. Missing it ends the
decision window; the route stays in place. A change to the group, member
identities, AI employee revision, owner or reviewer identity, reviewer
enrollment, term or restore epoch can invalidate the request. Removal
advances the group revision. A separate request for a different AI
employee in **that group** then needs a fresh check. The [campaign
exception](#schedule-group-request-reviews) below applies only to its own
remaining routes. Refresh before sending a new request or saving group
changes. To reinstate a removed route, an
administrator must grant it explicitly in **Administration**.

## Schedule group request reviews

Choose **Group requests > Review multiple routes**. For example, review
both seasonal Billing and Customer Success intake on Friday. Assign
the Billing route to an accountant with a four-hour window and an
immediate reminder, and the Customer Success route to an independent
supervisor with two days to decide.

1. Select one group and AI employee, its reviewer, decision window and
   optional in-app reminder. Select **Add route**. Repeat for 2 to 25
   distinct routes. A reviewer must be independent of the members of
   every route assigned to that reviewer. Different employees can review
   different routes. Remove an entry and add it again to make a change.
2. Enter one purpose and case reference. Select **Start campaign** to
   open now or choose a delay of up to seven days. Check the grant
   details, reviewers and windows under **Check campaign**. Confirm with
   **Request campaign**. Any changed, conflicting or ineligible route
   prevents the entire campaign from opening.
3. The routes are reserved immediately. Only the assigned reviewer sees
   an offer at the start. Reconnect if the review area was absent at
   sign-in. Each deadline runs from the scheduled start and is capped
   at the current Enterprise term. An in-app reminder can begin at the
   start or a selected time before the deadline, never earlier than
   the start. Use **Due soon** to see those reminders.
4. Open **View campaign** in review history. Each decision covers only
   one route. The requesting administrator can withdraw one item before
   it starts or while pending, or choose **Withdraw remaining** for
   current outstanding items. Completed decisions, expired items and
   outdated grants stay in history. Withdrawal does not restore access.

Removing one route does not invalidate other live routes in the **same**
campaign solely because of that removal. The service records the new
group revision for those items and retains their original revision and
roster. Outside changes to that group still invalidate outstanding items.
Unrelated groups can proceed. Role time limits and **Suspend now**
are for direct roles only. Neither workflow edits directory groups,
shared role assignments or upstream app rights.

### Repeat a group campaign

**Repeat campaign** defaults to **Once**. Choose a fixed interval and
**Total cycles** (including this review) to ask the same reviewers again.
For example, a weekly Billing review can use a four-hour window and an
immediate reminder, while a teammate has two days to review another route.
Confirm the last start date, the two deadlines and the reviewers before
submitting. Every window must fit within the chosen interval.

Future cycles do not reserve access or grant it. Before opening a repeat,
the service checks the original membership and identities, group, worker,
responsible administrator, assigned reviewers, passkeys, linked accounts,
policy, recovery state and license term. A conflicting review or changed
scope stops the series. If even the shortest decision window has elapsed,
that cycle is marked **Window missed**; the next start stays on schedule.
Late opening never extends anyone's deadline. Each reviewer gets a fresh
decision and only their own in-app reminder.

Use **View campaign** to move between opened cycles. The original owner
can choose **Stop repeats** with a decision reference to cancel future
windows without changing open reviews. Withdrawing one review, withdrawing
the remaining reviews or removing a route also stops future cycles.
Reinstating a removed route cannot restart an earlier campaign. A prior
**Keep request access** decision never approves the next cycle.

## Schedule a campaign

For example, two employees may have temporary reporting duties during a
quarter close. In **Access reviews**, select **Review multiple roles**.
Choose an employee and role and select **Add role**. If a role was already
selected when you switched modes, it is included. Add between 2 and 25
distinct roles. Check each person's current permissions and end date.
The named reviewer cannot hold any selected appointment, including
through a [linked OIDC or SAML account](linked-reviewers.md). Adding such an
appointment clears the selected reviewer. Choose a different employee
or leave that role out of this campaign.

Set **Start in (hours)** to zero to begin now, or delay the start by up to
seven days. The decision window begins at the scheduled start. The
proposed end is counted from the time you submit the campaign. For example,
a 12-hour delay and a 24-hour window need a proposed end more than 36
hours from submission. The review must begin within the current Enterprise
term and the decision deadline cannot exceed it.

Select **Check campaign**, inspect the specific appointments and confirm.
The entire request fails if any appointment has changed or is already
reserved for review. A scheduled item reserves the appointment immediately
but stays out of the reviewer's inbox until its start. Refresh at that
time, or sign in again if the review area was not available at sign-in.
The server uses stored times on every read and decision. No owner needs
to open the admin page for a review to become available.

Open **View campaign** on any item in review history to see all outcomes.
The reviewer decides each appointment separately. After scheduling, a
change to one role only invalidates its own item. A change to the owner's
or reviewer's identity, reviewer enrollment, restore epoch or active term
invalidates all outstanding items. The original owner can select
**Withdraw remaining** and enter a reference to cancel only current
outstanding items. A withdrawal does not change permissions or rewrite a
decision, a missed deadline or an outdated item. Use **All reviews** to
return to the full history.

## Repeat a campaign or add reminders

Both settings are optional. **Repeat campaign** defaults to **Once**.
Choose daily, weekly, every 30 days or every 90 days, then set **Total
cycles** including the first one. Each interval is a fixed number of
24-hour days, so local time can shift across daylight saving changes.
Check the last scheduled start before confirming. A campaign can have
2 to 12 cycles, all starting within 365 days of submission and before
the active Enterprise term ends. The decision windows cannot overlap.
The proposed earlier end shifts by the same interval each time; none
can reach or exceed the original appointment's expiry.

**In-app reminder** independently defaults to **No reminder**. Choose a
lead time up to the decision window. A passkey-authenticated reviewer sees
**Due soon** on pending items starting at the later of the scheduled start
or the deadline minus the lead time. The reviewer can select **Due soon**
to filter all pages. The open review list checks again when a displayed
reminder becomes due, without interrupting a decision dialog. Refresh
the list for newly assigned work, or reconnect if the review section was
absent at sign-in. The reminder ends when the request expires, changes or
is decided. No notification leaves the application.

The [background worker](src/api/access_reviews/cycles.rs) runs with
the Enterprise API, checking up to 16 due windows per pass and sleeping
ten seconds between passes. Replicas coordinate in PostgreSQL. No
business effect is dispatched. Each cycle needs its own passkey decisions.
Use **View campaign** to see the schedule, switch between opened cycles
and inspect exceptions:

| State | What happened |
| --- | --- |
| Scheduled | A future window is recorded. It grants no access and reserves no additional appointment. |
| Opened | This cycle has its own reviews. The first cycle can include a delayed start. Opening late never extends a deadline. |
| Window missed | The worker found no time left to decide. The cycle is not replayed. The next scheduled window is checked on its own. |
| Stopped | A participant, enrollment, appointment, term or recovery state changed, or a competing review was active at the boundary. The entire repeat and its successors stop. Inspect the reason and create a new campaign if appropriate. |
| Stopped by owner | The original owner stopped repeats or withdrew an outstanding request. The evidence reference is retained. |

**Stop repeats** leaves existing reviews intact. Withdrawing one or more
appointments also cancels future repeats of that campaign so withdrawn
work cannot reappear. Keeping an appointment does not approve its next
review. Suspending or limiting it changes the role revision, so it will
fail the next cycle's [fresh scope check](src/api/access_reviews/repeat.sql).
During a license lapse no repeat can open. A renewed term does not inherit
old scheduling authority. An out-of-date schedule is recorded as stopped
when the worker checks a still-open window.

## API and evidence

All endpoints are relative to `/api/v1/enterprise/access-reviews` and
require a current Enterprise term. Use the existing authenticated Work Desk
or API session. The employee must sign in through the local passkey flow
to inspect or decide their own assignments. An administrator-issued
employee session cannot decide.

| Request | Access and effect |
| --- | --- |
| `GET` | Admin inventory and history; pages of 50. Continue using `before` for history, `after_role` and `after_reviewer` for the next pages of candidates. |
| `GET /mine` | Pending assignments for the signed-in reviewer only; continue with `before`. |
| `POST /mine/receipt` | Check one submitted decision without changing access. Send the review `id`, `kind` (`direct`, `group_role` or `group_request`), `decision` and original decision `reference` in the body. |
| `POST` | Open a review using the current grant and a named reviewer. Returns 201 and the review ID. |
| `POST /campaigns` | Open a campaign as administrator. Returns 201 with the first campaign `id` and `items` containing each review `id` and `role_id`. |
| `GET /mine?due_only=true` | Only actionable assignments whose opt-in reminder has begun. Each item has `remind_at` and `reminder_due`. |
| `POST /campaigns/{id}/stop-repeats` | Original owner only. Supply a `reference`. Returns 204 when future cycles were stopped, 409 when none remain or authority changed. |
| `GET ?campaign_id={id}` | Filter admin history to this campaign, including outdated and completed items. The same filter on `/mine` only returns the current reviewer's actionable items. |
| `POST /campaigns/{id}/withdraw` | Owner only. Supply a decision `reference`. Returns 204 after withdrawing the remaining scheduled or pending reviews; 409 if none are eligible. |
| `POST /{id}/decision` | Reviewer only. Supply `decision` (`keep`, `limit` or `suspend`) and evidence `reference`. |
| `POST /{id}/withdraw` | Request owner only. Supply a `reference`. |
| `POST /suspend` | Administrator emergency action. Supply the exact `grant` and a `reference`. |
| `GET /suspensions` | Administrator only. Read up to 50 successful emergency suspensions newest first. Supply the returned `before` string for the next page. This cursor is separate from the review inbox. |
| `POST /group-roles` | Administrator opens one review on a current local role and group. Returns 201 with `id`. |
| `POST /group-roles/{id}/decision` | Assigned reviewer only. Supply `decision` (`keep` or `remove`) and a decision `reference`. |
| `POST /group-roles/{id}/withdraw` | Request owner only. Supply a `reference`. |
| `POST /group-requests` | Administrator opens a group request review. Returns 201 and its `id`. |
| `POST /group-requests/{id}/decision` | Assigned reviewer only. Supply `decision` (`keep` or `remove`) and evidence `reference`. |
| `POST /group-requests/{id}/withdraw` | Request owner only. Supply a `reference`. |
| `POST /group-requests/campaigns` | Administrator schedules 2 to 25 distinct routes. Returns 201, a campaign `id` and an `items` array of review, group and seat IDs. |
| `POST /group-requests/campaigns/{id}/withdraw` | Request owner only. Supply a `reference` to withdraw remaining eligible items. Returns 204, or 409 when nothing can be withdrawn. |
| `POST /group-requests/campaigns/{id}/stop-repeats` | Original owner only. Supply a `reference` to stop scheduled cycles while leaving open items intact. Returns 204 or 409. |

The receipt check uses a POST to keep references out of URLs. It returns
only `{"confirmed":true}` for an exact match by the original passkey
reviewer before the original deadline. It requires the same identity,
passkey enrollment revision, active license revision and recovery epoch.
A wrong reference, another reviewer's decision, a withdrawal or a pending
review all return 404. A successful check records `access_review.inspected`
without the target or reference. It confirms the historical decision,
not the current state of the grant.

For an inherited role, select one entry from `group_roles` on the admin
page. Copy its `role_id`, `role_revision`, `group_id`, `group_revision`
and `audience` exactly into `POST /group-roles`. Add `reviewer_id`,
`purpose`, `reference` and `review_minutes` (1 to 10,080). The audience
fingerprint binds the role's assignments, group generations and identities.
It does not grant access. For more candidates, pass both
`after_group_role=next_group_role.role_id` and
`after_role_group=next_group_role.group_id`. Do not reuse a cursor as a
grant. Responses include `member_count` and `retained_count`. The
assigned inbox and admin history use `kind: "group_role"`, sharing the
existing `before` cursor. They omit holder IDs and the audience fingerprint.

For a group request, copy `group_id`, `group_revision`, `seat_id`,
`seat_revision` and the opaque `roster` string from one `group_grants`
entry in the administrator inventory. Add `reviewer_id`, `purpose`,
`reference` and `review_minutes` (1 to 10,080). Use the returned
`excluded_reviewers` to filter all candidate pages. Pass both values
of `next_group_grant` as `after_group` and `after_seat` for more routes.
History and `/mine` use one `before` cursor for both kinds of reviews.
Items with `kind: "group_request"` have a member count, group and seat
fields instead of a role and permissions. A successful decision or
withdrawal returns 204.

For a group campaign, send `purpose`, `reference`, `start_minutes`
(0 to 10,080) and `grants`. Each grant contains the five route fields
above, its own `reviewer_id`, `review_minutes` and optional
`remind_minutes` (1 through that item's review duration). Omit
`remind_minutes` to disable its reminder. The separate campaign ID works
with the same `campaign_id` and `due_only` filters as direct roles.
Single group reviews have neither campaign IDs nor reminders. A group
campaign item always retains the original `group_revision`. A non-null
`route_revision` identifies a later revision reached through another
confirmed removal in this campaign. Re-read `group_grants` when preparing
a new request; never use a prior item as a fresh membership check.

For repeats, add `"repeat":{"every_days":7,"cycles":3}` at the top
level. Use 1 to 90 elapsed days and 2 to 12 total cycles. The last start
must be within 365 days of submission and before the active term ends.
The interval must cover the longest `review_minutes` value. Each route
retains its own reminder and fixed window, capped at term end. In the
administrator's `schedule`, `deadline` is the earliest cutoff to open the
entire cycle. Use the individual review's `deadline` to decide that item.

Example direct role request using illustrative IDs:

```json
{
  "grant": {
    "role_id": "56880250-590f-43eb-8b11-fc26fe1a2baf",
    "subject_id": "8f43d383-06c4-4510-b193-461436f0043b",
    "revision": 3
  },
  "reviewer_id": "0bbec7b3-e110-456c-b34d-650fa5c8965e",
  "purpose": "Review hiring team access after quarter close",
  "reference": "CASE-281",
  "review_minutes": 1440,
  "limit_minutes": 10080
}
```

For `POST /campaigns`, replace `grant` with `grants`, an array of
2 to 25 grant objects in the same format. Include `start_minutes` between
0 and 10,080. Keep the same `reviewer_id`, `purpose`, `reference`,
`review_minutes` and `limit_minutes` fields. For example, use 720, 1440
and 10080 minutes respectively for the delay, decision window and proposed
end in the quarter-close example. The history of each item includes its
`campaign_id` and `starts_at`, both null for single requests.

To request three weekly cycles with a four-hour reminder, add
`"repeat":{"every_days":7,"cycles":3}` and `"remind_minutes":240` to
the campaign body. The API accepts whole-day intervals from 1 to 90 and
positive reminder minutes up to the review duration. Omitting either
option disables it. Each opened cycle has a separate campaign ID.
An administrator can request `?campaign_id={id}` for the cycle's
items and the related `schedule`; the reviewer never receives the schedule.
The original cycle, term, identities and appointment revisions bind the
whole series. Do not retry a failed submission without checking history.

The window is at most seven days and never later than the current
license term. A proposed limit must be later than the requested review
window, no later than 30 days from the request and earlier than any
existing expiry. Use minutes through the API for short windows. The
form uses whole hours. Refresh before retrying a conflict. For an
interrupted response, inspect the existing review before submitting
again. Repeating an already completed decision returns 409.

## Controls and limits

The [group ledger](src/api/access_reviews/group_requests.sql) binds the
group and seat labels and revisions, member count and SHA-256 digest of
ordered member IDs and identity revisions. The [handler](src/api/access_reviews/group_requests.rs)
checks the current roster and independent reviewer before accepting a
decision. It commits the result, any requester change and the journal
together. A failed audit write cannot leave access removed. An expired
decision during the write leaves only a refusal. The reviewer's inbox
does not include the roster digest, member IDs or excluded candidates.

The [private review ledger](src/api/access_reviews.sql) binds the role
ID, revision, permissions, prior end date, subject, owner, reviewer,
identity revisions, reviewer enrollment revision, purpose, case reference,
deadline, proposed end, active entitlement and audit epoch. The [decision
handler](src/api/access_reviews.rs) checks the current assignment and
commits the decision, its evidence reference and any role restriction
together. The ordinary [Community permissions view](../crates/store/migrations/0065_local_authority.sql)
enforces expiry on new checks. This does not cancel a completed effect or
interrupt a request that has already been authorized.

Changing the role or membership, disabling a participant, replacing
reviewer enrollment, restoring a backup or replacing the active license
revision prevents the old request from authorizing a decision. The
original owner can withdraw their own outstanding request. Open another
review after resolving the change. The system records a limited or
suspended historical decision even if a company administrator later
makes a separate, explicit change to the local role.

Journal names are `access_review.opened`, `access_review.inspected`,
`access_review.kept`, `access_review.limited`, `access_review.suspended`,
`access_review.withdrawn`, `access_review.emergency_suspended`,
`access_review.campaign_opened`, `access_review.campaign_withdrawn`,
`access_review.repeats_stopped` and
`admin.access_reviews_inspected`. The separate audit projection omits
history detail. The local review ledger and ordinary role history have
separate retention from the audit copy. For conflicts, see the
[route and event matrix](../docs/audit-coverage.md#named-access-reviews).
A refusal names the verified caller and operation, without the submitted
reference or target. A rejected batch leaves no appointments or windows.
An unknown and another owner's appointment yield the same withdrawal
refusal; it never establishes that a particular grant exists.

The [suspension view](src/api/access_reviews/suspensions.rs) reads retained
local journal entries. It records each inspection without copying incident
references into the audit projection. It shows current names beside stable
IDs. If a role changed after suspension, the service uses the original
label from an exact preceding time-limit review, or just the role ID if
the old label cannot be verified. Missing history is not proof that the
operation failed. Check the current role before submitting another action.

Each automatic interval records its original schedule, outcome, check
time and any failure reason in `oe_access_review_cycles` for direct
roles or `oe_group_review_cycles` for group routes. It does not
impersonate a person in the history journal.

Campaigns are initiated manually. They do not send email or chat
notifications or review tool grants, team membership, upstream
identities or all administrator privileges. Independence uses the local
principal, passkey enrollment and exact overlaps in the administrator's
OIDC and qualified persistent SAML bindings. Two accounts without a
shared authoritative identifier may still represent one person.
The review feature cannot issue an extra
invitation, assign new permissions or bypass an upstream access decision.

## Local verification

The [emergency history tests](src/api/access_reviews/tests/suspensions.rs)
cover a limited appointment, conflicting OIDC profiles, reappointment,
license lapse and renewal, restricted local records and a new suspension
between pages. Use a disposable PostgreSQL cluster with `DATABASE_URL`
set and run from the private checkout:

```sh
cargo test --manifest-path enterprise/Cargo.toml --locked --offline \
  api::access_reviews::tests::suspensions:: -- --include-ignored --test-threads=1
```

Add `--drop-suspension-reply` to the direct-role browser exercise below
to interrupt the response after the server confirms a suspension. The
administrator checks the recorded case and returns to the original
time-limit decision. The check requires exactly one suspension request.
It does not contact a directory or verify access at an upstream provider.

The [group role cases](src/api/access_reviews/tests/group_requests/role_grants.rs)
at `49b10fc2` passed within the 57-test access review suite on PostgreSQL
16.12. They include a populated upgrade, stale and linked applicants,
overlap with direct and group permissions, term lapse and renewal,
restore, competing decisions and rollback on delayed or failed projection.
Each local audit receiver accepted ten expected events with one backfill.
The [compiled exercise](tests/group_role_browser.py) at `d8e64aaa` used
the demonstration verifier and local passkeys in Chrome. To reproduce,
add `--roles` to the single-route group browser command below. It checks
1360, 375 and 320 CSS pixels and an employee's existing session before and
after removal. The independent group requester scenario also passed.
No real directory, identity provider or collector was contacted.

On 2026-12-21 UTC the desk at `c06f0622` passed the compiled group repeat
and direct role repeat exercises at 320, 375 and 1360 CSS pixels with
Chrome 155. All 51 access review tests passed against PostgreSQL 16.12.
These checks used two installed-recovery fixture API replicas, virtual
passkeys, local audit receivers and simulated repeat boundaries. They
do not qualify a customer directory or an elapsed multi-week schedule.

On 2026-12-16 UTC the desk at `031a42a8` passed all 45 access review
tests with PostgreSQL 16.12. Chrome 155 passed the single group and
direct-role exercises and the real one-minute group campaign below.
These are private local fixtures with virtual passkeys. Longer group
windows and campaign expiry are covered by moved fixture timestamps;
there is no claim of a live directory or production operation.

On 2026-12-16 UTC, the group requester API at `bfb7f3bc`, desk at
`f9229ad2` and additional cases at `df460e08` passed all 39 access review
tests on disposable PostgreSQL 16. The six [group cases](src/api/access_reviews/tests/group_requests.rs)
include a competing removal, expiry while writing evidence, a failed
audit insert, [two local audit receivers](../docs/audit-coverage.md#named-access-reviews),
changes to members and linked identities, and pagination across direct
and group reviews. The SQLx restore check rotates the synthetic audit
epoch. The [compiled rehearsal](#backup-and-recovery) separately uses
the real backup and restore commands.

Run the [group browser check](tests/group_request_browser.py) with
the same private executable, isolated loopback database and browser
prerequisites as [Backup and recovery](#backup-and-recovery):

```sh
python3 -B enterprise/tests/group_request_browser.py \
  --binary "$OE_TEST_TARGET/debug/openemployee" --browser "$OE_TEST_CHROME" \
  --postgres "$OE_TEST_POSTGRES" --port "$OE_TEST_PORT" --directory "$OE_TEST_TMP"
```

The fixture uses virtual passkeys. An administrator selects one of two
reviewers with the same name. The other receives no request. The selected
employee removes one route. In the original requester's active session,
new work for that AI employee is denied; the earlier task, second route
and independent role remain usable. It checks the owner form, reviewer
offer and removal dialog at 320, 375 and 1360 CSS pixels. Add
`--screens` with a new directory outside Git to keep the nine crops.

Add `--campaign` to schedule two distinct routes with different reviewers,
windows and reminders. The exercise waits one real minute for the desk
timer, checks that only the intended reviewer sees a reminder, removes
one route and withdraws the remaining item as owner. It captures twelve
crops when `--screens` is set. The [database cases](src/api/access_reviews/tests/group_requests/campaigns.rs)
also cover competing submissions, an unavailable reviewer and independent
decisions. The [recovery cases](src/api/access_reviews/tests/group_requests/campaigns/recovery.rs)
exercise the earlier view layout, a changed roster, expired history and
both local receiver formats.

For recurring groups, use the separate installed-recovery **test-only**
build described in [Browser exercises](#browser-exercises) and a fresh
network-disabled PostgreSQL container with a private bind mount at
`/var/run/postgresql` and a local `openemployee` user. The exercise uses
two API replicas and virtual passkeys. It moves only the second
scheduled window in the disposable database, waits for the background
worker and checks separate reminders, prior decisions, the owner's stop,
removal of one current route and withdrawal of the other.

```sh
python3 -B enterprise/tests/group_request_browser.py --repeats \
  --binary "$OE_TEST_TARGET/debug/openemployee" --browser "$OE_TEST_CHROME" \
  --postgres "$OE_TEST_POSTGRES" --postgres-socket --directory "$OE_TEST_TMP"
```

The [repeat cases](src/api/access_reviews/tests/group_requests/campaigns/repeats.rs)
also cover two workers racing to open the same cycle, conflicting reviews,
missed deadlines, changes after an earlier keep, out-of-term schedules,
an unrelated administrator and receipt delivery. Simulated interval
changes do not demonstrate multi-week operation or directory integration.

On 2026-12-15 UTC, `cf2fb9f0` passed all 15 access-review tests. The
repeat cases cover concurrent workers, startup after a due window,
original deadlines, missed windows, inactive reminders, independent
reviewer access, owner cancellation, overlapping work, authority changes
after a keep decision and atomic rejection of invalid schedules. All
dates moved in these tests belong to the disposable fixture.

On 2026-12-15 UTC, `60a3308e` passed all ten access-review tests with
PostgreSQL 16 and the loopback HTTP API. The six campaign cases include
concurrent submission, duplicate role IDs and revisions, an ineligible
item in an otherwise valid request, delayed visibility, partial staleness,
withdrawal after a decision, reappointment, reviewer enrollment and owner
changes, restore and term boundaries. A saved single review survived two
installer passes and continued to exclude an overlapping campaign.
The scheduling checks moved only the synthetic database timestamps.

The browser fixture covers a two-role campaign, removal of a conflicted
reviewer, rejection of a start beyond the fixture term, keeping one role
and withdrawing the other. It checks the owner form and reviewer panel
at 320, 375 and 1360 CSS pixels. These are local checks with a virtual
authenticator; they do not exercise an external directory or hardware key.

On 2026-12-14 UTC, `b0966c4` passed four PostgreSQL tests against
loopback HTTP. They check existing-session permissions, reviewer proof,
scope changes, withdrawal, reappointment, simultaneous decisions,
deadline expiry, restore epoch, license changes and emergency suspension.
Use a disposable PostgreSQL 16 cluster with database creation rights:

```sh
cargo test --locked --offline -j 2 --manifest-path enterprise/Cargo.toml \
  api::access_reviews:: -- --include-ignored --test-threads=2
cargo clippy --locked --offline -j 2 --manifest-path enterprise/Cargo.toml \
  --all-targets -- -D warnings
```

### Backup and recovery

Use the [recovery fixture](tests/access_review_recovery.py) with the
[private test executable](README.md#saml-20-sign-in) and its public
demonstration verifier. Never distribute this build. Use a disposable
PostgreSQL 16 Docker fixture exposed only on `127.0.0.1`, with matching
`pg_dump` and `pg_restore` clients on the host. Set the container name
and published port below. Use an existing private directory outside Git
for `OE_TEST_TMP` and `TMPDIR`. Chrome, Playwright, OpenSSL and the Python
cryptography package are required.

```sh
python3 -B enterprise/tests/access_review_recovery.py \
  --binary "$OE_TEST_TARGET/debug/openemployee" --browser "$OE_TEST_CHROME" \
  --postgres "$OE_TEST_POSTGRES" --port "$OE_TEST_PORT" --directory "$OE_TEST_TMP"
```

Add `--group-requests` to include the [group recovery case](tests/group_request_recovery.py).
An employee can send tasks to two AI employees through the same group.
A reviewer keeps the second route and leaves the first undecided. The
employee also has a direct local role that awaits its own review.

The exercise backs up pending decisions, two encrypted receiver credentials
and the disposable operator key. It stops the source API and restores a
second database at the same browser origin. Check for paused seats, revoked
sessions and a suspended passkey account. A new invitation and sign-in let
the reviewer return, but the old appointment cannot be decided even after
the administrator reconciles the audit stream. Restore also advances the
role revision. Refresh the role inventory and confirm the current grant
before requesting another review. A request with the old revision still
fails after reconciliation.

With group requests, the old undecided item stays in history as stale.
Even a fresh group revision paired with the old roster digest is refused.
The prior keep, evidence and existing task survive. Once the administrator
opens a new review with the refreshed grant, the re-enrolled reviewer can
remove that route. A repeated decision is refused. The original requester
can still read the earlier task, send work to the second AI employee and
use the direct role until a separate decision suspends it.

The CLI cannot send and the administrator cannot export while the restore
hold is active. The generic receiver accepted one record before backup;
the Splunk HEC receiver accepted two. The fixture compares each restored
cursor and the next pending event before draining the remaining records.
It checks each delivery against the journal and audit export, then
checks the source database for unintended changes. Both receivers use HTTP on loopback,
with the generic and Splunk HEC payloads. This tests the restored sender
and its credentials, not TLS, indexing or a live receiver. The separate
[receiver tests](../docs/audit-coverage.md#named-access-reviews) use TLS.
The fixture deletes the databases and private files when it exits.

On 2026-12-16 UTC, `8f9683b1` passed the combined rehearsal with Chrome
155, PostgreSQL 16.12 and the private debug executable. Both receivers
finished with 40 records, no gaps and no duplicates. The fresh cluster
used default synchronous writes. An earlier attempt reached the API
timeout during heavy storage contention; reduced-sync checks of both
the direct and combined paths passed before the fresh run.

On 2026-12-16 UTC the debug Enterprise service at `8ea7c137` passed this
rehearsal with PostgreSQL 16.12 and Chrome 155. Each destination accepted
20 events with no gaps or extra receipts. Pre-restore events kept their
IDs. Subsequent sends used the new stream epoch in their delivery keys.
That earlier fixture began with empty queues. This checks logical
recovery, not a signed release image or power-loss durability.

### Browser exercises

For the [browser fixture](tests/access_review_browser.py), build the
[private test executable](README.md#saml-20-sign-in) with the existing
demonstration verifier. Never distribute it. Set `OE_TEST_POSTGRES` to
a disposable Docker PostgreSQL container with networking disabled,
a host bind mount at `/var/run/postgresql` and a local postgres user.
Use a short private scratch directory for `TMPDIR` and `OE_TEST_TMP`.
Python needs Playwright and cryptography. Chrome uses a virtual passkey.

```sh
python3 -B enterprise/tests/access_review_browser.py \
  --binary "$OE_TEST_TARGET/debug/openemployee" --browser "$OE_TEST_CHROME" \
  --postgres "$OE_TEST_POSTGRES" --directory "$OE_TEST_TMP"
```

Add `--drop-decision-reply --drop-suspension-reply` to lose replies
after successful commits. The exercise counts one vote and one receipt
check per interrupted decision. It also loses the second check and
verifies that the reviewer is directed to the owner before retrying.

For the repeat exercise, rebuild a separate **test-only** executable
with the public verifier returned by `installed_recovery.test_key()`
and its `KID`. Never distribute this or the demonstration build.
Use the same fresh private socket cluster and browser prerequisites:

```sh
PYTHONPATH=enterprise/tests python3 -B - <<'PY'
import os, subprocess
from installed_recovery import test_key, KID
env = dict(os.environ, OPENEMPLOYEE_ENTITLEMENT_PUBLIC_KEY=test_key(),
           OPENEMPLOYEE_ENTITLEMENT_KEY_ID=KID)
subprocess.run(["cargo","build","--locked","--offline","--manifest-path",
                "enterprise/Cargo.toml","--target-dir",env["OE_TEST_TARGET"]],
               check=True, env=env)
PY
python3 -B enterprise/tests/access_review_browser.py --repeats \
  --binary "$OE_TEST_TARGET/debug/openemployee" --browser "$OE_TEST_CHROME" \
  --postgres "$OE_TEST_POSTGRES" --directory "$OE_TEST_TMP"
```

The longer local fixture checks both automatic opening and explicit owner
stop. It moves one future schedule in the isolated database and waits
for the two API processes to produce exactly one new batch, with no
admin visit. It checks visible reminders, earlier decisions and an
unaffected current cycle after stopping repeats. This is a simulated
interval boundary, not a multi-week production observation.

At `e5b0c438` two API processes shared the fixture database. Chrome
checked the administrator request, personal passkey decision, a matching
saved deadline, immediate loss of team creation on the same employee
session after suspension, and sign-out. The reviewer panel fit 320,
375 and 1360 CSS pixels. This does not qualify a hardware passkey or a
live IdP. An earlier system Playwright driver failed to start; the SSD
tooling worked. The first reviewer locator timed out; the final test uses
the accessible combobox name. The initial and updated layouts passed.
Private evidence: `w46-review-646707a-dec14/checks.sha256`, 15 entries,
SHA-256 `b282780cd77cfb0f782e46a6f3a323a708ee40634cd0acb40102bfbcc345341c`.
