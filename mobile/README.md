# OpenEmployee™ mobile Work Desk

Use the SwiftUI app on iPhone and iPad or the Compose app on Android phones
and tablets to assign, supervise and review work at one self-hosted company. The apps
connect to an existing installation. They do not run employees, collect
connector or model keys, or configure company policies.

## Connect and operate

1. Enter the company's HTTPS origin (for example, `https://work.example.org`).
   Use a trusted certificate. Paths, embedded credentials, redirects from
   signed API requests and plain HTTP are refused.
2. Compare the eight characters on the device with the Work Desk pairing
   prompt in the system browser. Sign in there with the company's usual
   method, including a passkey where configured. Confirm only the pairing
   you initiated; a sign-in link by itself is not authorization.
   If the browser stays open after approval, choose **Return to OpenEmployee**
   once. This reuses the same approval. If the option expires or the app
   reports that the connection failed, start a fresh sign-in.
3. **Work** shows assignments and their receipts. **Reviews** combines
   decisions, handoff requests and browser takeover state. Inspect the
   employee, operation, connection, destination and proposed values before
   approving or rejecting. Expand **Technical details** on iOS or **Exact
   details** on Android to check the original operation, connection ID
   and arguments. Check the change again on the confirmation screen
   before unlocking the device. Decisions requiring a separate Work Desk proof
   stay there. A handoff can be resumed only when the server offers it;
   browser control and sign-in stay in the private browser.
4. **Teams** shows the accountable employee, dependencies, active workers
   and spend. Emergency stop requires confirmation and the current run
   revision. **Search** resolves a knowledge citation on demand.
   **People** shows employee status, commitments, owners and due dates.
5. Disconnect from the account menu when finished. The session lasts at
   most 15 minutes and ends if its parent session expires or is revoked.
   After an offline disconnect, the local key is discarded immediately;
   the remote grant expires independently. End the parent session in Work
   Desk to revoke remaining access without waiting for expiry.

On connection loss, the in-memory cache contains only counts by item type
and the last read time. There is no local queue of approvals or writes.
Refresh to reconcile. If a decision was not confirmed, reopen its task and
check the current review and receipts before deciding whether to act again.
A notification, approval or sent message does not verify the final outcome.

## Assign and supervise

Use **Work → New task** to choose an employee or open **People** and
choose **Assign task** from their profile. Enter a title and instructions,
review the exact assignment and confirm with your device. The server
checks current authority, employee status, model profile and budget
configuration. Employees limited to replay cannot take free-text work.
Older servers show a read-only employee profile.

The employee profile shows permitted tasks. Reviewers with the relevant
authority can **Pause employee** or **Resume employee**. Pausing fences
active work. It does not undo external changes. Open **Teams** for an
emergency stop of a specific run.

If the assignment reply is lost, refresh **Work**. The app checks that
request without sending it again. A missing result can mean a delayed
request. Check Work before dismissing the warning or starting another
assignment. Unrelated decisions remain available when you reconnect.
A denied item does not close other permitted tasks. A confirmation
disappears when you leave its screen. If a decision was recorded but
the list could not refresh, reconnect to update the list. The offline
indicator can follow you to another section; the decision message cannot.

## Device contract

The clients use the same [fixtures](contracts/v1) and the same authority as
the browser user. The server's signed routes are additive to the existing
`/api/v1` endpoints. All three mobile endpoints use JSON POST and return
`Cache-Control: private, no-store`.

| Endpoint | Flow |
| --- | --- |
| `/api/v1/mobile/authorize` | Authenticated Work Desk accepts a 32-byte SHA-256 challenge as hexadecimal after confirmation. The one-time code lasts at most two minutes and cannot outlive its parent session. The response header `X-OE-Pairing-Lifetime-Ms` reports the remaining time at issue. |
| `/api/v1/mobile/exchange` | Device submits that code, the original 43-character random base64url verifier and a hex-encoded uncompressed P-256 public point. It receives the expiry in Unix seconds. |
| `/api/v1/mobile/request` | The code is a device handle. Every operation additionally requires a fresh signature and the still-valid parent session. |

The browser callback is `openemployee://paired?code=<uuid>&state=<challenge>`.
The challenge is SHA-256 of the ASCII verifier, rendered as lowercase hex.
The device handle in `Authorization: Bearer om_<uuid>` is not a Work Desk
bearer. For each request set `X-OE-Nonce` to a fresh UUID, `X-OE-Timestamp`
to Unix seconds and `X-OE-Signature` to the hex DER ECDSA-SHA256 signature
over `OpenEmployee mobile v1\n<device UUID>\n<nonce UUID>\n<timestamp>\n`
followed immediately by the exact body bytes. UUIDs are lowercase. The
server accepts at most 60 seconds of clock skew, 4,000 nonces per device,
eight devices per parent session, and 16 KiB per command. Signatures use
Android Keystore or Secure Enclave; the iOS simulator uses a transient key.

Read commands: `desk`, `tasks` (before), `reviews` (after), `task`, `handoff`,
`search`, `citation`, `employee` (id) and `assignment_status` (request_id,
original requester only). For `assign_task`, send a fresh UUID as
`request_id`, the `seat_id`, current `assignment_revision` as `revision`,
`title` (up to 220 UTF-8 bytes) and `instructions` (up to 8,192 bytes).
The signed request must fit in 16 KiB. For `pause_employee` or
`resume_employee`, use the employee `id` and current `control_revision`
as `revision`. Follow the corresponding capability flags; an older
directory's `can_assign` alone does not indicate mobile support.

Other mutations: `approve` and `reject` require task, proposal,
revision and digest; `verify` requires task and revision; `emergency_stop`
requires run ID and plan revision; `resume_handoff` rechecks the handoff.
`push` registers an optional route. `disconnect` revokes the device. The apps
require a device unlock for sensitive decisions. Biometric confirmation is
local user presence, not proof of authorization to the server.

Only links matching `openemployee://task/<uuid>` and
`openemployee://review/<task-uuid>` open work. They never include credentials,
arguments, an approval digest or a command. The app authenticates and reads
the linked task before showing any decision. A missing or inaccessible task
does not fall back to another item.

## Private decision alerts

Alerts are opt-in. Configure the same application identity on the device
and the corresponding provider account. The server stores the device token
encrypted under its installation credential key. Grant the delivery service
its existing database and credential-key access and supply a private rotating
provider token file (mode 0600) outside the checkout. The worker reads it at
each step. Start only the channel(s) configured for the installation:

```sh
openemployee mobile-alerts --channel apns-sandbox --token-file /run/secrets/apns-development
openemployee mobile-alerts --channel apns --token-file /run/secrets/apns-production
openemployee mobile-alerts --channel fcm --project example-project --token-file /run/secrets/fcm-access
```

Use an APNs provider JWT for the app team or an OAuth2 access token scoped to
Firebase Messaging with send permission for that project. The installer
supplies and rotates these tokens; no provider signing keys go into the app.
Use `--once` to check one device. The worker checks the first 50 currently
visible decisions, claims at most one new alert per device per 20-second
check, rechecks the device and task and contacts only the selected provider.
APNs receives the generic text and an opaque review link. FCM receives a
data-only link; the app supplies generic text. Both requests disable delayed
delivery. No titles, names, evidence, search content or approval arguments
go into the alert. Provider acceptance is not delivery proof. Lost responses
stay unconfirmed and are not replayed. The inbox is authoritative even when
push is unavailable.

### Send one selected alert

On Linux, use `--once --target-file` when a local operator has authorized
one particular event. This is a selection, never a grant, task approval or
new way to register a device. Run the existing trusted alert worker with its
normal keys. Keep the selection in a private directory outside the checkout:
use a regular file owned by the worker, mode 0600, at most 4096 bytes, no
symlinks or hard links. Do not pass its contents on the command line.

For example, a production APNs selection could have this shape (fictional data):

```json
{
  "principal_id": "00000000-0000-4000-8000-000000000101",
  "device_id": "00000000-0000-4000-8000-000000000102",
  "channel": "apns",
  "task_id": "00000000-0000-4000-8000-000000000103",
  "kind": "approve",
  "revision": 4,
  "requested_at": "2026-12-30T14:55:26.123456Z",
  "proposal_id": "00000000-0000-4000-8000-000000000104",
  "digest": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
}
```

```sh
openemployee mobile-alerts --once --channel apns \
  --target-file /run/openemployee/selected-review.json \
  --token-file /run/secrets/apns-production
```

Match the current signed-in principal and paired device to the registered
channel (`apns`, `apns_sandbox` for `--channel apns-sandbox`, or `fcm`).
Copy the exact task, kind, revision and request timestamp from its authorized
decision record. Include both proposal fields for `approve` or `reconcile`;
omit both for `verify` or `computer`. Never put a push token, a provider
credential or a task description in this file. Unknown and duplicate fields
are rejected.

If the selected event is stale, unavailable, already claimed, throttled
or no longer authorized, the worker exits nonzero with no provider request.
It never substitutes another device or decision or advances the ordinary
queue for a refused selection. A provider failure after a claim also exits
nonzero; inspect the recorded result instead of sending again. The existing
worker without a target continues to process its queue normally.

On Android, notification permission and token retrieval belong to the
sign-in that requested them. A late response cannot enroll the next
operator. If registration fails, open Account and choose **Enable private
alerts** again. A review link received offline opens after a successful
refresh, subject to the current session's access. Disconnect clears the
pending link and notification request.

## Build and qualification

See [release preparation](RELEASE.md) for native build, signing, device
checks and internal store handoff. The app name and service identifier
remain `OpenEmployee` and `app.openemployee.mobile`. OpenEmployee™ is a
trademark of MCP Capital, LLC.
