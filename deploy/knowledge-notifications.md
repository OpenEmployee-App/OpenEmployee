# Change notifications for indexed sources

Use an authenticated relay to wake the knowledge poller when a provider changes.
Scheduled scans still run if the relay is offline. Each delivery is a hint
about one synchronized collection. It cannot create a task, import content,
grant access, change a reply destination or establish that a record was deleted.

This is **OpenEmployee's relay protocol**. A vendor's raw webhook cannot be
sent directly to it. Run the relay in the company's trusted environment,
verify the original provider's transport, tenant and subscription there, then
map the event to one or more already selected collections. Use a distinct,
stable delivery ID for each affected collection. If only the scope of an
access change is known, notify every selected collection in that scope.
Do not turn a document's contents or an unverified event into a notification.

## Register

Run `openemployee knowledge-poller` with the same database and credential
key as the API. As the administrator who owns the connection, select a
collection with **Index with read-back**. Open **Knowledge > Connected
sources > Change notifications**, enter the source ID for this relay
(e.g. the provider's tenant or repository ID) and a fresh random signing
key. Store the key in the relay's secret store. **Enable notifications**
returns a destination for this exact connection and subscription. Use the
installation's HTTPS origin; verify the public hostname if using a proxy.

The management endpoint is
`/api/v1/knowledge/sources/{connection}/notifications`. Use your local
bearer session for management requests:

- GET returns `revision`, `source`, `subscription` and `last_received_at`.
  The latter three are null when disabled. No secret is returned.
- PUT accepts `{"revision":0,"source":"repo-123","secret":"..."}`.
  Supply the actual revision from GET and a separate 32-512 character
  printable ASCII secret. For example, generate 32 random bytes and use
  their 64-character hex representation as the **literal** key. Never use
  an app credential as the signing key. PUT returns the new status.
- Rotate with PUT using the latest revision. Replace **both** the signing
  key and subscription URL in the relay. Stale registrations stop working
  immediately. A revision conflict returns 409: fetch the current settings
  before deciding whether to replace them.
- DELETE with `?revision={revision}` disarms the receiver. Pending work
  and safety holds persist. Disconnecting a source also disarms it.

Only synchronized, read-back capable providers are eligible. A live-only
or locally published collection cannot receive a notification. This endpoint
does not enable otherwise unsupported indexing.

## Sign a delivery

POST to the management path with `/{subscription}` appended. Do not send
a human session or app token. The maximum body is 8192 bytes. Use JSON with
only the following keys:

```json
{"provider":"github.issues","source":"repo-123","collection":"issues","delivery":"event-729:issues","kind":"permissions_changed"}
```

Use the manifest's exact provider, the registered relay source, and the
collection's external ID (not its OpenEmployee UUID). Delivery IDs must be
nonempty, up to 256 bytes and unique within that source and connection.
All identifiers are case sensitive. Send one of:

- `changed`: schedule a fresh traversal. A scan already in progress keeps
  its cursor. New hints during that scan share one follow-up traversal.
- `withdrawn`: an item may have disappeared or become inaccessible.
- `permissions_changed`: readers, groups or visibility may have changed.
  Use this for an ambiguous access event. Both urgent kinds immediately hold
  the whole selection; a document ID alone cannot establish who lost access.

Sign the exact body bytes using HMAC-SHA256. The prefix contains the version,
canonical lowercase hyphenated UUIDs and decimal Unix seconds, each followed
by a single LF. No URL, leading whitespace or extra newline is included.
For example, a relay using Python's standard library can construct a request:

```python
import hashlib, hmac, json, time
from urllib.request import Request

def delivery(origin, connection, subscription, signing_key, event):
    timestamp = str(int(time.time()))
    prefix = f"oe-knowledge-v1\n{connection}\n{subscription}\n{timestamp}\n"
    raw = json.dumps(event, separators=(",", ":")).encode("utf-8")
    tag = hmac.new(signing_key.encode("ascii"), prefix.encode("ascii") + raw,
                   hashlib.sha256).hexdigest()
    path = f"/api/v1/knowledge/sources/{connection}/notifications/{subscription}"
    return Request(origin + path, data=raw, method="POST", headers={
        "Content-Type": "application/json",
        "X-OpenEmployee-Timestamp": timestamp,
        "X-OpenEmployee-Signature": tag,
    })
```

Use only the configured OpenEmployee origin. Send the returned request without
redirects. Supply each signature header once. Timestamps more than five
minutes from the receiver's clock fail authentication. Re-sign retries with
the current time and the **same** delivery ID and fields.

| Response | Meaning |
|---|---|
| 204 | Refresh request and delivery receipt committed, or an exact duplicate. The scan runs separately. |
| 401 | Invalid signature, clock, subscription, source, provider or collection. Check registration and routing. |
| 409 | The same source delivery ID was reused with different fields. Reconcile the relay's event mapping. |
| 413 / 422 | Oversized or invalid event. Send only the five fields above. |
| 503 / timeout | Keep the event in the relay and retry with backoff. |

The receipt ledger stores hashes, sequence and time. It retains at most
20,000 deliveries per connection. Entries expire after seven days and are
pruned on new deliveries. Rotation with the same relay source preserves
deduplication. A late, freshly signed replay after eviction may schedule
another scan. It still cannot insert content or execute a business action.

## Recovery and verification

In **Knowledge > Connected sources**, choose the connection and compare
the collection's external ID with the source app. The collection owner
can open **Sync status** there or **Source access and status** on the
selected collection. **Refresh status** reads saved metadata only. It
does not contact the source, read document text or start a scan.

**Indexed items** counts the records currently in the index, including
those still awaiting recheck during a partial scan. A record that has
not appeared yet may simply be on a later page. **Currently marked
removed** counts retained removal markers, not all historical deletions.
Neither number measures the upstream total or how many records the
connector excludes. Compare the selected scope with the original app.
The failed-attempt count resets on a successful batch and stops at 20.

**Last failure** is the time of the latest failed attempt. When the
connector was rechecking one previously indexed record, expand **Item
reference** to compare the same local record across retries. The reference
is an OpenEmployee ID, not a source link or permission to read that item.
A collection or page error need not have a reference. A failed recheck
does not establish deletion. The owner-only status fields `failed_at` and
`failed_object_id` clear after a successful batch, a fresh scan or restore.

For [synchronized Notion pages](notion.md#check-skipped-blocks), expand
the separate skipped-block count to check why some returned blocks did
not enter the index. Other connectors report **not measured**. A null
`skip_progress` or `skip_completed` in the status response is not zero.

**Pause sync** retains a saved position. Resume explicitly when ready.
During a rate limit, the provider's retry window survives both actions.
Review **Start a fresh scan** before discarding a position. After an
interrupted change, check the current status before trying again.

For the same owner-only metadata use GET
`/api/v1/knowledge/collections/{collection_uuid}/sync`. Read `refresh_pending`
(`none`, `ordinary` or `urgent`), `active`, `due_at`, `paused`, and
`refresh_required` together. A pending hint is consumed on a first-page
claim; a crash leaves the scan recoverable after lease expiry. Notifications
cannot resume a paused source or shorten a provider retry window. They
schedule at most one new traversal per collection every 30 seconds.
Without hints, a successful scan schedules the next one after 15 minutes.

On the first urgent notice, OpenEmployee invalidates the old lease, cursor,
reader proofs, outstanding delegations and generation-bound evidence. Access
remains held across failures, pauses, restarts, and disabling notifications.
A second urgent notice during recovery keeps the hold through one more
complete scan begun after that notice. Only a completed traversal can mark
unseen records removed. Reader access still needs a fresh upstream proof.
Recheck affected commitments and arrange new personal delegations where needed.

If `refresh_required` persists, check the poller, scan credential, provider
availability and company policy. Respect throttling. Resume deliberate pauses
only after review. After restoring a backup, configure fresh signing keys
and update the relay destinations. Resume each source deliberately; prior
personal and worker app bindings must be re-established.

For Google Drive, use the selected folder ID as `collection`. A late
ordinary update cannot clear an urgent hold. If a second permission change
arrives during a paginated recovery, `completed_at` can advance while
`refresh_required` is still true. Wait for the follow-up scan and recheck
the files as the affected reader. A Drive 404 can reflect hidden access;
do not interpret it as proof of deletion.

Local checks use simulated GitHub Issues and Google Drive APIs with
signed relay deliveries. They do not qualify a live vendor transport.
