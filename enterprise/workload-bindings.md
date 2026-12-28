# Review a proposed Entra workload identity

Use the Enterprise desk or API to record exactly which Microsoft Teams channel a
named AI employee would be allowed to look up. It covers **local registration
review only**. No request contacts Microsoft or an issuer. A reviewed record
cannot activate a provider, issue credentials or authorize a worker action.

**Before staging:** The Enterprise executor will hold this employee's
Teams and `chat.channel.read` lookups instead of using a stored credential.
This starts when the first registration is staged, including a request
approved before staging. Withdrawal and license renewal do not restore
the stored-credential path. A worker without any registration history
keeps the ordinary connection. Use a dedicated test employee while
provider activation is unavailable.

## Before you start

Sign in as a company administrator. Use a team-scoped `teams` preset
connection with its default Graph endpoint and no stored credential.
Configure the [Teams tenant and bot](../deploy/connectors.md#teams-intake).
The proposed workload application must be separate from that bot. A
guided intake-only receiver has no Graph operation and cannot be used.

The employee must already have the `chat.channel.read` capability in its
published role and an enabled grant for exactly `TEAM_UUID/CHANNEL_ID` on
that connection. Keep the binding ID returned by `POST /api/v1/bindings`.
Read the employee ID and `control_revision` from `GET /api/v1/seats`.
Only an unpaused, released, non-replay employee is eligible.

## In the Work Desk

1. Open **Enterprise > Entra registrations**. Choose an AI employee. For
   larger directories, filter by name or role. **Refresh** checks the
   employee and their registration again.
2. For a new registration, match the Teams channel grant to its binding ID.
   Use the directory and application IDs from Entra, the exact HTTPS
   federation issuer and the time available to review it. Choose **Stage
   registration**. This saves a proposal locally.
3. Compare the team and channel IDs with the intended work. Open
   **Application and federation** to inspect the proposed application,
   issuer, worker subject, audience and Graph scope. The employee's
   single-channel grant can be narrower than Microsoft's application role.
4. The administrator who staged the proposal can choose **Review
   registration** and **Record my review**. **Back** or Escape leaves
   it pending. A reviewed registration still gives no Microsoft access.
5. To replace a stale or expired proposal, choose **Withdraw registration**.
   Check the employee and registration ID before **Confirm withdrawal**.
   This affects only the local record. If the app loses a response,
   refresh and inspect the current state before taking another action.

After a license lapse, use a **local administrator** account to open
**Enterprise > Withdraw an Entra registration**. Select the employee and
verify the registration ID. This view returns only the identifiers and
digest needed to withdraw, without exposing the earlier channel or issuer.
It cannot create a registration or record a review.

## Stage and inspect

Send the following fields to `POST /api/v1/enterprise/workload-bindings`.
Use your own IDs. The issuer is an exact HTTPS identifier; no discovery
or signature verification takes place. Do not send keys, assertions or
provider tokens.

```json
{
  "seat_id": "SEAT_UUID",
  "expected_seat_revision": 1,
  "binding_id": "BINDING_UUID",
  "tenant_id": "TENANT_UUID",
  "client_id": "APPLICATION_UUID",
  "issuer": "https://issuer.example.test/worker",
  "minutes": 30
}
```

The review lasts 1 to 1,440 minutes, capped at the earlier of grant expiry
and the signed license cutoff. One tenant, one application per employee,
and one employee per application can have outstanding registrations.
Keep the returned `id` and `digest` for withdrawal. A licensed administrator
can recover the outstanding record with
`GET /api/v1/enterprise/workload-bindings?seat_id=SEAT_UUID`.

Review the employee name, team, role version, channel, approval requirements
and expiry in `registration`. Verify the application, issuer and exact subject
in `registration.identity`. OpenEmployee derives the subject from the company,
seat and worker principal. The proposed assertion audience is
`api://AzureADTokenExchange`. The Graph resource scope is
`https://graph.microsoft.com/.default`; it does **not** limit the application's
permissions to one channel. The proposed application role is
`Channel.ReadBasic.All`. The local grant is narrower. Neither that grant nor
this preview proves what the provider would actually issue.

## Review or withdraw

The administrator who staged the record can confirm it once by posting
the returned `digest` and the **complete, unchanged** `registration.identity`
object as `identity` to
`/api/v1/enterprise/workload-bindings/{id}/review`.
The registration becomes `reviewed`. The response still reports
`provider_use: "not_approved"` and `credential_issuance: "unavailable"`.
This is a record of the owner's review, not an independent second approver.

A changed role, pause, retirement, revoked grant, changed license term,
restore, or different credential can make a registration `stale`. Restoring a
retired worker or renewing a license does not restore a prior decision.
Do not retry a `409` against the old preview. Check the current state, then
withdraw and stage a fresh registration if appropriate.

For local withdrawal, a local company administrator can recover just the
seat ID, registration ID and digest with
`GET /api/v1/enterprise/workload-bindings/withdrawal?seat_id=SEAT_UUID`.
This limited lookup remains available after lapse; company SSO and
SSO-linked passkeys cannot use it. The administrator then posts
`{"digest":"RETURNED_DIGEST"}` to
`/api/v1/enterprise/workload-bindings/{id}/withdraw`. This works even after
license lapse. It retires only the specified registration. It does not
change existing Core grants or revoke anything at Microsoft.

## Internal workload broker

The registration desk remains a local review. The Enterprise executor
consults the registration guard before opening a stored credential. An
ambiguous or unavailable record stops the lookup. It checks again before
ordinary dispatch and after the response so a concurrent first
registration cannot silently change the identity used for the result.
Run the same executor revision on all hosts and drain older processes
before staging. The Enterprise installer projects existing and withdrawn
registrations into a read-only database view containing only employee IDs
and guarded capabilities. A current Community executor also honors this
restriction if it opens that database. It cannot issue a managed identity.
An unreadable guard stops the operation. A clean Community installation
does not require this view.

The broker's trusted Entra client interface accepts a separately
authorized Teams read for one exact team and channel. It rechecks task
authority and identity across the exchange and provider read. The
executor stores only the matching channel ID and display name. The
provider adapter keeps credentials outside the worker, model and
receipt. Only a synthetic client is exercised here. The shipped
executor has no active Microsoft issuer; affected work stays on hold.

An adapter supplies a separately verified account, application, tenant,
issuer and public verifier. Each reviewed registration has its own
generation. Different application registrations can use the same upstream
account without sharing worker grants. A rotation names the generation it
replaces, retires it locally and requires a new verifier. A replaced
registration needs fresh review and enrollment.

Before the adapter exchange the broker records a unique request ID,
generation, request hash and deadline. The signed challenge includes the
exact subject, target, audience, permission, verifier and an expiry no
later than the five-minute limit, the reviewed term or the grant. A
reply is checked again against current authority. The resulting proof
is single-use and stays in process. It does not replace the action
broker's independent review or authorize a different channel.

An interrupted exchange must not be repeated under the same request ID.
A local withdrawal immediately retires the generation. In-flight and
outstanding proofs remain possible external exposure until expiry or a
signed withdrawal confirmation from the original verifier. The adapter
can reconcile retired or withheld requests after restart, including
after license lapse. Current registration inspection includes
`lifecycle.generation` and an `unconfirmed` count only if enrollment
metadata exists. These are local records, not proof of provider access.
After a paused restore, reconcile the audit history, withdraw the stale
registration and obtain fresh approval. Merely resuming the worker or
renewing the license cannot restore an old decision.

The additive Enterprise tables store no assertion, provider token or
private signing material. Audit entries identify the registration, worker
principal, generation and request. Validate a real provider implementation
against an authorized tenant before enabling one. Real Entra application
permissions, issuance, provider withdrawal and expiry remain unverified.
