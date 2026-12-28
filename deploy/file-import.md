# Local FILE knowledge source

Use [media search](media.md) to compare images, audio, page regions and
video samples through an approved embedding profile. The ordinary text
extraction path described here does not send files to that profile.

Use a manually published collection to make local files searchable. Import
requires a signed-in publisher with a current collection grant. The upload
establishes no application account or external permissions. Choose a
collection whose members may receive the content: approval makes the
extracted records visible to its readers.

OpenEmployee accepts a file of up to 8 MiB, extracts it in the restricted
reader and holds a private review for the uploader for 24 hours. No original
file is retained. Keep the authoritative original in company storage. The
review shows the extracted text, location, processing method and warnings.
Review it before publishing. Unreadable, incomplete or misleading extractions
can be discarded and replaced. A change to the collection membership,
publisher binding or current document revision can require starting over.

| Source | Included in the review |
|---|---|
| UTF-8 TXT, Markdown | Lines and Markdown section context |
| CSV, TSV | Row numbers with column addresses and values |
| JSON, JSONL | Exact number literals, source lines, field paths and byte positions |
| HTML, HTM | Text with heading context, excluding scripts, forms and hidden attributes |
| UTF-8 EML | Selected headers and plain or HTML body parts; omitted attachments are flagged |
| DOCX | Body paragraphs and paragraphs in direct table cells, preserving tabs and breaks |
| PPTX | Presentation order, shape IDs, physical table cells and paragraphs in visible slide objects |
| XLSX | Visible worksheet names and cells; no hidden rows or columns, formula results or outbound links |
| ODS | Visible spreadsheet cells with sheet names and addresses, including repeated rows and columns |
| ODT, ODP | Text paragraphs with table or slide names where present |
| PDF | Physical pages and extracted line ranges; OCR for up to four textless pages within the first 16 pages |
| PNG, JPEG, TIFF | Tesseract lines, image regions and minimum word confidence |
| WAV, MP3, FLAC, OGG | Authorized local whisper.cpp transcripts with millisecond offsets; no speaker identification or authority |

Supported formats do not guarantee layout fidelity. This reader targets
searchable text, not lossless conversion. Native PDF text takes precedence
even on a mixed page, so review graphics and signatures independently. OCR
confidence below 80 percent, transcript generation, partial scans, omitted
content and truncation require an explicit acknowledgement. The extraction
limit is 2,048 records and 1 MiB of text. An unsupported or malformed input
fails closed. Only reviewed records enter the search index.

## Checking an extracted position

In Knowledge, select **Check source** and open **Source details**. For
new text, Markdown, HTML, ODT, ODP, CSV, TSV, image or transcript imports,
the reviewed record number identifies one entry in the approved extraction.
The excerpt range counts UTF-8 bytes within that entry. The screen counts
both ends from one. Long or repeated sections can have overlapping ranges.
Check the file hash and revision too. A record number is not a physical
line number, and these offsets do not refer to the raw file.

The citation and file APIs accept `X-OpenEmployee-Source-Position: include`.
When available, `locations[0].extracted` contains one-based `record` and
zero-based, half-open `start_byte` and `end_byte` positions. CSV and TSV
can also supply `cells`. Each A1 address maps to the portion of its value
inside this excerpt, in the same record-relative bytes. A quoted newline
can span multiple physical lines in a single row. Cell addresses are
omitted for ambiguous embedded tabs or text-limit warnings. Heading and
unit hints do not add quoted values. Older published files retain the
coordinates recorded at approval. Replaying the old approval cannot add
positions retroactively.

For scans, the region is the width and height of the recognized line in
pixels, measured from its upper left on the scanned image. For audio,
compare the machine transcript and its start and end times against the
recording; the time range alone does not identify a speaker.

## Search for a CSV or TSV measurement

Combine a row name with the column heading and its unit. For example,
if B1 says **Turbidity**, B2 says **NTU** on a row beginning with
**Units**, and row 3 holds the Brackenmere reading, search for
`Brackenmere turbidity NTU`. Check the heading and unit before using an
amount. Search hints are not quoted evidence. The row, its coordinates
and file hash stay unchanged. Select the relevant source rows explicitly
for [a calculation](calculations.md).

Only intact tables without extraction warnings get these hints. Use
2-32 columns of equal width across rows and distinct short column names.
For a table of annual readings, start the first row with **Year**,
**Calendar year** or **Fiscal year**, followed by at least two distinct
four-digit years and no other columns. The years can run in either
direction. For example, in a row under `Year,2025,2024`, the entry
`Lowland,-,13` gets a search hint for 2024 only. Check the actual
header and row before using the value.

Other four-digit year headings need an explicit unit marker. If you put units on a
separate row, make it the second row and put **Unit** or **Units** in
its first cell. Hints apply to populated cells in numeric columns,
including complete amounts with a supported currency code before the
number, such as `USD 32.00`. A zero is a reading. Empty cells, single
dashes and `N/A` are skipped, with no assumption about their value.

For example, if a **Charge** column has a **USD** unit row, a bare
`9` inherits both search hints. A cell reading `EUR 80`, `$80` or
`8%` keeps **Charge** without adding **USD**. The reader does not
convert a currency or decide what a symbol means. A space between a
currency code and its number can be a nonbreaking space. Two numbers
separated by a space are not one reading. If the combined hints exceed
512 bytes on any row, the table keeps ordinary passage search.

For files approved before this change, a publisher can stage the
original bytes with a new upload key in the same collection. Use the
same external ID, title and authority, and the current internal revision
as `expected_revision`. Inspect the rows and approve the new review
digest. For an identical document with the same reviewed file positions
and warnings, this replaces old table hints, including
conflicting units, without replacing the revision, citations or calculation
proofs. Replaying the
original approval returns the old receipt and does not refresh the index.

## Checking an exported JSON record

In **Knowledge**, choose **Check source**. Read the line number and field
path beside the excerpt. For example, a freight amount in the first array
element on line 4 can appear as **Line 4 / shipments / 0 / total**. Array
positions start at zero. A line counts from one, including blank lines.
In JSONL the path starts again at each record. In a formatted JSON document
the line identifies the value, which may appear below its key.

Open **Source details** for the exact field path, original byte range and
file SHA-256. Use the matching original file, before any reformatting or
line-ending changes. The screen counts bytes from one and includes both
ends. Two identical totals or overlapping quotes can occupy different
positions. An escaped character can take more bytes in the original than
in the displayed text.

On new imports the citation and its file response include
`locations[0].json` with `line`, `pointer` and a zero-based,
half-open `[start_byte, end_byte)` range in the original UTF-8 upload.
The range counts any initial byte-order mark and both bytes of CRLF.
The JSON Pointer uses `~1` for a slash and `~0` for a tilde. The empty
pointer identifies the root value. Older reviews keep their original
labels; reimport the file to obtain original byte positions.

The reader keeps number spelling, including trailing zeros, signs and
exponents. This preserves evidence; it does not determine the unit or
authorize arithmetic. It rejects duplicate decoded keys, control characters
and trailing whitespace in keys, nesting beyond 64 levels, more than
65,536 values, paths beyond 512 bytes and excessive nested processing.
The file-wide limits stop before an incomplete scalar. Check the warning
and divide a large export into smaller files if fields were omitted.

## Finding a PDF passage

Choose **Check source** on a Knowledge result. The page number counts
from the first physical page of the PDF, including the cover and blank
pages. Printed page labels may differ. For example, the page labeled
"1" after two introductory pages is **PDF page 3**.

For native text, the line numbers count the approved extracted lines
on that page, including internal blank lines. They do not change when
the window wraps the quote differently. Long excerpts may overlap.
For a scanned line, check **Source details** for its block and paragraph.
The displayed OCR confidence is the lowest word score in that line,
rounded down. Check uncertain words and omitted pages against the
original with the matching file hash.

New PDF publications include `locations[0].pdf` on
`GET /citations/{citation_id}/file`. Native text uses `page`,
`start_line` and `end_line` (one-based, inclusive). OCR uses `page`,
`block`, `paragraph` and `line`; the sibling `region` is the line's
left, top, width and height in pixels of the rendered image. In both
cases `start_byte` is inclusive and `end_byte` exclusive, counted from
zero in the approved UTF-8 text of that page or scanned line. The desk
displays both endpoints inclusively from one. These are not byte positions
in the original PDF. Older citations retain their page labels; opening
them never guesses positions from a matching quote.

## Finding a passage in PowerPoint

Use **Check source** to see the slide's position in the deck and the
paragraph in its shape or table cell. Count from one, including blank and
hidden slides, blank paragraphs and covered cells. For example, the
third slide in the presentation can use the file `ppt/slides/slide7.xml`.
Moving a slide can change its position without changing that file name.
This is the main presentation order, not a custom show or printed label.

**Source details** shows the original slide file, drawing object ID, file
hash and position in the extracted paragraph. A shape ID is local to the
slide, not the object's order on screen. For a table, count the physical
rows and cells, not the widths of merged columns. The screen counts bytes
from one and includes both ends.

In the citation's file response, `locations[0].pptx` gives `slide`,
`part` (the number in the XML filename), `shape_id`, `paragraph`, and
for a table, `row` and `cell`. The zero-based UTF-8 range from
`start_byte` inclusive to `end_byte` exclusive is relative to that
approved paragraph. A line break occupies one byte. These are not ZIP
or XML offsets.

The reader follows the main presentation's internal relationships to
numbered slide parts. It includes ordinary text in shapes, groups and
tables. It skips explicitly hidden slides and objects, unreferenced slides,
merged-cell continuations and paragraphs containing cached fields. It
does not render master layouts, check visual overlap, infer visibility
from animation or extract notes, comments, charts, pictures or embedded
files. Review **unsupported part** before accepting an incomplete deck.
An unresolved, duplicate or external slide reference blocks extraction.

Older imports may include hidden text and refer to a part number as a slide
number. Check existing publications against the authorized original, then
replace or withdraw them as needed. Discard an unfinished review from the
old reader and extract the file again before publishing.

## Finding a passage in OpenDocument

Save a text document as `.odt` or a presentation as `.odp` before
uploading. The extension selects the reader. The document body and
the package type, if present, must agree with it. If they disagree,
open the original and save it in the intended format before uploading
again. Renaming an unrelated file does not convert it.

For ODT and ODP, count text paragraphs and headings in order in
`content.xml`, including empty and omitted ones. In a presentation, count
the slides from one, including hidden slides. The paragraph number is
document-wide. Tabs, explicit spaces and line breaks are preserved in
the extracted text. A slide name is a label, not its position.

The reader omits presentation notes, hidden paragraphs, annotations,
tracked deletions and unsupported inline fields. A paragraph with an
unsupported inline object is omitted as a unit so its two halves do not
become a misleading quotation. Inspect the warnings before publishing.
This does not reproduce the rendered layout or interpret every style.

The opt-in position includes `extracted.odf.paragraph` and, for ODP,
`extracted.odf.slide`. Already published files keep their original
locations. Recheck older imports against the source before use: earlier
readers could include hidden text or notes. Discard and extract an older
pending review again. If the same file now produces different text,
publish the corrected extraction under a new external ID and withdraw
the earlier item after checking its dependencies.

## Finding a passage in Word

Choose **Check source** in Knowledge. Look for the document body or a
table, row and cell next to the paragraph number. **Source details** shows
the complete location, the file hash and the excerpt's byte range. The
display starts at one and includes both endpoints.

Use the original document with the matching SHA-256. `Body / paragraph 3`
means the third paragraph directly in the document body, excluding tables.
`Table 1 / row 2 / cell 3 / paragraph 1` means the first paragraph in the
third physical cell of row two in the first top-level table. Count from one,
including blank and omitted elements at each level. A merged cell can occupy
several displayed columns; count the actual Word cells, not the grid lines.
These positions do not depend on fonts, screen width or page breaks.

The preview and import reader use the main document part. They omit nested
tables, text boxes, deleted and moved-from content, directly hidden runs,
merge continuations and field instructions and cached results. Check
**unsupported part** against the original before accepting partial evidence.
The reader does not render styles, follow links or import comments, headers,
footers or footnotes. Review source formatting separately when it affects
meaning or visibility.

On new DOCX imports, `GET /citations/{citation_id}/file` returns
`locations[0].docx` with `paragraph`, and, for a table only, `table`, `row`
and `cell`. Use the zero-based UTF-8 range from `start_byte` (inclusive)
to `end_byte` (exclusive) in that approved paragraph. Tabs and line breaks
in the extraction each occupy one byte. These are not offsets in the ZIP
or XML. Older `Paragraph N` reviews and citations retain their flat labels;
import the original as a new revision if exact cell positions are needed.

## Reading an email citation

In **Knowledge**, choose **Check source**. A header shows its name, for
example **Email / Subject**. Body text shows its part, for example
**Part 2.1 / Plain text**. Open **Source details** for the complete location,
file hash and the position in the extracted section. The displayed byte
count starts at one and includes both endpoints.

Check which part of the message supplied the evidence. For example,
`Message / part 2 / part 2 / text 1` identifies the first included HTML
text node in a nested alternative. A plain-text and an HTML version can
describe the same event. Treat those versions as one message when counting
orders or approvals. Header text is evidence, not proof of the sender.

The UTF-8 reader includes From, To, Date, Subject, Message-ID and In-Reply-To
from the outer message. It reads plain text and supported HTML, including
base64 and quoted-printable bodies. It accepts UTF-8 or ASCII body text.
Other declared character sets trigger an **unsupported part** warning.
The reader skips attachments, named inline files and enclosed messages,
including messages in a digest. Check omissions against the original before
accepting the review. An omitted file needs its own authorized import.
Part numbers include skipped parts. The reader limits each message to 64
MIME parts, four levels of nesting and 32 KiB of headers per part.

For new EML imports, `GET /citations/{citation_id}/file` includes
`locations[0].email`. Its `part` array follows the one-based MIME path
(`[]` for the root). The `field` identifies the selected header, `body` or
`html`. The zero-based UTF-8 range from `start_byte` inclusive to `end_byte`
exclusive is relative to the approved extracted record, not the uploaded
message. For HTML, use the visible text node identified by the locator.
Match the file hash and locator as well as the byte range. Older imports
keep their original locators without inferred positions.

## Reading workbook citations

In **Knowledge**, choose **Check source** on a workbook result. The
sheet name and cell appear beside the passage. Open **Source details**
for its row, column, position within the extracted cell and file hash.
The displayed byte count starts at one and includes both endpoints.
The citation response includes the file's approved location in `file`
only when the permitted passage belongs to an actual reviewed import.

For new XLSX and ODS imports, `GET /citations/{citation_id}/file` returns
`locations[0].cell` with the sheet, A1 address, one-based row and column,
and the passage's `start_byte` (inclusive) and `end_byte` (exclusive).
These are zero-based UTF-8 positions in the **extracted cell text** shown
at review, not in the ZIP file or XML. To locate a number in the cell,
add its passage-relative byte offset to `start_byte`. Always match the
file SHA-256 and citation first. Two identical excerpts can have different
positions, even within one cell. Replacing a file invalidates all of its
earlier citations. Older published imports retain their original locators;
new positions are not inferred for them.

The XLSX reader preserves sparse addresses. For example, `North!AA7` is
column 27 of row 7 even if the intervening cells are blank or hidden.
Preview and import skip hidden sheets, rows and columns. A preview can
show `[formula]`; the knowledge reader omits formulas and the entire
declared result range, including cached cells with no formula of their
own. Review **skipped formula** and **unsupported part** before accepting
the remaining cells. Use a values-only export when the omitted results
matter. Numeric cells use stored values, not Excel display formatting.
Inconsistent rows, duplicate cell addresses, ambiguous sheet names and
invalid formula ranges are rejected.

## Reviewing an ODS spreadsheet

Check each cell against the original workbook before publishing. For example,
`Inventory!E4` identifies column E of row 4, including any preceding blank,
hidden or filtered rows and columns. The review uses the `table` method.
Opening a published citation gives the same location plus the uploaded
file's SHA-256. Visible text takes precedence, including paragraph breaks
and displayed currency or percentage formatting. If display text is absent,
the reader uses a stored string, number, date, duration or boolean. A bare
currency includes its three-letter code, and a bare percentage is labeled
as a fraction (for example, `0.5 (percentage fraction)`). The reader does
not calculate formatting, infer a locale or refresh links.

Review **skipped formula** before accepting partial data: formulas are
never evaluated and their stored results are omitted. A sheet containing
matrix formulas or external table or range links is omitted in full because
other cells can cache their results. **Unsupported part** can indicate
hidden sheets, rows, columns, annotations or unsupported content. Covered
cells in merged ranges take up space but supply no separate text.
Export a reviewed values-only copy if those omissions would change the
meaning of a report.

The supported grid is 1,048,576 rows by 16,384 columns per sheet. Sparse
blank ranges do not consume output records. Large populated ranges stop
at the file-wide record or text limit and require acknowledgement. Invalid
repeat counts, out-of-grid coordinates, ambiguous worksheet names and
oversized XML parts are rejected. An empty or entirely omitted workbook
cannot be published.

## Reader setup

The default Compose service named `pdf` serves both PDF previews and
knowledge file imports. Keep it networkless, non-root, without credentials,
and separate from the application and artifacts. The Core and Enterprise
images install Poppler and Tesseract with English data. Other OCR languages
require their installed Tesseract data and a reader-only setting such as
`OPENEMPLOYEE_OCR_LANGUAGES=eng+deu`. On standalone Linux, the API uses
unprivileged Bubblewrap with a clear environment, a private temporary
directory and read-only executables. Do not select socket mode unless the
restricted reader is available at `/run/openemployee-pdf/worker.sock`.

Speech is optional. For disconnected installations, the
[offline transcription kit](offline.md#install-an-offline-transcription-kit)
verifies a static CLI, embedded-tokenizer model and both notices before
returning the reader mount paths. For manual setup, stage a
runtime-compatible whisper.cpp CLI under
`$OPENEMPLOYEE_READER_TOOLS/usr/bin/whisper-cli` and a local multilingual
model at `$OPENEMPLOYEE_WHISPER_MODEL`. Both paths must be absolute and
readable by the reader. Keep the tools directory limited to approved
executables and their libraries. The CPU-only, statically linked
whisper.cpp v1.8.3 CLI supports the tested stdin audio and stdout JSON
protocol. Mount the **file**, not the whole model cache. The service does
not retrieve a model or send audio to a hosted endpoint.

```sh
docker compose -f deploy/compose.yaml -f deploy/compose.transcription.yaml up -d --no-build
docker compose -f deploy/compose.yaml -f deploy/compose.transcription.yaml exec -T pdf openemployee pdf-worker --check
```

The override sets a 3 GiB reader memory limit and grants only the reader
read-only mounts at `/opt/reader` and `/opt/whisper.bin`. The health check
validates the socket protocol, not the installed codecs or language data.
Test a known short recording and inspect its timestamps. Larger models or
long inputs may exceed per-call resource limits; use short clips with a
stable external ID and preserve their offset within the original.

## HTTP workflow

Use authenticated `/api/v1/knowledge` routes. For example, to stage a short
UTF-8 note, send a fresh UUID `Idempotency-Key` header with
`POST /collections/{collection}/files` and this JSON:

```json
{
  "name": "handoff.txt",
  "external_id": "operations/handoff",
  "title": "Shipping handoff",
  "expected_revision": 0,
  "authority": "procedure",
  "content_base64": "Q29uZmlybSB0aGUgY291cmllci4K"
}
```

- `GET /files` lists recognized formats and limits. Set
  `allow_transcription: true` only for an authorized recording.
- Use `expected_revision: 0` for a new record. Supply the current internal
  document revision for a replacement, retaining the stable external ID.
  The exact upload SHA-256 identifies the source revision.
- `GET /files/{review}` returns the private review. Check
  `extraction.records`, `extraction.warnings` and the intended audience.
  Use `DELETE /files/{review}` to discard an unpublished review.
- `POST /files/{review}/publish` accepts `{"digest":"<review digest>"}`.
  If warnings are acceptable, also supply `"accept_partial":true`. A
  reviewed submission returns the published object, revision and digest.
  Repeating an approved submission returns its receipt while current.
- Search via `POST /search`. For an authorized result, use
  `GET /citations/{citation_id}/file` to resolve its file hash and location
  metadata. Withdrawals and source changes invalidate old citations.

## Recover an interrupted import

Keep the upload key, review ID and intended document revision with the
publisher. If the upload reply is lost, repeat the **same** upload with the
same UUID and account while the review is current. Changing the bytes or
title under that key conflicts. A fresh key starts a separate review.
The publisher can also list their own pending reviews with
`GET /collections/{collection}/files`. Other publishers cannot open them.

After an interrupted approval, read `GET /files/{review}`. A completed
review has a `publication` receipt and no staged extraction. Repeating the
same approval returns that receipt only while the publication and review
are current. If another revision won, inspect the current document before
staging a replacement. If access changed, confirm the audience and start
a new review. Restoring a publisher's grant does not restore an old approval.

Check the receipt's object and revision against the reader's current
citation. Compare the file evidence's SHA-256 and byte count with the
original, then inspect its location and warnings. A document submitted
through the ordinary publication API can use a `file:sha256:` version
label; the label alone does not establish a reviewed upload.

A new review of identical bytes cannot replace the original evidence in
place. If the text still matches but the reader now reports different
positions, a different format or different warnings, approval returns a
conflict. The review stays pending. Compare the original with both
extractions. To adopt a corrected or newly available position, publish
under a fresh external ID and retire the earlier item after reviewing its
dependencies. Retrying the original approved review keeps its receipt.

The store checks scan bounds and confidence and requires transcript
intervals to match their displayed times in nondecreasing start order.
Overlapping or equal times are allowed. Validating the coordinates does
not establish recognition accuracy. Discard and re-extract any pending
reviews that no longer pass these checks; existing publications are not
rewritten.

## Verification

With a disposable PostgreSQL cluster configured in `DATABASE_URL`, run:

```sh
cargo test --locked -p openemployee-store knowledge::file -- --include-ignored
cargo test --locked -p openemployee --lib documents::docx::tests -- --include-ignored
cargo test --locked -p openemployee --lib documents::files::office::ods -- --include-ignored
cargo test --locked -p openemployee --lib documents::files::office::pptx
cargo test --locked -p openemployee --lib documents::files::office::xlsx_tests -- --include-ignored
cargo test --locked -p openemployee --lib documents::files::structured::email_tests -- --include-ignored
cargo test --locked -p openemployee --lib documents::files::structured::fields
cargo test --locked -p openemployee --lib --features pdf-acceptance documents::
cargo test --locked -p openemployee --features pdf-acceptance --test file_review -- --ignored
```

The last command launches the real CLI and needs Linux user namespaces
and Bubblewrap. It verifies a private upload larger than the ordinary
JSON body limit, exact approval, authenticated search and citation access.
For site qualification, also test the actual networkless reader with a PNG,
a scanned PDF and authorized audio in each installed language. No model,
company documents or paid credentials are required by the default tests.

To check the installed reader, import a small JSON file with a repeated
amount in two fields. Search for the amount and open each result. Confirm
that the two paths and byte positions match the original file. Repeat
with a presentation containing reordered slides and one hidden slide.
Check the omission warning before publication and verify the visible
slide numbers against the original deck. Withdraw reader access and
confirm that neither the search nor the saved citations reveal content.
