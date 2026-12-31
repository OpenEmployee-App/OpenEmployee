# Hybrid knowledge retrieval

For a conflict in a local published collection, see [governing passages](governing-passages.md).
The collection owner's decision applies after reranking; a search for the
alternative's exact external ID still opens that record first.

Community supports the existing built-in keyword search plus an opt-in
per-collection hybrid index. The default PostgreSQL schema does not import
pgvector. Hybrid mode needs an embedding profile, a cost ceiling and either
pgvector or a configured OpenSearch service. A second, dedicated reranking
profile is optional. No external search or model is selected automatically
when a configured provider fails.

## Prepare a backend

For PostgreSQL, install pgvector 0.8 or newer on the database host. As an
authorized database owner, run [postgres-vector.sql](postgres-vector.sql)
against the company database. For example, from the source checkout:

```sh
docker compose -f deploy/compose.yaml exec -T db psql -X -U openemployee -d openemployee < deploy/postgres-vector.sql
```

In an offline bundle run from its root and use `compose.json` and
`postgres-vector.sql` with the installation project name. For a managed
database use `psql -X -f postgres-vector.sql` with your database operator's
connection settings. The script enables `btree_gist` and `vector` in one
transaction, verifies the minimum vector version, exercises a temporary
cosine HNSW index and prints a nearest distance of zero and both versions.
A missing extension aborts the transaction. The script does not upgrade
an existing extension. Do not run it before restoring into an empty target;
the backup recreates extensions and the server needs compatible binaries.

The control service's database role needs permission to create a
table and index in its private schema. Each generation has an independent
vector dimension (2-2000) and a cosine HNSW index. Iterative scans are enabled
for the search transaction only. Existing lexical installations can migrate
without enabling the extension.

For OpenSearch, use a private HTTPS cluster supporting Lucene HNSW, filtered
k-NN and BM25. A dedicated application account needs index creation, existence
checks, bulk creates, refresh, count, search and multi-search for
`oe-knowledge-*`. Before upgrading, allow `POST /oe-knowledge-*/_msearch`
with NDJSON and the per-query `allow_partial_search_results` setting. Keep
`_search` for duplicate upload verification. Restrict access
to the backend and all its snapshots. Indexing sends the approved title,
locator, passage text, opaque IDs and vector to that cluster. The application
does not send employee identities or model credentials. An index search
sends the query and its embedding; a synchronized collection also supplies
a PostgreSQL-derived list of permitted object IDs. Synchronized retrieval
currently refuses a distributed filter over 16,384 objects. Use pgvector
for larger per-reader scopes.

Register a dedicated connection at `POST /api/v1/connections` as a company
administrator, supplying an operator-managed bearer credential via the
normal encrypted connection field. Example shape, omitting the credential:

```json
{
  "label":"Private search",
  "provider":"opensearch",
  "team_id":null,
  "endpoint":"https://search.example.invalid",
  "operations":[{
    "capability":"knowledge.index.access","method":"get",
    "path":[{"kind":"literal","text":"status"}],
    "verification":{"kind":"read"}
  }]
}
```

The capability identifies the approved connection. The indexing client
constructs its own generation-specific routes; the worker never receives
arbitrary search DSL, URL selection or the cluster credential.

## Processor profiles

Register existing endpoints in the Models panel. Use the full HTTPS operation
URL, not just the model server's base address. HTTP is confined to loopback
fixtures. The embedding operation receives `model`, an ordered `input` text
array and `encoding_format: "float"`; return OpenAI-style `data` entries
with zero-based `index` and a nonzero finite `embedding` at the configured
dimension. The reranker receives `model`, `query`, `documents` and `top_n`.
Return `results` with every input index exactly once and a finite
`relevance_score`. Do not return generated prose. A malformed or partial
batch fails as a unit.

To use a chat processor instead, select the dedicated **Reranker** profile
when creating a shadow index and set **Ranking method** to **Pick the first
result with chat**. The corresponding optional generation setting is
`"rerank_format":"chat_choice"`. Existing settings use `scores`; a reader
cannot switch the method in a query. The profile needs a chat completions
endpoint that accepts a strict JSON schema and a 96-token output limit.

This mode sends the question and up to 24 numbered passages from the same
authorized search in **one** metered ranking call. The question and complete
passages must fit in 24 KiB of serialized input. Search stops offering
passages at the first one that would exceed the limit. It keeps the rest
in their original order and rechecks their access before display.
The reply must select a
single existing zero-based slot, for example `{"first":2}`. Search puts that
passage first and keeps the relative order of the others. It rechecks every
candidate before applying exact IDs, owner decisions and the result limit.
The model cannot add a passage, cite an unseen source or resolve a dispute.
An interrupted or invalid selection fails the request. It does not silently
fall back to another processor or make another call. Compare relevance,
latency and cost on a staged generation before switching.

For restricted profiles, allow `knowledge.search` and
`knowledge.collection.<uuid>` plus:

- Embedding profile: `knowledge.index` for building, `knowledge.embedding`
  for searches.
- Reranking profile: `knowledge.rerank` for approved, hydrated passages.
- Worker queries also require `human.request` and the source tags for
  earlier evidence and tool observations. The processing team must match
  the seat. Normal company rules apply.

Set an explicit per-call ceiling and company budget even for zero-cost
local profiles. Human processing reserves the shared company allowance.
Workers consume the task's model-call limit and both the company and seat
budgets. Usage separates indexing, human embedding, human reranking and the
two task-bound purposes. Input-only usage with matching prompt and total
token counts is recorded without inventing output tokens. Incomplete
telemetry remains unknown.

## Build, preview and switch

In **Knowledge**, choose a private or synchronized collection. An administrator
with source access can open **Search indexes** to create a shadow generation,
select its processors, index a bounded number of batches and preview it.
If creating a shadow index loses its reply, **Refresh indexes** checks the
original request without resubmitting it. The desk focuses the confirmed
generation, even if someone else chose identical settings. If the check
fails, reconnect and refresh. A missing receipt does not prove the write
failed: the original request could still be arriving. Keep the panel open
while resolving an interruption; the desk holds the key in memory only.

Each batch contains up to 24 passages. A batch counts toward spend even
if it fails after dispatch. Repeated bulk uploads address documents by
immutable citation ID. PostgreSQL advances the index only when the whole
batch is acknowledged. Use a fresh request ID for a new, intentional
attempt, including retries. Inspect the last committed count first.

For pgvector, **Search effort** normally uses the database's existing
`hnsw.ef_search`. If searches miss evidence when readers have access to
only part of a collection, try **128** or **256** on a new shadow index.
These values change the size of the search candidate list, not the number
of results returned. Compare required citations and response time under
representative grants before activating. Searching more candidates can
increase latency. Neither value guarantees finding every relevant passage.

For a small collection where repeatable selection matters, choose
**Compare every passage**. The API setting is `"pgvector_effort": "exact"`.
PostgreSQL compares the query vector to all currently permitted vectors
in this generation, sorting equal distances by citation ID **before**
selecting the first 50. The generation does not build an HNSW index.
This can take much longer on a large collection. Measure concurrent reads
before switching. Exact vector selection does not freeze access, source
revisions, embedding responses, lexical results or a remote reranker.

For wider approximate searches, use `"pgvector_effort": 128` or
`"pgvector_effort": 256`. These numbers apply only to the current
transaction. They order equal distances by citation ID within the selected
50, but cannot fix omissions at the cutoff. They retain strict iterative
scans and the database scan budget.

Omit the field to keep the default. OpenSearch and individual search
requests do not accept it. To change effort, create a new generation or
switch back to a compatible earlier index. Upgrade every service reading
generation settings before using the option. Older versions reject the
new field, including on inactive generations; keep a pre-change backup.

OpenSearch uploads use create-only operations. If part of a batch already
exists, OpenEmployee checks the saved fingerprint of each duplicate against
the exact generation, collection, object, text and embedding. It uses a
filtered search with stored fields; document source retrieval stays disabled.
Wait for the normal cluster refresh before retrying a partially successful
upload. A different vector or unverifiable document stops the batch. If the
embedding service cannot reproduce the same output, start a new generation.

Drain older indexing and API replicas before switching to this version.
Active indexes remain searchable. For partially built indexes created
without the fingerprint mapping, start a fresh generation. Before a
downgrade, finish refreshing all pending generations and stop index writes.
The database also refuses to activate a generation with a pending refresh.

Equivalent API, with a valid session and an approved collection:

1. Read `GET /api/v1/knowledge/collections/{collection}/hybrid/options` for
   active availability. Administrators also see the pgvector installation
   status and approved OpenSearch connection choices. GET the adjacent
   `/hybrid` endpoint for the active and recent generations.
2. PUT the [`HybridSettings` configuration](../schemas/knowledge-v1.json)
   below to `/api/v1/knowledge/collections/{collection}/hybrid`.
   Supply a fresh, non-nil UUID as the single `Idempotency-Key` header.
   Keep this key until you receive `{"generation":"<UUID>"}`. To check a
   lost reply, GET `/api/v1/knowledge/collections/{collection}/hybrid/registrations/{key}`
   as the same administrator. The response contains only the generation ID
   or `{"generation":null}` if no matching receipt is available. Both
   lookup and repeat PUT recheck current collection and processor access.
   A repeat PUT with the same administrator, key, collection and settings
   returns the same ID without creating an index or another history entry.
   Changing the settings or collection under that key returns 409 when
   authorized. A new intentional registration needs a new key. Legacy
   clients without a key create a new generation on every PUT and cannot
   recover the result by request key. Use the generation UUID below.
3. POST `{"request_id":"<new UUID>"}` to
   `/api/v1/knowledge/collections/{collection}/hybrid/{generation}/index`.
   Repeat with a fresh UUID until the response says `complete: true`.
4. As an administrator, compare results by sending `generation` explicitly
   to `POST /api/v1/knowledge/hybrid/search`. The operator's own source
   permissions always apply. A preview does not issue external writes.
5. POST `{"previous":null}` to
   `/api/v1/knowledge/collections/{collection}/hybrid/{generation}/activate`
   for the first switch. Subsequent switches and rollbacks require the exact
   current active UUID as `previous`. A concurrent change, missing current
   passage or incomplete generation prevents cutover. Resolve changed sources
   and rebuild instead of restoring an obsolete database snapshot.

```json
{
  "backend": {"kind":"pgvector"},
  "dimensions":1024,
  "embedding_profile":"00000000-0000-0000-0000-000000000010",
  "rerank_profile":"00000000-0000-0000-0000-000000000011",
  "team":null
}
```

For distributed search use
`"backend":{"kind":"open_search","connection":"<approved UUID>"}`.
Pass `rerank_profile:null` to keep reciprocal rank fusion without reranking.
No automatic processor enrollment or credential sharing occurs.

### Refresh several OpenSearch batches together

By default each bulk request waits for the cluster's normal refresh.
When building a large shadow index, an administrator can instead select
**Defer refresh until I request it** and run one or more sets of batches.
The cluster identity also needs permission to refresh that generation's
index (`indices:admin/refresh`) and run a filtered `_count` with the
search permission (`indices:data/read/search`). Select **Refresh staged passages** when
ready. Preview and activation remain unavailable while a refresh is pending.
The current active index continues serving searches.

For the API, add `"defer_refresh":true` to each OpenSearch `/index`
request in step 3. After indexing, send an empty POST to
`/api/v1/knowledge/collections/{collection}/hybrid/{generation}/refresh`.
HTTP 204 confirms completion or that nothing was pending. Inspect
`refresh_pending` on the generation list. A failed refresh, a changed
grant or another deferred batch during refresh leaves the relevant
passages pending. Retry the refresh after checking current access and
cluster health. The service requires a successful refresh, a complete
shard count and the same number of visible documents as committed receipts
for the exact collection and generation. A count cannot prove individual
record integrity; search still checks each result against PostgreSQL. If
counts persistently differ, build a fresh generation. Retrying a refresh
does not request new embeddings or repeat a bulk write; building a new
generation does. A later ordinary batch does not clear an earlier pending refresh.
Keep checking for newly published passages before activation. This
option is unavailable for pgvector.

## Search and verify

Choose **Hybrid search (uses models)** for a selected collection. An ordinary
search without this setting stays lexical. An administrator can preview a
shadow index using the Search button. The Ask button uses only an active
generation.

If a keyword search finds no passages in a collection with an active
index and a cost estimate, choose **Switch to hybrid search**. This
keeps your question and collection and shows the maximum reservation.
Press **Search** to run it. If you want to save the new query text
in history, select that option again before searching.

Before running a model search or asking a question, check the call count
and budget reservation in the search form. It combines the current limits
for the chosen stages: embedding, optional reranking, answering and, if
selected, a quote check. A stage can be skipped when no usable evidence
is found. The preview reserves nothing. These are configured limits, not
an invoice or a guarantee that the budget is available. The server checks
access, actual model settings and remaining budget when each call starts.
Keyword search alone has no model step.

For an eligible reader the collection's `hybrid/options` response includes
`reservation` with the maximum number of search `calls` and the combined
`max_micros` in millionths of a US dollar. This excludes answer and quote
checking, which use the employee's selected profiles. A zero amount is an
explicit zero-cost setting. A missing reservation is not a zero price.

The authenticated hybrid API accepts:

```json
{
  "request_id":"00000000-0000-0000-0000-000000000012",
  "collection_id":"00000000-0000-0000-0000-000000000013",
  "query":"When does the loan have to arrive?",
  "limit":8
}
```

The response contains `generation` and `hits`. For cited answers use
`POST /api/v1/knowledge/ask` with an answer profile, question, selected
collection, fresh request ID and `hybrid:true`. Supplying explicit citations
uses those references rather than discovering new ones. The ordinary source
and evidence checks still apply.

If a gateway rejects the JSON mode parameter, an administrator can
[omit it for that profile](README.md#model-usage-and-spend) when drafting
or checking an answer. A question cannot override that choice. Search,
embedding, reranking and other model requests keep their existing formats.

A model can stop early even when its last words look like a finished
answer. A cut-off answer, quote check or proposed formula is a failed
request (`409 model_reply_invalid`), not evidence that the company
has no answer. Known usage still counts. For an interrupted follow-up,
Knowledge checks the sources again before restoring the **Previous
answer**. It keeps your question and leaves the next attempt to you.
If access changed, run a fresh search.

**Check source**, **Open original**, **Prepare assignment** and **Prepare research brief**
verify the passages behind the whole answer, including context retained
from a follow-up. A quote can still be readable when a supporting record
is no longer available. In that case Knowledge clears the answer and
assignment controls and keeps the question for a new search. A valid
handoff still sends only the selected citation, and the worker needs its
own access.

When a checked passage has an HTTPS link, **Open original** opens a new
tab while it checks the current citation, destination and answer sources.
If a check fails, the original does not open. For a connection error,
retry **Open original** without asking the question again. If a source
changed, search again and check the new result. The original application
still controls access to its own document.

If an assignment's response is interrupted, return to the same source
and check it again. Reopening an unchanged passage with the same decision
keeps the prepared request, so retrying it can recover the original task.
If the decision about which version governs was withdrawn or changed,
search again and prepare a new assignment. Seeing the same words is
not enough to reuse the earlier review.

Knowledge also checks access when an answer reaches the browser. If the
network drops during that check, choose **Check answer sources** to
retry the source check without sending the question again. Until it
succeeds, the answer and its follow-up context stay hidden. If you edit
the question while waiting, the reply identifies the earlier question
and leaves **Use evidence from the last answer** unchecked.

Search uses up to 50 candidates per channel, reciprocal rank fusion with
k=60, up to 24 reranking inputs, at most two passages per document and
eight results by default. Exact record IDs precede model scores.

In ordinary search and the PostgreSQL lexical channel, a case-insensitive
external ID match in the reader's current scope narrows the text search.
For example, searching for a readable `INV-4137` can also find passages
containing all the ID's terms. A shared `INV` prefix alone is insufficient.
An exact title, a relevant graph relationship or a readable alternative
linked by a governing decision can still contribute evidence. If the ID
is absent, inaccessible, outside the selected collections or withdrawn,
ordinary keyword matching applies. The dense channel can independently
surface semantically related records.

Remote search sends both filtered candidate queries in one request to the
selected index. The application accepts only two successful responses and
uses only their opaque IDs, ignoring supplied document bodies. A missing
response, timeout, early termination, or missing or incomplete shard totals
in either channel stops the whole query before reranking. Verify the
cluster's search health and retry with a fresh request ID; a completed
embedding can still count toward the processing budget.
PostgreSQL resolves current content using the caller's own membership,
object rights, current revision, validity dates and binding. Deleted and
superseded passages cannot be restored by switching generations. A removed
or newly restricted reranking input invalidates the response, even if it
would not appear in the final window. Search misses are not proof of absence.

Workers with a current research policy use the active generation for deliberate
single-collection searches. A request without a collection uses hybrid when
the seat has exactly one permitted collection with an active index. Initial
automatic context and multi-collection discovery still use PostgreSQL's lexical
path. Processor requests run outside task transactions. The meter validates
the current lease, role, policy, tracker state, source binding and evidence
before dispatch. Results return through a second fenced transaction. Workers
do not inherit operator access.

## Limit concurrent employee searches

If direct searches are tying up the database pool, set
`OPENEMPLOYEE_SEARCH_CONCURRENCY=12` on the API process or run
`openemployee serve --search-concurrency 12`. This is an example, not
a default. Without a setting there is no separate admission queue.
Use 1 to 64 slots per replica, up to that replica's database connection
limit. Leave room for other workloads and measure queue-inclusive latency.

The two direct employee search routes share these slots. On each replica,
up to 128 additional requests can wait up to 45 seconds without opening
a database connection or reserving processor spend. Requests that cannot
join the queue or wait too long receive HTTP 429 (`search_busy`) and
`Retry-After: 1`. Admission does not grant access: authentication and all
normal authorization checks happen after the wait. An admitted request
keeps its slot through the result or error. Worker tasks, natural-language
answers and other API routes do not use this queue. Include queue time in
proxy and client timeouts. A queue can protect availability during a short
stall, but cannot repair a slow database.

If the main delay is waiting for hybrid processing, you can instead
set `OPENEMPLOYEE_HYBRID_SEARCH_CONCURRENCY` or use
`openemployee serve --hybrid-search-concurrency 8`. This places only
direct hybrid searches in the queue. Exact lookups can continue even
if all hybrid slots and waiting places are occupied. They still compete
for database connections and must pass the same authorization and
receipt checks. This option does not reserve a connection, change the
worker runtime or select another search backend.

Choose **one** limit per API process. Setting both is a startup error.
Both options use the same ranges, wait bound and overflow response.
Changing the scope requires a restart. A person who signs out or loses
access while waiting cannot use the old permission after admission.
Check both routes with the intended workload before enabling a limit;
shorter queues for exact lookups may mean longer waits for hybrid results.

Inside PostgreSQL, search processing also uses 16 budget reservation
slots shared across replicas. These are separate from the optional API
queue. A reservation tries its usual slot first, then a free slot if
one is available. If all are busy it waits on its original slot. Large
requests and reservations near the company ceiling still require an
exclusive budget check. The slot covers only the reservation transaction,
never a call to a processor. Exact searches need a database connection
and a history receipt but do not take a processing budget slot.

## Diagnose slow searches locally

To isolate a slow step, set `OPENEMPLOYEE_SEARCH_TIMING_MS=500` on the
API process and restart it. Each successful employee search taking at
least 500 ms writes one `openemployee.search-timing.v1` JSON line to
standard error. An HTTP 503 from the same handler that meets the threshold
writes `openemployee.search-unavailable.v1`. Set `0` for a short trace of
all successes and storage failures.
Remove the variable and restart to stop. Missing or invalid values
disable the diagnostic. If you collect container logs, the lines follow
your existing log routing and retention settings.

The success record contains only `route` (`search` or `hybrid`), `total_us` and
`stages_us`. Each stage is a duration in microseconds. Repeated stages
add together; time in a nested step is excluded from its parent. The
total starts in the API handler, after request parsing, and ends before
log output or transmission. Stages that did not run are absent.

To attribute pool wait, also set `OPENEMPLOYEE_SEARCH_TIMING_VERSION=2`
before starting that process. The two records then use the `.v2` suffix
and include `checkout_us`, a breakdown by the stage requesting the
connection. For example, 80 ms waiting to record usage and 20 ms
waiting for a receipt explain 100 ms of `stages_us.checkout`. Do not
add these numbers to the handler total again. Without the threshold
there is no timing output, even if the version is set.

For the same totals plus detail about the existing idle connection check,
set `OPENEMPLOYEE_SEARCH_TIMING_VERSION=3`. Both `.v3` record types add
`pool`, keyed by the same callers as `checkout_us`. For each caller:

- `before_ping_us` is elapsed time before SQLx offers an idle connection
  for testing. It can include pool waits, scheduling and housekeeping.
- `ping_us` is time inside the existing bounded check. `after_ping_us`
  includes any later acquisition work, including possible replacement of
  an unusable connection. A failed check need not mean a failed search.
- `unobserved_us` is the entire checkout when there was no idle check,
  including new connections and failures before a connection was ready.

The four durations add up to that caller's checkout time. None alone
measures pure queue delay. Counts of `passed`, `failed`, `unfinished` and
`unobserved` describe the idle check on each acquisition. An unfinished
check contributes time through the end of that checkout. A caller can
acquire more than once. No extra database request is issued.

An ordinary local `/knowledge/search` request now checks out once under
`authentication`. The same connection starts the search transaction, so
`candidate_access` still measures current reader checks but normally has
no checkout of its own. A search that retries after a change to the results
checks out again under `candidate_access`.

Direct `/knowledge/hybrid/search` requests reuse the login connection for
the initial embedding reservation. The reservation starts a fresh READ
COMMITTED transaction, rechecks the session and access, and commits before
contacting the processor. For this route the saved elapsed time now also
includes authentication. A later rerank still needs a separate reservation.
Compare total checkouts and request latency across builds; a smaller share
in one stage can mean the wait moved elsewhere.

| Where time accumulates | What to check |
| --- | --- |
| `admission` | Waiting for a direct search slot when a per-replica limit is configured. |
| `checkout` | Waiting for a database connection, including opening or testing it. This excludes BEGIN and the business statement. |
| `reservation`, `reservation_commit` | Checking eligibility and reserving the processor budget, then committing that reservation. |
| `dispatch`, `processor`, `usage`, `rerank` | Metering before dispatch, embedding and checks, usage recording, and optional reranking. |
| `candidate_access`, `vector`, `lexical`, `open_search`, `fetch`, `merge`, `candidate_commit` | Check access, retrieve candidates, load current passages and combine results. The historical `candidate_commit` field measures release of candidate locks. This read step now ends with a deliberate rollback. The remote search timer includes HTTP work; it does not report shard time. |
| `receipt`, `receipt_commit` | Recording history and rechecking returned evidence, then waiting for the final commit. A slow commit alone does not identify a storage fault. |
| `authentication`, `other` | Identity checks and the remaining handler work, including response assembly. |

Use only the two direct routes: `POST /api/v1/knowledge/search` and
`POST /api/v1/knowledge/hybrid/search`. The same timing fields are not
added to responses, application activity reports or search history.
The 503 record adds `status`, `stage`, a fixed `failure` category and
`checkout_for` when an acquisition failed within another stage. A
`pool_timeout` does not by itself identify the source of the delay. For
example, a slow commit can keep a connection occupied while another request
times out waiting for it.

`processing` counts confirmed embedding and reranking reservations
(`reserved`), pre-send call journals (`dispatched`), recorded outcomes
(`accounted`) and successful outcomes (`succeeded`). A journal is not
proof that the provider received a request, and a recorded outcome is not
proof of result delivery. A lost commit acknowledgement may leave more
durable records than the handler observed. Inspect the ledger before
reconciling a failure. Neither record includes queries, identities, request
IDs, SQL, provider output or raw errors. Other response codes, interrupted
requests and client-side timing need separate observation.

## Operational limits and verification

Index builds are explicit. After new documents, source changes or a model
upgrade, prepare another shadow generation. The active lexical channel
continues to see new authorized records in the interim. Retired physical
indexes and stale backend bytes remain under the operator's storage and
retention policy; do not grant users direct cluster access. Protect index
backups as company data. Reconcile external indexes after restore. Size,
replication, failover, bulk purge, latency and throughput are separate
deployment checks.

Run these tests against a disposable PostgreSQL 16 server. SQLx creates
temporary databases, so use a test role with permission to do that. Supply
`DATABASE_URL` outside source control.

```sh
cargo test --locked -p openemployee-store --lib knowledge::hybrid -- --include-ignored
cargo test --locked -p openemployee --lib knowledge::hybrid -- --include-ignored
OE_TEST_OPENSEARCH=http://127.0.0.1:19236 cargo test --locked -p openemployee --lib knowledge::hybrid::tests::remote_search -- --include-ignored
```

Without pgvector, the first test verifies the plain database upgrade and
lexical path. The pgvector HTTP exercise needs the extension installed on
the test server. Without the optional loopback URL the distributed exercise
uses an HTTP fixture with partial writes, untrusted candidate bodies and
duplicate IDs. With the URL, it creates a uniquely named index on the
disposable cluster and deletes that index on success. The local acceptance
run used pgvector 0.8.1, PostgreSQL 16 and single-node OpenSearch 2.19.3.
Model endpoints were deterministic loopback fixtures. No external AI account,
semantic quality threshold, ten-language release gate or production scale
was verified by this exercise.
