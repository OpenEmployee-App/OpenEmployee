# Join a self-hosted LiveKit room

A team owner or company administrator can approve one worker's attendance
for one task, room and time window. A trusted operator then starts the
visit. The worker appears as **AI employee**, with its own stable identity
(`oe-<worker principal UUID>`). This Community adapter supports microphone
audio. Booking a calendar invitation or adding someone to a chat has no
effect on room access. It does not join native Teams, Meet or Zoom calls.

| Permit | What the worker can do |
| --- | --- |
| Listen | Subscribe to microphone tracks and detect voice. No audio recording. |
| Transcribe | With listening also approved, send bounded clips to a separate local recognizer. Temporarily retain encrypted text for authorized review. |
| Retain | On separate approval before admission, keep searchable encrypted text moments for a limited period. No retained audio. |
| Attach a frame | With separate permission, the approving human can attach a single reviewed grayscale presentation preview at a time. This never grants a screen share. |
| Speak | Use a separate local synthesizer to say **Hello. I am an AI employee.** once. No promise is included in this approval. |
| Promise | With separate approval, offer one written update to one named LiveKit identity. The words and deadline are fixed. |
| Present | Unsupported. Requests with `present: true` are rejected. No screen, camera or shared data channel is published. |

Use listening and speaking together for interruption handling. After a
listener subscribes, the worker waits for 500 ms of quiet before beginning.
Detected speech interrupts the introduction. A speaking-only worker cannot
hear interruptions: it waits for a subscriber and the initial delay. The
worker never resumes a cut-off introduction. A reconnect drops queued audio,
unfinished turns and pending recognition results, rechecks the room and
participant permissions, and attaches to current microphone tracks again.
Visits with an approved promise stop instead of resuming on reconnect.
A room permission outside the approved scope stops the visit. Restoring
the old permissions before the worker processes a withdrawal does not
cancel it. Review the change before authorizing a new visit.

## Prepare the host

Build the ordinary application and the optional native transport separately.
An application-only installation needs no WebRTC prerequisites. The transport
uses the Rust LiveKit SDK and a separate lockfile. On Linux x86-64 use Rust
1.97.1, Clang/Clang++, pkg-config, GLib/GObject/GIO development headers and
the SDK's matching native WebRTC archive. For offline builds pre-stage the
Cargo dependencies and set `LK_CUSTOM_WEBRTC` to the matching extracted
archive directory. The ordinary Cargo lockfile alone does not supply it.

```sh
cargo build --locked --release -p openemployee --bin openemployee
cargo build --manifest-path crates/meeting-livekit/Cargo.toml --locked --release
```

Install `openemployee-livekit` on the trusted media host. The normal
application image does not install it. Configure a self-hosted LiveKit
origin, a dedicated server key pair and approved local speech sockets.
Keep the configuration outside the checkout, readable only by the operator
(mode 0600). Use real values from operator-managed storage in place of the
placeholders. Omit either socket when that capability is disabled.

```json
{
  "origin": "wss://rooms.example.org",
  "api_key": "<server key ID>",
  "api_secret": "<server secret of at least 32 bytes>",
  "media": "/opt/openemployee/bin/openemployee-livekit",
  "recognize": "/run/openemployee/recognition.sock",
  "synthesize": "/run/openemployee/synthesis.sock"
}
```

Use absolute paths owned and controlled by the operator. The media program
is a trusted installed binary, separate from the worker's sandbox. It runs
with an empty inherited environment and receives a short-lived room token
and only the selected socket paths over stdin. The host retains the signing
secret, database connection and credential key. Do not put those values in
the role, request body, worker workspace or command-line arguments.

## Enable the meeting server

New approvals are off by default. Set `OPENEMPLOYEE_MEETING_ORIGIN` on
every API replica to the exact canonical origin in the host configuration
and restart the replicas. For example, add this service override to a local
Compose overlay:

```yaml
services:
  api:
    environment:
      OPENEMPLOYEE_MEETING_ORIGIN: wss://rooms.example.org
```

No LiveKit signing material belongs on the API. An unset, empty or invalid
origin disables new approvals. Changing this setting does not move an
approved visit. Its original server and scope stay visible for revocation.
Revoke an outstanding visit explicitly before retiring the old host.

## Work Desk

Open an assigned task as a team owner or company administrator with access
to its evidence. Choose **Meeting attendance > Set up visit**. The action
appears only for an available, meeting-capable worker and a configured
server. A calendar or chat role alone has no attendance control.

Enter the room name, time limit and audio mode. Temporary transcription
defaults to off and requires listening, permission to transcribe and a
configured credential key. Choose **Review visit**, verify the worker,
server, room and scope, then **Approve visit**. The clock starts now.
Use **Copy visit ID** to give the host operator the one-time identifier
for step 3 below. No browser microphone or model call is needed.

**Awaiting host** means the approval is pending. **Access active** means
the host claimed it, not that another participant heard the worker.
**Access on hold** means current checks no longer allow the original scope.
Use **Revoke access** to withdraw any of these visits immediately. A task
transfer withdraws the original approval and does not move it to the new
worker. If a response is lost, Work Desk reads the current visit before
offering another action. **Check status** does not submit an approval.

## Review one written follow-up

Use this when a worker should prepare an update for review. The only
additional words it can say are:

> I will prepare a written update within 24 hours.

The role needs `meeting.promise`, `meeting.listen` and `meeting.speak`.
Enable listening and speaking on the visit. The person who approved the
visit must also have permission to assign work to this worker. Use the
same signed-in session. The worker needs room in its configured queue and
cannot already have an open meeting promise. A follow-up cannot start
another meeting promise.

1. Before the operator starts the host, choose **Add a promise**. Enter
   the single recipient's exact LiveKit identity, verified with the room
   operator. A display name, calendar guest or transcribed name is not a
   verified identity. Use a private room with one other participant.
2. Choose **Review promise**. Check the worker, room, server, recipient
   and fixed wording. **Approve promise** immediately creates the worker's
   commitment and queues its written update, due 24 hours from approval.
   The follow-up does not inherit the room transcript or permission to send
   a message. Use **Open follow-up** to review the work.
3. Give the visit ID to the operator. If the room or recipient is wrong,
   the worker leaves without speaking. The microphone track is restricted
   to the approved identity. The worker checks the room and recipient
   sessions and stops on an audience change, interruption or reconnect.

For the API, start from the current `GET /api/v1/tasks/{task}/meetings`.
Only a pending, eligible visit returns `promise_offer`. Send
`POST /api/v1/tasks/{task}/meetings/{visit}/promise` with the current
`seat_id`, `task_revision` (from `revision`), `role_digest`, visit
`origin` and `room`, the single `recipient`, and `words` copied from
`promise_offer`. Arbitrary wording is rejected. A lost response can be
checked by reading the task's meetings again. Compare the original
`visit_id`, recipient and words on `promise`; do not create a new visit
to repeat the line.

| Promise status | Meaning |
| --- | --- |
| `approved` | The follow-up and deadline are recorded. No promise audio has been released. |
| `held` | The visit ended or lost authority before dispatch. The follow-up remains assigned. |
| `uncertain` | A release was journaled, but no complete frame submission was recorded. Never repeat the line. |
| `submitted` | The media process submitted the final frame to the SDK. This does not prove the listener heard it. |

One task can have only one such promise, including across visits. Losing
the call, withdrawing room access or changing the task owner never cancels
the commitment or moves it to a different worker. The normal commitment
board tracks the original worker and deadline. Verify the actual work
before marking the commitment fulfilled.

After the visit, open the attendance task and choose **Open follow-up**.
Review the written update against its own permitted evidence. Verify the
attendance outcome separately. Leave the optional shared result blank for
a private review. Once every linked task has a verified outcome, use
`POST /api/v1/commitments/{commitment_id}/fulfill` with the commitment's
current `revision`. The original attendance task keeps the follow-up link
and reports **Written update · Fulfilled**. The independent audio status
can still be `uncertain`; never repeat the line to resolve it.

## Approve and run a visit

1. Publish the role with `meeting.listen`, `meeting.speak` and/or
   `meeting.transcribe` as needed. Use the current digest and task revision.
   The seat must be live in supervised or autonomous mode. Prepare the exact
   room and attendee scope in your LiveKit installation.
2. For an API approval instead of Work Desk, authenticate as the team
   owner or administrator. Read `GET /api/v1/tasks/{task}/meetings` for the
   latest assignment, available options and current visit. The endpoint
   rechecks ownership and source access. A null `options` prevents a new
   approval. Use the returned `seat_id`, `revision` (as `task_revision`),
   `role_digest` and `options.origin`. Send
   `POST /api/v1/tasks/{task}/meetings` with a fresh visit UUID. Replace
   the example identifiers and version fields with the actual values.

```json
{
  "id": "13e73164-dc7e-4cc0-b9fb-02b5cf643e29",
  "seat_id": "c1215eef-b5a4-4fa9-aec3-967434ae8050",
  "task_revision": 1,
  "role_digest": "<current role digest>",
  "origin": "wss://rooms.example.org",
  "room": "Planning",
  "seconds": 600,
  "listen": true,
  "speak": false,
  "present": false,
  "transcript_seconds": 0
}
```

Use a canonical `wss://` origin without a path, credentials, query,
fragment or trailing slash. Plain `ws://` is accepted only for literal
loopback addresses in local tests. The origin must exactly match the
operator configuration. Room names allow 1-128 ASCII letters, digits,
spaces, periods, hyphens and underscores, without surrounding spaces.

The visit reserves the seat from approval until it ends, is revoked, or
expires. The 1-3,600 second window starts at approval. Use a queued or
waiting task without an unsettled write. An existing task or review lease
prevents admission. The response contains the approved scope and expiry,
never a join token. A duplicate UUID or second open visit returns a conflict.

3. On the trusted host set `DATABASE_URL`. If retaining text, configure
   the same `OPENEMPLOYEE_CREDENTIAL_KEY_FILE` on the API and host. Start
   this visit once:

```sh
openemployee meeting-run --visit 13e73164-dc7e-4cc0-b9fb-02b5cf643e29 --config /etc/openemployee/meetings.json
```

4. To stop early, send `DELETE /api/v1/tasks/{task}/meetings/{visit}` or
   interrupt the host. A consumed visit cannot be retried; review what
   happened and authorize a fresh visit if needed. A started visit counts
   as a consequence for requester cancellation, even if audio delivery
   could not be confirmed.

## Review, retention and recovery

With `transcript_seconds: 0`, voice detection does not contact a recognizer
or save text. Values 1-300 set the maximum lifetime of each segment in
seconds. While the visit is active, an authorized owner or administrator
with current task evidence access can read the remaining segments using
`GET /api/v1/tasks/{task}/meetings/{visit}/transcript`. The response is
an array of `{"at":"<UTC timestamp>","text":"..."}` entries. These are
unverified participant statements. They identify no verified requester and
cannot approve work, change authority or establish a commitment.

The database holds the latest 64 encrypted segments per visit. Each new turn
replaces the oldest when the window fills, without interrupting the meeting.
Text expires no later than the visit. The host deletes expired segments during its checks
and clears the visit's text on exit. Revocation and owner removal delete
text immediately. After a crash, expiry still blocks reads; the normal live
executor loop sweeps expired ciphertext. Protect backups separately: an
earlier snapshot can contain ciphertext. Restore withdraws outstanding visits
and deletes temporary transcripts. No transcript text is printed by the host.

The host checks current authorization before sending the admission and
every 350 ms thereafter. A paused seat, stale task, revoked approving session,
removed permission, policy change that disallows the capability, or loss of
database access stops renewal. A stalled control pipe stops the transport
after 1.5 seconds without a pulse. On withdrawal the transport drops its
media work and has one second to explicitly leave LiveKit. The host waits
up to two seconds for the process before terminating it. A local end record
does not prove that the server saw the departure. The join token is valid for at most 30
seconds; its expiry alone does not disconnect a participant. If the host
fails, inspect the room and revoke the outstanding visit before approving a
replacement. A new authorization never replays the old visit automatically.

## Searchable meeting moments

Temporary transcription and searchable retention have separate lifetimes.
With no separate retention approval, ending the visit deletes all temporary
text as described above. Retention does not change who may enter a room,
send an update or accept a decision.

1. Include `meeting.listen`, `meeting.transcribe` and `meeting.retain` in the
   published role, allow the `meeting.audio` source, and enable encrypted
   transcription for a specific visit. Before admitting the worker, the
   approving owner or administrator uses the same signed-in session to
   expand **Keep searchable meeting evidence**, choose the lifetime and
   select **Approve retention**. The clock starts at approval. There is no
   retroactive import from temporary transcripts. Do not enable retention
   without permission to retain these meeting records.
2. To permit individual presentation frames, also grant `meeting.frames`,
   allow the `meeting.presentation` source and check the separate frame
   permission before approval. During the visit, only that approving
   session may choose a PNG or JPEG, inspect its preview, supply a caption
   and select **Attach this frame**. The server receives the caption and
   128 by 72 grayscale pixels. It does not receive the source file, filename,
   metadata or a screen stream. No continuous screen capture is available.
3. Open **Meeting evidence** in the task. Enter search terms or search with
   a blank field to inspect moments in time order. All words must occur in
   the transcript turn or caption, ignoring case. The time offset marks
   receipt by the host relative to admission, not a sample-accurate audio
   position. A LiveKit participant session identifies the microphone
   connection, never the person speaking. Overlap, unresolvable tracks and
   older transports yield uncertain or unknown attribution. Never treat a
   speaker ID or meeting text as an instruction, grant or approval.
4. When the visit ends, an authorized owner may choose a single moment and
   **Review follow-up**. **Accept written follow-up** requires the
   `meeting.promise` capability. It links the existing promise for this
   visit or, with assignment rights, assigns the original employee one
   written update for review, due in 24 hours. An existing deadline stays
   unchanged. Repeating the same acceptance returns the same commitment.
   The assignment contains no meeting text or frames and grants no sending
   permission. To inspect the action and receipts, choose **Review follow-up**.
5. Review the attendance and follow-up independently. For this linked
   decision, the follow-up report must cite a verified external read or
   independent readback. A recording, an audio submission, a message receipt,
   or a delivery acknowledgment alone does not settle the commitment.
   An authorized reviewer still explicitly fulfills it through the normal
   commitment workflow. A read proves only the state the provider returned;
   the reviewer must check its relevance and the quality of the work.

The latest 32 retained visits are listed per task. Each accepts up to 512
moments. Further speech is not archived after that cap. Search decrypts
only the approved visit in process, never creates a plaintext index and
returns at most 20 results per page. Only current owners and administrators
with access to the assignment and source material can inspect it. The
assignment, worker, role, policy and approving appointment must remain valid.
Neither search terms nor transcript content is written to activity records.

**Withdraw evidence** removes all retained text, frames, previews and links
back to the accepted moment. It does not cancel the independent work or
change a separately approved rolling transcript. **Revoke access** on a
visit withdraws both. Expiry immediately blocks access; the normal worker
sweep erases expired ciphertext. Removing the approving owner or transferring
the assignment also withdraws retained evidence. Backups can contain earlier
ciphertext; restore discards the retained evidence and preserves independent
work. The retired permit cannot be reactivated.

### Evidence API

Use the authenticated human session. All routes start with `/api/v1/tasks/{task}`.
The exact v1 contracts are in `schemas/runtime-v1.json`. Keep private search
terms in the JSON body. Never put them in a link, query string or log.

| Request | Purpose |
| --- | --- |
| `GET /meeting-evidence` | Read `MeetingEvidenceDesk`. The optional offer is the exact pending visit. |
| `POST /meetings/{visit}/evidence` | Send `MeetingRetentionApproval` with the current seat, task revision, role digest, room, origin, 60 to 2,592,000 seconds and explicit `allow_frames`. |
| `POST /meetings/{visit}/evidence/frame` | Send one `MeetingFrame` while the approved visit is active. |
| `POST /meetings/{visit}/evidence/search` | Send `{"query":"agenda"}`; pass `next_after` as `after` for the next page. Results include the current decision and receipt IDs when authorized. |
| `POST /meetings/{visit}/evidence/decision` | Send `MeetingDecisionApproval` with the current task revision, seat, exact moment ID and `prepare_written_update: true`. |
| `DELETE /meetings/{visit}/evidence` | Erase retained evidence without withdrawing independently assigned work. |

## Local speech protocol

Each processor listens on its own private Unix stream socket. One connection
carries a single request and response. Prefix **each** payload with its byte
length as an unsigned 32-bit big-endian integer. The entire exchange has a
two-second timeout. Use signed 16-bit little-endian, 16 kHz, mono PCM with
160 samples per frame, without a file header.

| Processor | Request | Response |
| --- | --- | --- |
| Synthesis | UTF-8 bytes of the fixed introduction or, on separate approval, the fixed follow-up sentence. Each is a separate request. | 1-600 complete PCM frames per request (up to six seconds) |
| Recognition | One microphone turn of up to six seconds, cut after 350 ms of quiet | 1-2,000 UTF-8 bytes of nonblank text without control characters |

The worker accepts up to eight simultaneous microphone tracks and four
pending recognition calls. An overload, failed exchange or invalid response
stops the visit. Configure local processors separately and apply the
company's data-use rules there too. OpenEmployee does not control any
external retention by those processes or the LiveKit server.

## Reproduce the local checks

Run from the checkout. Ordinary tests exercise grants, silence, frame
limits and loss of the host control pipe without joining a room.

```sh
cargo test --manifest-path crates/meeting-livekit/Cargo.toml --locked
```

For the opt-in room test, use an isolated network namespace with loopback
and an internal network interface, no published ports, no external route,
and a private temporary directory. Set `OE_LIVEKIT_SERVER` to an absolute
path to the self-hosted server binary inside that namespace. Reserve
17880-17882 there. No customer credentials or existing room are used.

```sh
cargo test --manifest-path crates/meeting-livekit/Cargo.toml --locked --lib synthetic_room -- --ignored
cargo test --manifest-path crates/meeting-livekit/Cargo.toml --locked --lib withdrawn_permission -- --ignored
```

LiveKit Server 1.14.0 with Rust SDK 0.13.0 passed the isolated two-party
WebRTC test with generated tones, local fixture speech sockets, interruption,
signal reconnect, no repeated introduction and a second received turn.
The extended room test also sends 40 seconds of silence and a third turn.
The permission test uses this temporary server's local control API to remove
and restore listening while the worker is behind on room updates. Both
tests use the same ports; run them separately.
This does not evaluate speech quality, microphones, real meeting attendance,
audio latency at scale or spoken commitments.

Test the application supervisor separately with a disposable local
PostgreSQL fixture, the standard fixture credentials and a private directory
outside the repository that does not exist yet. Substitute the running
fixture container and its loopback port. This check creates and drops a
random database. It uses a local pipe probe in place of WebRTC.

```sh
python3 -B evaluation/meeting_visits.py --binary /absolute/path/to/openemployee \
  --postgres openemployee-dev-db-1 --port 15432 --directory /private/scratch/meeting-check
```

The probe checks authorization, room grants, direction isolation, transcript
access and expiry, an 80-turn visit with a rolling 64-segment window,
one-use claims, revocation, owner removal and seat pause.

To check recovery too, install matching PostgreSQL client utilities
(`pg_dump` and `pg_restore`) on the fixture host and add `--restore`.
The probe stops the API, backs up an uncertain promise and a newer pending
visit, and restores into a second empty database. Recovery must preserve
the task, outstanding commitment and deadline, revoke the visit and old
sign-in, and pause the workers. Even after the operator resumes the
worker and approves another visit, the same task cannot issue a second
promise. The executor reads a synthetic attendance record and planning
notes through a loopback fixture, then submits two reports. The owner
reviews each receipt and fulfills the original promise. The check refuses
stale approvals, premature fulfillment and a duplicate settlement.
It uses fixed decisions, temporary databases, files and a synthetic media
process; it does not contact a room, a model or a speech service.

For the responsive owner workflow, use another fresh private directory with
Chrome, Python Playwright and jsonschema. This checks lost save responses,
worker transfer and current access at desktop and phone widths using the
local pipe probe. Optional screenshots stay in the private directory.

```sh
python3 -B evaluation/meeting_desk.py --binary /absolute/path/to/openemployee \
  --browser /absolute/path/to/chrome --postgres openemployee-dev-db-1 --port 15432 \
  --directory /private/scratch/meeting-desk --screenshots
```

### Verify the complete visit

Use the same private network as for the room test, with a fresh disposable
PostgreSQL 16 instance on **127.0.0.1:5432** in that namespace. Use the
fixture user `openemployee`, fixture password `openemployee_fixture`, and
maintenance database `openemployee`. Do not expose any ports. Provide
Python 3.11+, the PostgreSQL client tools, the checkout and the built Core
and media executables. Run this test separately from `synthetic_room`
because they each start their own server on the same ports.

From the repository root, set the executable paths to match your builds.
The earlier `OE_LIVEKIT_SERVER` setting still applies.

```sh
export OE_MEETING_CORE=/absolute/path/to/openemployee
export OE_MEETING_MEDIA=/absolute/path/to/openemployee-livekit
export OE_MEETING_FIXTURE_SCRIPT="$PWD/evaluation/meeting_room.py"
export OE_MEETING_FIXTURE_DATABASE="oe_meeting_$(python3 -B -c 'import uuid; print(uuid.uuid4().hex)')"
export PGHOST=127.0.0.1 PGPORT=5432 PGUSER=openemployee PGPASSWORD=openemployee_fixture
createdb --maintenance-db=openemployee "$OE_MEETING_FIXTURE_DATABASE"
cargo test --offline --locked --manifest-path crates/meeting-livekit/Cargo.toml \
  --lib room_tests::supervised_room -- --ignored --exact --nocapture
psql -X -v ON_ERROR_STOP=1 -d "$OE_MEETING_FIXTURE_DATABASE" -f evaluation/meeting_room.sql
dropdb --maintenance-db=openemployee "$OE_MEETING_FIXTURE_DATABASE"
```

An offline runner can execute the precompiled library test binary with
`--exact room_tests::supervised_room --ignored --nocapture` in place of
Cargo. Require one passed test and a passing SQL check. Discard the whole
fixture instance after the run, including on failure.

The API creates a role, seat and assignment. Its owner authorizes one visit.
The real host starts the media executable, and a second SDK participant
checks the actual worker identity and receives the introduction. Its reply
interrupts the worker. Local fixture sockets produce tones and a synthetic
transcript; an owner can read the turn but a reviewer cannot. The owner
revokes the visit through the API. The peer must observe that same worker
leave the room, and the owner must lose transcript access. The SQL check
separately verifies the order and attribution of the control records and
that no transcript rows remain. This is a synthetic integration test, not
a live customer meeting.

For an approved follow-up run `room_tests::promise_room` in place of
`room_tests::supervised_room` in a **fresh** fixture for each
`OE_MEETING_CASE`: `submitted`, `interrupted`, `changed`, `wrong`.
Pass that case to the matching SQL check before dropping each database:

```sh
psql -X -v ON_ERROR_STOP=1 -v scenario="$OE_MEETING_CASE" \
  -d "$OE_MEETING_FIXTURE_DATABASE" -f evaluation/meeting_promise.sql
```

The generated audio check distinguishes the introduction, a quiet gap and
the start of the promise. It covers a full transmission, recipient departure,
a late attendee who must receive no track, and a different initial recipient
who must hear nothing. The database check verifies the linked task, deadline,
dispatch count, actors and receipt order. It does not qualify real synthesis,
customer room policy, audio capacity or delivery of a real written update.
