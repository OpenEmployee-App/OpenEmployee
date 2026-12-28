# Require a checked workspace host

Use this control when a browser, code job, desktop or private preview must
run on a known machine and image. The host reporter is a separate company
service. A user's [managed device](device-reviews.md), a host name and a
worker's identity cannot supply host evidence. The check does not grant
access to an application, approve a task or attest the guest.

## Configure and operate

1. Register each workspace controller with its intended name and platform.
   Choose a stable, unique machine UUID and record the independently
   approved image SHA-256. Arrange an observation service that can verify
   both the machine and the running controller. Keep its Ed25519 signing
   key outside OpenEmployee and use a different key for managed devices.
2. In **Enterprise > Company policy**, enable **Require signed workspace
   checks**. Enter the provider, tenant, verification key and one to 64
   hosts. Select the registered platform for each. Review the changed
   entries and the list of excluded hosts. A new host is excluded by
   default. Save work before publishing.
3. Publishing a policy while the check is required ends current workspace
   visits, including previews. A change to an unrelated rule also changes
   the revision the reporter must verify. Start new work only after
   **Workspace host status** shows **Eligible**. A successful refresh
   never extends a reservation. A shorter check shortens existing visits.
4. For **Offline**, restore the controller connection. For **No current
   check** or **Check expired**, arrange a fresh observation. For **Not
   allowed**, review the host list. A replacement controller needs a new
   check even on the same machine. Keep unknown effects in reconciliation.
5. For **On hold**, resolve the underlying issue and send a fresh compliant
   observation. A passkey administrator other than the current policy
   publisher must refresh the host list, inspect the current entry and
   choose **Review release**. Enter the case reference, then **Release
   hold**. If the entry has changed, review it again. After release, the
   reporter must fetch a new challenge and perform another observation.
   Neither recovery nor a software restart reopens previous visits.

The checks apply to all teams in this deployment. A stopped host keeps
its capacity reserved until the provider confirms shutdown. An attached
Windows session is released under its own lifecycle rules. Work using
only the model and approved APIs does not need a workspace.

### What the team owner can see

Open **AI employees > Computer status**. A connected controller is not proof
that the computer is available. **Host check required** means the bound
computer cannot accept new visits. Ask the company administrator to check
**Enterprise > Company policy > Workspace host status**, then refresh.
An unconfirmed shutdown or session release remains visible. An offline
controller needs its connection restored first. Refreshing does not wake
the computer, resume an old visit or release a hold.

The owner status endpoint (`GET /api/v1/workspaces/{seat}/status`) adds
`host_check_required`. While true, it suppresses the active purposes, idle
deadline and capacity wait. It does not return the host name, controller
challenge, provider observation or case details. An unassigned computer
has no bound host to check. Enterprise administrators still use the
separate inventory below to inspect and resolve specific conditions.

## Reporter contract

Publish the optional `rules.workspace_proof` with the
[versioned policy](README.md#company-policy). Provider, tenant and host
names use 1-96 ASCII letters, digits, dots, hyphens or underscores, starting
with a letter or digit. Use the 32-byte public key encoded as unpadded
base64url. Each entry in `hosts` maps a name to `machine_id` (nonzero
UUID), `backend` (`libvirt`, `windows_attached`, `windows_provisioned` or
the test-only `simulated`) and `image_sha256` (64 lowercase hex digits).
To turn the requirement off, omit it and include
`remove_workspace_proof: true` beside `expected_revision`. Omitting the
field alone from an older editor cannot remove the requirement.

Use the approved TLS origin. Paths below are relative to
`/api/v1/enterprise/posture/hosts`.

- An authenticated administrator uses `GET` to obtain the organization,
  current policy revision and controller inventory. The connection holding
  the host lock has an opaque `controller_id` challenge. Only transfer the
  relevant public binding fields to the reporter. Never give it an admin
  session. A challenge is not an assertion of health.
- Independently check the running controller, machine, platform, tenant
  and image. Do not copy the expected digest as the observed one. Report
  adverse changes directly even when no employee has the console open.
- Sign a UTF-8 JSON object containing exactly `organization`, `provider`,
  `tenant`, `policy_revision`, `host`, `controller_id`, `machine_id`,
  `backend`, `image_sha256`, `observed_at`, `expires_at` and `verdict`.
  Use RFC 3339 UTC times with subsecond precision. The observation must
  already be effective and valid for at most five minutes. Use unpadded
  base64url for the exact JSON bytes. Sign the ASCII prefix
  `openemployee-workspace-v1.` followed by that encoded payload with
  Ed25519. Send `POST /signals` with only `payload` and `signature` (the
  64-byte signature encoded the same way).
- A 204 acknowledges the observation. Only `compliant` on the expected
  image can allow work. `unknown` withdraws current access. `noncompliant`,
  `quarantined` and a signed image mismatch impose a hold. At equal
  timestamps an adverse report wins. Invalid bindings or signatures
  cannot establish trust. On 409, re-read the current binding and take
  a new observation. Never replay old evidence under a new challenge.
- If a current report expires or loses its controller while the database
  records it, the API returns 409. OpenEmployee closes existing visits,
  keeps any hold and requests a stop for a starting or running workspace.
  It cannot fall back to an earlier, longer check. A report rejected
  before admission does not by itself close existing visits.
- The separate human operation is `POST /{host}/release` with the displayed
  `revision` and a case `reference` of 1-64 ASCII letters, digits or
  `-_./`. Release changes the challenge. A 409 requires fresh review.

## Operating limits

New policy and entitlement records, a recovery review or changed restore
epoch withdraw current checks. Plan for this even when importing a future
renewal. Reimporting the identical file leaves the current check intact.
A check ends no later than the current term or the effective time of a
scheduled correction. Expiry preserves restrictions. If the evaluator
is unavailable, controlled work waits; restore service before retrying.
If the check expires between controller polls, a fresh report still
ends the previous run. The old machine must stop or the attached session
must be released before a new visit can start. A timely positive refresh
does not interrupt a running workspace or extend its existing visits.
After a controller disconnect, the gateway refuses preview access. Stop
and disk reconciliation require a working controller and provider.

The local observation log records the host, controller, revisions,
verdict, hold, observation and validity times. Its `disposition` records
the result at the end of the check:

- `accepted`: current at recording. An accepted warning or a continuing
  hold still prevents work.
- `containment_only`: the report became stale while being recorded.
  The restrictions remain and the report cannot authorize a visit or
  support a release.
- Null: a record from a writer predating this distinction. Do not infer a
  final check from that row. Upgrade all API processes.

Human inspections and release decisions use the ordinary company audit
journal. An inspection records the administrator and number of hosts
shown. A successful release also records the host, revision and case
reference locally. A refusal at the release decision records the actual
administrator without the submitted details. If remediation expires
while recording a release, the hold stays in place and only the refusal
commits. No provider observation is attributed to a human.

After a lapse in otherwise compliant evidence, a fresh signed check
records `workspace_host.renewed_after_lapse`. A renewal that loses its
controller or expires while being recorded produces
`workspace_host.renewal_withheld` instead. The actor identifies the
reporting service. Neither event confirms a physical stop. See the
[audit guide](../docs/audit-coverage.md#renewal-after-a-proof-gap).

HTTPS and Splunk HEC receive the actor, event, time, sequence, event and
stream identifiers and a null task ID. They receive no host name,
machine identifier, image, challenge, case, provider proof or signing key.

## Local verification

Use disposable PostgreSQL and the [browser fixture prerequisites](access-reviews.md#local-verification).
The browser test uses a demonstration verifier, two API processes, virtual
passkeys, two simulated controllers and disposable data. Never distribute
that executable.

```sh
cargo test --locked --manifest-path enterprise/Cargo.toml -- \
  --include-ignored api::host_proof:: controls::tests::
python3 -B enterprise/tests/host_policy_browser.py
python3 -B enterprise/tests/host_review_live_fixture.py \
  --binary "$OE_TEST_TARGET/debug/openemployee" --browser "$OE_TEST_CHROME" \
  --postgres "$OE_TEST_POSTGRES" --directory "$OE_TEST_TMP"
```

These checks do not qualify a managed fleet, a hardware root of trust,
the operating system inside the guest, physical VM isolation or an
external compliance receiver.
