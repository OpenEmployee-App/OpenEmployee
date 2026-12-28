# Worker event hooks

Use a Community event hook to notify a service when a named worker changes
a task's status. A notification can wake a dashboard or update a queue.
It grants no permission to read the task, approve an effect, or run work.
It is not an audit feed: there is no historical backfill, administrator activity,
policy history or organization-wide export.

## Configure and operate

1. Have the receiver create an Ed25519 key pair. Obtain its 32-byte public
   key over a trusted channel. Configure a fixed HTTPS endpoint without a
   username, password, query, fragment or embedded secret. Restrict outbound
   network access on both the API and delivery worker to approved destinations.
   HTTP is accepted on loopback for local development only.
2. As a company administrator, open **Administration > Event hooks**. Choose a
   supervised or autonomous worker, select the exact event names, set the UTC
   expiration and register the URL and receiver public key. Registration
   starts paused. One hook belongs to one worker and team. Replay and shadow
   workers are ineligible.
3. Configure the receiver with the hook ID, worker ID, event list and sender
   public key shown on the page. Never trust a key supplied by an incoming
   request. Each registration has a different sender key, encrypted with the
   installation credential key. Keys, URL, event selection, worker, and
   expiration are immutable; rotate by registering and verifying a replacement,
   then revoking the old destination. Overlapping subscriptions can deliver
   separate notifications for the same task transition.
4. A company administrator or that team's human owner selects **Verify and
   activate**. The API sends a signed, one-use challenge and requires a signed
   reply from the registered receiver within 12 seconds. The API checks
   permission, revision and eligibility again before activation.
5. Enable a delivery worker with the same database and credential key as the
   API. Run `openemployee hook-delivery` or use the Compose `hooks` profile
   (`docker compose -f deploy/compose.yaml --profile hooks up -d --no-build`).
   For Helm set `hookDeliveryReplicas=1` or higher. Default deployments do
   not run this process. `openemployee hook-delivery --once` checks for one
   eligible or expired lease, then exits. A successful exit is not proof of
   receipt; inspect the delivery.
6. Return to **Event hooks** for current queue counts, the last attempt for
   each visible notification, and a signed receipt for each verified one.
   Open a failed delivery to request another attempt. Page through older
   deliveries with the same visibility rules.

Pausing cancels queued and leased notifications. The administrator can also
permanently revoke a registration, erasing its active signing seed. Restoring
a backup pauses non-revoked registrations and cancels their previous queues.
Review restored registrations against any revocations since the backup, then
explicitly activate required destinations. A pause, lost permission or
revocation cannot retract data already sent or recall a request in flight.
Stopping just the worker leaves the durable queue intact.

A worker pause, team change, pending release, mode change, disabling a
participating principal, or loss of the activating owner's membership suspends
delivery. Reinstating a person does not re-enable an old approval. Task
transfer cancels its waiting notifications. Dispatch checks the registering
administrator, activating administrator or team owner, seat, deadline and
current company restrictions on `hook.deliver` and `task.status`. Requiring
review for `hook.deliver` also blocks unattended delivery. The activating
person and worker must retain access to the task's exact knowledge. No
interactive employee session is available to an unattended delivery. Tasks
with personal delegation or explicit private source requests are excluded.
Task visibility is also checked when showing counts and attempts.

## Wire protocol

The API and worker send `POST` requests with `Content-Type: application/json`.
[The v1 schema](../schemas/event-hook-v1.json) defines the exact bodies and
allowed event names. A challenge contains version, kind, hook ID and a random
delivery ID. An event adds the worker and task IDs, task revision, per-task
sequence, event name and occurrence time. A sequence can have gaps; only
selected events are delivered. No task title, input, prompts, excerpts, file
bytes, actors, session or provider credentials are included. IDs and timing
are still business metadata. Choose a recipient authorized to receive them.

For each request:

- `Idempotency-Key` equals the body `delivery_id` (UUID).
- `X-OpenEmployee-Attempt` is a fresh UUID.
- `X-OpenEmployee-Time` is the signing time in decimal Unix seconds.
- `X-OpenEmployee-Signature` is the Ed25519 signature in lowercase hex.

Verify the original request bytes before processing. The exact signed bytes
are four ASCII fields separated by line feeds, with **no terminal newline**:

```text
openemployee:hook:v1
<unix seconds>
<attempt UUID>
<lowercase hex SHA-256 of the raw body>
```

Enforce a short clock window (the example uses 60 seconds) and validate
the schema, idempotency key, expected hook, worker and event. Never execute
a challenge as an event. For a real event atomically persist an inbox record
using the hook ID and delivery ID as the unique key. A duplicate with the
same digest must not repeat the work; sign a new receipt for its current
attempt. Reject reuse with a different digest. Acknowledge only after durable
acceptance. If your service also performs a remote write, it must separately
guarantee that write's idempotency and reconcile uncertainty.

Respond with a 2xx status and exactly one `X-OpenEmployee-Receipt` header.
Sign the same envelope with the receiver private key, changing only line one
to `openemployee:receipt:v1`. Return the 64-byte signature as 128 hex digits.
The sender ignores the response body. Only a verified signature for the
current attempt records delivery. This proves that the receiver signed
acceptance of the exact body, not that a downstream business operation ran.

## Retries and recovery

The outbox is written in the database transaction recording the original
task event. The delivery worker journals a 45-second lease before network
I/O. If it crashes, another worker can retry with the exact same body and
delivery ID but a new attempt. Requests have a 4-second connection timeout
and a 12-second total timeout; redirects, environment proxies and hidden
HTTP retries are disabled. A transport failure, HTTP 408, 425, 429, 5xx, or
unsigned/invalid 2xx response can retry up to six total attempts. Normal
delays are 5, 10, 20, 40 and 80 seconds. Other responses fail immediately.

Pending and sending notifications for a task are attempted in sequence per
hook. A failed notification does not block future changes. A manual retry
may therefore arrive out of order. Use the sequence when maintaining current
state. Manual retries are permitted only in the same active registration
revision and preserve the original ID. No attempt can deliver in a later
activation. Pause the hook before taking down a receiver if queued events
should be discarded.

## Local receiver example

Use Python 3.11+ with `cryptography>=40` and `jsonschema>=4.19`. Run from
the repository root on the same host and network namespace as the native API
and delivery worker. Use a private directory outside the repository for
`HOOK_STATE`. This loopback example is not a production web server.

```sh
python3 fixtures/hooks/receiver.py init "$HOOK_STATE/receiver.key"
```

Register that printed **public** key at `http://127.0.0.1:9151/events` for
`task.assigned`. Set `HOOK_ID`, `SEAT_ID`, `SENDER_PUBLIC` and
`RECEIVER_PUBLIC` from the paused registration. Run:

```sh
python3 fixtures/hooks/receiver.py serve \
  --key "$HOOK_STATE/receiver.key" --ledger "$HOOK_STATE/inbox.db" \
  --hook "$HOOK_ID" --seat "$SEAT_ID" --sender "$SENDER_PUBLIC" \
  --event task.assigned
```

Activate in the work desk, assign a task, and run the delivery worker.
The example stores only hook ID, delivery ID and body digest in SQLite.
Use one `--event` option per allowed event. Copy a complete verified receipt
JSON object from the work desk to `$HOOK_STATE/receipt.json`. Check both
signatures offline against the independently pinned keys:

```sh
python3 fixtures/hooks/receiver.py verify "$HOOK_STATE/receipt.json" \
  --hook "$HOOK_ID" --seat "$SEAT_ID" --sender "$SENDER_PUBLIC" \
  --receiver "$RECEIVER_PUBLIC" --event task.assigned
```

### Rehearse interrupted delivery

From a source checkout, use a disposable PostgreSQL container published
only at the specified loopback port. Put matching `pg_dump` and
`pg_restore` tools on PATH and use the receiver dependencies above.
Choose a new private directory outside the checkout.

```sh
python3 -B evaluation/event_hook_recovery.py --binary "$OE_BINARY" \
  --postgres "$OE_POSTGRES_CONTAINER" --port "$OE_POSTGRES_PORT" \
  --directory "$OE_PRIVATE_CHECK"
```

This starts the compiled API and one delivery process per attempt with
the example receiver on loopback. A lost receipt must leave one inbox
entry after retry. Pausing before acknowledgment must prevent the late
receipt from marking the event verified. The next event belongs only to
the replacement registration. A second database restores the backup
paused, keeps confirmed receipts and cancels its outstanding queue.
This checks local interoperability, not delivery to a customer endpoint.

## Authenticated API

Use an authorized human's ordinary bearer token under `/api/v1/hooks`.
`GET` returns visible registrations, the event vocabulary and administrator
flag. `POST` registers a paused destination with a client UUID `id`, `label`,
`seat_id`, `endpoint`, `receiver_key`, `events` and RFC 3339 `expires_at`.
Reusing an ID with the same registration is idempotent. A changed request
or revoked ID is rejected. `POST /{id}/activate`, `/pause` and `/revoke`
require `expected_revision`. `GET /{id}/deliveries` returns up to 50 visible
items and an optional `next_before` for the next request's `before` query
parameter. `POST /{id}/deliveries/{delivery_id}/retry` requires both
`expected_revision` (current hook revision) and `expected_attempts` (the
current attempt count). Refresh after a conflict.
