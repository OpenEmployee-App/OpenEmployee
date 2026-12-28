# Review and replace a numeric tool

Use a module for a small deterministic calculation. Each request gets a
fresh Wasm instance with no access to company systems. Choose one signed
64-bit integer or an ordered ledger of up to 256 amounts. The result is
one signed 64-bit integer. The runner accepts an import-free
binary up to 1 MiB with no start function, at most 8 MiB of memory, 1,024
table elements and 100,000 units of interpreter fuel per request. It exposes
no network, shell, files or credentials. A result cannot authorize a write.

## Run the contributor example

Use a disposable PostgreSQL cluster with a test account allowed to create
databases. Set `DATABASE_URL` to that cluster and run from the checkout:

```sh
cargo test --locked -p openemployee --lib modules:: -- --include-ignored --test-threads=1
```

The source test in `crates/app/src/modules/lifecycle.rs` uses
the real HTTP handlers over loopback, a private temporary blob directory
and generated modules. It changes a calculation from adding one to doubling,
then revokes the replacement and rolls back. No app account, model, package
installer or external endpoint is needed. The ledger case in
`crates/app/src/modules/ledger.rs` uses the same bytes in two roles and
checks that a scalar approval never transfers to a ledger.

## Stage and review

Use the authenticated `/api/v1` endpoints below. Enable the private artifact
store on the API service. In a copy of the [billing fixture](../fixtures/roles/billing.json),
append `compute.transform` to the role's `capabilities`. Add this declaration
to `tool_modules`:

```json
{
  "name": "quantity",
  "sha256": "c2eb39034bf9f04d7d2c694c83a17b545abfa82dc5716017c50339fe06745d9c",
  "capabilities": ["compute.transform"]
}
```

The digest is for the example's 46 **binary bytes**, shown here in hex:

```text
0061736d0100000001060160017e017e03020100070d01097472616e73666f726d00000a09010700200042017c0b
```

1. Publish the manifest with `POST /roles`. This stores data only. Keep the
   returned **role digest**. It covers the entire pack, including the name,
   module digest and capability list. Publishing a role does not upload code.
2. As a company administrator, send the raw bytes, not the hex text, to
   `POST /modules?role=billing&role_digest=ROLE_DIGEST&name=quantity`.
   Staging validates the binary without running it. Compare the response's
   `release` and `sha256` against the reviewed pack and the independently
   computed digest of the bytes. Repeating this upload preserves any prior
   approval or revocation.
3. Inspect `GET /roles/billing/ROLE_DIGEST`. Check both capability declarations
   and the source of the bytes. To approve, a company administrator sends
   the following to `POST /modules/approve`, substituting the role digest:

```json
{
  "release": {"role": "billing", "role_digest": "ROLE_DIGEST", "name": "quantity"},
  "expected_sha256": "c2eb39034bf9f04d7d2c694c83a17b545abfa82dc5716017c50339fe06745d9c",
  "checks": [{"input": 4, "expected": 5}, {"input": -1, "expected": 0}]
}
```

Approval is a separate action. All 1 to 32 replay checks must pass.
An incorrect result or trap returns 400. A stale digest, invalid binding
or revoked release cannot be approved. Approval of a different version
never transfers, even for identical bytes.

The staging record includes the bytes, input type, binding and runtime
limits. A successful replay has its own history entry with the case count,
digest of the replay set and resource limits. The runner checks the saved
typed cases again when selecting or pinning a release. Missing or invalid
evidence requires a new, reviewed release.

## Choose a version

For an existing seat, an authorized team owner or administrator sends
`{"expected_digest":"CURRENT_ROLE_DIGEST","digest":"NEW_ROLE_DIGEST"}`
to `POST /seats/{seat}/role`. Use **role** digests for both values. Wait
for a safe checkpoint with no active lease or unsettled work. Normal company
release controls and autonomous role replay requirements still apply.

A reviewer of a task on that seat can send `{"name":"quantity","input":4}`
to `POST /tasks/{task}/transform`. The example returns `value: 5` and the
module digest. The service checks the current release and permissions again
before returning the result. This calculation does not close the task.

## Total charges in a ledger

The [billing example](../fixtures/roles/ledger-charges.wat) counts charges
as positive amounts and excludes credits. It answers "How much did we
charge?" rather than reporting the net balance. Use one currency and the
same minor unit for every row, such as cents. Send integer JSON values
from a client that preserves 64-bit integers.

Declare this module in the role and include `compute.transform` in the role
capabilities. Omitting `input` means a single integer and preserves old role
digests. Changing the input kind requires a new role digest, staging and
approval, even if the Wasm bytes are identical.

```json
{
  "name": "charges",
  "input": "ledger_sum_v1",
  "sha256": "6f486848139caac2c881f2a42635f5f126b12338b8cd0c6f1dadc3d5544d7ad0",
  "capabilities": ["compute.transform"]
}
```

Publish and stage as above with `name=charges`. The example's 51 binary
bytes are shown in hex here. Verify the staged digest, the role digest and
`input: ledger_sum_v1` before approving.

```text
0061736d0100000001060160017e017e03020100070d01097472616e73666f726d00000a0e010c002000420020004200551b0b
```

Use synthetic cases in `POST /modules/approve`. The service saves these
inputs and expected results with the release. Every case must match its
declared kind.

```json
{
  "release": {"role": "billing", "role_digest": "ROLE_DIGEST", "name": "charges"},
  "expected_sha256": "6f486848139caac2c881f2a42635f5f126b12338b8cd0c6f1dadc3d5544d7ad0",
  "checks": [
    {"input": {"amounts_minor": [1250, -900, 150]}, "expected": 1400},
    {"input": {"amounts_minor": [-1, 0]}, "expected": 0}
  ]
}
```

After pinning the role, a task reviewer invokes
`POST /tasks/{task}/transform` with the exact role digest:

```json
{
  "name": "charges",
  "expected_role_digest": "ROLE_DIGEST",
  "input": {"amounts_minor": [200, -125, 75]}
}
```

The result is `275` and the module SHA-256. If the role has changed, review
the current release before retrying. A ledger requires 1 to 256 explicit
amounts. The module receives only the selected numbers. It cannot open
files, query a ledger or move funds.

The runner calls the same `transform(i64) -> i64` export once per row in
order, using one instance and one fuel budget for the entire batch. A
module may retain internal state between rows but not between requests or
replay cases. The runner checks each addition of an output to the running
total. Overflow, a trap or exhaustion rejects the entire calculation,
even if a later row would bring the total back into range. Review the
module's own arithmetic separately; Wasm integer operations can wrap.

See `ModuleRelease`, `ModuleApproval`, `TransformInvocation` and
`TransformResult` in the [runtime contracts](../schemas/runtime-v1.json).

### Use a specific task file

For a reviewed `ledger_sum_v1` calculation, a task reviewer can select
one existing revision instead of entering amounts. Use the file list at
`GET /tasks/{task}/files`. Select the revision's `id` and `sha256`, not
the parent `artifact_id`, file name or link. The file must be UTF-8 JSON
of at most 8,192 bytes, for example `{"amounts_minor":[200,-125,75]}`.
The same 1 to 256 integer limit applies. No paths, extra fields or
additional data sources are accepted.

Send this request to `POST /tasks/{task}/transform` using the reviewed role
digest and the selected revision's actual ID and hash:

```json
{
  "name": "charges",
  "expected_role_digest": "ROLE_DIGEST",
  "input": {
    "artifact": {
      "revision_id": "859bcef9-87d2-4f82-b497-cca0774e754d",
      "expected_sha256": "FILE_SHA256"
    }
  }
}
```

The top-level response `sha256` identifies the Wasm bytes. The additional
`artifact.revision_id` and `artifact.sha256` identify the file that was
used. A newer revision never replaces the selection. If the file expires,
the audience changes, access is withdrawn or the bytes no longer match,
review the selection again. A reviewer cannot use another task's file,
even when they can download both. Replay examples remain inline so
approving a module never reads a task file.

For a successful file calculation, task history records the reviewing
actor, task revision, seat, role and module digests, and file revision,
size and digest. It does not copy the amounts or the calculated value.
The result is returned to the reviewer without publishing a file or
completing the task.

## Require a transform for one task

Use this when a particular task depends on the availability of a reviewed
calculation. For example, the invoice check may require `charges` while
another task on the same employee simply requests a missing document.
Running a calculation, publishing a role or mentioning a tool in task text
never creates this requirement.

1. As a current task reviewer, read `GET /tasks/{task}/transform-requirements`.
   Check the current task, seat, policy and role. Verify the module digest
   against the reviewed release.
2. At a safe checkpoint, send those exact values with the module name and
   SHA-256 to `POST /tasks/{task}/transform-requirements`. A successful
   response returns the new review ID. This records an availability
   requirement only. It does not invoke Wasm, open a file, share a result,
   or approve a business action.

```json
{
  "revision": 1,
  "seat_id": "8c828cc7-cf6c-47da-a228-d3edef314794",
  "policy_revision": 2,
  "company_revision": 0,
  "role_digest": "ROLE_DIGEST",
  "name": "charges",
  "sha256": "6f486848139caac2c881f2a42635f5f126b12338b8cd0c6f1dadc3d5544d7ad0"
}
```

The GET response lists active requirements and a `blocked_by` reason.
The queue skips blocked tasks. A withdrawal during a run blocks the next
protected action, but the system can still record receipts for effects
already dispatched. Review and dispatch include the exact requirement in
the approval digest. An outstanding proposal needs a new approval after
a change. Ordinary timers and deliberate waits remain in place.

For a revised or transferred task, a new policy, a changed grant, or a
restored backup, inspect the current context before continuing. If the
module was revoked, first pin an approved role providing the same module
name. Submit the current values again with `"replaces": "CURRENT_REVIEW_ID"`.
The old review stays in history. Returning to identical code does not revive
it. An unavailable requirement cannot be silently removed or satisfied by
changing a task description.

**Upgrade to schema 167:** drain old API replicas and executors before
using this feature. An older executor does not know how to enforce these
requirements. Migration 167 adds no dependencies to existing tasks.
Restore preserves the exact bindings on hold. A local recovery administrator can review them
after validating permissions and resuming the affected employee. No
third-party service or VM is required for the typed transform path.

## Replace, revoke or recover

- For different bytes, publish an updated pack, then stage, replay and
  approve that exact release. A failed replacement leaves the existing
  version usable. Pin the new version explicitly when it is ready.
- To revoke, send just the three fields of the `release` object to
  `POST /modules/revoke` as an administrator. Revocation blocks use of
  that binding on every seat that references it. It does not silently
  choose another version or reverse previous effects. Queued tasks with
  that explicit requirement remain on hold. Other tasks can continue.
- To roll back, pin a previously approved, unrevoked role digest using the
  current role digest as `expected_digest`. Every module in the destination
  must be usable. Re-uploading bytes cannot undo revocation.
- Older packs with omitted, empty or duplicate module capabilities remain
  readable. Even a previously approved transform with such a binding is
  blocked. Export the pack, set the module list to exactly
  `["compute.transform"]`, confirm the role includes it, and publish a
  corrected version. Stage and approve the reviewed bytes again before
  pinning. Do not edit saved approvals or grant the seat broader powers.
