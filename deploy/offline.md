# Offline installation

Before setup, review [installation activity](activity.md). After bootstrap,
the release API attempts a daily HTTPS check-in to
`https://telemetry.openemployee.app/v1/activity`. It reports enabled human
accounts and configured agent seats, including paused seats. Optional daily
task totals default to off. Administrators can omit all counts, leaving only
the date, format version and random daily ID. For this from the first check-in
set `OPENEMPLOYEE_REQUIRE_ACTIVITY_CONSENT=true` before starting any API.
The fixture company sends no reports. An
isolated site needs no network exception: access, operation and licensing
do not depend on delivery, and missed days are never backfilled.

On a connected Linux x86-64 build host, prepare the application image and
PostgreSQL 16 image locally. Use Python 3.10+, Docker and Compose v2.
From the checkout root:

```sh
docker build --target community -t openemployee:local .
docker pull pgvector/pgvector:0.8.1-pg16-bookworm
python3 deploy/offline.py pack /private/release --image openemployee:local
```

The output must be a new directory. It includes the selected images,
Compose configuration, Helm chart, 18 synthetic role packs with matching
model replays and qualification scopes, six template-free onboarding briefs
and operator documentation. Build the selected runtime from this revision.
The packer checks its license label and copies notices from a stopped
container, matching the bytes against the source notices. Both editions
include the Functional Source License (FSL-1.1-MIT) (`LICENSE`) and the separate
MIT notice (`LICENSE-MIT`) for developer tools and examples. Only the
official runtime needs `ENTERPRISE-LICENSE`. Community can be packaged
without the commercial checkout.

Version 37 adds the managed workstation helper (`private_browser.py`). Run it
only on the assigned workstation following [the browser guide](browser.md).
The application server does not receive the browser profile or login secret.
Version 36 archives use their original manifest and inventory. Both the
earlier inventory and the later one containing `schemas/swarm-v1.json` are
recognized. Version 37 requires both the schema and the workstation helper.

Version 36 combines the release evidence schema (`schemas/release-gate-v1.json`)
with all six tracker guides below. Both workspace guides, the statement
comparison tool and the transcription kit installer are included.
The [optional search service](search/README.md) includes a setup guide,
Compose configuration and settings only. Obtain its image separately.

Two v30 inventories exist: the release branch added the gate schema to
v29; the tracker branch added only the Linear issue guide. Versions
31-35 continued the tracker branch without the gate schema. Earlier
v27 builds also differ: one has the gate schema instead of the two
workspace guides. Verify an existing bundle against its original
trusted manifest digest. Never mix inventories or relabel a bundle.

Version 35 adds the [Data Center comment guide](jira-dc-issue-comment.md).
Confirm the server directory key and assignment on the specific issue.
The separate Cloud procedure is not compatible with REST v2.

Version 34 adds the [Jira Cloud comment guide](jira-cloud-issue-comment.md).
Check the site, assigned account, issue ID and exact reviewed comment.
A missing response requires a read of the existing comment before proceeding.

Version 33 adds the [Linear comment guide](linear-issue-comment.md).
Commenting requires its own grant on an assigned issue. Creating an
issue does not give a worker permission to post updates.

Version 32 adds the [Jira Data Center issue guide](jira-dc-issue-creation.md).
Check the server URL, directory key and project before granting write access.
A Cloud account or project cannot substitute for a server binding.

Version 31 adds the [Jira Cloud issue guide](jira-cloud-issue-creation.md).
Use it for reviewed issue creation, visible recovery labels and verification
on an approved Cloud site. This grant does not apply to Data Center.

The tracker branch of version 30 adds the [Linear issue guide](linear-issue-creation.md). You can
review the setup and recovery instructions without a source checkout.
Publishing still requires access to the configured Linear workspace.

Version 29 adds a [separate transcription kit](#install-an-offline-transcription-kit)
for a company-approved whisper.cpp CLI, model and notices. Neither edition
includes weights, downloads a model or requires transcription to start.

Version 28 includes the [statement comparison tool](usage_statements.py)
for [reconciling model charges](usage-failures.md#compare-a-provider-statement-offline).
Verify the bundle before use. The tool needs Python 3.11 or later and no
third-party packages. Statement data belongs outside the installation.

Version 27 includes the [delivery-date exercise](browser.md#teaching-a-delivery-date)
in `fixtures/portal/`: the role, operation, original HTML and changed
HTML with two orders. Version 26 lacked these four examples. Use a new
bundle for the exercise; adding files invalidates an older inventory.

Version 26 includes the [private preview limits](preview-gateway.md) and
[controller restart procedure](workspace-controller.md). Both guides are
available without a network connection. Packaging them does not start a
controller or open a preview.

Version 25 includes the [scoped MCP lookup](connectors.md#return-selected-fields-from-a-single-record)
example in `fixtures/mcp/order-lookup.json`. It is the same definition
available from the setup page. Registration requires review of a real
server address, team approval and separate employee assignment.

Version 24 adds guides to [importing an assigned GitHub issue](issue-import.md),
[routing team requests](team-routing.md) and [checking for changed
procedures](procedure-discovery.md). Schema 153 starts with no pending
imports. Upgrading does not scan a repository or enable an idle watch.
Drain earlier API and executor processes before resuming these workflows.

Version 23 includes two [portal choice examples](browser.md#teaching-one-choice)
and the [ledger transform source](tool-modules.md#total-charges-in-a-ledger).
The dropdown and radio examples are in `fixtures/portal/`. The ledger source
is in `roles/ledger-charges.wat`. Importing these examples does not install
a tool or grant permission to submit a form.

Version 22 adds [selected GitHub issue creation](issue-creation.md). Schema
151 records a selected publication separately from assignment tracking.
Upgrading does not enable new writes on existing connections.

Version 21 adds [tracker upgrade instructions](tracker-identity.md). Read
them before migrating a database with existing issue links through schema
150. Save the original permanent issue IDs before taking the old pollers
offline. Existing links will need confirmation and a fresh tracker check.

Version 20 adds the [meeting host guide](meetings.md). The optional
LiveKit transport, WebRTC dependencies, room server and speech processors
are not part of these images. Prepare them separately before authorizing
room visits. Ordinary tasks do not require them.

Version 19 adds [failed request costs](usage-failures.md). It explains
which model charges are included in spend and how to review failures
even when the provider did not return a price.

Version 18 adds the [model recovery guide](model-recovery.md). Read it
before retrying held work or restarting a task on a tested alternative.
The guide is available without a source checkout or model connection.
The bundle version describes its file list, not the installed database
schema. Compare the two verified `database-migrations.json` files before
upgrading. The older version and checksum pairs must match the start of
the new list. If they differ, stop and check the release history before
starting any new service.

The v36 database follows the chat identity, model probe, outcome retry
and BookStack migrations at 169-172. The three issue publishers, review
usage, preview budget and simulator disposal follow at 173-178.
Some private development builds instead assigned 169 to Linear issue
publication. These databases are not interchangeable. If your inventory
has that fork, keep the previous installation and its matching backup.
Do not edit migration numbers or checksums in a database. An upgrade
from that fork requires a separate, verified data conversion.

Version 17 includes the [numeric tool guide](tool-modules.md) and links
its example to the packaged billing role. The contributor test in that
guide needs a source checkout; the operator procedure works from the bundle.

Version 16 separates those grants. Each Core version becomes available
under MIT two years after its first availability under FSL. Prior manifests
retain their original notices and are checked against their own format.
Use `verify` or `load` for an existing v1-v35 bundle. The current `pack`
command only creates v37 bundles: if a legacy runtime label is rejected,
rebuild the image from the matching current checkout. Do not relabel an
older image or add a new license file to an existing bundle.

Version 15 added [handoffs and delegation](delegation.md) and the
`peer-delegation-v1.json` contract. The guide and schema work offline;
a tracker action still requires access to the approved app.

Version 14 added `database-migrations.json`. The packer runs the selected
image's `openemployee migration-inventory` command without a network or
database. Every embedded Core migration number and SHA-384 checksum must
match the corresponding SQL file in the release checkout. If they differ,
rebuild the image from this revision before packing. Numbers can have
gaps. A matching latest version alone is insufficient. The installation
exercise checks the entire list against both the initial and restored
PostgreSQL databases. Optional Enterprise tables are separate.

Version 13 also verifies `passkey-notices.txt` and `dm-sans-license.txt` in
both images. The first filename is retained for compatibility; current
copies include notices and source references for other Rust libraries too.
Keep these third-party notices with the installer. The server
provides identical copies under `/assets/`. For optional passkey setup,
see [local sign-in](local-admin.md#sign-in-with-a-passkey).
No build checkout or registry is required on the
destination. Keep the printed manifest and loader SHA-256 digests in a
trusted release record separate from the transferred directory. Checksums
verify that release; they do not identify who approved it.

Version 12 includes the redesigned workspace, locally served font and
license, [LINE WORKS private requests](line-works-setup.md#receive-private-requests),
[Matrix registration](matrix-setup.md) and [Discord installation review](discord-setup.md).
Version 11 added [Zoho Cliq registration](zoho-cliq-setup.md) and
[Rocket.Chat account verification](rocket-chat-setup.md). Both support
offline review. Neither creates a chat receiver.
Version 10 added the [LINE WORKS registration guide](line-works-setup.md).
Its two reviews can be prepared offline; only an authorized online operator
can apply the settings. Version 9 added [Zoom Team Chat](zoom-chat-setup.md), [Mattermost
intake](mattermost-intake.md) and the opt-in Mattermost worker.
Version 8 added the [Webex bot setup and recovery guide](webex-setup.md).
Version 7 added [chat app setup](chat-apps.md) and the Slack, Teams and
Google Chat operator guides. Previewing configurations and building a Teams
package can run offline. Connecting to a provider requires approved network
access. Version 6 added the installation activity guide and [Notion page selection
and traversal limits](notion.md). It keeps version 5's [team rounds
guide](team-rounds.md) and API schema, version 4's [GitHub delivery
guide](github-delivery.md) and exact read-only GraphQL query, and the
public schemas, referenced fixtures, guides, worker deployments and
database profile from version 3.
It defaults to the pgvector-capable
PostgreSQL 16 image above. For a lexical-only package, prepare
`postgres:16-alpine` and add `--database-profile lexical`. If you override
the local image using `--database-image`, match its profile and verify it
on a disposable installation. The packer checks image IDs and architecture;
it does not start the selected database. Trusted v1 through v17 archives
still verify against their original inventories. Worker profiles require
v3 or later.

One withdrawn v15 test image at schema 115 could reactivate an unfinished
agreement after restore. The current loader refuses it before import under
either Docker image identifier. Use the current loader when checking old
archives. The corrected v15 image at schema 116 remains readable.

Transfer the directory to the target. Check the loader digest with
`sha256sum /private/release/offline.py` against that record before running
it. The loader checks every file before importing either image. Substitute
the trusted manifest digest in the following commands:

```sh
python3 /private/release/offline.py verify /private/release --digest MANIFEST_SHA256
python3 /private/release/offline.py load /private/release --digest MANIFEST_SHA256
```

Use a separate directory for installation data, keys and private environment
files. Set `OPENEMPLOYEE_DB_PASSWORD`, `OPENEMPLOYEE_DATABASE_URL` and an
absolute `OPENEMPLOYEE_CREDENTIAL_KEY_FILE` as described in README.md.
Set `RUNTIME` to the verified `openemployee-offline/runtime:...` tag printed
by the loader. For a fresh installation without a host binary, create a
private empty secrets directory writable by the runtime user (UID 999 in
the supplied image), then generate the key in the installed image:

```sh
docker run --rm --network none --pull never \
  --mount type=bind,src=/private/secrets,dst=/keys \
  "$RUNTIME" generate-credential-key /keys/credential-key
```

Point `OPENEMPLOYEE_CREDENTIAL_KEY_FILE` to that host file. Skip generation
when restoring an encrypted installation; the snapshot supplies its key.
With Docker Compose, use a unique project name for this installation:

```sh
docker compose -p oe -f /private/release/compose.json up -d --wait --no-build --pull never
```

If first start reports an unhealthy database while PostgreSQL is still
initializing its volume, check the database logs and disk health. Wait
for the final server to listen on TCP and for the same container to be
healthy. Run the same command again with the original project name and
volume. Do not remove the volume, bypass the health check or use the
temporary socket-only server. Investigate a restart or repeated failure
before continuing.

New bundles allow the temporary PostgreSQL server six minutes to
finish its startup or shutdown checkpoint and ten minutes of initial
health grace. A successful TCP probe still allows immediate startup.
For an older package on a slow host, use a separate Compose override
file **before the first boot**, without editing the verified bundle:

```yaml
services:
  db:
    environment:
      PGCTLTIMEOUT: "360"
    healthcheck:
      start_period: 600s
```

Supply it as a second `-f` argument after the bundle's Compose file
for all commands on that project. This changes only initialization
timing. Keep database synchronization and the TCP health probe enabled.

The first start uses four services: database, isolated document reader,
API and executor. For a **new pgvector installation** enable and check the
extensions in the company database. The image alone does not activate
hybrid search. Use the following after initial startup; omit the SQL for
the lexical profile:

```sh
docker compose -p oe -f /private/release/compose.json exec -T db psql -X -U openemployee -d openemployee < /private/release/postgres-vector.sql
```

Check that the output includes a zero nearest distance, `btree_gist` and
`vector` 0.8 or newer. Run [the index workflow](hybrid.md) with your
approved local embedding profile. Polling a source and activating a vector
index are independent. For example, to enable collection sync:

```sh
docker compose -p oe -f /private/release/compose.json --profile knowledge up -d --wait --no-build --pull never
```

See [Background workers](README.md#background-workers) for all opt-in
profiles. Keep using the same project name, database and key. The Compose
file does not itself block outbound connections: disconnected sites must
limit network routes and configure only reachable local providers.

The bundle pins image tags derived from the verified IDs and sets pull
policy to never. Classic Docker may report the configuration digest while
containerd reports an OCI manifest or index digest for the same archive.
The loader accepts only the identifiers from the verified, untagged archive.
If the desired tag is already attached to another image, import stops.

For Helm, load the runtime into each node's image store,
then supply `-f /private/release/helm-offline.json` with the chart's ordinary
secret and storage values. The Helm path still requires a separately
provided database. The offline values apply `Never` to the initializer
as well as every application and worker container. Prepare extensions on
the database separately. Render the actual settings before applying:

```sh
helm template oe /private/release/helm/openemployee \
  -f /private/release/helm-offline.json \
  --set databaseSecret=oe-db,credentialSecret=oe-key,artifactClaim=oe-files \
  --set knowledgePollerReplicas=1
```

Neither path configures a model, downloads a VM image,
registers external apps, or creates a second company deployment. Use a
local model and locally reachable providers for an entirely disconnected site.

The Compose bundle runs its networkless PDF reader from the same runtime
image. Check it with `docker compose -p oe -f /private/release/compose.json
exec -T pdf openemployee pdf-worker --check`. This path requires no nested
user namespace. Standalone Linux and Helm use the separate Bubblewrap path;
verify namespace support on those hosts. See [PDF reader](README.md#pdf-reader)
for limits and troubleshooting. Task previews of CSV, DOCX and XLSX do not
use this service. The separate [knowledge file import](file-import.md)
path requires the reader. Transcription requires operator-provided tools
and model files; the optional `compose.transcription.yaml` is included.
The hook receiver example requires its own Python dependencies. A search
engine, model weights, OpenSearch, optional provider services and development
toolchains are not included in the two image archives.

## Install an offline transcription kit

Optional, both editions. For the networkless Compose reader, use a CPU-only
static Linux x86-64 `whisper-cli` and one multilingual whisper.cpp model
with its tokenizer embedded. On **both** machines first verify the
application bundle and loader as described above. Run the verified
[transcription tool](transcription_bundle.py) in that bundle with Python
3.10+; it needs no source checkout, registry, Docker or Internet connection.
The examples assume the verified release is in `/private/release`.

On the preparation machine, collect the four approved regular files. Use
the actual immutable revisions, confirm compatibility, rights and notices
including statically linked dependencies, and keep that review in the
company's release record. The utility copies only these files. It does not
identify their origin, establish rights or execute the supplied CLI.

```sh
python3 -I -B -S /private/release/transcription_bundle.py --release-digest MANIFEST_SHA256 \
  pack /private/speech-transfer --cli /approved/whisper-cli --runtime-revision 1.8.3 \
  --model /approved/whisper.bin --model-id MODEL_ID --model-revision MODEL_REVISION \
  --runtime-notice /approved/runtime.txt --model-notice /approved/model.txt
```

Review `transcription.json`: it binds the application manifest and runtime
image, runtime revision, model ID and revision, and the length and SHA-256
of each file. The model hash covers the embedded tokenizer. Share the
printed `transcription_sha256` through an independently trusted channel.
Transfer only the separate kit directory, keeping it outside the application
bundle. Do not take either trusted digest from the incoming media.

On the disconnected machine, install into a **new** directory under a
private, operator-controlled parent on a Linux filesystem. Leave enough
space for a complete copy. Replace both digest placeholders. Recheck the
installed files independently of the transfer before starting the reader:

```sh
python3 -I -B -S /private/release/transcription_bundle.py --release-digest MANIFEST_SHA256 \
  install /media/speech-transfer /private/speech-01 --digest TRANSCRIPTION_SHA256
python3 -I -B -S /private/release/transcription_bundle.py --release-digest MANIFEST_SHA256 \
  verify /private/speech-01 --digest TRANSCRIPTION_SHA256
```

Only after success, use the two absolute paths printed in the result for
`OPENEMPLOYEE_READER_TOOLS` and `OPENEMPLOYEE_WHISPER_MODEL` in the private
Compose environment. Use the [reader setup](file-import.md#reader-setup)
with the same project and base configuration. Only the reader receives
those paths, read-only. Confirm a short approved recording and timestamps:
file verification does not test the CLI, model, language or accuracy.

If a file is missing, the release changed or the check fails, keep the
previous matching installation or omit the transcription override. Never
replace an active kit in place. Repack against each new release. To roll
back, verify the previous release and its matching kit again before
switching the two mounts together. Ordinary text import needs no kit.

## Restore a backup

Starting with schema 116, restoring a backup expires unfinished worker
agreements. Upgrading from schema 115 also expires unfinished agreements
because the older release cannot prove continuous ownership. Review the
original commitment and any outstanding action before arranging new help.
Withdraw an unused agreement before creating a replacement. A restored
account list needs a fresh review before closing a local account.

Starting with schema 117, a snapshot can contain encrypted
[reader app registrations](local-admin.md#register-a-reader-app).
Include the installation credential key even if nobody has connected an
account yet. After restore, check each registration against the current
company app, tenant and desk address. The registration remains, but
pending sign-ins, staged confirmations and access to personal accounts
end. Employees must verify their identity and reconnect. A provider
approval in another tab cannot complete a pre-restore sign-in. Recheck
any personal delegation separately.

Use the [backup and restore procedure](README.md#backups-and-upgrades)
with matching PostgreSQL tools and an **empty** destination database. Never
switch an existing data directory between the Alpine and Debian images.
Start only the new database service before restoring. Leave API, executor,
controllers and all optional workers stopped. Do not run `doctor`, SQL
setup or bootstrap against the fresh target first: migrations create tables
and the dump recreates extension declarations. A pgvector dump requires
compatible extension binaries at the destination even when the new service
will initially use keyword search. Keep restored key and artifact paths
separate from the source. Provision a recovery session, check retained
records, reconcile pending effects and verify source permissions before
resuming workers or changing delivery settings.

For a private PostgreSQL Unix socket, encode the socket directory as the
URL host. For example, use `postgresql://openemployee@%2Frun%2Fpostgresql/openemployee`
for `/run/postgresql`. The backup and restore commands do not accept a
`?host=` override. Run them in the installed image to use its matching
PostgreSQL utilities, with the socket mounted at the same path.

For a Compose installation, first create the snapshot in a private, writable
host directory such as `/private/snapshots` (UID 999). This example shows a
fresh backup name; never overwrite a previous snapshot:

```sh
docker compose -p oe -f /private/release/compose.json run --rm --no-deps \
  --pull never -v /private/snapshots:/snapshots api \
  backup /snapshots/before-upgrade --artifact-root /var/lib/openemployee
```

On the recovery host, set the new database environment as for a fresh
installation (database host `db`). Set `OPENEMPLOYEE_RECOVERED_ROOT` to
a new private, empty, absolute directory writable by the runtime user.
The source snapshot must be readable by that user. Set the future key path
before starting only the database. Use an isolated project name for the
new installation; keep the original workers offline during cutover.

```sh
export OPENEMPLOYEE_CREDENTIAL_KEY_FILE="$OPENEMPLOYEE_RECOVERED_ROOT/credential-key"
docker compose -p oe-recovery -f /private/release/compose.json \
  up -d --wait --no-build --pull never db
DATABASE_URL="$OPENEMPLOYEE_DATABASE_URL" docker run --rm --pull never \
  --network oe-recovery_default -e DATABASE_URL \
  --mount type=bind,src=/private/snapshots/before-upgrade,dst=/snapshot,readonly \
  --mount "type=bind,src=$OPENEMPLOYEE_RECOVERED_ROOT,dst=/recovery" \
  "$RUNTIME" --credential-key-file /recovery/credential-key \
  restore /snapshot --artifact-root /recovery/artifacts
docker compose -p oe-recovery -f /private/release/compose.json \
  -f /private/release/compose.recovered.yaml \
  up -d --wait --no-build --pull never api
```

Keep both files on subsequent Compose commands. The override mounts only
the newly restored artifact directory, writable for the API and read-only
for the executor. It refuses to silently create missing paths. If the
snapshot did not contain a credential key, generate a fresh one at the
selected path before starting the API. Recover the administrator using
`openemployee recovery-session` inside the API container. Reconcile the
restored installation and authorize resumption before starting the executor
or any optional worker. The backup does not capture VM disks or rebuild
external indexes.

## Using the examples

Choose a job under `roles/` and check it with `openemployee validate-role
roles/software-developer.json` inside the bundle directory. The printed
digest must match `role_digest` in both `replay/` and
`qualification/reference/` for that filename. The pack specifies required
capabilities; importing it grants no app access. Match each capability to
a separately approved provider operation, resource and credential. Synthetic
operation definitions in the replay are test fixtures, not vendor adapters.

Run the matching [model replay](connectors.md#model-replay-gate) against
an eligible local model. Inspect the profile's `knowledge` and `authority`
with the owner. The `cycle` lists replay cases in order, including exceptions.
Select and adjust the `start` object for
`POST /api/v1/seats/{id}/qualifications`; the service adds duties from
the seat's actual role. Observe normal work over the specified period,
then submit evidence to `POST /api/v1/qualifications/{id}`. Use separate
evidence for projects, decisions, time commitments and exceptions. Count
intervention separately from routine approvals. A replay does not establish
job coverage. Changes to a role require version-matched replay and assessment.

The six files in `onboarding/unfamiliar/` are initial interview inputs.
Do not provide replay answers or evaluator materials to an onboarding
session. Neither the grader nor its expected decisions ships in a bundle.

## Maintainer acceptance

On a local Linux Docker test host with Python 3.10+, run the checkout's
acceptance test with the trusted manifest digest:

```sh
python3 -B deploy/accept_offline.py /private/release --digest MANIFEST_SHA256
```

The check allows up to 15 minutes for initial database health before
starting dependent services. It rejects a stopped, restarted or replaced
database. Each Docker inspection has at most 30 seconds. If the daemon
stalls, the check retries the same container within the original deadline.
An inspection timeout never counts as a successful probe.
If an earlier attempt already loaded both images, add
`--use-loaded-images` to compare the installed image identities with
the verified archives and skip reimport. Missing or mismatched images
stop the check. Every attempt still uses a fresh disposable company.
For older packages, `--slow-storage` applies and records the startup
override above and allows the API up to 15 minutes for migrations, instead
of two. An occasional progress line reports the number of applied migrations
or `unknown` when the diagnostic query cannot finish. Only a successful
readiness response and matching migration inventory count as success.
Record this override with the result; it is not an unmodified first-boot test.

By default it loads the verified archives, starts a disposable company on an internal
network, imports every role pack, checks the versioned examples against
the imported digests in v2 and later and checks the reader and storage
mounts. It uploads a generated invoice, tests preview and original download
during a reader outage, then checks recovery on the same revision. For v3
and later it also exercises each idle worker command (six through v8, seven
from v9), published search and a second empty
database for an installed CLI backup and restore. Before issuing a recovery
session, it compares the restored worker identities, teams, roles and task
owners with the backup source. Every worker must be paused and no task lease
may survive. For v26 and later it records an invoice follow-up before backup
and checks that its owner, due date, open status and task link survive.
With v6 and later,
it checks that optional task counts start off, enables them on the
isolated company, and simulates an unsent report. The restored copy must
discard all optional counts while preserving the daily retry ID and attempts.
Older packages through migration 124 also retain workforce counts.
With v8 and later the test also previews Slack, Google Chat
and Webex setup without creating remote registrations. With v9 it checks
the Zoom callback and Mattermost private-message previews as well. It registers a
local Teams receiver, downloads its personal app ZIP and checks the
manifest and hash. From v10 it also previews a restricted LINE WORKS
tenant registration without a token. With v25 and later, it compares both
downloadable MCP examples to their packaged bytes. It registers the example
order lookup locally, assigns one of two approved orders to one of two paused
workers, checks that an outdated edit cannot change the selection, and
removes access. The example server never receives a request. This verifies
installed controls, not interoperability with a customer's MCP server.
The vector profile runs setup twice, creates a shadow
generation and verifies its typed table after restore. No model weights
or remote provider calls are needed. These checks
do not measure relevance, qualify a live connector or deploy Helm. It removes
its Compose project and volumes; the imported images stay in the test store.
