# Give an application access to approved models

The Community gateway accepts text chat and text embeddings from a service
you register locally. It can point to a compatible model server or to a
gateway such as LiteLLM. The client receives a service key and model aliases.
It does not receive the provider's address, credential, model name or rate
card. Service keys cannot sign in to the Work Desk, read company knowledge,
assign work or use a worker's grants.

## Configure a service

1. As a company administrator, register each destination under **Models and
   budget**. Enter the full endpoint, including its operation path. Use a
   chat completions endpoint for chat and an embeddings endpoint for vectors.
   Set a maximum charge per call, including an explicit zero for a free
   profile, and configure the company daily budget.
2. Open **Administration > Model gateway**. Select **New service** and give
   it a name and UTC expiration. Choose company-wide profiles or a specific
   team's eligible profiles. A seat-only grant never authorizes a service.
   The profile must allow the source `gateway.external`. Company controls
   must also permit that source and the effect `model.gateway`. This tag
   describes data supplied directly by the client; the service cannot ask
   the gateway to retrieve or classify private company inputs for it.
3. Assign one or more public aliases, each bound to an operation and an
   exact profile. Set the rolling request limit, daily monetary and token
   allowances, and the maximum chat output tokens. Save the service.
4. Select **Issue key** with an expiry no later than the service's. Store
   the one-time value in the client's secret manager. It disappears after
   one minute or on navigation. The server keeps only the key's hash.
   To rotate, issue a replacement, update the client, then revoke the old
   key. Each key has a separate last-use timestamp. They share service
   limits and the request ledger.
5. Use **Company usage > Purpose > External gateway** for latency, token
   and cost reporting by profile. The service page shows today's activity
   and reservations. The gateway does not store prompts or responses in
   the usage ledger. Provider logs and client storage are separate.

To change bindings or limits, issue a replacement service and withdraw the
old one. Revoking the service disables every key, including unused ones.
Restoring a database invalidates all restored keys. After checking the
configuration on the restored installation, issue new keys explicitly.

## Call the gateway

Set the OpenAI-compatible client base URL to
`https://your-host/api/v1/gateway/v1`. Send the service key as a Bearer
credential. Use the alias rather than the provider model name. Include one
`Idempotency-Key` UUID per logical POST, including retries. Never reuse a
fixed header across unrelated requests.

With the Python OpenAI SDK installed, load the base URL and service key
from the client's secret configuration:

```python
import os
import uuid
from openai import OpenAI

client = OpenAI(
    base_url=os.environ["OE_GATEWAY_URL"],
    api_key=os.environ["OE_SERVICE_KEY"],
    max_retries=0,
)
print([entry.id for entry in client.models.list().data])
request_id = str(uuid.uuid4())
answer = client.chat.completions.create(
    model="assistant.chat",
    messages=[{"role": "user", "content": "Suggest a meeting agenda."}],
    max_tokens=128,
    extra_headers={"Idempotency-Key": request_id},
)
print(answer.choices[0].message.content)
```

| Route relative to the client base URL | Supported input |
| --- | --- |
| `GET /models` | Active aliases and their operations. |
| `POST /chat/completions` | 1 to 128 text messages with role `system`, `developer`, `user` or `assistant`; a single choice; optional `temperature`, `top_p`, `max_tokens` or `max_completion_tokens`. |
| `POST /embeddings` | `input` as one string or up to 64 strings. Optional `dimensions` up to 16384 and `encoding_format` of `float` or `base64`. |

Each chat message's `content` can be one string or an array of 1 to 128
nonempty text parts such as
`[{"type":"text","text":"Check "},{"type":"text","text":"this order."}]`.
Parts of the same message are joined in order with no added separator
before credential checks, budget reservation and dispatch. Include any
spaces or line breaks you want between parts. Blank messages, mixed
media, file references, tool instructions outside the text and extra
part fields are rejected.

Chat accepts `stream: true` with optional
`stream_options: {"include_usage": true}`. The gateway buffers and
validates the complete upstream response, meters the call and rechecks
current access before emitting client events. This is compatibility with
event-stream consumers, not low-latency token delivery. When requested,
usage is null on the content frames. If measured counts are available,
a final frame with empty choices carries them before `[DONE]`. A provider
error overrides apparent output even on HTTP 200. A refusal, filtered
completion, unfinished chunk, unexpected choice index or tool call cannot
become a text result. A completed reply that reached its token limit
retains the provider's `length` finish reason. A partial HTTP response
cannot establish output or token counts, even if it contains valid JSON.
A price already reported in a response header still counts.
An empty tool list in a provider reply is permitted. Client requests
must omit `tools`, even when it is empty. Tools, files,
custom headers to the provider and arbitrary upstream parameters are not
supported. Request bodies are limited to 1 MiB. Provider responses are
limited to 8 MiB and 90 seconds. Redirects and automatic provider retries
are disabled.

Chat usage can include `prompt_tokens_details.cached_tokens` and
`completion_tokens_details.reasoning_tokens` in a regular response or
the requested final stream event. These counts are already included in
`prompt_tokens` and `completion_tokens`, respectively. Do not add them to
`total_tokens`. A zero is a measurement; an absent count is unknown.
The gateway does not pass through provider billing fields or private
metadata from these objects.

## Accounting and retries

Every accepted request reserves the model's full per-call ceiling against
both the service and the company for the UTC day. It also reserves one
token unit per byte of the normalized input JSON plus the maximum requested
output tokens (zero for embeddings). When reported usage is higher, later
admissions use the higher number. This conservative allocation is separate
from actual measured tokens and invoice cost. Unknown costs remain unknown.
The 60-second limit applies across keys and API replicas.

| HTTP status | Action |
| --- | --- |
| 400 | Check the UUID, text payload, optional fields, dimensions and limits. |
| 401 | Check key validity, service expiry, model binding, operation and current data policy. |
| 409 `request_reserved` | This UUID was already reserved for the service. The gateway has not repeated it. Check the client and usage ledger; this does not prove completion. |
| 429 | Respect the rolling request allowance and daily reservation limits. |
| 502 or 503 | Check the administrator's profile, provider health and usage status. No provider error text is relayed. |

After dispatch, disconnecting a client does not cancel the bounded
provider request. The running API finishes recording the provider result
and charge without saving the reply text. A process failure can still
leave a pending call. Neither a charge nor a successful provider response
proves the client received the reply.

On a timeout, reuse the original UUID. The gateway never reissues a
reserved call, including after a crash, a failed attempt or key rotation.
It cannot replay an earlier completion because it does not retain the
content. A new UUID authorizes a new billable attempt.

An interrupted response can have a known charge but no measured tokens.
Only a complete response can supply token counts; a price sent in the
headers can arrive first. A zero price is reported separately from an
unknown price. The usage ledger describes the provider call, not delivery
to the client: revocation before release can return 401 for a successful,
billable call.

To trace a retry, select its service under **Administration > Model
gateway**. In **Find a request**, enter the application's Idempotency-Key
UUID. This is different from the internal Usage ID. The lookup shows
the original reservation, the provider attempt (if any), measured tokens
and cost. **Reserved** means there is no recorded dispatch. **Pending**
means the call started without a recorded result. Neither state permits
automatic redispatch. An unknown cost or token count is not zero.

Each successful lookup also refreshes **Today / UTC** for the selected
service. The receipt and today's totals come from one database read.
Looking up yesterday's request does not move its charge into today.
The token count covers only measured attempts. For example, if a reply
ended early after the provider reported a price, **Known spend** includes
that price while **Reported tokens** can still be **Unknown**. A later
measured request shows its tokens and how many attempts supplied counts.
Reservation limits remain separate from measured use.

## Which applications are spending the budget?

As a company administrator, open **Company usage > Gateway apps**.
The report starts with the dashboard's dates and covers all gateway
applications, independent of the dashboard's other filters. Pick a period
of up to 90 UTC days and use **Request status** to review failures,
pending work, completed attempts without a price or reservations with no
attempt recorded. Select **Apply** after editing the dates or status.

Applications are ranked by known spend. Choose an application by name,
then choose a public alias to isolate its requests. You can also go to
**Administration > Model gateway**, select an existing service and choose
**View application usage**. Expired and revoked services retain their
history. The dates refer to when a reservation was made. Totals include
all matching pages and all keys for the application.

**Requests** includes reservations that have no provider attempt. This
is why a service may have more requests here than calls in Company usage.
Only recorded attempts contribute measured tokens and known costs.
Unknown values remain separate from reported zero. Expand a request to
see its price source, original reservation, input and output counts and,
if sent, the internal usage ID. An administrator can still look up a
specific client reference under **Find a request**. A service's model
access grant does not make its activity visible to a team owner or to a
person with only **View company usage**.

## Administration API

All management requests below require an administrator's human session,
not a gateway key. Paths are relative to `/api/v1/gateway`.

- `GET /services` returns configuration, key metadata and UTC day totals.
  Each item keeps the existing `today` counters and adds `today_coverage`:
  `day`, `dispatched`, `pending`, `finished_unpriced`, `metered`, `tokens`
  and `known_nanos`. The last two are exact decimal strings or null if
  nothing was measured. A recorded zero is `"0"`. Use `dispatched` as the
  denominator for token coverage; a reservation alone is not an attempt.
- `GET /activity` returns `total` and up to 20 application `groups`.
  Use `from` and `to` (inclusive UTC dates, last seven days by default),
  optional `status` (`failed`, `pending`, `unpriced` or `reserved`), and
  optional `service` (service UUID). Selecting a service returns its public
  aliases in `groups` and up to 20 newest reservations in `recent`.
  Only then can you filter on `alias`. Supply `next_before` as `before`
  with the same selection to continue. A changed ledger can require a
  restart. The service can be expired or revoked. `known_nanos` and
  `estimated_nanos` are decimal nanodollar strings, null when absent;
  estimates are already included in known spend. The activity response
  excludes client-supplied UUIDs, key details and message content.
- `POST /services/{id}/requests/lookup` with `{"request_id":"<UUID>"}`
  inspects one reservation for that service, even after revocation. It
  sends no model request. A missing or differently scoped ID returns 404.
  The body keeps the client UUID out of URLs. The response includes the
  alias, timestamp, reserved micros and token units, status, nullable
  internal call ID, token counts, cost source and exact `cost_nanos`
  (decimal string or null). To include the selected service's `today`
  and `today_coverage` in the same snapshot, add `"include_today": true`
  to the request body. Omitting it keeps the original receipt shape.
  Neither response includes prompts, outputs or key details.
- `POST /services` takes `label`, optional `team_id`, RFC 3339 `expires_at`,
  `requests_per_minute`, `daily_ceiling` (millionths of a dollar),
  `daily_tokens`, `max_output_tokens` and `models`. Each binding requires
  `alias`, `profile_id` and `operation` (`chat` or `embeddings`).
- `POST /services/{id}/keys` with `expires_at` returns `id` and a one-time
  `secret`. `DELETE /services/{id}/keys/{key}` revokes an individual key.
- `DELETE /services/{id}` permanently revokes the service.

## Check a local build

To check application attribution without model calls, use a development
checkout with Python Playwright and Chrome, a disposable PostgreSQL
fixture and a fresh private directory:

```sh
python3 -B evaluation/gateway_activity.py --binary target/debug/openemployee \
  --postgres openemployee-dev-db-1 --port 15432 \
  --directory /absolute/path/to/private/gateway-activity
```

Use `--postgres-socket` instead of `--port` for a network-disabled test
container with its own PostgreSQL socket. This creates synthetic records
to check dates, matching aliases, old service history, permissions and
pagination. It does not verify a live service, invoice or client delivery.

The gateway exercise requires a development checkout. Offline installations
do not include the evaluation scripts. From the checkout root, use
Python 3.11+, Docker and a **disposable** PostgreSQL 16 fixture with
the repository's `openemployee` / `openemployee_fixture` test defaults.
Supply its container name, loopback-only published port and a new private
output directory outside the checkout. No model installation, provider
key or Python packages are needed.

```sh
cargo build --locked -p openemployee --bin openemployee
python3 -B evaluation/gateway.py --binary target/debug/openemployee \
  --postgres openemployee-dev-db-1 --port 15432 \
  --directory /absolute/path/to/private/gateway-run
```

The exercise creates and drops a separate fixture database. It starts a
compiled API and a scripted loopback provider. It checks text and buffered
chat, float and base64 vectors, interrupted and malformed replies, a held
response during key revocation, limits, and duplicate requests from a
replacement key before and after restarting the API.
It also checks the request lookup against each call and the access
boundaries between administrators, employees, service keys and services.
A second disposable company closes the client while the provider is
replying and verifies one settlement across two retries. It tests two
keys while a model is withdrawn
during an embedding response, then the service during a chat response.
Both clients must lose access before receiving output. The usage record
still shows the provider's actual outcome and charge. Invalid limits,
unauthorized operations and attempts to use employee APIs must not
consume a reservation.
A third company starts two API replicas using the same database. Two
keys share ten requests per minute. Eight callers run together, then
eight more compete for the last two places. The report measures the
first wave only, including local HTTP and database time. It verifies all
accepted IDs against the other replica and checks a duplicate after the
limit has been reached.
Add `--browser /usr/bin/google-chrome` with Python Playwright installed to
check the lookup with keyboard input and capture desktop and mobile views.

`gateway.json` records the executable hash, request and usage IDs, response
statuses, token counts, reported charges and reservations. It excludes keys
and content. The script compares the provider attempts with both admin views
and exits unsuccessfully on a mismatch. Timings include the operator checks;
they do not measure live model throughput, billing accuracy or vendor support.

### Check the Python client

For an optional SDK check, install `openai==2.54.0` in an isolated Python
environment. It supplies the HTTP client dependency. No provider account
or API key is needed. Run from the same checkout with a new output path:

```sh
python3 -B evaluation/gateway_sdk.py --binary target/debug/openemployee \
  --postgres openemployee-dev-db-1 --port 15432 \
  --directory /absolute/path/to/private/gateway-sdk
```

For a network-disabled container with a bind-mounted PostgreSQL socket,
replace `--port 15432` with `--postgres-socket`. This check ignores
OpenAI environment settings, disables retries and proxies, and constructs
the client against the local fixture API. It checks both keys against
one allowance. It also retries the original request IDs after restarting
the API and verifies each operator lookup and both usage totals.
The test compares cached and reasoning counts with the company ledger.
It also closes a stream after the first role event and checks that the
second key cannot repeat that request. Closing before the final usage
event can leave the client without counts even though the call was billed.

With this Python client, omitting `encoding_format` requests base64
embeddings and decodes them to floats for you. If you request
`encoding_format="base64"` explicitly, the SDK returns encoded strings.
Batch results are in input order even if the provider responds out of order.
The fixture writes the client versions, executable digest, request IDs,
attempt counts and accounting totals to `gateway-sdk.json`. The vectors
and prices come from the scripted provider.

### Check asynchronous applications

With the same optional SDK installation, run:

```sh
python3 -B evaluation/gateway_async_sdk.py --binary target/debug/openemployee \
  --postgres openemployee-dev-db-1 --port 15432 \
  --directory /absolute/path/to/private/gateway-async
```

This starts two local API processes with one database. Two applications
share the same embedding profile under different public aliases. The
exercise checks `AsyncOpenAI.chat.completions.stream` with multiple text
parts, the final usage event and the SDK's streaming HTTP response reader
for embedding batches. Provider results remain buffered until validation.

A client request ID is unique **within one application**, including when
two keys race on different replicas. Independent applications can reuse
the same ID without sharing charges. Cancelling an SDK coroutine after
dispatch does not cancel the provider charge. Check the request in
**Gateway apps** before deciding whether to issue a new one. The exercise
checks settlement, revocation, restart and per-alias totals and saves
only aggregate fixture evidence in `gateway-async.json`.
