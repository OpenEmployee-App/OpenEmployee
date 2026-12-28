# Bounded business operations

These Community presets are independent of knowledge collection bindings. An
administrator registers each with `POST /api/v1/connections/preset`. Supply
`preset`, `label`, an approved `endpoint` where required, an optional `team_id`
and a customer-issued `credential` using the encrypted connector store. The
registered operations are fixed. Grant each capability separately to a role
and seat on an exact resource, optionally narrowing the permitted argument
values. A role declaration by itself grants no access. Use supervised mode
until the intended provider behavior and access are verified for your company.

Each write checks the current record, sends only the approved change, then
reads it back independently. Read-back is part of the change and returns a
narrow receipt, not the full source document. For uncertain effects, reconcile
from the task review surface. Reconciliation checks the current grant and only
performs a GET. Do not resubmit the write when the result is unknown. These
paths are tested with local HTTP and PostgreSQL fixtures, not a vendor tenant.

The worker waits for review if the provider refuses a read, rate limits
it or returns incomplete evidence. A record alongside an error, repeated
JSON fields or a different target cannot produce a receipt, even when the
last value matches. Resolve the source problem before requeuing the task.
The worker then fetches the record again, including any required identity
and schema checks.

If the worker stops during a registered read, no later check can prove
what it saw. When the original read, task, grant and operation still
match, the task waits for review. Choose **Requeue task** to request a
fresh observation. The new attempt gets its own receipt. A late reply
cannot replace it, and confirmed changes already on the task remain
recorded. If the broker cannot establish the original operation, the
task stays in reconciliation. A possible write never takes this retry
path, including a write interrupted during its verification read.

## Approval and scope

Connection registration and binding creation are company-admin operations.
The provider account needs only the upstream scopes for its listed duties;
there is no need to give the worker an OpenEmployee admin account. Upstream
application approval, tenant consent, token issuance and renewal remain with
the customer. A provider may expose broad scopes such as QuickBooks accounting
or GitLab `api`. The broker additionally checks the role, seat, target and
arguments at dispatch. Some writes include internal reads needed to check
that exact action. MediaWiki, Airtable and Zendesk public replies also
need independent read grants.
No write grant enables separate search or reads.

For example, after registering Zendesk, an administrator can send this body to
`POST /api/v1/bindings`, replacing the example team and connection IDs:

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "support.case.classify",
    "resource": "52",
    "include_children": false,
    "require_review": true,
    "arguments": {"priority": ["normal", "high"]}
  }
}
```

Select the returned binding ID when deploying the seat. This example still
requires review for each change, including the exact `updated_stamp`. Add a
separate `support.case.read` binding if the worker should fetch that timestamp
and subject. Revocation disables future use, including reconciliation through
that connection. It does not reverse a change already made upstream.

If a provider rejects a request, the worker holds the task; a matching change
made by another actor cannot turn that rejection into a receipt. Throttled
requests also wait for review. For a typed write, the Work Desk distinguishes
an access refusal from a rate limit. Check the account and its permissions
for the first. Wait for the provider's limit to reset for the second.
Neither one schedules an automatic retry. If the worker cannot confirm
the current record before sending, the desk says **No change was sent**.
Check the original record and the account's access before asking the worker
to try again. A failed check after sending is different: it needs proof
of the outcome before any further attempt. For an ambiguous timeout, gateway failure or
in-use Stripe idempotency key, the worker checks the source again by ID and
leaves unverifiable effects in reconciliation. It never blindly retries a write.

## When a record goes backwards

The broker compares a read with earlier receipts for the same seat and
task. It checks both the exact read request and verified edits to the same
record on the same connection. This includes edits confirmed during
reconciliation. For example, after an invoice moves from version 3 to 4,
a replica showing version 3 cannot verify another read, even if the last
explicit read also saw version 3.

An older or incompatible reply pauses the task and leaves every existing
receipt intact. Check the source before requeuing. A fresh read can resume
the task without repeating the edit. If the upstream record was replaced
or intentionally restored, review the changed scope with the owner.

| Record | What is compared |
| --- | --- |
| Ticket, employee, assignment, deal, issue or page with a modification timestamp | The normalized instant, including offsets. GitLab also checks the persistent issue ID. Airtable checks the creation instant. |
| QuickBooks invoice, ClickUp task | Numeric sync token or modification time in milliseconds. |
| Confluence page | Page version and, when the same review marker is still visible, its property version. |
| MediaWiki page | Same wiki and numeric page ID, nondecreasing revision and identical text digest at equal revisions. |
| Kubernetes deployment | Same UID and nondecreasing spec generation between reads. A confirmed link rules out its exact pre-edit resource version. Other resource versions are opaque. Replica counts may rise or fall. |
| Stripe PaymentIntent | Same live/test mode. A [completed or canceled intent](https://docs.stripe.com/payments/paymentintents/lifecycle) cannot return to an earlier processing state. This does not establish settlement or refund status. |
| TestRail comparison | The same two closed runs must produce the same projected evidence. |

An Airtable edit advances the modification time for its configured
transition. A different transition can watch different fields. Confluence
marker versions apply only to that property. An edit to a Personio profile
does not advance a separate employment record.

This catches a regression the worker can demonstrate. Equal timestamps do
not establish freshness, and the first observation is still subject to
the normal identity, scope and completeness checks. No second provider
call is made solely for this comparison.

## Salesforce and HubSpot

The Sales Operations Coordinator can read one opportunity, route its owner,
correct its forecast date and record an existing fulfillment acknowledgment.
Register a separate work connection, even if you already index CRM content.
The index credential and a reader's delegated access do not authorize writes.

| Preset | Base URL and target | Customer-issued permissions |
|---|---|---|
| `salesforce` | Use the organization's instance URL with a supported REST version, e.g. `https://example.my.salesforce.com/services/data/v62.0`. Target one 18-character, checksum-valid Opportunity ID starting with `006`. | OAuth API access and record sharing, Opportunity read and field visibility. For writes, add edit permission on the approved field and the upstream transfer permission required for the chosen owner. |
| `hubspot` | Default `https://api.hubapi.com/crm/v3`. Target one positive decimal deal ID, e.g. `701`. | `crm.objects.deals.read`, plus `crm.objects.deals.write` for changes. Restrict the connection to the intended account. |

The administrator grants each capability on the exact record; descendant
grants are rejected. For assignment, list approved **provider owner IDs**
in the binding. Use Salesforce User IDs (18 characters, prefix `005`) or
HubSpot owner IDs (positive decimal strings, not user IDs). For example:

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "crm.opportunity.assign",
    "resource": "701",
    "include_children": false,
    "require_review": true,
    "arguments": {"owner": ["901", "904"]}
  }
}
```

Use separate bindings for the following operations. Copy the observed
`updated_at` string exactly, including timezone and fractional seconds.
The examples are **effect arguments**, not permissions or raw HTTP payloads.

- `crm.opportunity.read` takes no arguments. Its receipt contains `id`,
  `updated_at`, `owner`, `close_date`, `date_only`, `closed`, and `won`.
  It excludes amount, discount, notes, customer identity and contact data.
  A blank HubSpot owner appears as `unassigned` and a blank date as `unset`.
- `crm.opportunity.assign` takes e.g.
  `{"owner":"901","previous_owner":"unassigned","updated_at":"2026-03-15T10:00:00Z"}`.
  The open record must still belong to the observed previous owner.
  Use the current territory register to choose the new owner. Only
  `OwnerId` or `hubspot_owner_id` changes. Check company workflows that
  send notifications or change sharing when ownership is transferred.
- `crm.forecast.update` takes e.g.
  `{"close_date":"2027-04-28","previous_close_date":"2027-04-10","updated_at":"2026-03-15T10:01:00Z"}`.
  Only an open record with the observed date can change. Supply the
  approved calendar date as `YYYY-MM-DD`. Salesforce uses `CloseDate`;
  HubSpot uses `closedate` at midnight UTC. A HubSpot timestamp with
  a time of day has `date_only: false` and requires human handling.
- `crm.order.handoff` takes e.g.
  `{"order":"SO-77","handoff":"F-81","updated_at":"2026-03-15T10:03:00Z"}`.
  The record must already be closed and won, with the exact signed order
  reference supplied by an independent business process and an empty
  acknowledgment field. Use the existing fulfillment ticket as evidence.
  This operation records the reference; it cannot sign, change the stage,
  accept an order, send to fulfillment or attest that it was fulfilled.

Only the handoff duty requires custom text fields. On Salesforce create
`OpenEmployee_Signed_Order__c` and `OpenEmployee_Handoff__c`; on HubSpot
create `openemployee_signed_order` and `openemployee_handoff`. Keep the
signed order read-only for the integration. Grant edits only to the handoff
field. References start with `SO-` and `F-` respectively, followed by a
letter or digit and then letters, digits, periods, underscores or hyphens
(ASCII, 96 characters total). A missing field does not count as empty.

The broker checks current authority again after preflight. The Salesforce
[Opportunity PATCH](https://developer.salesforce.com/docs/atlas.en-us.api_rest.meta/api_rest/dome_update_fields.htm)
uses `If-Unmodified-Since` at HTTP-date precision as well as the exact local
version comparison. The [HubSpot deal update](https://developers.hubspot.com/docs/api-reference/crm-deals-v3/basic/patch-crm-v3-objects-deals-dealId)
does not provide an atomic version test. Coordinate external writers.
A stale or unchanged preflight is held. Read-back must show the exact target,
a later version and the approved value in an eligible state. A lost response
with inconclusive proof stays in reconciliation; use the review page for a
fresh GET. If the grant was revoked, resolve access before attempting recovery.

The two broker scenarios use synthetic records, Postgres and loopback
providers. They check the observed effects, not campaign automation,
company-specific workflows, vendor tenant access or live job qualification.

## Freshdesk Support

The `freshdesk` work preset acts on a single ticket in one support group.
Register `https://TENANT.freshdesk.com/api/v2` and supply only the raw API
key of a dedicated, approved agent as `credential`. Do not paste a Basic
header, username/password pair or bearer token. The transport uses HTTP
Basic with the key as the username and `X` as the dummy password, following
[Freshdesk authentication](https://developers.freshdesk.com/api/#authentication).
Tenant roots use HTTPS; loopback roots are supported for local fixtures.
The separate Freshdesk knowledge connection cannot authorize a work action.

Use a Freshdesk agent profile with permission to [view a ticket](https://developers.freshdesk.com/api/#view_a_ticket)
in the selected group. For either write, the profile also needs
[agent lookup](https://developers.freshdesk.com/api/#view_agent) and
[ticket edit](https://developers.freshdesk.com/api/#update_ticket) rights.
The reference calls those permissions `freshdesk.tickets.view`,
`freshdesk.agents.view` and `freshdesk.tickets.edit` under OAuth. This
preset uses an API key and inherits the upstream agent profile's rights;
it does not implement OAuth enrollment or infer permissions from a key.

Grant each capability separately on `GROUP_ID/TICKET_ID`, e.g. `4/52`.
Both IDs are canonical positive decimals. The group is checked on every
ticket response because the provider URL contains only the ticket ID.
Group-wide or descendant grants are rejected. Both writes require
`require_review: true` and an explicit list of numeric responder IDs, even
on an autonomous seat. For example, replace the example IDs and send this
to `POST /api/v1/bindings`:

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "support.case.assign",
    "resource": "4/52",
    "include_children": false,
    "require_review": true,
    "arguments": {"responder_id": [38]}
  }
}
```

- `support.case.read` takes no arguments. GET `/tickets/52` returns a
  receipt containing ID, group, responder, status, priority, subject
  (up to 512 characters), `updated_at` and any `fr_due_by` and `due_by`
  timestamps. Ticket bodies, customer addresses, attachments and private
  agent profile fields are excluded.
- `support.case.assign` takes e.g.
  `{"responder_id":38,"updated_at":"2026-03-15T10:00:00Z"}`.
  An Open ticket must have an explicitly null responder. Only
  `{"responder_id":38}` is sent to PUT `/tickets/52`.
- `support.case.pending` takes e.g.
  `{"responder_id":38,"updated_at":"2026-03-15T10:01:00Z","status":3}`.
  The ticket must be Open and already assigned to that agent. The only
  change sent is `{"status":3}`. The transition uses Freshdesk's
  [standard statuses](https://developers.freshdesk.com/api/#ticket_attributes):
  Open (2) to Pending (3). No reply, reassignment, resolution, closure or
  custom status is enabled. Pending is not proof of customer resolution.

The broker checks [agent attributes](https://developers.freshdesk.com/api/#agent_attributes)
with GET `/agents/38` before either write. The returned ID must match, the
type must be `support_agent`, `contact.active` must be true (verified), and
`group_ids` must contain the granted group. The automatic routing flag
`available` does not establish identity, workload capacity or group access.
Check assignment notifications, service timers and other tenant automations
before granting either action.

Copy the last observed ticket `updated_at` exactly. The provider reference
does not document an atomic conditional update or idempotency key for this
PUT. Coordinate other writers. The broker rechecks the latest ticket and
local authority after approval. Spam, deleted tickets, wrong groups, stale
versions and existing or changed assignments stop the affected write. A
receipt requires a separate GET of the same ticket and group, a later
timestamp, the exact responder, and the expected status. Inconclusive
results, including same-second timestamps, stay in reconciliation. Use the
review page for a GET-only recheck; do not repeat an uncertain PUT.

The API reference was checked on 2026-12-12. Verification used scripted
Freshdesk v2 responses and a disposable Postgres database. Tenant-specific
permissions, notifications, service timers and live writes remain untested.

## Zendesk Support

Register `zendesk` with `https://COMPANY.zendesk.com/api/v2` and an agent OAuth
token with `tickets:read`, adding `tickets:write` only for classification
or a reviewed public reply. A public reply also needs `users:read`.

To check only the current status, grant **`support.case.status`** on a single
organization and ticket. For example, use `resource: "31/317"` for ticket
317 in organization 31, `include_children: false` and empty `arguments`.
This binding needs neither a general ticket read nor classification access.
Register a current preset and publish the updated role if the existing
connection or role predates this operation.

The worker reads `GET /tickets/317` twice. Both reads must agree on the
organization, ID, status and `updated_at`. A change, partial record or
loss of access holds the task without a verified status. A receipt contains
only those four fields. A ticket can be `solved` without being `closed`.
The update timestamp is not proof of when the ticket closed. To verify a
fix, check the customer's reply and the new result separately. This read
does not send a reply, change the ticket or verify the task's outcome.

For the following operations use the ticket ID alone, for example `52`:

- `support.case.read` returns ID, subject, status, priority and `updated_at`.
- `support.case.classify` takes `{"priority":"high","updated_stamp":"2026-03-15T10:00:00Z"}`.
  Copy the observed `updated_at` exactly. Allowed priorities are `low`, `normal`,
  `high` and `urgent`. Closed or solved tickets, stale versions and unchanged
  priorities are held. The [ticket update](https://developer.zendesk.com/api-reference/ticketing/tickets/tickets/#update-ticket)
  requests collision protection. Proof requires the same ticket, the approved
  priority and a later update timestamp. Same-timestamp results remain uncertain.

This action sends no comment and does not resolve the ticket. Review any
Zendesk automations that your company applies to priority changes.

### Post a public ticket reply

Use this operation for a short response on an **open, already public**
email or web ticket assigned to the posting agent. A public comment may
notify people through Zendesk triggers or be visible through an
organization's help center. Check those rules in the tenant first.
Do not enable this operation when the permitted audience cannot be
bounded. It never sends an internal note or sets the ticket status.

Register the current Zendesk preset at the tenant's API v2 root. Publish
the current Customer Support role, then bind both `support.case.status`
and `support.case.reply` on the **same** connection and
`organization/ticket`. Give the read empty arguments. For the reply use
this example grant with the actual IDs from the authorized tenant:

```json
{
  "connection": "00000000-0000-4000-8000-000000000002",
  "capability": "support.case.reply",
  "resource": "31/317",
  "include_children": false,
  "require_review": true,
  "arguments": {
    "workflow": [{
      "agent_id": 481,
      "requester_id": 291,
      "public_audience_verified": true
    }]
  }
}
```

On this task the worker must first check the open ticket. Its proposal
copies that exact `updated_at` into `updated_stamp`, includes the one
approved `workflow` object and supplies `body`. Use a single plain-text
paragraph up to 2,048 UTF-8 bytes. Omit placeholders, mentions, markup,
line breaks and repeated spaces. In Work Desk confirm the connection,
organization, ticket, requester, agent, version and exact text. Choose
**Approve public reply** only for a message the customer can see.

The broker checks the current agent and requester profiles, organization,
assigned agent and ticket version. Both identities must be active and
verified. Tickets with collaborators, CCs, followers, sharing agreements
or missing audience fields are held. The
[conditional ticket update](https://developer.zendesk.com/api-reference/ticketing/tickets/tickets/#update-ticket)
includes one public comment and an attempt reference in audit metadata.
It cannot supply an alternative author, recipient, attachment or status.

After a write or restart, verification reads current identities, the
[latest audit](https://developer.zendesk.com/api-reference/ticketing/tickets/ticket_audits/#list-audits-for-a-ticket),
the [latest comment](https://developer.zendesk.com/api-reference/ticketing/tickets/ticket_comments/#list-comments)
and the ticket again. The receipt records their IDs, the previous and
later timestamps, the attempt and the text digest. It confirms posting,
not email delivery, reading, or resolution. Missing proof, an edited or
superseded comment, a changed audience or a same-second update can leave
the action uncertain. Use **Check result** to inspect the original
attempt; never repeat a potentially completed reply. Check the customer's
response and the outcome independently.

Verified locally with scripted API responses. Validate the actual
tenant's scopes, custom audit metadata, concurrent updates, comment
formatting, notification rules and portal visibility before live use.

### Check a customer's reply

For a support employee with the current role, configure an approved
[dedicated Inbox](connectors.md#dedicated-mailbox-intake) on the same seat
as the ticket status grant. Choose the confirmation duty. The Inbox
receives every eligible message, not just replies on a particular case.
Each message remains a separate private task.

On an open task in the queue or waiting for follow-up, a reviewer can
expand **Customer confirmation** after a verified status check. Compare
the connection, organization, ticket and observation time with the
candidate reply. **Earlier reply** goes back one message. Candidates
arrived between task creation and the last status observation. A later
reply needs another status check. A failed check or multiple ticket
targets on one task cannot establish a current match.

Verify the sender and account independently, for example against a
customer record you can already read. A matching address, quoted ticket
number or closed status is insufficient. Use **Record confirmation**
only if the selected reply also confirms the fix. A missing sender,
missing excerpt, redaction or blocked source prevents confirmation.
The reviewer records a judgment, not the exact time Zendesk closed the
case or proof that the employee sent a reply. No task, scheduled wait,
approval, published result, outbound message or provider record changes.

`GET /api/v1/tasks/{id}/support-review` returns one private candidate.
When `older` is true, use its `message.task_id` as the `before` query
parameter. POST the reviewed message task, returned digest and both
explicit checks to the same endpoint. See `SupportReview` and
`SupportConfirmation` in the [runtime schema](../schemas/runtime-v1.json).
The server rechecks access and the latest stored observation, not the
live mailbox or ticket. It stores references, not a second copy of the
reply. A given message cannot confirm a different case. If a confirmation
is refused, choose **Review available replies**. This reloads eligible
messages without resubmitting the previous choice. A missing or unavailable
reply produces the same conflict, with no other ticket details. Read back after
a lost response; repeating the same current check returns the original
`checked_at`. A changed observation, reply or source rule needs fresh
review. Removing the Inbox also ends access to linked evidence.

## Stripe

Register `stripe` (default `https://api.stripe.com/v1`) with a restricted key
for PaymentIntents. Grant read, and write only if needed for invoice linkage.
The exact resource is a PaymentIntent ID such as `pi_23LK4w89`, never its
client secret. Configure separate connections for test and live credentials.

- `payment.intent.read` exposes ID, status, amount, received amount, currency,
  live/test mode and the existing OpenEmployee invoice reference, if any.
- `payment.intent.link` requires e.g. `{"invoice":"INV-72","amount_received":25000,"currency":"usd","livemode":false}`.
  Use Stripe minor units. The payment must have succeeded, match the exact
  approved values and have no existing `openemployee_invoice` metadata key.
  Only this key is [written](https://docs.stripe.com/api/payment_intents/update),
  with the attempt UUID as the provider idempotency key. Reserve that key for
  this integration; Stripe does not offer a conditional metadata update.

Linkage annotates the payment. It cannot create, confirm, capture, transfer or
refund money. A successful PaymentIntent is not proof that a payout settled,
or that the charge has never been refunded or disputed. Do not put private
data or credentials in invoice references.

## QuickBooks Online

Register `quickbooks` with the company-specific endpoint
`https://quickbooks.api.intuit.com/v3/company/REALM_ID` and the company OAuth
token (`com.intuit.quickbooks.accounting`). The approved connection fixes the
realm. Use the positive numeric [invoice ID](https://developer.intuit.com/app/developer/qbo/docs/api/accounting/all-entities/invoice)
as the resource, not the displayed document number.

- `accounting.invoice.read` returns ID, document number, total, open balance,
  currency if present, `SyncToken` and whether the private note is available.
  Do not infer currency when it is absent. Read receipts exclude private notes,
  line items, customer names and email addresses.
- `accounting.invoice.annotate` takes e.g. `{"sync_token":"3","reference":"OE-REMIT-72"}`.
  Provide the version from the read and an `OE-` reference, maximum 96 ASCII
  letters, digits, periods, underscores or hyphens. Existing notes are preserved.
  The sparse update writes only `PrivateNote` and passes `SyncToken` to guard
  concurrent edits. Proof requires the same invoice ID, a later version and
  the exact approved reference. Attaching a reference does not record a payment,
  change a balance, or send the invoice.

## Personio

Register `personio` (default `https://api.personio.de/v2`) with a company-issued
OAuth bearer token. The company integration owner must grant
`personio:persons:read` and limit field access in Personio. Add
`personio:persons:write` only for the specific profile operation. Keep payroll,
account provisioning, termination, access changes and personal delegation
outside these grants.

- `hr.employment.read` takes `PERSON_ID/EMPLOYMENT_ID`. The [employment](https://developer.personio.de/reference/get_v2-persons-person-id-employments-id)
  must match both IDs. Only IDs, employment start date, status and `updated_at`
  appear in the receipt; the worker does not receive salary or termination fields.
- `hr.profile.read` takes `PERSON_ID` and returns ID, status, preferred name
  and `updated_at`. This is a separate grant from reading an employment.
- `hr.profile.preferred_name` takes `PERSON_ID` and e.g.
  `{"preferred_name":"Rae","updated_at":"2026-03-15T10:00:00Z"}`. Use the
  employee-confirmed name and the exact observed version. The [profile update](https://developer.personio.de/reference/patch_v2-persons-person-id)
  changes only the preferred name of an active person. Read-back requires the
  same person, a later timestamp and the approved name. The version comparison
  is a preflight check; Personio does not guarantee an atomic conditional PATCH.
  Keep human review enabled if changes may overlap.

Person and employment IDs must be positive decimal strings or canonical UUIDs.
For example, grant employment `5005/2306b77a-35fb-4b1d-8044-3b14f7f2ca65`
separately from profile `5005`. A record with repeated JSON fields, even
within the nested person, cannot verify either read or a profile edit.
If a read is held, resolve the provider issue before requesting a retry.
An interrupted read without a receipt cannot establish what the worker saw.

## TestRail retest evidence

The Quality Assurance Specialist uses `testrail` to verify a regression
fix from two closed TestRail Cloud runs. `qa.retest.record` is a read:
the worker records its receipt inside OpenEmployee. The testers run the
tests and submit results in TestRail. The worker cannot change a result,
close a defect or authorize release.

1. Enable the [TestRail API](https://support.testrail.com/hc/en-us/articles/7077083596436-Introduction-to-the-TestRail-API).
   Use a Cloud instance supporting
   [current test states](https://support.testrail.com/hc/en-us/articles/54288720497940-TestRail-10-9-0-Default-1032)
   (10.9 or later). Register the tenant root, e.g.
   `https://example.testrail.io`, and the encrypted `email:API-key`
   credential of a dedicated reader. Restrict its TestRail role to viewing
   the intended project, runs, tests and results. Keep this connection
   separate from the knowledge connector. Allow its source in the model
   profile only where the build and defect identifiers can be disclosed.
2. Select a small regression set of 1–50 cases. Close the original run
   after reproducing the defect. Record the exact defect ID on each
   failure. Create the retest **after** the original closes, using the
   same suite, configurations and cases. Use a different tester account.
   Both runs need a version on each result identifying the tested build.
   This preset supports one tester per run and no datasets.
3. Grant exactly `project_id/suite_id/original_run_id/retest_run_id`.
   Supply a single approved `comparison`, using ascending, unique case
   and configuration IDs (up to 16 configurations, or `[]` if none).
   Build and defect IDs allow letters, digits, dots, dashes and underscores,
   start with a letter or digit, and are at most 96 characters.

Example `POST /api/v1/bindings` body. Replace the synthetic IDs. Select
the resulting binding when deploying the seat. The action arguments use
the same `comparison` object without its surrounding grant array.

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "qa.retest.record",
    "resource": "3/41/715/717",
    "include_children": false,
    "require_review": false,
    "arguments": {
      "comparison": [{
        "reader": 8,
        "original_tester": 10,
        "retest_tester": 12,
        "original_build": "run-1512",
        "fixed_build": "run-1515",
        "defect": "P-321",
        "cases": [9, 12],
        "config_ids": [36]
      }]
    }
  }
}
```

**What counts as proof.** The worker checks the active
[reader](https://support.testrail.com/hc/en-us/articles/7077978310292-Users),
system [statuses](https://support.testrail.com/hc/en-us/articles/7077935129364-Statuses)
and both [runs](https://support.testrail.com/hc/en-us/articles/7077874763156-Runs).
It joins each run's [tests](https://support.testrail.com/hc/en-us/articles/7077990441108-Tests)
to its [latest results](https://support.testrail.com/hc/en-us/articles/7077819312404-Results)
by test and case ID. At least one original case must have failed for this
exact defect. Every retest must pass without attached defects or conflicting
step results. Case snapshots must have expected text or structured steps
with expected results. A digest compares titles, references, types and
custom fields across the two runs. Run metadata and reader identity are
checked again before accepting evidence.

The receipt contains the scope, account IDs, builds, defect, per-case
digests, test and result IDs, times and outcomes. It omits tester emails,
step text and comments. This verifies what TestRail recorded. It cannot
attest which executable ran or whether the issue tracker closed a defect.

The comparison uses at most 11 GETs, each limited to 1 MiB. A missing or
partial page, changed run, wrong build, conflicting evidence or loss of
access holds the task without a receipt. Investigate the cause, respect
TestRail's cooldown on throttling and retry the held read when ready.
A new run or changed case list needs its own grant. HTTP and Postgres
fixtures cover this path; no live Cloud tenant has been qualified.

## Airtable schedule risk

Use `airtable` with the Project Coordinator to change the schedule risk of
one existing task. This preset writes a single-select risk and a unique
receipt marker together. It cannot edit a delivery date, replace the
entire row, create records or add new choices. The separate knowledge
connector's text-field grant is not an operational grant.

1. Register an Airtable access token on `https://api.airtable.com/v0`.
   Restrict it to the intended base. Use `schema.bases:read` and
   `data.records:read`, plus `data.records:write` to make a change.
   The token owner needs corresponding field access. Record their exact
   [user ID](https://airtable.com/developers/web/api/get-user-info).
   OAuth tokens report scopes; personal access tokens may report only
   the user ID. Use one dedicated writer for these records.
2. Inspect the [base schema](https://airtable.com/developers/web/api/get-base-schema).
   Use a single-line text primary field, an existing single-select risk,
   a dedicated empty single-line text marker, a Last modified time field
   including time, and a Last modified by field. Configure both computed
   fields to track the risk and marker, or all editable fields. Verify the
   editor field's tracking settings in Airtable; its schema response may
   omit them. A prior recorded edit and editor are required.
3. Grant `project.task.read` and `project.risk.update` separately on
   `BASE_ID/TABLE_ID/RECORD_ID`. Use the same single `transition` object
   in each grant. Every update requires exact human approval. Allow the
   connection as a model source for this seat to use it.

Example update grant for `POST /api/v1/bindings`. Replace the example
identifiers and names with actual values. Use the same grant for
`project.task.read`, choosing its review setting separately.

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "project.risk.update",
    "resource": "app00000000000001/tbl00000000000002/rec00000000000003",
    "include_children": false,
    "require_review": true,
    "arguments": {
      "transition": [{
        "actor": "usr00000000000001",
        "table": "Delivery",
        "title": {"id": "fld00000000000001", "name": "Project"},
        "risk": {"id": "fld00000000000002", "name": "Schedule risk"},
        "marker": {"id": "fld00000000000003", "name": "Review receipt"},
        "edited": {"id": "fld00000000000004", "name": "Last changed"},
        "editor": {"id": "fld00000000000005", "name": "Changed by"},
        "from": {"id": "sel00000000000001", "name": "On track"},
        "to": {"id": "sel00000000000002", "name": "At risk"}
      }]
    }
  }
}
```

**Read.** Pass the one approved `transition` object, without the grant
array. The worker checks the token owner and selected schema, then
[lists records](https://airtable.com/developers/web/api/list-records) on
that table with an exact `RECORD_ID()` filter and only the five approved
fields. Airtable's [single record GET](https://airtable.com/developers/web/api/get-record)
can fall back to a different table in the base. A partial list, a second
record, a different record ID, or extra fields cannot establish proof.
Read responses must fit 512,000 bytes. Only the two configured risk choices
are supported. The marker must be empty to propose a write.

**Approve.** For an eligible read, copy `proof`, `title`, `created_time`,
`previous_time`, `previous_actor` and `schema_sha256` into the update
arguments, use the same `transition`, and copy `proposed_fields` to
`fields`. The marker is `oe-risk-` followed by the verified read's
attempt UUID. The grant covers one ordered pair of options and the
dedicated marker; it never authorizes arbitrary field values. The broker
requires a matching verified read for this task, seat and revision,
checks again at dispatch, and repeats the identity, schema and record
checks. It sends a [single-record PATCH](https://airtable.com/developers/web/api/update-record)
by ID with typecasting disabled. The update response is not a receipt.

**Verify.** The independent table read must show the approved target
choice, exact marker, same record creation time and title, unchanged
schema, matching last editor and strictly later edit time. On timeout
or ambiguous result, reconcile using reads only. A denied request cannot
be credited from matching data. Never clear or reuse a marker while an
effect is unresolved. To start another transition after review, have an
authorized operator archive and clear the old marker in Airtable first.

Airtable's published PATCH contract has no atomic record version
precondition. A concurrent edit may race the final preflight; use only
where the owner accepts that risk. The fixture checks simulated drift
and lost responses. Live base permissions, rate limits, attribution and
computed-field update timing remain unqualified.

## MediaWiki text amendment

Use the Community `mediawiki` work preset to replace one exact passage
in an existing plain-text handbook page. For example, an IT Architect
can propose changing “48 hours” to “24 hours” after a service agreement
changes. The worker needs a human reviewer for each edit. There is no
automatic publication, reversal, page creation, move or bulk edit.

1. Select a nonredirect main-namespace page with a single visible
   `main` slot, content model `text` and format `text/plain`. Check its
   numeric ID and current revision in the [Action API](https://www.mediawiki.org/wiki/API:Revisions).
   Ordinary wikitext, templates, rich content and executable pages do not
   qualify. Where supported, an authorized wiki operator can prepare a
   dedicated plain-text page through Special:ChangeContentModel. The
   worker must not have permission to change the content model.
2. Register a **separate** OAuth 2 bearer for a named work account with
   read and edit rights on that page. Restrict its wiki rights independently.
   Do not reuse a knowledge, personal or Wikipedia credential. Obtain the
   exact site ID from `query.general.wikiid` and the account number and
   name from `query.userinfo` with this credential.
3. On a disposable page on the same installation, verify that
   [action=edit](https://www.mediawiki.org/wiki/API:Edit) with a stale
   `baserevid`, no `basetimestamp`, and `nocreate=1` refuses intervening
   edits by both the account itself and a different author. Check that
   the newer revision remains unchanged. Also check a rename, deletion,
   permission loss and a content-model change. Do not enable this preset
   if the wiki merges, overwrites or recreates a page, ignores a condition,
   or cannot bind the edit to the approved page. Repeat after changing the
   wiki version, extensions or proxy. The workflow flag records the
   administrator's site qualification; a fixture cannot supply it for you.
4. Register `preset: "mediawiki"` on the team, with the script directory
   (for example `https://wiki.example.org/w`) as the endpoint. Omit the
   filename, query and fragment. Bind each capability separately on
   `0/<page ID>`, without descendants. The IT Architect role declares both;
   neither is granted automatically. Use the same single workflow for each.
   Existing seats stay pinned to their published role version. Review the
   new role and both bindings before deploying or upgrading a seat.

Example `POST /api/v1/bindings` for the amendment. Register a second
binding with `capability: "knowledge.wiki.read"` for the read. Select
both binding IDs when deploying the seat.

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "knowledge.wiki.amend",
    "resource": "0/34",
    "include_children": false,
    "require_review": true,
    "arguments": {"workflow": [{
      "wiki_id": "designwiki",
      "actor_id": 91,
      "actor_name": "Handbook editor",
      "conditional_updates_verified": true
    }]}
  }
}
```

The read takes only `workflow`. It records the complete approved page
text, title, revision, wiki and page IDs and text digest on the task.
Only grant this to a team and model permitted to handle that content.
The next proposal uses that workflow, `page_title`, `revision` and
`original` from this task's receipt, plus literal `before` and `after`
strings. The old phrase must occur exactly once, including overlapping
occurrences. Both phrases must be nonblank, distinct and at most 512
UTF-8 bytes. Each page version is limited to 4,096 UTF-8 bytes. Use LF
line breaks; other controls and bidirectional formatting controls are
refused. The broker computes the final text itself.

In **Review**, compare the current and proposed text, editor, destination
and revision. Choose **Preview the full page** to see the replacement
in context. **Approve text change** approves only this proposal. The
broker rechecks the read grant, identity, title, revision and full original
before one conditional edit. It obtains a CSRF token only for that check.
The edit summary includes the OpenEmployee attempt ID, visible in wiki
history. A subsequent read must confirm that exact marker, account,
parent revision, page and complete resulting text. The receipt retains
the new revision and text digest, without another body copy.

On a conflict, read the current page and propose a new change for review.
On uncertainty, use reconciliation. It can only read, and a different
author, marker, parent or subsequent revision leaves the task unresolved.
Check the page history with the responsible operator. Do not replay the
write. The confirmed revision can reach a separately configured knowledge
collection through its ordinary permission-checked sync.

### Rehearse without a wiki

Use a disposable PostgreSQL container with networking disabled and a
private Unix socket mounted at `/var/run/postgresql`. The following
exercise uses a synthetic work account, an isolated database and a
loopback model and wiki. Run this from the matching source checkout.
Provide the test container name, a Chrome path and a fresh private
directory outside the checkout.

```sh
cargo build --locked --offline -p openemployee
python3 -B evaluation/mediawiki_amendment.py --binary target/debug/openemployee \
    --postgres "$FIXTURE_POSTGRES" --browser "$CHROME" \
    --directory "$PRIVATE_EVIDENCE" --screenshots
```

The exercise opens the actual review inbox, checks the proposed change and
full page at three widths, approves with the keyboard and verifies a single
edit and its receipt. To check refusals, stale responses and interruptions,
pass the complete application test log from the same revision:

```sh
python3 -B crates/connectors/coverage.py --job mediawiki --job-log "$BROKER_LOG"
```

The report credits only tests present in the log. These checks do not
establish a live wiki's conflict behavior.

## Notion page review

The IT Architect can move one existing design record from **Draft** to
**Ready for review**, or between another pair of explicitly selected
status options. A review status is not approval by the architecture board.
This tool cannot create records or options, update schemas, replace a page
body, change access or move a record.

1. Register `preset: "notion"` with a dedicated, workspace-owned internal
   [connection token](https://developers.notion.com/guides/connections-and-tokens/overview).
   The endpoint is `https://api.notion.com/v1`; the preset sends
   `Notion-Version: 2026-12-01`. Grant Read content, add Update content for
   writes, and explicitly share the parent database, data source and page
   with the connection. Use different credentials from general knowledge
   ingestion. Only one writer should use this dedicated bot on this page.
2. Record the bot and workspace IDs using
   [GET /users/me](https://developers.notion.com/reference/get-self).
   Inspect the [data source](https://developers.notion.com/reference/retrieve-a-data-source)
   and [status property](https://developers.notion.com/reference/property-object#status).
   Use the stable property ID exactly as returned, including any percent
   escapes. The example identifiers below are synthetic. Substitute the
   actual database, workspace, bot, option and group IDs and exact names.
3. Create two bindings on `DATA_SOURCE_UUID/PAGE_UUID`. For the read,
   change `capability` to `knowledge.page.read` and choose the desired
   review setting. The write always requires human review. Use the same
   single workflow object in both grants. Each ID other than the property
   ID is a canonical lower-case UUID.
   The model and company policies must permit the source
   `connection.<connection UUID without hyphens>` for the worker to see
   the workflow labels and read results.

Example write binding for `POST /api/v1/bindings`:

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "knowledge.page.review",
    "resource": "00000000-0000-4000-8000-000000000008/00000000-0000-4000-8000-000000000009",
    "include_children": false,
    "require_review": true,
    "arguments": {
      "workflow": [{
        "workspace_id": "00000000-0000-4000-8000-000000000001",
        "bot_id": "00000000-0000-4000-8000-000000000002",
        "database_id": "00000000-0000-4000-8000-000000000003",
        "property_id": "f%5C%5C%3Ap",
        "property_name": "Review",
        "from": {
          "id": "00000000-0000-4000-8000-000000000004",
          "name": "Draft",
          "group_id": "00000000-0000-4000-8000-000000000005",
          "group_name": "To-do"
        },
        "to": {
          "id": "00000000-0000-4000-8000-000000000006",
          "name": "Ready for review",
          "group_id": "00000000-0000-4000-8000-000000000007",
          "group_name": "In progress"
        }
      }]
    }
  }
}
```

For a read, pass the one authorized `workflow` object as the effect argument,
without the outer grant array. The receipt includes page and source IDs,
title, current status, last edit time and actor, and the SHA-256 of the
canonical status property schema. Only plain-text titles of up to 24 items
and 256 bytes are supported. The worker requests only the title and named
status property from the [page API](https://developers.notion.com/reference/retrieve-a-page).
An unrelated option, partial response, inaccessible schema or locked,
archived or trashed page cannot satisfy the read.

On a repeat read of the same task, an older observation cannot replace
the confirmed page. If the last edit time is unchanged, a different title,
editor or status on the same property also stops the read. This includes a
conflict with a previously verified update. Review the page and recheck it
after replicas agree. The earlier receipt remains available; rechecking the
page does not repeat the update. A genuinely later edit may change the status.

For a change, include the same `workflow` object, copy `page_title`,
`previous_time`, `previous_editor` and `schema_sha256` from that read,
and set `properties` to exactly the object keyed by the property ID.
The preceding step on this task must be a verified, eligible read of
the same page and workflow under the current seat policy. A supplied
page title and timestamp, or a read from another task, cannot replace it.
If an intervening step or policy edit has made it stale, read again.
After approval, the broker verifies the identity, source schema, page and
current grant again. The only [PATCH](https://developers.notion.com/reference/patch-page)
body permitted for this example is:

```json
{"properties":{"f%5C%5C%3Ap":{"status":{"id":"00000000-0000-4000-8000-000000000006"}}}}
```

Notion does not document an atomic page-version precondition. A concurrent
edit can race the preflight. Reserve this path for low-impact workflow
changes with a dedicated writer. A matching response alone is insufficient:
the independent read-back must show the same page, parent, title and
schema, the target option, the bound bot as the last editor and a strictly
later timestamp. If a write may have happened, use **Reconcile**. It only
reads. Keep the separate matching read binding for both dispatch and
reconciliation. Withdrawing just the read binding removes the pending
approval and stops subsequent provider requests. A missing, ambiguous
or same-time edit remains unresolved. Notion
does not expose an OpenEmployee attempt ID in the observed page; this
proof cannot distinguish two simultaneous identical updates by the same
bot. The 256,000-byte read limit and the narrow supported shapes apply
during recovery too. The integration has local fixtures only; live tenant
access, rate limits and edit timestamp behavior remain unqualified.

## Confluence Cloud v2

The `confluence` work preset records a reviewed comparison against one
published page. An IT Architect can mark a design document as aligned
or needing revision and attach a non-sensitive reference. It never edits
the page body, title, hierarchy, ownership, restrictions or draft.
Atlassian's [full page update](https://developer.atlassian.com/cloud/confluence/rest/v2/api-group-page/#api-pages-id-put)
may override a diverged draft. The [title endpoint](https://developer.atlassian.com/cloud/confluence/rest/v2/api-group-page/#api-pages-id-title-put)
does not accept a version precondition. This preset instead updates one
existing, independently versioned page property.

1. Register the [OAuth 2.0 integration](https://developer.atlassian.com/cloud/confluence/oauth-2-3lo-apps/)
   using the raw access token and
   `https://api.atlassian.com/ex/confluence/CLOUD_UUID/wiki/api/v2`.
   Pin the exact site UUID returned by Atlassian. Reading requires
   `read:page:confluence` and permission to view the page and space. Writing
   also requires `write:page:confluence` and permission to edit that page.
   A knowledge index account never substitutes for the work connection.
2. For review, have the owner [create the page property](https://developer.atlassian.com/cloud/confluence/rest/v2/api-group-content-properties/#api-pages-page-id-properties-post)
   once, outside this preset. Use the exact key and initial value
   `{"key":"openemployee.page-review.v1","value":{"result":"unreviewed"}}`.
   Record the returned property ID. Do not reuse an unrelated key. Other
   authorized apps can change [entity properties](https://developer.atlassian.com/cloud/confluence/confluence-entity-properties/);
   never store secrets, personal data, permissions or approval decisions
   there. A marker is evidence to inspect, not authority.
3. Grant `knowledge.page.read` and `knowledge.page.review` separately for
   the exact `SPACE_ID/PAGE_ID`. Require review of every property change and
   bind exactly one property ID. IDs must be positive decimal strings; no
   descendant, general content, property creation or deletion grant exists.
   Example review binding for `POST /api/v1/bindings`:

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "knowledge.page.review",
    "resource": "12/34",
    "include_children": false,
    "require_review": true,
    "arguments": {"property_id": ["87"]}
  }
}
```

[Get page by id](https://developer.atlassian.com/cloud/confluence/rest/v2/api-group-page/#api-pages-id-get)
requests the current version, storage representation and inline properties.
The action takes no arguments. Its receipt identifies the space, page,
title, published version and SHA-256 of the exact UTF-8 storage string.
Only plain text in top-level, attribute-free paragraphs and headings is
projected (up to 16 KiB storage, 1,024 XML nodes and 4 KiB extracted text).
Macros, tables, links, embedded objects and unsupported markup yield metadata
only. The whole HTTP response must fit the 60,000-byte broker limit. Only
the named property is returned, and only if its value has the expected
shape and the property list is complete and unambiguous (at most 50).
`reviewable` describes available evidence; it grants no access.

A review requires complete plain-text evidence and the marker. Copy the
observed title, version, digest, property ID, previous value and property
version. The human reviewer sees the before and after values in the action.
Use the next property version, not the next page version. Example arguments:

```json
{
  "property_id": "87",
  "page_title": "Account export",
  "previous_version": 7,
  "new_version": 8,
  "previous_review": {"result": "unreviewed"},
  "review": {
    "page_version": 11,
    "storage_sha256": "0684cc2471963dacb5a7755303465289e56ba3c38c498566c1681f769d93fbcf",
    "result": "needs_revision",
    "reference": "REV-14"
  }
}
```

The new value permits only these four fields. Use `aligned` or
`needs_revision` and a `REV-` identifier. The broker checks all observed
fields against a fresh GET, rechecks the grant and approval, then sends
only the fixed key, proposed value and incremented version to the
[page property PUT](https://developer.atlassian.com/cloud/confluence/rest/v2/api-group-content-properties/#api-pages-page-id-properties-property-id-put).
The provider versions the property separately. A page edit racing with that
PUT can leave a stale marker. A fresh page GET must still show the exact
page version, storage digest, title, space and approved marker ID, version
and value. An explicitly rejected request is held. For an uncertain result,
reconcile by GET only; no blind retry, merge, rollback or draft substitution.

Checked against the [Cloud v2 OpenAPI contract](https://dac-static.atlassian.com/cloud/confluence/openapi-v2.v3.json)
on 2026-12-12. Loopback providers and Postgres verified the local behavior.
No live Atlassian site, permissions configuration or draft workflow has
been qualified.

### Correct a confirmed Confluence review

If an AI employee recorded the wrong review, a team owner or company
administrator can open the completed task, find the verified receipt and
choose **Review a correction**. This opens a separate task for the same
AI employee. Compare the wiki, page, current marker, previous marker and
version change. Expand **Full action record** for the precise property,
page digest and original attempt. Choose **Approve correction** only if
these are the values you intend. Opening a correction does not change
Confluence. Cancel a pending correction to leave the marker as it is.

For example, a confirmed change from **Unreviewed** at property version 7
to **Needs revision / REV-14** at version 8 can be corrected to
**Unreviewed** at version 9. No page body, draft, or unrelated property
is replaced. The original review, shared result and any commitments stay
in their original task. After an independent read confirms the correction,
review its outcome in the new task.

**Enable this for a page.** Use the current Confluence work preset and
a role that declares all three capabilities. Grant
`knowledge.page.read` without a per-read approval, keep the exact
`knowledge.page.review` binding, then add a separate binding with the
same connection, resource and property ID as the review example, changing
only the capability to `knowledge.page.review.restore`. Both writes
require review. No grant is created by importing the IT Architect role.
An older connection without the operation cannot be replaced with a
different connection to inherit its receipts. Test that the site returns
the complete property and its version message before relying on recovery.

The correction is available only for a completed, directly assigned,
standalone task. Linked tracker work and tasks with separate knowledge
dependencies are outside this first rule. The original write must have
a matching successful PUT response **and** a verified independent page
read. Legacy receipts, read-only observations and changes confirmed only
after a lost response do not qualify. A previous signed-off marker must
refer to the same page revision and body digest. No other seat can inherit
the ability to correct it, even with the same external account.

Use a local administrator session or an independently signed-in team owner.
A reviewer or an administrator-issued employee session cannot authorize
a correction. The broker rechecks the worker's current role, all three
grants, the original receipt, the approving owner and the exact approval.
The worker cannot propose an arbitrary restoration through a model call.

**API.** When a receipt in `GET /api/v1/tasks/{task}` has
`can_restore_review: true`, send `{"revision": N}` with the task's current
revision to `POST /api/v1/tasks/{task}/receipts/{attempt}/restore-review`.
It returns the correction task. Reopening the same receipt returns the
same task, including after cancellation. The server derives every value;
the client cannot supply an alternate target or patch. Approve the new
task's proposal using its exact digest through the usual
`POST /api/v1/proposals/{proposal}/approve` endpoint.

**If it stops.** A mismatched page, property version, review or current
permission stops dispatch. The PUT requests only the next property version
and includes a correction-specific version message. Page and property
updates are not atomic together. If a response is lost or a change races
with the write, use **Check result** with an authorized owner account.
Recovery only reads. A coincidentally matching value without the correct
version message is insufficient. If the site omits that message or access
has changed, leave the attempt unresolved for an operator. Never resend a
possibly completed write. Cancellation, role rollback and license expiry
do not reverse an external effect.

This path was exercised with local HTTP fixtures and disposable Postgres.
It does not establish live Atlassian response or concurrency behavior.

## ClickUp

The `clickup` work preset lets a Project Coordinator inspect an ordinary
task, assign an agreed piece of work to one member, and revise that member's
task-level effort estimate. The [ClickUp v2 task API](https://developer.clickup.com/docs/tasks)
also supports date, status, priority, description, tag and relationship changes.
This preset exposes none of those writes.

Register the default `https://api.clickup.com/api/v2` root with a raw
[OAuth access token](https://developer.clickup.com/docs/authentication)
authorized by the company's intended ClickUp identity for that Workspace.
The broker adds the Bearer prefix. Personal `pk_` tokens are not accepted.
Use task read and edit access and permission to view direct task members.
Grant the integration only the required Workspaces. Authorization and renewal
remain with the operator. A separate ClickUp knowledge source grants no work
permissions. Local loopback roots are supported for offline testing.

Bind one exact `WORKSPACE_ID/LIST_ID/TASK_ID`, e.g. `321/765/9hx`. The first
two components are positive decimal strings. The last is a native ClickUp
task ID, limited here to 3-32 lowercase alphanumeric characters including
a digit. Do not send a custom task ID or URL. The resource is checked
against `team_id`, home `list.id` and `id` on every task read. No broad
Workspace or List grant is allowed.

Both writes require human review of the exact action, even for autonomous
workers. The binding must enumerate allowed assignee IDs and effort values.
The [time estimate unit](https://developer.clickup.com/docs/tasks#setting-time-estimates)
is milliseconds. This preset allows positive 15-minute steps up to eight
hours per task (900000 to 28800000). The local limit does not constitute
approval of the person's workload. Use separate bindings if different
people have different permitted estimates. Example for `POST /api/v1/bindings`:

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "project.task.assign",
    "resource": "321/765/9hx",
    "include_children": false,
    "require_review": true,
    "arguments": {"assignee": [812], "estimate_ms": [3600000, 7200000]}
  }
}
```

- `project.task.read` takes no arguments. [Get Task](https://developer.clickup.com/reference/gettask)
  returns a receipt with workspace, list, ID, name, status, status ID, update
  time, sole assignee or null, and total estimate or null. [Timestamps](https://developer.clickup.com/docs/general-time)
  and estimates may arrive as integers or decimal strings; the receipt uses
  integers. Descriptions, emails, profiles, attachments, sharing tokens and
  custom fields do not enter the receipt.
- `project.task.assign` takes e.g.
  `{"assignee":812,"estimate_ms":3600000,"status_id":"p321_Status","updated_ms":1730000000123}`.
  The task must be unassigned with the exact approved estimate already
  present. The [Update Task](https://developer.clickup.com/reference/updatetask)
  PUT includes only `{"assignees":{"add":[812],"rem":[]}}`. No current owner
  may be replaced. Assignment may notify the member; it does not establish
  acceptance or transfer an OpenEmployee commitment.
- `project.task.estimate` takes e.g.
  `{"assignee":812,"estimate_ms":7200000,"previous_estimate_ms":3600000,"status_id":"p321_Status","updated_ms":1730000004571}`.
  Require the same single current owner and exact old value. Use zero for
  `previous_estimate_ms` only when the source explicitly returns null. The
  PUT sends only `{"time_estimate":7200000}`. Use this for task totals, not
  per-assignee allocations or rollups. No time entry is created.

Only ordinary tasks (`custom_item_id: 0`) with List access, no additional
locations, no group assignees, at most one user assignee, and an active
`open` or `custom` status type are supported. Archived, done or closed tasks
are excluded. Writes require the returned permission level to be `edit` or
`create`. The broker checks the task, then [Get Task Members](https://developer.clickup.com/reference/gettaskmembers),
then the task again before rechecking local authority. The named user
must appear exactly once in the direct membership list. ClickUp does not
include inherited, Team, List, Folder or Space access in this response.
No fallback to broader member search is allowed.

The v2 update reference does not document an atomic version precondition
or idempotency key. Coordinate other writers and review any tenant-specific
automations. Confirmation requires an independent GET of the exact task
with unchanged scope and status, a later `date_updated`, the approved sole
owner and exact total estimate. If a write may have succeeded but proof is
missing, use the review page for GET-only reconciliation. Never repeat an
uncertain assignment or estimate.

Checked against ClickUp's public references on 2026-12-12. Loopback tests
use synthetic responses and Postgres. Live Workspaces, ClickApps, inherited
access and real notifications are not qualified by those fixtures.

## Asana

Register `asana` (default `https://app.asana.com/api/1.0`) with `tasks:read`,
adding `tasks:write` for [assignment](https://developers.asana.com/reference/updatetask).
Use an exact task GID, such as `301`.

- `project.task.read` returns the GID, name, subtype, completion flag,
  modification time and assignee GID if present. The connector requests
  these fields explicitly, including during verification and recovery.
- `project.task.assign` requires an administrator-approved recipient list in
  the binding, e.g. `{"arguments":{"assignee":["912"]}}`. Propose
  `{"assignee":"912","modified_at":"2026-03-15T10:00:00Z"}`. Only a currently
  unassigned, incomplete `default_task` at that observed version is eligible.
  Approvals, milestones and reassignment are excluded. Confirmation requires
  the same open ordinary task, a later `modified_at` and the exact assignee.

Asana may notify the new assignee. It has no atomic compare-and-set for this
operation. Keep the project workflow coordinated with other writers. A verified
assignment does not establish acceptance or transfer an OpenEmployee commitment.

## GitLab

Register `gitlab` with the default `https://gitlab.com/api/v4` or an approved
self-managed instance's `/api/v4` root. Use a project-scoped bearer token with
`read_api` for reads, or `api` and the upstream issue-assignment permission for
updates. No instance administrator rights are needed. The write uses the
[issue update](https://docs.gitlab.com/api/issues/#edit-an-issue) `assignee_ids`
field; use an edition supporting that field (Premium or Ultimate). Target the
numeric `PROJECT_ID/ISSUE_IID`, for example `42/9`, not a repository path.

- `development.issue.read` returns the project, issue IID and global ID, title,
  state, confidentiality, assignment IDs and `updated_at`. Descriptions,
  author profiles and assignee email are excluded.
- `development.issue.assign` requires a binding such as
  `{"arguments":{"assignee":[912]}}` with numeric GitLab user IDs. Propose
  `{"issue_id":3358,"assignee":912,"updated_at":"2026-03-15T10:00:00Z"}`.
  Only an open, unmoved, non-confidential, unassigned issue matching both
  identifiers and timestamp is eligible. Confirmation requires one assignee,
  the exact approved ID, the same issue and a newer version. The preflight
  cannot prevent a simultaneous external assignment; coordinate writers.

This operation is separate from repository access, merge, deployment and
authoritative tracker assignment. It does not move seat commitments.

## Kubernetes

Register `kubernetes` with the cluster API root and a dedicated bearer token.
Use a namespaced Role scoped to named `apps` `deployments` with `get`, plus
`patch` only if annotating. A cluster operator grants those verbs; no
cluster-admin, list, pod access, Secret access, exec or scale permission is
required. Kubernetes RBAC cannot limit a PATCH grant to one field. The preset
enforces that restriction in the broker; the cluster can separately enforce
the field restriction with its admission policy.

- `reliability.deployment.read` takes `NAMESPACE/DEPLOYMENT`, e.g. `checkout/api`.
  It returns identity, generation, version, desired replicas and observed
  rollout counts. Missing counts are unknown. The response excludes pod specs,
  environment, unrelated annotations, logs and free-form condition messages.
- `reliability.deployment.link` takes e.g. `{"uid":"d97fd341-b8f9-4e9d-94f8-fb067ece6a22","version":"178","incident":"INC-29"}`.
  Use the observed UID and `resourceVersion`. A conditional JSON merge patch
  fills the absent `openemployee.app/incident` metadata annotation with an
  `INC-` reference. Read-back checks namespace, name, original UID, changed
  version and the exact reference. A [version conflict](https://kubernetes.io/docs/reference/using-api/api-concepts/#updates-to-existing-resources)
  is held for review even when someone else has attached the same reference.

The patch omits the pod template, replica count, and service configuration.
A rollout observation is service evidence, not proof of recovery. Verify an
independent representative request before closing an incident.
