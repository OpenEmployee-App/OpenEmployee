# Native knowledge connector SDK v1

This MIT library exposes read-only adapters. Use `catalog()` for supported
connection names and `manifests()` for exact operations, variants, permissions,
request limits and change semantics. Unsupported operations return
`Error::Unsupported`; there is no provider or collection fallback.

Run `python3 -B crates/connectors/coverage.py` from the repository root to
check the pinned Linux inventory, operation dispatch and fixture contracts
without building, starting a database or contacting a provider. The reviewable
expectations live in [coverage.tsv](coverage.tsv). The [setup and evidence
matrix](COVERAGE.md) lists endpoints, scopes, scan and live modes, independent
work grants, fixture boundaries and release gaps. One connector ID can have
separate variants; an optional upstream search engine is never a native ID.

Read the counts separately:

- The pinned inventory contains 60 native IDs. FILE is an application
  publication path. The SDK implements the other 59 IDs as 60 native
  variants because Jira has distinct Cloud and Data Center APIs.
- The 62 setup rows are those 60 SDK variants, FILE and optional Onyx.
- The 64 named SDK cases are tests, not source variants. Some tests share
  a transport, while some providers need more than one case. The four SDK
  methods give 240 native provider/method pairs. A declared method needs
  items; an omitted method needs an explicit refusal. Onyx's four pairs
  are counted separately. Use `--json` and inspect `inventory` for the
  exact denominators before checking any execution evidence.

Look up a single source with its exact **Provider** name:

```sh
python3 -B crates/connectors/coverage.py --provider jira.cloud
python3 -B crates/connectors/coverage.py --provider google.drive --json
python3 -B crates/connectors/coverage.py --method search
python3 -B crates/connectors/coverage.py --method scan --provider slack --json
```

The lookup runs the full audit first. It shows the base, reader and index
credentials, collection boundary, manifest budgets, change rules and
separate work preset. A provider token does not imply built-in personal
sign-in. The audit compares renewable OAuth bases with the account
fixtures and requested scopes with the desk. Check the actual tenant
quota, region, deployment version and distribution terms independently.
The `prerequisites` object identifies the authentication mechanism, access
decision, storage policy, location and checks still required. The API or
adapter version is not a qualified server version. No authenticated tenant
is certified by this report. On a permitted test installation, record the
edition, region, identity mode, object boundary, effective retention policy,
observed limit and reviewer. Discovery previews collection names, not the
volume or cost of the contents. Measure pages, bytes and service charges on
an authorized representative sample before extrapolating a full import.
Transient sources never authorize an index.

After reviewing a capability change, update its row and regenerate with
`python3 -B crates/connectors/coverage.py --write`. The default check fails
on a stale report. Use `--json` for exact operation names, request limits,
test names and unsatisfied positive-method checks. The source audit checks
the SDK's current Rust dispatch and fixture idioms and must be updated if
those change. It does not substitute for execution.

To check executed SDK evidence on Linux after fetching the locked dependencies:

```sh
mkdir -p target
cargo test --offline --locked -p openemployee-connectors --features fixture-evidence -- --show-output --test-threads=1 --color never > target/connector-sdk.log 2>&1
python3 -B crates/connectors/coverage.py --sdk-log target/connector-sdk.log
python3 -B crates/connectors/coverage.py --sdk-log target/connector-sdk.log --method scan --provider web
```

Use a fresh debug test transcript from the same checkout. The opt-in
`fixture-evidence` feature writes only the SDK provider, method and result
class. It is off by default and absent from release builds. Capture both
streams so Cargo identifies the target for each test. The checker compares
the checkout's SDK test targets with the completed run, including regression
targets outside the named cases. Run the entire package without filters.
It rejects inconsistent test totals or unattributed labels and requires
a nonempty result under the exact provider and named test for each declared
method. Empty pages, denials and a different client in the same test do
not qualify. For undeclared methods the [refusal fixture](tests/unsupported.rs)
or the native transport test must return `Error::Unsupported`.

Combine `--json` with `--sdk-log` for per-method outcome counts and case
references under `sdk_evidence`, plus the transcript digest under `sdk_run`.
Add `--provider google.drive` to return only `source`, `registry_commit`
and `sdk_transcript_sha256`. In either report, only `cases` can satisfy
the evidence gate. `other_cases` records additional calls from passing
tests, such as expired cursors. Counts refer to SDK calls, not test cases
or upstream requests. The full report separates native and optional
provider/method pairs in `sdk_run.method_counts_by_group`.
An absent transcript is a source audit only. A supplied log does not prove
its own provenance, source revision, a full index, broker execution or
access to a live tenant. Record the clean checkout revision and the log
digest together; changing a test without changing its target name does
not necessarily make an older transcript distinguishable.

Use `--method discover|scan|read|search` with or without a provider to
compare the contract, the local check and recorded live evidence. For
example, `slack/scan` is unsupported and the full SDK log must show its
refusal. `google.sites/scan` returns items from a loopback HTTPS fixture;
its live scope is unverified. The recorded anonymous `web/scan` applies
only to example.com. No transcript means `not_checked`, even when a method
is explicitly unsupported. A supplied log cannot promote a method to live.
The JSON view includes the named cases, result counts and any public check's
date and limited scope. FILE has no SDK methods; use `--provider file`.

FILE uses the separate reviewed-upload test and Onyx is optional.
Core CI checks both the source inventory and an executed transcript after
the workspace suite. A passing test with an empty page alone cannot satisfy
the provider's declared search method.

Run the [workplace and job fixtures](../../deploy/job-actions.md)
separately with a disposable PostgreSQL cluster and `DATABASE_URL` configured:

```sh
cargo test --offline --locked -p openemployee --lib -- --include-ignored --test-threads=1 execute::jobs execute::workplace execute::mail
cargo test --offline --locked -p openemployee --features pdf-acceptance --test file_review -- --ignored
```

For a narrower broker check, capture the combined Cargo output and inspect
the precise SQLx cases by preset:

```sh
mkdir -p target
cargo test --offline --locked -p openemployee --lib -- --include-ignored --test-threads=1 --color never execute::jobs::tests::quickbooks:: > target/invoice.log 2>&1
python3 -B crates/connectors/coverage.py --job quickbooks --job-log target/invoice.log --json
python3 -B crates/connectors/coverage.py --job all
```

The job report covers the typed business presets, including systems outside
the source registry. It excludes other workplace, messaging and calendar
scenarios. A named case is a representative check for the preset; see its
exact test name before applying the result to any individual capability.
Supply one `--job-log` per application test run. A filtered run credits only
its matching, passed cases. JSON lists each matching transcript's SHA-256.
Check the source revision separately. A knowledge SDK log cannot qualify
any job effect.

The second table names each individual write. The JSON retains
`write_interruptions` for interrupted dispatch and adds `write_faults`
for a refused source check, HTTP 403, HTTP 429, access withdrawal
and a refused confirmation read.
Each has a fresh approved task. The source-check case requires the last
preflight GET to be refused and no change to be sent. This does not prove
that the app would have refused a write. In the other cases the provider
must receive the intended write after its preflight. If the provider
refuses the write, the worker must stop, preserve earlier receipts and
reject reconciliation without another provider call, even after restart.
After a withdrawal during a write, the provider may already have acted.
That task must stay in reconciliation without a fresh read or a new
success receipt. The worker must not treat this as a refusal.

In the confirmation case, the provider accepts the edit, then refuses
the final record GET. The reviewer can check the original attempt after
restart. Unavailable or partial proof must leave it unresolved. Two
reviewers racing on a complete result can save only one receipt. All
recovery requests must be fresh reads, even when the provider uses a
different endpoint for edits.
For example, a refused Salesforce assignment does not qualify a rate
limit during the subsequent forecast or signed-order handoff. The first
table's other columns are representative preset checks.

The third table (JSON: `worker_reads`) separates each worker read by
preset and capability. An observation is a checked receipt for that read.
It can come from a longer workflow, but a write's preflight, recovery or
readback alone never qualifies the worker read. For example, run the
Personio reads on a disposable PostgreSQL cluster:

```sh
cargo test --offline --locked -p openemployee --lib -- --include-ignored --test-threads=1 --color never execute::jobs::tests::personio_reads:: > target/personio-reads.log 2>&1
python3 -B crates/connectors/coverage.py --job personio --job-log target/personio-reads.log --json
```

Each Personio read runs with only its own grant. All 18 worker reads have
named checks for HTTP 403 and 429, a ranged reply, a valid record alongside
an error (`mixed_error`), a different target, conflicting JSON fields and
an explicit retry. On multi-request reads the recovery scenario changes
the last response. Only a fresh, complete read can yield a receipt. The
matrix also retains narrower checks for specific intermediate steps.
Each worker read has separate interruption and withdrawal
checks. A provider holds the reply while the lease expires. The broker
does not verify or replay the abandoned read. A reviewer requests a fresh
check under a new revision. Only that check can produce a receipt, even if
the first response arrives later. This does not establish crash recovery
on a physical host or behavior in a tenant.
The target column checks the requested identity or scope. The stale column
requires a separate state or version check. The Zendesk status case
compares two observations and the TestRail case checks the attested runs.
The other cases repeat one task's read with a regressed record, verify the
old receipt is retained and request a fresh observation after review.
The separate `after_edit` column covers the 16 reads that share a record
with a write. Their fixtures replay a prior provider response after an edit
has been verified. The worker must preserve earlier receipts, pause for
review and verify a fresh read without repeating the edit. This is one
sequence per paired read, not a test of every possible write sequence.
Zendesk checks ticket classification and a public reply separately. A
status endpoint can return the same old timestamp twice after publication.
The employment record and TestRail comparison have no paired edit.
Their cells are `not_applicable` and the
JSON omits the extra check for those reads.
See [record comparisons](../../deploy/job-actions.md#when-a-record-goes-backwards)
for the limits of each comparison.

- `fixture_passed` identifies an executed test against local providers.
  `not_checked` means there was no log. `not_in_log` means the supplied
  runs did not verify the named case.
- `no_named_case` marks a gap in this inventory, not a successful check or
  proof that no other scenario exists. A read-only preset does not need
  write recovery, interruption or late readback evidence.
- Denial includes local authority and provider refusals. Stale includes
  changes in version, target, ownership or the reviewed precondition.
  Partial means incomplete input or evidence. Throttle includes an HTTP 429
  during a read, a write or operator recovery; no automatic write may follow.
- Recovery exercises uncertain responses and later readback. Interruption
  drops the executor's dispatch future after a fixture mutation but before
  its reply. It reopens the store and expires the lease before verifying the
  exact record, without submitting another write. This does not test a
  physical server crash or certify a live provider.
- Late readback holds an otherwise valid response at the provider while a
  second reviewer settles the original attempt. Releasing the delayed reply
  and repeating the request must leave exactly one new receipt. This check
  covers competing reconciliation requests, not provider webhook delivery.
  A scenario can exercise several columns; count unique case names when
  comparing the number of tests.

The FILE test also requires Linux unprivileged namespaces and Bubblewrap.
Public smoke tests are opt-in; a tenant test needs its own authorization.

## Broker contract

1. Bind an approved endpoint, effective source principal and credential under
   the company's current grants. Authorize the operation and the particular
   collection. Never accept endpoint, identity or credential from retrieved
   text or a worker. Resolve employee consent separately from app access.
2. Reserve the manifest's request budget. Create `Client::new` for the
   authorized request, then call `discover`, `scan`, `search` or `read`.
   Calls are asynchronous and hold no database locks. Provider credentials
   stay in the transport. Plain HTTP is limited to loopback fixtures.
   For durable synchronization use `KnowledgeScan::checked_departure_page`.
   It combines the adapter's scan with source-specific omission checks.
   Revalidate using `read_located` under the current reader. Both include the same document and its
   ordered source records. An empty record list uses the single Body
   projection. Preserve the same record boundaries when verifying a digest.
   Automatic redirects are refused. The HTTP defaults are 4 MiB per
   response and 20 seconds per request, with smaller limits for some sources.
3. Recheck the fence, identity and grants after I/O. Treat every document
   (including title, URL, and metadata) as untrusted evidence. A URL is a
   citation candidate, never the next request target. Neither a successful
   index scan nor administrator access proves a requester's source permission.
4. For `Revalidate`, key indexed candidates by connection, collection and ID.
   Before disclosure, read again using the requester's own effective binding;
   compare the revision and use only the currently authorized result. Any
   failure means no disclosure. For `Transient`, keep returned content,
   snippets and derived values out of durable storage, logs and diagnostics.
5. Commit a complete page and its opaque cursor atomically. Keep the cursor
   private to the same operation, credential scope, collection and query.
   Even a complete listing cannot establish deletion by itself. A 404 can
   also mean a lost grant. Require explicit source evidence and withhold
   unresolved items. The store rejects checkpoints for a new or restored
   scanner without a reconciliation rule. Respect provider backoff, reconcile
   a stale cursor from a new checkpoint, and never infer a successful page
   from a malformed response.

For Canvas, Outline, Productboard, BookStack, Coda, Guru, LumApps, Drupal
and Axero, drain older pollers before upgrading.
Legacy scan cursors restart. Continued scans check the previous page, suspend
proofs for omitted records and verify up to eight per poll. A still-active
record triggers a rescan. Missing or denied records are not proof of removal;
restore visibility or review the collection if an item stays unresolved.

## Adapters and limitations

- `smb`: use `smb://finance` for an operator-configured alias on Linux.
  The connection cannot supply a hostname, server account or mount path.
  Discover the alias and scan direct children by server inode. Check the
  directory before and after reads. Resume only under the same alias, root
  and directory fingerprint. Reopen the share and check the first omitted
  inode without reading file contents. Absence can reflect access filtering;
  restore visibility or review the selection. See the
  [mount contract](#read-only-smb-mounts) for setup, limits and checks.

- `imap`: configure `imaps://mail.example.org:993` and an encrypted JSON
  credential with fields `username` and `password` (mailbox application
  password). Connect via TLS using public WebPKI roots by default or
  [operator-configured mail roots](#private-mail-certificates). Only
  selectable ASCII wire mailbox names from LIST are supported. The reader
  uses EXAMINE and BODY.PEEK[] without setting flags, returns at most four
  messages per page, and rejects messages over 1 MiB. It extracts the first
  inline text body without publishing attachments. Verify the previous four
  UIDs before fetching the next page. Recheck up to three omissions per
  poll without fetching bodies. Only an exact DELETED result under the
  same UIDVALIDITY confirms exclusion. An expunged or inaccessible message
  stays unresolved. A mailbox reset expires old UIDs and page cursors; review
  the selection if the generation changes. Drain old IMAP and SMB pollers
  before upgrading. Older cursors restart. No STARTTLS fallback or credential in URLs.
  A tagged `NO [AUTHENTICATIONFAILED]` during LOGIN disconnects the
  rejected reader across that source. Reconnect the account and check
  the messages again; restoring a password alone cannot restore cached
  access. A denied folder, unavailable service or failed TLS handshake
  does not disconnect the entire account. Before opening a message citation,
  the application re-reads the exact message using the viewer's own account
  and checks the source revision. Search results use bounded reader proofs:
  before the provider is contacted again they may remain visible for up to
  five minutes.

- `lumapps`: use the customer cell base ending in `/_ah/api/lumsites/v1`
  and a current organization bearer from the credential broker. Discover
  candidate language/instance pairs from LIVE items. Only visible text
  widgets in the selected locale are read, with no other-language fallback.
  Unlabelled strings are accepted only in the default English selection.
  Confirm a move or archival by exact UID and locale. Drafts and missing
  translations do not prove withdrawal.

- `axero`: configure the installation `/api` base with a scoped reader
  key. Discover candidate spaces from visible wiki listings. The adapter
  verifies space, entity type and published status on individual pages.
  Check the exact listing count, current space and explicit deletion status.
  Drafts and unrelated entity types cannot establish a move.
  It never asks for comments or for an activity to be logged.

- `slab`: use the API `/v1` base and a scoped bot token. Select the
  current organization. Search visible posts and extract string inserts
  from the post body, excluding embedded objects and command-like metadata.
  Check the previous search page and the first omitted post by ID and
  organization, without requesting its content. A visible post restarts
  the listing. A null lookup cannot prove deletion; restore visibility or
  review the collection if synchronization remains blocked.

- `highspot`: set the regional `/v1.0` API base and `api_key:secret`.
  Select a viewable spot. Read directly downloadable text files only, never
  web links. Recheck spot membership and revision around reads; revalidation
  beyond five pages of fifty items fails closed. Save the terminal listing
  before checking omissions. Each subsequent poll checks at most two items
  (22 requests), without downloading content. Only a downloadable item still
  in the spot and now explicitly a nontext file or web link leaves the index.
  A missing item or lost download right requires review.

- `loopio`: configure `/data/v2` with a scoped library read bearer. Select
  a stack. Read answer HTML and questions, skipping attachments. Direct
  verification searches at most ten filtered pages and withholds deeper rows.
  An omitted entry restarts the scan if rediscovered. Absence, including at
  the page limit, cannot confirm departure.

- `azure.datalake`: set the DFS endpoint of a single authorized filesystem.
  Scan text paths recursively with `x-ms-continuation`; fetch the listed
  ETag or fail. Recheck the previous page and verify an omitted path with
  `HEAD ?action=getStatus`. An explicit directory at the same path
  confirms it left the text-file selection. A file restarts the scan.
  A 404, denial or missing resource type cannot establish deletion.
  Never use a caller-provided URL, SAS or local path.

- `egnyte`: set the `/pubapi/v1` root. Discover Shared and its first-level
  folders. Read direct UTF-8 text children by stable file group ID. Verify
  folder identity, current path and file entry ID around each transfer.
  Verify omitted group IDs between two reads of the selected Shared
  folder path. A different file with the old name is a separate record.
  Check at most three omissions per poll (21 requests including transfers).

- `guru`: set the `/api/v1` base and `email:api_key` for the effective
  reader. Select a folder. Retrieve full team/public cards, not attachments
  or nested folders. Use only the continuation token from the Link header.
  Confirm a move by exact card ID, visible board list and continued access
  to the original folder. A private card is not proof of removal.

- `document360`: use a regional `/v2` API base. Select a public workspace
  and visible language. Read only published public versions, disable signed
  attachment URLs and reject language fallbacks. Hidden or protected
  translations require a separate source binding and are excluded here.
  Verify workspace and language access before and after retrieval. Compare
  listing and article versions. Accept an omission only when that exact
  published translation explicitly opts out of external search. Verify
  at most four omissions per poll.

The application handles [local FILE publication](../../deploy/file-import.md)
outside this SDK catalog. Select a local collection and review the extracted
records before publishing. A source URL here never accepts a local filesystem
path. For a lost response, use the [recovery steps](../../deploy/file-import.md#recover-an-interrupted-import)
to reconcile the review and receipt, then check the current citation.

- `testrail`: configure the installation base (before `index.php`) and
  an `email:api_key` reader with project access. Select an active
  [suite](https://support.testrail.com/hc/en-us/articles/7077936624276-Suites)
  in one active project. Discovery accepts both legacy suite arrays and
  the paginated response documented for 9.3.1 and later. Synchronization
  requires paginated [case lists](https://support.testrail.com/hc/en-us/articles/7077292642580-Cases)
  with an explicit end of results. Restart discovery if the project moves
  while paging. Duplicate suites on one page and case links naming a
  different suite are rejected. The connector checks the suite's current
  project and active state before and after each successful case page.
  If the project changes, the suite closes or the second check fails,
  that batch cannot advance the scan. Repeated JSON fields, provider
  errors inside results and contradictory project IDs are not valid proof.

  A reader lookup makes four requests when successful: suite, case,
  suite, case. Both case reads must return the requested ID and agree on
  the located revision, including which step holds each expected result.
  A changed case cannot validate an old citation even if its flattened
  text and provider timestamp stay the same.

  Case titles, preconditions, steps and expected results are scoped to that
  suite. A citation such as `Case C73 / Step 2 / Expected result` identifies
  the step's original position. Blank steps and shared-step references do
  not renumber later steps. Shared content, attachments, additional fields
  and run results are excluded. Use the separate
  [retest evidence check](../../deploy/job-actions.md#testrail-retest-evidence)
  for an authorized pair of closed runs.

  The first request reads up to 50 cases. Each continuation rereads the
  previous page's last case and returns up to 49 new ones. The saved position
  is bound to the project, suite and that case's located revision. A missing
  or changed boundary expires the position: the next scan starts at the
  beginning without marking unseen cases as removed. Rate limiting instead
  preserves the position for retry. Missing paging metadata and unexpected
  duplicate IDs prevent reconciliation.

  At the end of a list, the synchronizer checks each previously indexed
  but unseen case using the indexing account's `get_suite` and `get_case`.
  A case still in the suite restarts the scan. Only an exact case ID with
  a different valid suite or an explicit deletion flag retires the old
  item and its reader grants. No text from a moved case is indexed.
  Each positive departure takes three requests: suite, exact case, suite.
  One poll checks at most six omitted cases. The last listing and six
  checks cost at most 21 requests; a continuation needs at most 18 and
  resumes from its saved position without listing the suite again.
  Confirmed batches commit separately until every batch finishes.
  A refusal, ambiguous 404, malformed result or outage leaves the entire
  affected batch pending with backoff. Check the indexing account's access
  and the case in TestRail if retries persist. An installation that hides
  permanently deleted cases without returning deletion metadata may need
  operator intervention; the connector does not guess from an error.
  Reader lookups still require independent verification.

  Upgrade all pollers together. Old numeric positions expire on resume.
  Refresh the collection and recheck it under each reader's own identity:
  the previous single-body revision cannot stand in for a located case.
  Offset-based pages are not a snapshot. A new case never seen by the
  indexer or a change after a successful check may wait for the next scan.
  Restart synchronization after edits settle and qualify paging, sharing,
  edits and revocation in the target installation.

- `xenforo`: set the forum `/api` root and a scoped user API key. Select a
  forum node to read visible first posts. Never provide a master key or use
  permission bypass headers; no separate reply or attachment access.

- `discourse`: set the forum root and `username:api_key` scoped to the
  required reader. Select a category. Opening posts only; private messages,
  replies and hidden posts are excluded. Never follow provider pagination URLs.

  For both forum adapters, drain older pollers on upgrade. Old scan cursors
  restart. Recheck prior topic order before fetching the next four opening
  posts. Verify up to eight omitted IDs per poll: an explicitly visible topic
  must belong to a different category or forum. Discourse may return the
  thread body with category information; the check ignores it. XenForo
  requests thread metadata without the first post. Hidden, private and
  missing topics do not prove a move. Restore access or review the collection
  if a check remains blocked.

- `braintrust`: use `/v1` and select a dataset. Return only input and
  expected output, never trace metadata, comments or audit records. Live
  verification searches at most ten current pages; a deeper row is withheld
  until a separately authorized read can verify it. Recheck an omission
  against the same dataset. A rediscovered row restarts the scan. Absence
  or an inaccessible row requires review, not automatic removal.

- `drupal`: use the site's `/jsonapi` base and OAuth bearer. Discover
  node bundles exposed by the API, then select an approved wiki bundle.
  Verify omitted IDs with the bundle's status and changed fields only.
  Require an explicit unpublished state, not a missing or inaccessible node.
  Retrieve processed published bodies only; skip raw editor input, comments
  and linked resources.

- `gitbook`: configure the exact `/v1/spaces/SPACE_ID` base. Read up to
  four active document pages per request. A changed active revision expires
  the cursor. Do not evaluate expressions, expand cross-page references,
  or retrieve hidden, conditional or no-index subtrees.
  Bind the cursor to the visible page list as well as the revision. Confirm
  an explicit no-index flag for up to five omitted pages per poll. An
  inaccessible branch or missing page does not prove an exclusion.

  Drain old pollers before upgrading GitBook, Document360 or Slab. Older
  scan cursors restart. Omitted items lose prior reader proofs until the
  next authorized verification.

- `web` and `google.sites`: configure the exact public HTTPS URL, with
  empty credentials. These adapters read a single published page, never
  follow redirects, expand links, send cookies or crawl another location.
  Private Google Sites and script-only content require a separately
  authorized source. DNS results are screened and pinned for each fetch.
  Synchronization requires exactly one `content` item in `page` and no
  continuation. A missing or denied URL suspends prior reader proofs;
  it cannot become a successful empty scan or remove the indexed page.

- `box`: use the REST `/2.0` base. Discover the root and its folders,
  then select one folder. Read direct text children at a pinned file version.
  Only the documented Box download origin receives the temporary URL; it
  never receives the OAuth bearer. Confirm omitted IDs by active parent
  and file type or an explicit trash/deleted status. Check at most eight
  omissions per poll (22 requests including transfers).

- `dropbox`: use `https://api.dropboxapi.com/2`. Discover top-level
  folders or select a known folder ID. Read direct text children by stable
  file ID, checking current file revision and folder after download.
  File downloads use Dropbox's fixed content host, not an arbitrary link.
  Recheck the selected folder path around each of up to three omitted
  files (21 requests per poll). An explicit cursor reset restarts the scan.

  For Box, Dropbox and Egnyte, drain older pollers before upgrading.
  Old cursors restart. Verify the prior page before downloading the next
  files. Recheck an omitted file before retirement. A current text file in
  the same folder restarts the walk. A 404, denied or incomplete metadata
  leaves the omission unresolved. Investigate source access and honor the
  retry deadline; a replacement needs new proof even with an identical name.

- `gong`: configure the regional `/v2` API base and `access_key:secret`.
  Select `calls` only for identities authorized to use all calls visible to
  the credential. Keep sentence offsets and original text, without speaker
  profiles, recordings or related CRM entities. Check the previous call page
  before fetching more transcripts. A missing transcript does not mean the
  call was deleted. Recheck the call metadata once; restart if still visible
  and hold an inaccessible call for review.

- `zoom`: configure the Zoom `/v2` API base and a delegated user token.
  Discover the user ID and scan their default recording window for completed
  transcripts. Read by occurrence UUID, not the recurring meeting number.
  Only provider-authorized transcript downloads are allowed. Video, audio,
  chat and attendee details do not become documents. Recheck the owner on
  empty windows too. Recheck download permission, topic and creation time
  after each transfer. An omitted recording is not proof of deletion: the
  default recording window moves. Confirm up to seven omissions per poll by
  host, occurrence and explicit `DELETED_OR_TRASHED` restriction. Investigate
  persistent restarts for older, still-accessible recordings.

- `productboard`: use the `/v2` API base. Select feature or initiative
  entities. Only name, description and archive status are requested, without
  owner email, user records, relations or custom fields. Verify omitted
  entities by exact ID, selected type and an explicit archive flag, without
  requesting the name or description.

- `fireflies`: use the API host (the adapter appends `/graphql`). Bind
  the collection to the token owner ID. Scan or search visible transcripts,
  then read current timecoded sentences. No recording URLs, attendee list,
  speaker identity inference or public transcript links are requested.
  Recheck an omitted ID under the same owner without requesting sentences.
  A null result cannot prove deletion; a visible ID restarts the scan.
  For Fireflies, Gong and Zoom, drain older pollers before upgrading. Older
  scan cursors restart; continuation checks also compare the previous page.

- `zulip`: use the server `/api/v1` endpoint and `email:api_key` for the
  current user. Discover subscribed channels, narrow search by channel ID,
  and verify current subscriptions before and after a scan, search or read.
  Confirm an omitted message only when the same ID is now in another
  subscribed channel. Private messages are excluded.

- `discord`: set the approved guild text channel base ending in
  `/api/v10/channels/CHANNEL_ID`. Use a bot credential with history and
  Message Content enabled. Direct messages and other channels are excluded.
  The bot's access does not prove the human requester's membership.
  Check the selected channel and guild before and after reads. Only a
  confirmed edit leaving an attachment and no text establishes withdrawal
  from this text selection. Empty text by itself may reflect lost access.

  For Discord and Zulip, drain old pollers before upgrading. Old scan
  cursors restart. Recheck the prior page, suspend proofs for every
  omission, and check at most six missing IDs per poll. Missing responses
  are not deletion evidence. Losing channel access invalidates reader
  proofs for the whole selection; restore visibility before retrying.

- `s3`, `r2`, `oci.storage`: use the regional S3-compatible endpoint of
  one bucket. Provide a compact JSON credential with `region`, `access_key_id`,
  `secret_access_key` and an optional `session_token`. Use region `auto`
  for R2 and an S3 Compatibility API key for OCI. Each listing or download
  is signed for that endpoint. Read UTF-8 .txt, .md, .json and .csv objects
  with an ETag precondition. This mode requires ListBucket and GetObject;
  it does not create public links or download non-text objects.

  Recheck the previous page of keys and ETags before downloading a
  continuation. A changed key or rejected token restarts the walk.
  Downloads require a matching response ETag. A terminal list alone
  cannot remove a key. Suspend its reader proofs, then check the exact
  prefix and the signed key. Only a complete listing with matching
  `Prefix` and `KeyCount`, followed by a 404 `NoSuchKey` naming the
  same key, confirms absence. For Garage, use a path-style bucket
  endpoint ending in `/BUCKET`. Garage 2.6.0 returns a `Resource` in
  place of `Key`; its encoded path must match the signed request exactly.
  A generic 404, conflicting fields or denied request keeps the scan
  unresolved. Check how the service and any proxy handle
  these fields before deployment. A poll makes at most 22 requests:
  two list pages, four downloads and eight pairs of absence checks.
  Drain older pollers on upgrade. Old raw tokens restart the scan.

  A provider-side permission change can leave a previously verified
  citation visible for up to five minutes. A denied personal lookup
  withdraws that object's proof; it does not establish that access to
  every other key was revoked. Disconnect the reader in OpenEmployee
  when immediate withdrawal of all their proofs is required.

- `google.cloud_storage`: use the JSON API bucket base ending in
  `/storage/v1/b/BUCKET`. Select that exact bucket. Read four text objects
  per page (UTF-8, Markdown, JSON or CSV) with an exact generation condition.
  Object keys are opaque IDs, never paths to local files or alternate hosts.
  Require a single matching `x-goog-generation` on download. A metadata
  read can confirm a key now points to a non-text object. A current text
  object restarts the scan; a missing or denied key stays unresolved.

  For Google Cloud Storage and Azure Data Lake, drain old pollers before
  upgrading. Older cursors restart. Validate conditional reads and required
  response headers through any intermediary. A poll uses at most two list
  pages, four downloads and eight omission checks (14 requests).

- `airtable`: use `/v0`. Discover visible bases and explicitly select one
  text column from one table. The collection is `BASE_ID|TABLE_ID|FIELD_ID`.
  Only that field is requested and returned, without linked record expansion,
  formula fields or file attachments. Recheck the selected name and type
  before and after each read. An exact record check uses a RECORD_ID()
  filter with that same column. An absent row or empty cell cannot establish
  deletion. For Airtable, Braintrust, Loopio and Highspot, drain old pollers
  before upgrading. Older cursors restart; continuation checks compare the
  previous page as well as the current page.

- `hubspot`: use the CRM v3 API base ending in `/crm/v3`. Probe company and
  deal permissions separately. Read names and descriptions only, not contact
  associations or deal values. Search is limited to HubSpot's result window.
  For an omitted record, request only `hs_object_id` under the selected object
  type. Only a 404 on the active lookup allows an archive check. Require the
  same ID, explicit archive status and a valid archive timestamp.

- `salesforce`: select the approved instance and REST API version ending in
  `/services/data/vVERSION`. Discover queryable Accounts, Cases and Opportunities.
  Read only record ID, name (or case number and subject), description and
  last modification time. No relationship expansion or caller-supplied SOQL.
  Confirm a soft deletion with a fixed `queryAll` lookup of `Id,IsDeleted`
  for the selected object. Require the exact ID and object type. A purged
  record can be indistinguishable from lost visibility.

  For these CRM sources, drain old pollers before upgrading. Old scan
  cursors restart. Recheck the prior page on continuation, then verify
  up to eight omitted records per poll. Revoke reader proofs for all
  omitted records before the first check. A still-active record restarts
  the scan. A denied, missing or ambiguous response never proves removal.
  Restore access or review the collection if verification cannot finish.

- `coda`: use the authorized `/apis/v1` base. Discover accessible documents
  and extract plain text from visible canvas pages, excluding hidden pages,
  linked tables and embedded content. Stop if a page exceeds 500 content
  elements or changes while being read.
  Recheck the previous page of metadata before requesting content. An
  omitted page must be visible and explicitly converted to an embed or
  sync page before it can leave the canvas selection. A hidden page,
  including one hidden through an ancestor, does not establish removal.

- `canvas`: use the Canvas `/api/v1` base. Discover actively enrolled
  courses and read published, unlocked page bodies as text. Re-read via
  `page_id:ID` to avoid a numeric URL slug resolving to the wrong page.
  Only explicit unpublication of the same course page proves withdrawal.
  User locks and student-specific visibility restrictions do not.

- `zendesk`: use the site `/api/v2` base with an authorized agent token.
  Discover organizations and reconcile just their visible ticket descriptions.
  Recheck the organization on direct reads. Do not retrieve private notes,
  comment history or attachment bodies. An omitted ticket needs a matching
  ID and a different organization or explicit deleted status. A closed
  ticket in the same organization is still in scope.

- `bookstack`: use the installation `/api` base and `token_id:token_secret`.
  Select a book; the adapter filters pages before fetching their own Markdown
  or stored HTML and checks the current book on direct reads. HTML pages
  require `raw_html`; the rendered `html` field can expand pages from other
  books. Include tags remain literal. No image or attachment downloads.
  Compare timestamps from the listing and individual read.
  For omitted pages, require the exact page ID in a different book.
  A missing page or a draft does not establish a move.
  Drain old readers and pollers before upgrading. Migration 172 withdraws
  earlier reader proofs and restarts BookStack scans from the beginning.
  Previously paused collections stay paused, and existing retry deadlines
  apply. A complete scan and a fresh personal read are required before
  indexed text is available again.

- `freshdesk`: set the site `/api/v2` endpoint and the agent API key.
  Discover groups, search each group by numeric ID and read current ticket
  subjects and descriptions. A search larger than 300 matches fails closed;
  the provider does not expose additional pages through this search API.
  Require each page to match the initial count. An omitted ticket needs a
  verified change of group or an explicit deletion or spam flag.

  For Zendesk and Freshdesk, drain old pollers before upgrading. Legacy
  scan cursors restart. Recheck the previous page and up to eight omitted
  tickets per poll. The normal ticket endpoint returns the ticket body, but
  a departure check uses only identity, scope and status. Missing tickets
  and unknown or null organizations or groups do not establish removal.
  Restore visibility or review the collection if a check remains blocked.

- `clickup`: use the `/api/v2` base and OAuth bearer. Discover authorized
  workspaces; select an entire workspace to retrieve the caller's visible
  tasks, including closed tasks. Require the current workspace ID and an
  explicit archive flag. Omitted tasks are checked by task ID for a change
  of workspace or an archive. The task endpoint returns a full object;
  only identity and scope are used during that check.
  Personal-token authentication and custom fields are not included.

- `youtrack`: use the installation's `/api` base. Discover projects, scan
  issues under `/admin/projects/PROJECT_ID/issues`, and re-read current
  summary and description by database ID. Exclude comments and custom fields.
  Confirm an omitted issue's current project by database ID. A readable issue
  number can change and cannot stand in for the original ID.

- `asana`: use the API 1.0 base. Discover active projects and retrieve
  task names, completion and notes. Direct reads require current membership
  of the task in the selected project, including for multi-homed tasks.
  Check omitted tasks by GID and all current project memberships. Confirm
  the original project is still visible and active before accepting a move.

  For these three trackers, drain previous pollers before upgrading. Old
  scan cursors restart. Each continuation rechecks the prior page; a changed
  or overlapping page restarts the scan. Suspend prior reader proofs for
  all omitted items and verify up to eight per poll. Active in-scope items
  trigger a rescan. Missing, ambiguous and denied results do not prove a
  move or deletion. Restore source visibility or review the collection if
  a permanent deletion leaves the scan waiting for confirmation.

- `onedrive` and `sharepoint`: set the delegated Graph v1.0 drive base
  ending in `/me/drive` or `/sites/SITE_ID/drive`, respectively. Discover
  the root or select a known drive and folder pair. Scan direct children,
  including UTF-8 text, Markdown, CSV and JSON. Skip shortcuts, external
  drives, nested folders and non-text formats. Downloads use a separate
  request to a validated Microsoft download origin without the Graph
  credential. The temporary URL never enters the document or its citation.
  Recheck the parent, eTag, name, web URL, media type and modification
  time before releasing content.

  A folder listing can skip a live item if an earlier child moves between
  pages. The poller suspends cached and in-flight reader proofs for omitted
  files before checking up to eight IDs per poll. It requests only
  `id,parentReference,deleted,remoteItem`. A different named parent or an
  explicit deletion for the exact item on the same drive confirms departure.
  An item still in the folder starts a new scan. An unresolved 404, denial,
  shortcut, changed drive identity or malformed reply is not a deletion.
  Check the indexing identity and selected drive if sync stays blocked.

  A poll makes at most 21 requests: one four-child listing, up to three
  calls per text file and eight departure checks. Larger omission sets
  continue in metadata-only batches. A 429 keeps the current checkpoint
  and respects `Retry-After`. A repeated continuation or overlapping file
  IDs resets the traversal. The listing is not a snapshot or a change feed.
  Reopen the source as the reader to reestablish access after recovery.
  Stop older pollers before upgrading to avoid mixing removal rules.

- `bitbucket`: set the Bitbucket Cloud REST 2.0 repository prefix ending
  in `/repositories/WORKSPACE/REPOSITORY`. Discover its UUID and reconcile
  pull requests in every state. Check the **destination** repository even
  for forks. The scope includes title and description, not code, files,
  comments or source-repository contents. Select the exact braced UUID.
  A changed state filter, page size or inconsistent total invalidates the
  page. Recheck the previous page and restart older numeric checkpoints.
  An omitted PR requires a direct read. A live PR restarts the scan;
  missing or denied access is not proof of deletion. Investigate the
  destination grant if the scanner stays blocked.

- `gitlab`: configure a hosted or self-managed REST v4 base ending in
  `/api/v4`. Discover member projects with read_api, select a numeric project
  and scan, search or read project issues by IID. Recheck the returned
  project on every result, including moves. A short page can continue by
  `Link` or `X-Next-Page`; the two must agree when both are present.
  A moved issue's text is not indexed. Check the original project, IID,
  global issue ID and explicit `moved_to_id` before retiring it. A 404,
  access denial, or older revision without global identity cannot prove a
  transfer. The scanner checks up to eight omissions per poll after checking
  the current and previous pages. Older numeric checkpoints restart.
  Comments, source files and linked confidential issues are separate resources.

- `notion`: register `https://api.notion.com/v1` with Read content and
  [Notion-Version 2026-12-01](https://developers.notion.com/reference/versioning).
  Share the intended pages with the connection. Page search returns
  candidates; it does not prove that every accessible page was discovered.
  [Filter by title or select a page by UUID](../../deploy/notion.md).
  The verified source owner must still be able to read the exact page.
  Synchronization also checks access using the approved index credential.
  Give the indexing connection and
  each authorized reader their own bindings. Neither binding grants the
  separate [reviewed status change](../../deploy/job-actions.md#notion-page-review).

  A complete listing can miss a note moved into an earlier section.
  The poller checks up to two omitted blocks per subsequent poll using
  `verify_notion_departure`. A live note in scope restarts traversal;
  a masked 404 cannot establish removal. Drain older pollers before upgrading.
  See [block traversal limits](../../deploy/notion.md#block-traversal-limits)
  for supported content, nested access checks and checkpoint recovery.

- `outline`: use the deployment's `/api` base and a scoped bearer.
  Discover collections, scan or search published documents in one collection,
  and read current Markdown by ID. Archived, deleted, draft or transferred
  documents cannot be reused as live evidence. No public share IDs are sent.
  Outline can supply a `nextPath` even on the last page. When a total
  is present, the adapter checks it against the offset and returned rows.
  It never sends credentials to a provider-supplied pagination URL.
  For an omission, verify an explicit archive or deletion timestamp, or
  a published document in a different collection. A missing publication
  date alone cannot prove removal.

- `confluence`: configure the Cloud REST v2 API base ending in
  `/wiki/api/v2`. Discover current spaces and select a numeric space ID.
  Read current page storage markup as text, without resolving macros or
  fetching linked content. The full space and version are rechecked on read.
  Drain older pollers before upgrading. The [space sync guide](../../deploy/confluence.md)
  covers header and body cursors, direct checks for omitted pages, and
  reader access during a restart.
  This variant does not implement the Data Center API.

- `mediawiki` and `wikipedia`: use the path containing api.php (typically
  `/w`). Select one numeric namespace. Discovery uses siteinfo, scans and
  search use native generators and direct reads use stable page IDs.
  Drain old pollers before upgrading. Legacy scan cursors restart. Continued
  scans compare the previous page. Verify up to eight omitted IDs per poll
  using only page info: the same page must have moved out of the selected
  namespace or become a redirect. Do not follow the redirect. Suppression,
  denial, or a missing page does not prove removal. A still-current page
  restarts the scan.
  Retain the visible main revision's source text, not transcluded pages,
  hidden revisions, attachments or link targets. MediaWiki needs an OAuth
  bearer. OpenEmployee registers Wikipedia as a public source: leave the
  index credential empty and do not bind a personal identity. The standalone
  SDK also accepts a Wikimedia bearer. The Wikipedia origin must be a language site under
  wikipedia.org, or a loopback fixture.
  For a [reviewed MediaWiki amendment](../../deploy/job-actions.md#mediawiki-text-amendment),
  configure a separate named work account. That action never runs on the
  Wikipedia or knowledge connection.

- `teams`: use Microsoft Graph v1.0 with delegated team, channel and
  message read grants. Discovery returns channels from one joined team per
  page, selecting by the composite team and channel ID. Read or scan top-level
  channel posts. Recheck the joined team and visible channel before and
  after each scan step or direct read. A partial membership list stops the
  request. Skip deleted posts and verify both identity fields. This does
  not index replies, private chats or attachments; files must satisfy their
  own SharePoint or OneDrive access checks.

  A continuation is scoped to the team and channel. The poller checks
  the previous page again after loading the next one. Edited or overlapping
  roots, repeated skip tokens and older raw cursors restart the walk.
  A terminal page can omit a live post. The poller suspends reader proofs
  on omitted posts, then checks root metadata for up to two IDs per poll.
  Only the same root with a valid deletion timestamp confirms deletion.
  A current root restarts the scan. A 404, wrong channel or reply cannot
  retire a post. A refusal can mean lost channel membership, so cached
  channel access must be proven again. A 429 retains the checkpoint and
  retry deadline. Check tenant support for the metadata-only `$select`
  and the 16-request maximum per poll. Drain older pollers before upgrading.

- `google.gmail`: set the Gmail v1 API base. Use gmail.readonly for the
  effective mailbox. Discover labels and select a label ID. Search a phrase
  or scan eight message references at a time; fetch their current label
  membership and inline UTF-8 MIME bodies. Prefer plain text, parse HTML
  without loading embedded resources and ignore attachments. The returned
  timestamp is Gmail's internal receipt date; historyId contributes to the
  revision and is not a wall-clock modification time. Ordinary label
  selections exclude Spam and Trash, even if another label is present.
  Select `SPAM` or `TRASH` explicitly to scan that label.

  After the last page, the poller suspends reader proofs on omitted messages.
  It requests only `id,labelIds` in minimal format for up to eight omissions
  per poll. Only the exact ID with explicit labels outside the selection
  confirms a move. A 403, 404, or missing label list cannot establish a
  deletion. Investigate mailbox access if the scan stays blocked. A full
  poll costs at most 17 requests: one list, eight full reads, and eight
  minimal checks. Further checks resume without relisting.

  A message still in scope, an explicitly rejected page token, or an
  overlapping continuation restarts the scan. Mixed responses and rate
  limits keep the last checkpoint. Wait for `due_at` before retrying.
  Drain older pollers and restart in-progress scans when upgrading.
  These are paged label scans, not Gmail History API or Pub/Sub imports.

- `linear`: set the approved API base (normally `https://api.linear.app`).
  With a user-scoped OAuth read token, discover teams, scan or filter
  titles/descriptions and read issues by immutable UUID. Use the team's
  canonical UUID, not the team name or key. The list and direct read both
  verify the current team and exclude archives. A partial GraphQL error
  fails the page. No comment or attachment expansion.

  Scans verify the previous page after fetching the next one. An edited
  or overlapping page, an expired continuation, or an old raw cursor
  restarts the scan. The end of a list alone does not prove removal.
  Reader access to omitted issues is suspended. The poller checks only
  issue ID, team ID and archive time, up to eight omissions per poll
  (at most ten GraphQL calls including both list pages). A transfer or
  explicit archive retires the old entry. A current issue restarts the
  scan. A missing or inaccessible issue needs investigation; neither is
  proof of deletion. Respect `due_at` after throttling. Drain older
  pollers before upgrading.

- `jira.cloud`: use the authorized OAuth site prefix and REST v3, with
  read:jira-work. `jira.data_center`: the approved installation base and a
  bearer PAT for REST v2. Discover projects; scan, search summary/description
  and read by numeric project and issue IDs. Cloud uses enhanced search
  tokens and extracts text nodes from Atlassian Document Format. Data Center
  uses offsets and plain/wiki-text descriptions. Neither requests restricted
  comments, attachments or linked records. Verify customer versions separately.

  Mixed results with errors or warnings, inconsistent totals and ambiguous
  terminal pages do not advance the checkpoint. A rejected Cloud token,
  repeated continuation, offset beyond the new total, or issue repeated
  across pages restarts the scan. After a terminal page the poller suspends
  reader proofs for omitted issues and checks up to eight IDs per poll
  using only `fields=project`. An issue still in the project restarts the
  scan. Only a different project on the same numeric issue confirms a move.
  A 403 or 404 may hide a private issue: keep the record and investigate
  project access or deletion separately. A 429 preserves the checkpoint;
  wait for `due_at`. Later batches resume without relisting. Drain older
  pollers before upgrading and restart in-progress Jira scans to recheck
  the project from the beginning.

- `google.drive`: use the Drive v3 endpoint and drive.readonly. Discover
  folders and select an exact folder ID. Scan or search direct children:
  Google Docs (plain-text export), UTF-8 text, Markdown, CSV and JSON.
  Four files per page; download and re-check the current folder, revision
  and download capability before returning any content. Unsupported formats,
  shortcuts, attachments and subfolders require separate selection or tools.
  The poller retains the checkpoint on an incomplete search or HTTP 429;
  wait until `due_at` before retrying. An explicit Drive page-token rejection,
  a repeated continuation or a duplicate file on a later page of the same
  scan sets `cursor_expired`. The poller discards the rejected page and
  restarts at the selected folder. Duplicate IDs on the first page,
  invalid IDs or a list that also reports an error are `malformed`.
  These lists are rejected before downloading files or checking omissions.

  After the final list page, the poller checks previously indexed files
  missing from the list by ID, up to eight per poll. A different named
  parent or explicit trash state confirms departure. A file still in the
  folder restarts the scan. A 404 can mask lost access: neither it nor a
  refusal, incomplete metadata or a rate limit confirms deletion. Check the
  indexing account's access if sync stays blocked. Confirmed batches can
  update removal counts before the last completed scan time advances.

  OpenEmployee clears cached and pending reader proofs for omitted files
  before checking them. A missing or denied response during ordinary
  listing or transfer clears those proofs for the entire collection.
  To use the indexed copy, citations or a dependent
  calculation again, repeat the lookup with a reader who still has access.
  Restoring indexing access alone does not restore reader permissions.
  These checks use paged reconciliation, not a changes feed or a snapshot.

- `microsoft.graph`: use the Graph v1.0 base and delegated Mail.Read. Discover
  the caller's top-level Outlook mail folders and select a folder ID to fetch
  plain-text messages (no attachments). The adapter requests immutable IDs,
  verifies each parent folder, and uses only Graph's numeric page offset
  after validating the continuation origin, folder and query. No application
  account or mailbox supplied by the worker is accepted.

  During a scan, the poller records the exact offset and a fingerprint of
  the preceding page, without saving message text in the checkpoint. After
  reading a continuation it rechecks the preceding page. A shifted boundary,
  overlapping messages or a changed revision triggers `cursor_expired`. This
  also clears saved and pending reader proofs for the inconsistent folder
  listing. Reopen the source with the reader's own access after recovery.

  A terminal page alone does not prove a message left the folder. For up to
  eight previously indexed omissions per poll, OpenEmployee requests only
  `id,parentFolderId` from `GET /me/messages/{immutable-id}` in the same
  mailbox. It does not fetch the body from another folder. A different
  named parent for the exact message confirms a move; the same parent
  restarts the scan. Reader proofs for omitted messages are withdrawn
  before these checks. A poll makes at most ten Graph requests.

  A 404 may indicate a permanently deleted message or loss of visibility.
  It leaves sync at `missing` instead of declaring a removal. A 403, partial
  response or missing parent also cannot establish a move. Check the indexing
  account and folder permissions; a permanently inaccessible ID can keep
  reconciliation pending. On `throttled`, wait for `due_at`. Confirmed
  batches can advance the removal count before the scan completes.

  **Upgrade:** drain old pollers before restarting them with this version.
  Older numeric message checkpoints restart once from the selected folder;
  pass each new cursor back unchanged. Folder discovery is unaffected.
  This is bounded reconciliation, not a mailbox snapshot or delta feed.
  Verify pagination, moves and throttling in the intended tenant before
  relying on live delivery.

- `github.issues`: set the base to the approved REST repository prefix
  (for example, `https://api.github.com/repos/OWNER/REPO`). Discover and scan
  `issues`, including pull requests, and read a numbered item. Reads cover
  title, state and body, not comments, files or review threads. Walk the
  creation-ordered pages again for edits and compare revisions. Require
  the exact repository URL, a global issue ID and a local number. A short
  page may carry a continuation. The poller resolves numeric repository
  aliases against the approved endpoint and requests subsequent pages
  from that same endpoint. Recheck the previous page before committing.
  An old numeric cursor or edited page restarts the scan.

  A missing issue may have moved or become private. Suspend reader proofs
  and recheck the exact number. A current item restarts the scan. A 404,
  410 or redirect does not prove a deletion. Investigate an unresolved
  issue or repository grant; a signed refresh alone cannot retire it.
  Drain older pollers before upgrading.
- `slack`: use the Web API base ending in `/api` with the effective employee's
  eligible user token. Discover joined public or private channels, search an
  exact phrase within a member channel, and read a top-level message by
  timestamp. Reads and searches check the channel name and membership
  before and after a successful lookup. Search checks every result's
  channel ID. Hidden messages, deletion events and replies are excluded.
  A page may have no eligible roots and still carry a continuation.
  No synchronization, history crawl or automatic scope expansion.
- `onyx`: optional, separate from the native inventory. Supply an existing
  deployment's `/api` base, user-scoped Search Read token and exact document
  set name. [Raw search](https://docs.onyx.app/developers/api_reference/search/raw_search)
  requests matching sections without query expansion or adjacent chunks.
  The supported API has no pagination or stable result IDs. Section digests
  distinguish results within one request; do not reuse as durable identities.

Run `cargo test --locked -p openemployee-connectors` with no external accounts.
These loopback fixtures verify wire requests, limits, failure handling and
normalization. They do not certify live accounts, provider terms, distribution
eligibility, index consistency, or a complete job.

Opt-in live check: `cargo run --locked -p openemployee-connectors --example wikipedia`
queries English Wikipedia anonymously for a fixed public phrase and reads
the first revision back. It sends no company search terms or credentials
and does not run during normal tests.

The independent `cargo run --locked -p openemployee-connectors --example public_page`
smoke check reads example.com over HTTPS twice and compares revisions.
It does not qualify private sites or authenticated web crawling.

## Private mail certificates

For an IMAPS server with a private certificate authority, set
`OPENEMPLOYEE_IMAP_TRUST` on every API and worker process that opens a
mailbox. Supply a JSON array, for example:

```json
[{"host":"mail.example.org","ca_der_base64":"BASE64_OF_CA_CERTIFICATE_DER"}]
```

Obtain the **public CA certificate** from the mail operator. Convert it
with `openssl x509 -in root.pem -outform DER | openssl base64 -A`.
Keep the private key off the application hosts. Restart the processes
together when rotating trust. Each entry replaces public roots for one
exact, case-insensitive hostname. Other hosts keep public trust. TLS still
checks the server name and certificate validity before login. There is no
plaintext fallback. Unset the variable to use public roots everywhere.

Use one entry per host, up to 32 entries and 96 KiB total. Do not include
ports, paths, wildcards or credentials. An invalid entry or duplicate
hostname stops IMAP client creation. The connection endpoint, mailbox
password and model inputs cannot override this operator configuration.

## Read-only SMB mounts

The Linux host operator supplies a **separate dedicated read-only account**
and a mount for each share binding. A human or worker may use that source
only under an explicit authorization to use that same account. Its rights
cannot stand in for the rights of an unrelated employee. Mount the share
root in the reader's mount namespace with SMB 3.0, 3.02 or 3.1.1, read-only,
`serverino`, `cache=none` and `actimeo=0`. The mount must expose the
expected username and remote source in `/proc/self/mountinfo`. A guest,
multiuser or writable mount fails closed. The SMB password belongs to the
host's mount manager; OpenEmployee neither mounts the share nor receives it.

Point `OPENEMPLOYEE_SMB_CONFIG` at a private absolute JSON configuration
file, owned by the reader or root and readable only by the owner (for
example mode 0600). Neither it nor its parent paths may use symlinks.
Use a fresh random binding key of at least 32 ASCII characters for each
alias. Store the raw key only as the broker's encrypted connection credential
and put its SHA-256 hex digest, without a trailing newline in the hash input,
in the operator file. The digest placeholder below must be replaced.

```json
{
  "version": 1,
  "shares": {
    "finance": {
      "mountpoint": "/mnt/oe-finance",
      "source": "//fileserver/finance",
      "username": "oe_finance",
      "binding_sha256": "<64 hex characters>"
    }
  }
}
```

Use an absolute mountpoint and a single share name without whitespace.
The reader checks the operator binding and effective kernel mount ID before
and after each request. Linux 5.8 or newer must permit `statx` and
`openat2` in the reader's namespace. Reads use directory-relative handles
with no traversal, symlinks or mount crossings. The direct root directory
is limited to 4,096 entries. Supported text files are UTF-8 .txt, .md, .json
and .csv, at most 1 MiB each, four per page. Nested directories, hidden
files and hard links are not supported. A directory change while paging
expires the cursor. Rotate the binding key to invalidate an old connection.

The fixture suite exercises real local directory handles, symlink and hard
link rejection, namespace changes, configuration ownership and synthetic
kernel mount records. A real CIFS share, live account revocation and remote
inode persistence across server restarts are separate qualification steps.
IMAP fixtures exercise the SDK over a loopback TLS server with an ephemeral
certificate. Separate duplex fixtures check parser limits. A live mailbox and
provider-specific behavior remain unqualified.
