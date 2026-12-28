# Require a managed device for selected approvals

For a sensitive action, such as creating a calendar event, a company can
require a review from a managed device. This is an extra condition on a
person's existing permission to review. It does not enroll their device,
assign them a job or grant access to another application.

1. Arrange a signed observation service with the organization's endpoint
   administrator. Choose an opaque provider and tenant identifier and a
   dedicated Ed25519 public key. Keep the signing key at the provider.
   Use separate keys for separate trust purposes.
2. Open **Enterprise > Company policy**. Enter the action under **Require
   review**. Under **Require a managed device**, enter the same action,
   the identifiers and the public verification key (unpadded base64url).
   Review the exact change. Publishing invalidates earlier approvals.
3. The authorized reviewer signs in with a passkey and opens the task in
   Work Desk. **Check this device** shows the current status and, if still
   waiting, a reference for that sign-in. Finish the company device check
   and check again. Inspect the exact action before approving. Slack and
   Teams show a link to the work page instead of a chat approval.
4. If the device is held, address the cause first. A different administrator
   signed in with a passkey opens **Company policy > Devices on hold**.
   After a fresh compliant observation, inspect the device reference and
   time, provide a case reference and choose **Release hold**. Refresh if
   the evidence changed. After release, the reviewer opens **Check this
   device** again and uses the new reference. A fresh provider check and
   a new approval are both required.

The company controls API accepts an optional `rules.review_proof` object.
Its `capabilities` must be a nonempty subset of `rules.require_review`.
Use `provider`, `tenant` and `public_key` as described above. To remove
the whole condition, omit it and send `remove_review_proof: true` next
to the expected revision. An older editor omitting the field alone cannot
remove the rule. A denied capability stays denied.

## Where to review an action

| Surface | Ordinary review | Review requires a managed device |
| --- | --- | --- |
| Work Desk | Inspect the action, then approve. | Check this sign-in's device, then approve the exact action. |
| Approval API | An authorized reviewer can submit the exact current digest. | The same approval endpoint requires a currently verified passkey session. Another sign-in cannot use its evidence. |
| [Terminal](../deploy/README.md) | Inspect with `openemployee review`. Add `--approve DIGEST` for an explicit decision. | Follow the Work Desk link. The terminal does not display the protected proposal or submit a decision. |
| Slack and Teams | When enabled, an authorized recipient can approve the exact action in a current card. | Follow the Work Desk link. An older approval button cannot substitute for a device check. |
| Background worker | Uses an existing approval while valid. | Checks the same approval and evidence before dispatch. A host label, a different device or fresh evidence after a hold cannot revive it. |

This table covers proposal approvals, not all chat commands. Other chat
providers do not offer this managed review flow. A linked task opens only
for someone with access. A case reference explains a hold release; it is
not an exception to policy. Missing evidence leaves protected work waiting.
Other actions keep their normal review requirements even if the device
service is unavailable. An expired entitlement cannot supply a check.
After renewal, obtain a new reference, current proof and a new decision.

## Observation contract

Use the company's approved TLS origin. All paths below are relative to
`/api/v1/enterprise/posture`. A successful check is short-lived and tied
to a particular application session.

- A passkey-authenticated `POST` to the base path returns `organization`,
  `provider`, `tenant`, `policy_revision`, `actor`, `challenge`, `valid_until`
  and `on_hold`. Only that sign-in gets the reference. Do not send the
  session credential to the observation service.
- The service must independently verify the employee, that the observed
  device belongs to this sign-in, and current compliance. A reference or
  a user's statement is insufficient. Use an opaque stable UUID for the
  device within this provider and tenant. Authenticate the reporter by
  its signature, not by a browser header. The service must deliver adverse
  changes directly without depending on an employee to relay them.
- `POST /signals` accepts JSON with `payload` and `signature` only.
  Encode the exact UTF-8 JSON bytes using unpadded base64url. Sign the
  ASCII string `openemployee-posture-v1.` followed by the encoded payload
  with the configured Ed25519 key. Encode the 64-byte signature the same
  way. The payload contains the six binding fields above through
  `challenge`, plus `device`, `observed_at`, `expires_at` and `verdict`.
  Times are RFC 3339 UTC. Observations must already be effective, unexpired
  and valid for at most five minutes from observation. Use precise timestamps.
- `compliant` requires an exact actor and challenge. A device-wide
  `noncompliant`, `quarantined` or `unknown` report can omit both. Unknown
  invalidates earlier proof; the two adverse reports also impose a persistent
  hold. At equal timestamps, a negative wins. Older observations and
  duplicates cannot reset a decision. A fresh check for a sign-in replaces
  the old one and requires fresh approval. Don't refresh that check between
  approval and dispatch.
- Accepted signals return 204. A rejected signature or wrong organization
  cannot establish proof. On a conflict, check the current policy and
  request a fresh observation. Never fall back to a different source.
- Administrators page through `GET /holds` using the returned `next` as
  `after`. Release with `POST /holds/{id}/release` and the displayed
  `revision` and `reference` (one to 64 letters, digits or `-_./`).
  A reviewer associated with the device cannot release it.
  The passkey sign-in that reported the remediation must remain active.
  If it ends before the release, sign in again, obtain a fresh check and
  have the independent administrator review the updated entry.
- Release replaces the check reference for each sign-in already associated
  with that device. A compliant observation must be made strictly after
  release, even for a sign-in reporting its device for the first time.
  A queued warning can still impose a new hold if it is newer than the
  last accepted observation. The ordinary tie rules still apply.

## Limits and recovery

The broker evaluates the saved condition at approval, preparation and
write recheck. The review cannot outlive its evidence or the sign-in.
Without a current check the action waits; an already attempted effect
still follows reconciliation. A hold does not cancel an external write.
If two sign-ins use the same managed device, a shorter device observation
can end both checks. Once that observation expires, a later positive report
applies only to the sign-in it verifies. The other reviewer must check
again and approve the exact action again. An ordinary lapse is not an
adverse report and does not create an administrative hold.

Policy changes, a restored audit epoch or an entitlement change invalidate
prior proof. A future renewal imported early can require a fresh check.
If a scheduled license correction takes effect sooner than the current
term would end, the device proof ends at that earlier time. After restore,
wait for audit reconciliation. Use **Check this device** to get the new
reference and have the provider make a new observation. Replaying a
delayed success does not restore approval.
The first upgrade from a version without a release timestamp also requires
a fresh check. Holds and device ownership survive that upgrade. Starting
another application process does not reset those checks.

## Audit evidence

The provider observation ledger records the internal device reference,
revision, policy, observation and receipt times, verdict and hold status.
A signed observation is a provider report, including when it places a
device on hold. It does not create a human review event. The device UUID
is hashed with the provider and tenant. OpenEmployee does not retain device
inventory, location, raw signed envelopes or provider credentials.

The Enterprise installer adds a nullable `disposition` to
`oe_review_observations`. Upgrade every API replica before treating the
ledger as a complete account of late reports. A null value means an older
writer did not record the outcome. Reinstalling never guesses one.

- `accepted`: current when recorded. An adverse verdict still imposes a
  hold. A compliant verdict cannot lift an existing hold by itself.
- `containment_only`: received within its signed time window but expired
  while being recorded. The provider receives 409. The previous longer
  check cannot be used, and a new observation is required for each sign-in
  before a protected approval. Any hold still needs independent release.

An already expired or future-dated report cannot replace the current
observation. After restore, reconcile the installation and request fresh
evidence. Historical ledger records are not reusable checks.

After a lapse in otherwise compliant evidence, `posture.renewed_after_lapse`
records the signed source's new check. A renewal that expires during
recording produces `posture.renewal_withheld` instead. Neither event names
the employee, approves work or releases a hold. See the
[audit guide](../docs/audit-coverage.md#renewal-after-a-proof-gap) for
source identity, retries and the upgrade boundary.

Company audit records identify the administrator who performed each action:

- `admin.device_holds_inspected`: local history counts the holds shown on
  that page.
- `posture.released`: local history includes the internal device ID,
  displayed revision and case reference. The release and its evidence
  commit together.
- `posture.release_denied`: a refused decision, such as self-release,
  stale revision or expired device proof. The response is 409. Local
  history omits the submitted device, revision and case reference.
  Malformed requests, failed authentication, non-administrators and
  unavailable entitlements do not count as review decisions.

If the release cannot record its evidence, the hold remains in place.
Refresh the list before retrying. A repeat request after a successful
release is a new refusal.
An audit delivery retry, by contrast, keeps its original delivery key.
HTTPS and Splunk HEC receive only the sequence, event ID, stream epoch,
administrator ID, null task ID, event name and timestamp in their audit
envelopes. Counts, case references and provider data stay local.

## Local verification

From the repository root, set `DATABASE_URL` to disposable PostgreSQL
with database creation rights and run:

```sh
cargo test --locked --manifest-path enterprise/Cargo.toml -- \
  --include-ignored api::posture:: api::quarantine::tests::audit::
cargo test --locked -p openemployee --test proposal_review -- --include-ignored
cargo test --locked -p openemployee --lib -- --include-ignored \
  signed_slack_approval signed_teams_event
```

The tests use synthetic signed observations, a real PostgreSQL transaction
and local TLS receivers. They exercise expiry while recording a release,
restore, retry after receiver failure, delivery restart and recovery of
a gap in the receipt sequence. They do not verify external SIEM indexing.

The [browser exercise](tests/posture_browser.py) uses the same isolated
PostgreSQL and public demonstration verifier as the
[access review exercise](access-reviews.md#local-verification). Run with
`--binary`, `--postgres`, `--directory` and optionally `--screens`.
It uses two local API processes, the compiled terminal and fixture worker,
synthetic signed observations and virtual passkeys. A second local sign-in
tries the same action while the browser has fresh proof. The chat checks
use local signed requests, not live Slack or Teams accounts. This does
not qualify an MDM or EDR connector. Workstation proof
does not establish execution-host or guest trust. Hardware validation,
provider-specific binding and outages, host attestation and controlled
exceptions need their own evidence.

For a full local backup and restore, add `--restore` to the browser command.
This mode requires a separate disposable build with key ID
`oe-restore-fixture` and the public verifier printed by
`python3 -B enterprise/tests/installed_recovery.py --public-key`. Use a
network-disabled PostgreSQL 16 container with the `openemployee` user, a
private socket directory mounted at `/var/run/postgresql`, and matching
`pg_dump` and `pg_restore` on the test host. Never distribute this build.

The check archives a held, unexecuted action and restores it into an empty
database. The local TLS forwarder returns on the same loopback port so the
restored installation uses the original passkey origin. After local
administrator recovery and audit reconciliation, the employee needs a new
invitation and check. A compliant report alone cannot lift the hold. Ending
that sign-in withdraws the proof from an open release form. The restored
seats stay paused.
