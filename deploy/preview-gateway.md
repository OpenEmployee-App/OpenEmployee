# Private previews

[Register a service and launch a visit](README.md#private-preview-gateway)
before serving a preview. Use a dedicated TLS hostname per service, distinct
from the console and the private upstream host. Route that hostname only to
the preview gateway. Keep the upstream listener private. Do not log entry
URLs, cookies or request bodies at the proxy.

Use the default static view for a report, documentation or a design mockup.
The browser can load a page, stylesheet and images as separate requests.
Use the optional progress view to follow a build, a test run or a batch
of checks while the worker is still running them. Neither view provides a
terminal, arbitrary application scripts, writes or a general network proxy.
Use a published artifact when the recipient needs a durable file.

## Manage a worker's previews

As a company administrator, open **AI employees**, choose **Manage** on
the employee, then **Private previews**. The list shows the preview
hostname and the full seconds still available today (UTC), not a link to
the service. Expand the viewer count to see named accounts. **Visit
reserved** includes unopened invitations. Refresh before making a decision.
Viewing settings never opens a visit or starts a computer.

Choose **Register service**. Pick a compatible host, enter the private
service URL and the separate HTTPS preview origin, and set the visit
duration. The daily limit is optional. Search by name or account ID to
select at least one viewer. Check a matching name's account suffix when
names repeat. Registration does not create DNS records or run a service.
If the host is missing, register the workspace controller first. A worker
already assigned a computer uses that computer's host.

To end one person's access, expand the viewer count, choose **Remove**
and confirm the name. If the result is uncertain, **Refresh previews**
before deciding again. Other named viewers keep access.

For automation, administrators can page through active registrations via
`GET /api/v1/workspaces/{seat}/previews` with the returned `next_after`
as `after`. To find enabled people for a registration use
`GET /api/v1/workspaces/{seat}/preview-viewers?q=...`; narrow the query if
`more` is true. Neither read returns an invitation or an upstream URL.

## End access

An administrator can remove one person from one service with
`DELETE /api/v1/preview-services/{service}/viewers/{viewer}`. Use the
employee ID supplied at registration. A 204 ends that person's pending
invitations and active visits and records the removal. Other viewers
keep their access. A 404 means there is no matching permission.

To retire the entire registration, use
`POST /api/v1/preview-services/{service}/revoke`. Neither action waits for
the computer to shut down. Active work still holds its lease, and an
otherwise idle computer can stay warm for the configured interval.

## Static resources

| Limit | Behavior |
| --- | --- |
| Visit | The administrator names 1 to 256 viewers and sets a 30 to 3,600 second ceiling per visit. A host check can shorten that time. Reloading a resource does not renew access. |
| Daily allowance | Optional per registration. `daily_viewer_seconds` is the total across viewers for each UTC day, from 0 to 22,118,400. Zero prevents launches. Omitting it leaves the service without a daily cap, as on older installations. |
| Concurrent resources | Up to 32 requests per gateway process, shared across visitors. A full gateway returns 429 immediately. There is no internal queue or per-viewer reservation of download slots. |
| Response body | Up to 2 MiB (2,097,152 bytes) per resource. Both the declared size and the total bytes received must fit. The response is buffered in full. |
| Wait time | At most 3 seconds to connect and 3 seconds for an upstream read. A 10 second overall deadline includes authorization and the final check. Progress does not reset the overall deadline. |
| Methods | GET consumes the entry link once. A HEAD request cannot consume it. Only GET and HEAD can read resources. No request body or viewer credentials are forwarded. |
| Response | Complete HTTP 200 responses using identity encoding. UTF-8 HTML, plain text and CSS; PNG, JPEG, GIF or WebP. The gateway checks text encoding and media labels, not image contents or decoded dimensions. |
| Paths | Up to 2,048 bytes each for the path and query. Resource paths stay below the registered service path. Redirects, upgrades, scripts, forms, event streams and WebSockets are unavailable. |

The gateway checks the visit, worker, policy and running workspace before
contacting the service, checks again every second while waiting for the
reply, and checks once more before releasing the completed page. Database
latency can delay an in-flight check. If access cannot be confirmed the
gateway withholds the page. Revoking a service closes the affected visits.

Set the daily allowance when registering a service. For example,
`"max_seconds": 300, "daily_viewer_seconds": 1800` allows six full
five-minute visits per UTC day. A visit reserves its granted interval at
launch. An unopened link, early close, revocation or a replacement visit
does not refund the original reservation. Reloading within a visit does
not reserve more time. This is a visit allowance, not a VM bill.

Simultaneous requests share the same allowance. A visit spanning midnight
reserves only its portion on each UTC date. If either date has insufficient
time, launch returns 409 without waking a computer or replacing a valid
visit. An administrator can read
`GET /api/v1/preview-services/{service}/budget` for the UTC `day`,
`daily_viewer_seconds`, and the reserved time in microseconds for that day
and the next (`reserved_micros`, `next_day_reserved_micros`). All three
amounts are null for a service without a daily limit.

When the gateway observes a viewer disconnect it drops the unfinished
fetch. Closing one request does not cancel the visit: the browser may
still need other resources. Unfinished responses are never streamed to
the viewer. Revocation cannot retract bytes already handed to the HTTP
transport or content the viewer already received.

The concurrency bound applies to the gateway's own requests and buffered
responses, not total process memory, traffic across replicas or downstream
network buffers. Enforce client connection, request header, body and write
timeouts and any installation-wide rate or bandwidth budget at the TLS
proxy. Disable caching. A buffering proxy can hide a client disconnect
from the gateway.

## Live progress

Register a separate service whose **exact endpoint** returns read-only
progress. Start the gateway with `--progress-service <service-uuid>` once
for each such registration, on every replica. This is disabled by default.
Use the normal named-viewer launch. The root page for this service becomes
a gateway-owned progress reader. It does not proxy other paths or queries.
No other registration changes. Stop watching to disconnect the stream;
reconnect to read the service again. Neither operation renews the visit.
Revoke the service to end all visits immediately.

The service must respond to GET with status 200, identity encoding and
`Content-Type: application/x-ndjson`. Finish each UTF-8 record with a
newline. A single nonempty `message` string is the only field:

```jsonl
{"message":"Building the review branch"}
{"message":"18 tests passed, 2 still running"}
```

The reader displays text only. The gateway has its own completion marker;
the service cannot declare the stream complete or run code in the reader.
Completion means the response ended cleanly, not that a test passed.
The browser fetches only its own gateway origin, with no automatic
reconnect after a stream ends. Use an unbuffered TLS reverse proxy. Keep
the same dedicated origin, viewer, logging and network restrictions as
for static resources.

| Limit | Behavior |
| --- | --- |
| Connections | At most eight progress streams within the 32 resource slots per process; one per viewer and service. Excess requests receive 429 without contacting the service. |
| Traffic | At most 128 records and 128 KiB of input per connection. Each line is at most 4 KiB excluding the newline. Delivery is paced to at most five messages per second. |
| Time | Up to 60 seconds per connection. A complete record must arrive within three seconds; trickling bytes cannot keep it open. An existing visit can expire earlier. |
| Access | Recheck the visit, named viewer, service, policy, host eligibility and running workspace generation before each record and at least once per second while waiting. A failed check closes the stream. |
| Failure | No automatic retry after partial delivery. A disconnect cancels the outstanding request. A malformed, oversized, late or interrupted stream never receives the completion marker. Previously received text may remain visible. |

WebSockets, upstream event streams, arbitrary JSON and interactive input
remain disabled. Keep installation-wide quotas and downstream timeouts at
the TLS proxy. Verify real proxy disconnects, buffering and guest isolation
on the deployment host before offering live access.

## Troubleshooting

| Status | What to check |
| --- | --- |
| 404 | Confirm the dedicated host, path, viewer and unexpired visit. Launch again only if access is still authorized. |
| 405 | Use a permitted read method without an upgrade. |
| 413 | Split the resource or publish a file instead. |
| 415 | Serve an allowed media type without compression. |
| 429 | Reduce simultaneous resource requests before trying again. |
| 502 | Check the upstream status, declared type, encoding and complete delivery of the body. |
| 503 | The workspace may still be starting. Follow the retry interval when provided. |
| 504 | Check service responsiveness and gateway access to the control database. |
