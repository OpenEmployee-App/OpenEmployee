# Windows sessions

Run a controller against the company's Windows workspace bridge. One host name
represents one provider mode. Use a real, dedicated interactive Windows session.
An attached controller can only attach and detach. A provisioned controller
requests a dedicated workspace from a pool and releases it to the company's
provisioner. The customer manages the host, Windows and Office entitlements,
session access, and the provider's lifecycle policy.

Give the controller a private file (mode `0600`) outside the checkout:

```json
{
  "host": "office-attached",
  "endpoint": "https://workspaces.example.org/openemployee/session",
  "token": "REPLACE_WITH_CONTROLLER_TOKEN",
  "allow_provisioning": false
}
```

```sh
openemployee workspace-controller --host office-attached \
  --provider windows-attached --windows-config /run/secrets/office-attached.json
```

For provisioning use a different host, `--provider windows-provisioned` and a
separate private configuration with `allow_provisioning: true`. Use a credential
granted only that host's operations. A mode/permission mismatch fails at startup.
The configuration stays on the controller. Pin a host name to the same bridge
and target namespace across restarts.

1. As company admin, `POST /api/v1/workspaces/{seat}/windows` with
   `{"host":"office-attached","target":"session-42","enabled":true}`. Use the
   dedicated session ID for attachment or a pool ID for provisioning. Targets
   are opaque IDs, never URLs or credentials. The first binding pins the host
   and target; each attached target belongs to one seat on the host.
2. An authorized owner can request a lease at `POST /api/v1/workspaces/{seat}`
   with `{"host":"office-attached","purpose":"desktop","seconds":120}`. Check
   `GET` at the same path for `running`. No lease means no initial wake. Browser,
   code and preview leases cannot start these sessions.
3. Release the lease with the workspace lease API, or let it expire. The usual
   five-minute warm window and capacity limits apply. Reposting the binding
   with `enabled:false` closes leases and requests release without waiting for
   the warm window. Removing a binding does not power off a company machine.

## Bridge contract

Accept a bearer-authenticated HTTPS `PUT` at the configured endpoint. The
controller disables redirects and sends a stable `Idempotency-Key` derived from
host, seat UUID and generation. Example body:

```json
{"version":1,"host":"office-attached","seat_id":"44c6cf54-ab57-428a-9a68-49ca7bcc2f2a","generation":1,"operation":"attach","target":"session-42"}
```

Persist the highest generation for each host/seat pair. Reject older generations
and mismatched reuse. On retry return the current result of the same operation;
never allocate a second session. A newer release must cancel a pending start.
Return `202` while transitioning. After verification return `200` with a JSON
object containing `request` (the exact request object), `dedicated: true`, and
`state: "ready"` for `attach`/`provision` or `state: "released"` for
`detach`/`release`. Keep replies below 4 KiB. The controller retains pending
transitions across failure and retries after five seconds. After restoring an
older database, reconcile outstanding sessions and generation counters with the
bridge before restarting the controller.

The HTTP fixture proves the controller contract only. No Windows machine or
Office application is included. The lifecycle contract has no screen capture,
command execution, model input, credential handoff or learning channel.

## Read-only Excel comparison

A company admin can pin one workbook comparison per Windows seat. The role must
include `workspace.desktop` and `workspace.excel.compare`. Use a supervised or
autonomous seat. A company denial or mandatory effect review blocks automatic
dispatch. Use `POST /api/v1/workspaces/{seat}/excel-comparison`:

```json
{
  "workbook": "march-ledger",
  "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "sheet": "Totals",
  "left_cell": "B42",
  "right_cell": "C42"
}
```

Supply the actual lowercase SHA-256 of the approved workbook bytes. The workbook
is a company-side alias, never a path. The sheet must be a simple identifier;
use distinct single A1 references. Replacing the comparison issues a new UUID.
`DELETE` on the same endpoint revokes the comparison. Changes invalidate queued
work. Only the UUID is offered to the model. A request holds the task and wakes
the desktop. Review the result under **Workspace evidence** on the task page.

The Windows bridge receives a `POST` at the same endpoint, with a per-job
idempotency key and this shape:

```json
{"version":1,"operation":"excel.compare","job":{
  "id":"<job UUID>","seat_id":"<seat UUID>","host":"office-attached",
  "target":"session-42","generation":1,"workbook":"march-ledger",
  "sha256":"<digest>","sheet":"Totals","left_cell":"B42","right_cell":"C42"
}}
```

Require the named seat's current, dedicated session and generation. The bridge
must use a company-approved read-only Excel flow, check the workbook bytes,
disable macros and link updates, compare the two numeric cells and close
without saving. If it cannot confirm those conditions, reject the request.
Return `200` with exactly `request` (the original object), `read_only: true`
and `matched` (boolean). Do not return cell values, captures, or credentials.
Any other reply is unconfirmed. A comparison cannot close the task. The
controller stores the status in reviewer evidence, separate from model and
learning inputs. The real desktop flow needs customer-side verification.
