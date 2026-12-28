# Select Notion pages for company knowledge

Use a Notion connection with **Read content** and explicitly share the
intended pages with it. OpenEmployee uses the
[2026-12-01 API](https://developers.notion.com/reference/versioning).
The [reviewed page status action](job-actions.md#notion-page-review) uses a
separate work connection. Selecting a page never enables that action.

In **Knowledge > Connected sources**, choose the Notion connection, then
open **Select a Notion page**. Search by title or leave it blank to browse.
If two pages have the same title, compare their page IDs. **Next page**
can be available even after a page of filtered-out results. Choosing a row
only fills the form. Confirm the ID, display name and retrieval mode, then
choose **Select collection** to verify access and save that page.

## Prepare the connection

The API paths below start at `/api/v1/knowledge`. Use the authenticated
company administrator who owns the source. Configure the operator credential
key on the API and knowledge poller.

1. Register `POST /sources` with `provider: "notion"`, a display `label`,
   and `endpoint: "https://api.notion.com/v1"`. Include an approved
   `index_credential` if synchronized retrieval is needed. Store the
   returned connection ID. An indexing credential cannot browse the picker.
2. Verify the owner's identity using the configured independent identity
   flow. A local administrator session alone cannot establish consent.
   Bind the owner's Notion account at `POST /sources/{connection}/bind`
   with the owner's `principal_id`, provider `subject`, `credential`
   and UTC `expires_at`. The owner needs current page access even when
   an indexing credential is already configured.

## Find a page

Send `POST /sources/{connection}/fetch`:

```json
{"operation":"discover","query":"policy","cursor":null}
```

Omit `query` to browse without a filter. A supplied title filter must be
nonblank, contain no control characters and fit 256 UTF-8 bytes. Notion's
[title search](https://developers.notion.com/reference/post-search)
returns candidates, not a complete inventory or a contents search.
One request returns at most 50 page IDs and display names. The display
names collapse whitespace and fit 160 UTF-8 bytes. Use IDs to distinguish
duplicate or truncated names.

```json
{
  "items": [
    {"id":"33000000-0000-4000-8000-000000000001","name":"Cutover policy"}
  ],
  "next":null
}
```

If `next` is non-null, send it as `cursor` with the **same** query, even
when the current page is empty. The API seals the upstream cursor for 15
minutes and binds it to this source, owner, identity and filter. Start
again without the cursor after expiry, a credential change or a new filter.
Browsing writes no collection, membership, document or scan request.

## Select one scope

Send `POST /sources/{connection}/select` once for each intended page:

```json
{
  "label":"Finance policy",
  "external_id":"33000000-0000-4000-8000-000000000001",
  "synchronized":true
}
```

An explicitly supplied compact or dashed page UUID works even if the
page hasn't appeared in search. The same checks apply. OpenEmployee
[retrieves the page](https://developers.notion.com/reference/retrieve-a-page)
by ID with the owner credential. When `synchronized` is true, it also
checks that exact page with the index credential. No indexing credential
can substitute for denied owner access. A missing, trashed or inaccessible
page, or a binding revoked during verification, leaves no new scope.
Recheck sharing, identity and expiration before trying again.

On success, `id` is the local collection UUID. Only its owner starts as
a member. Live-only selection supports individual block reads without
queueing a scan. For synchronization, run `openemployee knowledge-poller`
and inspect `GET /collections/{id}/sync`. Each reader and
[worker](worker-research.md) still needs a separate collection grant and
their own source identity. The service rechecks upstream reader access
before releasing synchronized evidence.

## Check skipped blocks

Open **Sync status** on the synchronized page. Expand **Skipped so far**
for the current scan or **Skipped last scan** for the last completed one.
The report counts blocks the connector read but did not index, once per
position it consumed. It cannot measure the size of the workspace, blocks
hidden by Notion or descendants it did not read. Columns, column lists
and tables used for layout do not count as skips.

| Reason | What to check |
|---|---|
| Separate or linked content | Child pages, databases, page links and synced copies do not expand the selected scope. Select the intended source page separately when available. |
| Files and media | File, PDF, image, audio and video blocks are outside this text scan. |
| No text | A supported text block, code block or table row had no indexable text. |
| Archived or in trash | Notion returned a block marked archived or trashed. |
| Unsupported type | The connector could not project this kind of block. A malformed response instead fails the batch. |

The owner-only sync API returns `skip_progress` and `skip_completed`.
Each measured report contains `batches`, `separate_scope`, `media`,
`empty_text`, `archived` and `unsupported`. A zero count is measured.
A null report means no measurement is available: for example, the scan
has not started or completed, it resumed a checkpoint without counts,
or it exceeded 65,536 skipped blocks. In the last case indexing continues
without a skip total for that scan. A fresh scan starts measuring again.

Counts advance with the saved position. A successful verification-only
poll adds a batch but no skipped blocks. A failed batch, a retry of that
position or a confirmation read cannot double-count blocks. A pause keeps
the counts. A fresh scan or expired position discards partial counts
but leaves the previous completed report until another scan finishes.
The report stores no titles, block IDs or source text. A scan keeps
temporary fingerprints of its first 65,536 skipped blocks, including
across pauses and poller restarts. Even after the count becomes unavailable,
the scan still rejects a repeat of one of those blocks or of any indexed
block. A block first skipped beyond the limit has no fingerprint. A scan
that resumes a legacy checkpoint cannot reconstruct earlier exclusions.
For full duplicate checking, select smaller pages and start fresh.
Completion or a fresh scan clears the old fingerprints.

## Block traversal limits

The connector walks [block children](https://developers.notion.com/reference/get-block-children)
inside the selected page. It indexes visible rich text, checkbox state,
code and captions, equations and tab-separated table cells. It follows
ordinary paragraphs, headings, lists, toggles, quotes, callouts, columns
and tables. Child pages and databases need separate selections; linked
pages, synced copies, file bytes and unknown block types are not followed.

Synchronized citations show the block kind and ID. A table row can have
several citations: each nonblank cell has its own one-based column number.
Blank cells keep their position. In a row containing "Remit", an empty
cell and "Friday", the last value is column 3. Tabs in a cell stay inside
that cell. The connector checks that the immediate parent is a table
and that each row contains every declared cell, including blanks. It
does not guess which column is missing from a partial row. The Notion
link opens the entire row; use the locator to find
the cited cell. Live block reads still return the row as tab-separated text.
When Notion marks the first row as column headings or the first column as
row names, data-cell citations also include those labels. For example, a
search for `Acme renewal Friday` can find a cell containing `Friday 1200`
at `Table row <id>, column 3 / "Renewal due" / row "Acme"`. The value and
its numeric evidence stay separate from these location labels. Ordinary
tables do not infer headings from the first row. Blank, control-bearing
or oversized labels are omitted from the location. Display labels collapse
whitespace and fit 160 UTF-8 bytes including quotes and escapes.

For declared column headings the connector requests just the first row
from that table under the current reader's identity. It verifies the row
belongs to that table, checks its full width and rechecks the path to the
selected page. Denied, incomplete or conflicting headings cannot supply a
label. A changed heading invalidates the corresponding row proof even if
its text and edit timestamp stayed the same. Run a fresh scan, then repeat
the reader lookup. The connector binds the full heading data and layout to
the revision, including headings too long to display.

An employee or worker can look up words from two cells of the same row
without indexing the entire row as an additional copy. This identifies
a candidate block only. Neither the query nor a local grant is proof
that the reader can see the block.

For a nested block, the connector checks the containing blocks and any
column headings, then reads the target again as the same employee or
worker. If the target moved, was withdrawn or changed during these
checks, the lookup withholds its earlier text, citations and numeric
evidence. Repeat the lookup after access is restored. If the block moved
or changed, let a new scan finish first. These separate requests cannot
guarantee a single point-in-time view of the page.

After upgrading, let each selected page complete a new scan. Older
Body-only citations are replaced, not silently rebound. Refresh the
reader's access to the new revision before using it. If the reader sees
different cell boundaries, even with identical flattened text, the
indexed copy is withheld until a matching revision is verified. An
incomplete row during a reader check also withholds its citations and
numeric evidence. Repeat the lookup when the provider returns a complete
row. If the table was resized, let the new scan finish first.
The local proof is bound to one identity, grant and revision for at most
five minutes from the start of verification. A new check invalidates
the previous proof before requesting the block. Removing the local grant
or identity also invalidates the proof; an upstream-only change can take
until the next check or expiry to become visible here.

One scan step returns at most 50 children and can return an empty batch
with a continuation. The encrypted checkpoint resumes nested branches
before later siblings. Drain older pollers before upgrading. Checkpoints
from version 5 or earlier restart once from the selected page because
they lack current heading checks. The connector checks the ID, kind, edit
time and any table width of each containing block before and after each
nested children request, even if the page timestamp is unchanged.
For tables with column headings it also checks the first row before and
after reading children, carrying only a digest into the continuation. An
edit or reorder during pagination restarts the walk.
When returning to a batch it also checks block order, projected revisions
and the next-page cursor. When following a new provider cursor it rereads
the preceding batch after the new request. If someone moves a later note
into a section that the worker just read, a changed section revision
restarts the walk before the note can be marked removed. The confirmation
does not publish the preceding batch a second time.

Use the collection's sync status to distinguish a retry from a restart:

| State | What happens next |
|---|---|
| `scanning` | After the last list, `pending_recheck` can show previously indexed blocks still awaiting a direct check. The previous completion time stays in place. |
| `malformed` | The response was incomplete or contradictory. The poller keeps the last good checkpoint and retries it without publishing the batch or confirming a deletion. |
| `invalid_page` | A batch failed validation, for example because it repeated an indexed block from an earlier batch. No changes from the failed batch are saved. If retries still overlap, restart the scan from the selected page. |
| `denied` | Check the indexing connection's page access. The failed read does not replace the checkpoint or grant a reader access. |
| `missing` | A direct lookup can return 404 for an inaccessible block. Restore sharing or check the block in Notion. The poller retries; a 404 cannot confirm deletion. |
| `throttled` | The poller keeps its place and waits for the longer of the provider's retry delay and local backoff. |
| `cursor_expired` | The page, citation URL, branch, table width or resumed batch changed, a containing block was withdrawn, an omitted block was found live in scope, or the checkpoint is obsolete. The next scan starts at the selected page. |

For repeated `malformed` failures, check the provider response for a missing
table width, too few cells, a block naming two parents, or an error on
one child inside an otherwise successful list. Repeated JSON fields also
invalidate a response, including inside nested rows and pagination metadata.
The same checks apply to an employee's live read and to table headings;
an ambiguous result cannot establish access to a block.

Before removing old index entries, the connector reads the page stamp
again after the last children request. A changed stamp discards that
last batch. The stamp also covers the parent reference when Notion
supplies it, so moving the selected page can invalidate a scan even if
its link and edit time stay the same. A move does not automatically
select the parent or a sibling page.

For example, someone can move a note into a section the poller already
read without changing either the section or page timestamp. When the
listing omits that note, the poller keeps its entry, suspends prior and
in-flight reader proofs for it and schedules direct verification. It
checks up to two omitted blocks per poll. A live note still in scope
forces a new traversal. A confirmed move to another page, a trashed
block or ancestor, or a block with no indexable content can retire the
old entry. The poller checks the original block again before relying on
its ancestry. It never publishes text from these checks.

Drain older pollers before upgrading. A saved scan with progress but no
provider cursor now resumes direct verification. A refusal, interruption
or ambiguous reply leaves the batch pending. A fresh reader lookup must
still establish access. The checks cannot provide a transactional snapshot:
new blocks that have never been indexed may wait until the next traversal.

A terminal listing step can take up to 22 requests: two page reads, up to
eight containing blocks checked twice, two batches of children and up to
two header checks. A separate verification step also takes at most 22:
the selected page, a block, up to eight ancestors and a final block check
for each of two entries. Allow for that cost on deeply nested pages.

A fresh reader lookup takes two requests for a direct child: the selected
page and the target block. Nested blocks add up to eight containing blocks
and a final target check (at most 11 requests). A table with column
headings adds one first-row read and a second path check (at most 20
requests total). Deeper trees or a
checkpoint exceeding 4 KiB stop the scan instead of claiming completion.
Use a smaller selected page for deeply nested material. Verification used
loopback Notion responses and disposable Postgres. Live workspace setup
and rate limits remain unqualified.
