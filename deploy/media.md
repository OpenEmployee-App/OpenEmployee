# Search by image, audio, video sample or phrase

Media search is an optional Community capability for manually published
collections and selected synchronized Google Drive folders. A model must
embed text, images and audio into one compatible
space. A phrase can then find a diagram, or a recording can find a related
video frame. Similarity is a lead to inspect, not proof of what happened.
The system makes no claim about the identity or authority of a speaker.

## Configure a collection

1. Install FFmpeg and Poppler in the [restricted reader](file-import.md).
   The application Dockerfiles include both. Standalone Linux requires
   Bubblewrap and unprivileged user namespaces. The reader has no company
   credentials or general network connection. A reader failure stops the
   operation.
2. Register a model profile with the complete HTTPS endpoint described
   below. Loopback HTTP is supported for a local processor. Set a per-call
   cost ceiling and the company daily spend budget. A zero per-call ceiling
   is an explicit declaration of a free profile. Include any provider
   credential using the normal encrypted model setup.
3. As a company administrator with publisher rights in this collection,
   choose **Knowledge**, select the collection and open **Media search >
   Media settings**. Select an eligible profile and team, the processor's
   exact model revision and its embedding dimension (2 to 4096).
   Choose **Enable media search**. Each configuration is immutable.
4. For any upload or query, use your own independently verified employee
   session. Under **My identity**, complete the private Slack or Teams
   challenge, or sign in through an eligible company identity provider.
   An administrator-issued employee session is insufficient.

The model profile and company rules must allow `knowledge.search`,
`knowledge.media`, `knowledge.collection.<UUID>` and the input-specific
tag `knowledge.media.text`, `knowledge.media.image`, `knowledge.media.pdf`,
`knowledge.media.audio` or `knowledge.media.video`. The corresponding
operation is `model.media_index` or `model.media_query`. A team-scoped
profile requires current team access. Seat-only model eligibility does
not make a profile available to a human reader.

Changing or disabling a configuration removes its vectors from active
media search and invalidates pending reviews under it. It does not remove
previously published knowledge records. Re-index from the authoritative
original under the new configuration and supply the current document
revision. There is no fallback to another model, collection or endpoint.

## Select a synchronized Drive file

The administrator who owns a synchronized Google Drive folder can opt it
in under **Media settings**. Existing folders stay text-only after upgrade.
Enabling media starts a fresh folder traversal; wait for the knowledge
poller to finish. It lists metadata for directly contained PNG, JPEG,
WAV, FLAC, MP3, OGG, MP4 and WebM files without downloading their bodies.
The processor and company source rules must also allow the Drive connection.

1. Connect your own verified Drive reader account. Open **Choose Drive
   file**, paste its Drive file link or ID and choose **Check file**. A
   metadata check verifies the exact folder, download permission, file
   version and SHA-256. Shared membership alone cannot read the file.
2. Check the name and version. Only nonempty files up to 4 MiB are eligible.
   Authorize this processor once, and confirm recording rights separately
   when applicable. The reader downloads through your account, checks the
   size and digest, and confirms the version again before sampling.
3. Check the descriptions and coverage as for a manual upload. Publication
   attaches samples to the synchronized revision. It cannot replace the
   original file or import arbitrary uploaded bytes into a Drive collection.
   Check the original through **Check source**. The link opens the current
   Drive file; use the cited version and hash when comparing evidence.

Search verifies up to eight recent Drive files with the requesting
reader's identity, prioritizing exact titles and file IDs. **Pending
reviews** rechecks access before showing a previous review. A match
does not imply that every file or every
part of the recording was examined. Opening an individual media citation
checks Drive again. A changed file needs a new scan, consent and review.
Confirmed removal or movement, revision replacement, and disabled or
replaced media settings retire the attached samples and pending reviews.
Previously approved bytes are never reused if the file returns.

## Publish reviewed media

Select **Index media**, choose a file up to 8 MiB, then check the title,
stable external record ID and current revision. Use revision 0 for a new
record. Confirm processing for this collection and selected model. A
recording requires an additional affirmative confirmation. Selecting a
different file or editing the form clears that confirmation.

| Input | Representation sent to the configured processor |
| --- | --- |
| PNG, JPG, JPEG | A normalized RGB PNG plus four quadrants when possible. The reference canvas fits within 320 by 320 pixels. |
| PDF | Rendered PNG regions from up to four pages. Page numbers start at 1. |
| WAV, FLAC, MP3, OGG | Up to six 10-second mono WAV clips at 16 kHz, with millisecond boundaries. |
| MP4, WebM | Up to eight PNG samples at 0, 5, 10, ... 35 seconds of the normalized timeline. No soundtrack. Use a stream-readable container; an MP4 may need its index at the front. |

Check the private review, source SHA-256, locations and each proposed
description. A provider can return descriptions; otherwise the location
is used. Regions give the top-left x and y, width and height on the
normalized canvas. Video positions are sampling times rather than exact
original frame timestamps. A sample can miss changes between frames.
Truncated coverage needs separate acknowledgement before publication.

### Optional timed excerpts

For audio only, choose **Include timed transcript excerpts in media search**
before confirming the processor. This sends the same normalized WAV clips
to the same model in the existing metered call. The model profile and
company policy must also allow `knowledge.media.transcript`. Both manual
and selected Drive recordings support this option. File comparison, text
queries and video do not request transcription.

Review each **Machine transcript** alongside its clip. For example, a
phrase 125 ms into the third ten-second clip appears at 0:20.125. The
times refer to the decoded recording timeline. The excerpt is what the
processor reported, not a verified quotation or identification of a
speaker. A gap or an empty transcript says nothing about the sound there.
Check the original before relying on the words. Discard an incorrect
review rather than publishing it.

Publication makes the words searchable in **Media search** with the same
access checks, revision and lifetime as the sample. A phrase can find the
clip even if the embedding does not match. Transcript text is not copied
into general knowledge passages, sent with later searches or stored in
query history. Older publications and pending reviews do not gain
transcripts on upgrade. To transcribe a previously indexed version,
reconfigure the collection and review the original again; changing the
configuration clears the active media index for the entire collection.

**What will be indexed** shows the samples available in this review. Audio
times use minutes and seconds, with milliseconds when needed. Adjacent clips
are combined. If the first clip starts at 0:05, or a clip is missing between
0:10 and 0:20, the uncovered time is listed explicitly. Video lists only
the sampled instants. For example, 0:00, 0:05 and 0:10 are three still
frames, not ten seconds of continuous coverage. The soundtrack is excluded
even when the original contains sound. The last frame is not a duration.

Choose **Publish media** to create an immutable reference revision. Only
the uploading publisher can resume its pending review. **Pending reviews**
shows the 20 most recent valid reviews and removes expired rows in bounded
batches. Reviews expire after 24 hours. Discard an incorrect extraction
and reprocess the original. A changed document revision, model, binding
or collection generation requires a new review.

OpenEmployee stores hashes, locators, vectors, approved descriptions, optional excerpts and
source references, not original uploads or normalized image/audio bytes.
Keep the original in the company's authoritative store. Published text
can be found by normal employee and worker retrieval subject to the
collection's current permissions. Publishing does not grant any new
access. A hosted processor can have its own retention policy.

## Find and verify a match

Use **Search by phrase** or **Find similar media**. Confirm this single
model call. The query sends the phrase or derived samples for that input
only. Collection candidates are not sent to the processor. The query
history records operational metadata without the phrase or media content.
**Check source** reopens the current cited passage. Compare the source
hash, page region or time position with the original before relying on it.

When comparing a file, **Your comparison file** describes only the input
to the search. Each matching clip or frame has its own location, followed
by **Indexed in this recording** for the source revision. The coverage
includes readable samples that did not match the query. Open **Index
details** for the source hash, local revision, processor revision and
similarity score. Missing audio here means it was not indexed, not that
the original contained silence.

After upgrading from before migration 0152, older publications can show
exact sample times but **Unknown whether processing stopped early**. Their
original truncation flag was not retained. Publishing a newly reviewed
revision records it. Do not use an older review log to infer coverage.

PostgreSQL filters current readable passages before ranking. It computes
exact cosine similarity between normalized vectors, uses the best matching
query sample, and combines positive vector matches with lexical rank by
reciprocal rank fusion (constant 60). Exact titles and record IDs take
precedence. The result includes at most two passages per source item.
The query has a 15-second database statement timeout and does not require
pgvector. This path has no separate distributed media performance claim.
Before hydration and disclosure, OpenEmployee checks the original session,
binding, collection generation and profile again. Revocation, deletion
and newer revisions remove stale candidates.

## Processor contract

Configure a customer-selected endpoint implementing this JSON POST. Each
index or search operation makes one metered call. The endpoint receives
the provider's configured model identifier, a pinned revision, dimensions,
encoding and an ordered array of up to 20 inputs. A source title, collection
ID, source account, caller token or original file is not included.

```json
{
  "model": "aligned-media",
  "model_revision": "release-7",
  "dimensions": 3,
  "encoding_format": "float",
  "input": [{"type": "text", "text": "loading bay diagram"}]
}
```

For normalized media, each input has `type` of `image` or `audio`,
`mime_type` of `image/png` or `audio/wav`, and `content_base64` containing
the sample. Video frames and rendered page regions are PNG inputs.

Only opted-in audio indexing requests include top-level `transcribe: true`.
The processor must then include a `transcript` array on **every** output
row. Each row corresponds to its zero-based input index, irrespective
of response order. An empty array is valid. For example, the following
row describes the third clip. Its times start at zero within that clip.

```json
{"index":2,"embedding":[0.31,0.42,0.85],"transcript":[
  {"start_ms":125,"end_ms":895,"text":"Quayside dispatch"},
  {"start_ms":2050,"end_ms":4215,"text":"Review Thursday"}
]}
```

Supply at most 16 ordered, non-overlapping excerpts per clip. Use integer
milliseconds, with a nonnegative start and a later end within the actual
clip (the last can be shorter than ten seconds). Each text must have
1 to 512 UTF-8 bytes, no leading or trailing whitespace and no control
characters. Total text per clip is limited to 1024 bytes. Do not add
speaker fields. A missing array, invalid interval or malformed excerpt
rejects the entire opted-in response. Unrequested transcripts are ignored.

```json
{
  "model_revision": "release-7",
  "data": [{"index": 0, "embedding": [0.31, 0.42, 0.85], "description": "Loading bay diagram"}],
  "usage": {"prompt_tokens": 8, "total_tokens": 8}
}
```

Return one distinct zero-based index per input, an exact revision match,
and finite nonzero vectors of the configured size. Optional descriptions
are single-line text, at most 512 bytes and 192 words. The response limit
is 4 MiB and the timeout is 60 seconds. Redirects and retries are disabled.
Use **Company usage** to filter by **Media indexing** or **Media search**.

## HTTP and verification

Paths below are relative to `/api/v1/knowledge`. Use a human Bearer session.
Let `C` stand for `/collections/{id}/media`.

- `GET C` returns options. `PUT C` accepts `expected` (prior configuration
  UUID or null) and `settings` containing `profile_id`, optional `team_id`,
  `model_revision` and `dimensions`. A null settings value disables the index.
- `POST C/reviews` takes `title`, `external_id`, `expected_revision`, a
  `file` object with `format` and `content_base64`, and `consent`. The
  consent object includes the current `configuration` UUID, a unique
  `request_id` UUID, `process: true` and, where applicable, `recording: true`.
  Set `consent.transcribe: true` for an audio transcript; the default is false.
  Retrying a reserved model call cannot dispatch it again.
- For Drive, `POST C/drive/preview` takes `external_id` (file ID) and
  `configuration`. Send the exact returned object as `source` alongside
  `consent` to `POST C/drive/reviews`. Do not send file bytes or a URL.
- `GET C/reviews` lists pending reviews. Post the returned `digest` and
  `accept_partial` to `/media/reviews/{id}/publish`, or delete the pending
  review at `/media/reviews/{id}`.
- `POST C/search` takes the same form of consent, either a `text` phrase of
  up to 512 bytes or one `file`, and an optional `limit` (1 to 24).
  `GET /citations/{sample_id}/media` resolves the current provenance.
  Drive samples have distinct IDs, locators and descriptions but share
  the original `hit.citation_id`. For manual media these IDs are equal.
  On opted-in audio, each reviewed segment, search hit and media citation
  includes `transcript` with **recording-relative** start and end times.
  Coverage describes sampled audio, not the presence of speech.

Timed reviews, each timed search hit and its media citation include
`coverage`. For audio this contains `intervals_ms` and `gaps_ms` as pairs
of start and end times. Video uses `sample_times_ms` and
`soundtrack_indexed: false`. Both have a `truncated` flag (null when
unknown). `comparison_coverage` is for the search input only. These
descriptions do not include original media or grant access to more records.

With a disposable Postgres cluster in `DATABASE_URL`, the following
acceptance test generates synthetic images, a PDF, a long waveform and
a video. It runs the real isolated CLI reader against a loopback embedding
fixture. FFmpeg must support lavfi and VP9. For a standalone test, place
the approved FFmpeg binary at `$OPENEMPLOYEE_READER_TOOLS/usr/bin/ffmpeg`
or install it at `/usr/bin/ffmpeg`.

```sh
cargo test --locked -p openemployee --features pdf-acceptance --test media_retrieval -- --ignored
```

This checks the reader, consent, publication, locations, accounting and
transport. Measure the chosen model's cross-modal accuracy separately on
representative, independently labeled examples.

For a Chrome check, run `evaluation/media_coverage.py` with a compiled
Community binary, an external private directory, and the name and loopback
port of a disposable PostgreSQL container. It uses a synthetic employee
session and local fixture processor, generates a 65-second tone and a
12-second video with sound, and simulates a missing legacy clip. No
recordings or processor credentials are needed.
