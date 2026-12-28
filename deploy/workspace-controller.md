# Restart a workspace controller

Send `SIGTERM` to the `workspace-controller` process for a service restart.
In a terminal, press Ctrl+C once. Both request an orderly stop.

The controller stops polling for new work. It can leave a blocked code,
browser or Excel selection before dispatch. If a claim is already committing,
it waits for confirmation and returns an unsent job to the queue. A failed
commit does not establish whether the job was claimed.

A power change or guest operation already sent to a provider can take time
to finish. Allow for the provider timeout and database writes before
forcing termination. A project command
alone may wait 105 seconds for a result. After a forced stop, check for
unconfirmed operations before approving another attempt.

Restart with the same host name, provider, storage and capacity settings.
Only one controller at a time can own the host lock. If the old connection
is still closing, wait for it to release the lock before retrying.

- Stopping the process does not power off every workspace or erase its
  disk. Existing reservations keep their deadlines. The new controller
  checks current demand before starting or stopping compute.
- If the company requires signed host checks, replacement fences existing
  reservations. Submit a fresh observation for the new controller before
  requesting a new visit. Evidence for the previous process is not valid.
- Check `GET /api/v1/workspaces/{seat}/status` for controller presence,
  power state and current reservation purposes. A connected controller
  alone does not establish that the guest is ready.

**After an interruption.** A boot belongs to a continuous period of
demand. Two overlapping reservations can share it. If all reservations
end during startup and new work arrives before the old reply, the new
reservation waits through a confirmed stop. Do not resubmit it. The
controller records `workspace.start_withdrawn` with the seat, abandoned
generation and reason (`wake_replaced`, `wake_withdrawn` or `seat_retired`).
An uninterrupted preview renewal keeps its original boot, but its old
entry or cookie is no longer valid.

An expired request cannot extend the idle period by releasing late. The
first poll after a restart can select a computer for shutdown immediately
if its idle deadline already passed. A warm window of zero allows that
first poll to stop an idle computer. A running, unexpired reservation on
the same computer still protects it from capacity reclaim.

The Linux controller also checks for unexpected power loss at startup
and every ten seconds between operations. It checks only workspaces it
records as running. If libvirt positively confirms a cold shutdown, the
controller records `workspace.power_lost` and fences the old generation.
It leaves an interrupted code job unconfirmed and closes that job's
reservation. Other current requests can wake the computer again under
the normal capacity and access checks. The interrupted program is never
resubmitted automatically.

A failed provider query, missing domain, pause or managed save is not
confirmation of a cold shutdown. Check the domain and its durable disk
before repairing an unavailable guest. The controller does not delete a
saved machine image or force a power cycle.

For maintenance that requires powered-down guests, release their active
reservations and wait for shutdown while the controller is still online.
An [attached Windows session](windows.md) is released without turning off
the customer's machine.

## Archive cleanup

The restore deadline is not a deletion receipt. In the owner or administrator
view, open **AI employees**, filter by **Retired**, choose **Manage**, and
open **Computer status**. The status API adds `archive_cleanup` only for an
expired, bound workspace. An employee without a computer has no disk to clean.

| Status | What to check |
| --- | --- |
| `blocked` | Confirm shutdown, finish or transfer work, resolve open promises and uncertain actions, and check outstanding grants or reservations. Closing a task alone does not resolve a promise. |
| `pending` | Keep the original controller and storage available. Check required host evidence. After interruption, restart the controller with the same settings. |
| `manual` | Automatic cleanup is unavailable or could not confirm the exact disk. Preserve the files and review the host inventory, retirement, retention requirements and any outstanding work. |
| `disposed` | The simulator removed its identified disk and recorded the result. This says nothing about physical media, separate backups or other retained records. |

The Linux simulator runs only on a fixture installation. Give it a dedicated
local `--simulation-root` with no links, mounts inside seat directories or
other writers. Use a Linux kernel with `openat2` support. New seat directories
are private to the controller. The optional `powered` marker records the current
start generation. Only `simulation.disk` holds simulator-owned disk contents.
Do not copy a disk header or disposal receipt to another workspace.

After an expired seat is disabled, paused, stopped and clear of open work,
the controller records the exact archive, disk, deadline and generation
before a second authorization check. It refuses to remove an unidentified
disk, a linked or powered disk or a directory containing any other files.
Old checkpoints beside the disk remain for manual review. A pre-0178 simulator
can finish power transitions without gaining permission to delete old files.
The controller retains a small `disposal.receipt` with the seat, disk and
archive IDs. After a lost database response, the next controller can check
that receipt and the disk's absence. Absence alone is insufficient. A
confirmed or manual result is recorded once in `workspace.archive_disposal`.

The application backup includes the journal but not simulator disks. Restore
into a new database with an empty, separate simulator root. Imported simulator
power is reset to off, disk identities change and inherited pending operations
are fenced. Existing source disks and backups stay with their operator.
Restore into an older archive cannot re-authorize cleanup of the source disk.
Artifact revisions, published files, task evidence, package records and
learning history are outside the disk cleanup operation.

No automatic removal is implemented for libvirt, attached Windows machines
or company-provisioned Windows workspaces. Follow the operator's approved
retention and session-release procedure. Never infer permission to delete a
machine or a shared image from the expiry of an employee's restore window.

## Verify locally

The Core CLI tests use simulated workspaces and disposable PostgreSQL
databases. Point `DATABASE_URL` at a private test cluster and run:

```sh
cargo test --locked -p openemployee --test controller_shutdown -- --include-ignored
cargo test --locked -p openemployee --lib -- workspace::tests::disposal --include-ignored
```

The tests send real process signals while PostgreSQL holds a power or job
selection or the acknowledgement of a simulated start. They check the
successor's reservations and power markers. The Linux and Windows job queues
are empty in the lock checks, so the controller never calls a real provider.
Real VM and Windows shutdown checks still require a provisioned host.

## Verify on a Linux host

Use a dedicated Linux x86-64 host with KVM, libvirt, a reviewed Linux
image and the [guest runner](README.md#linux-vm-host). Record the exact
controller build and image digest. Check the runner **inside the guest**
as part of image preparation. A successful QEMU Guest Agent ping does
not show that Bubblewrap can start. On Ubuntu 24.04 with restricted user
namespaces, enable the distribution's `bwrap-userns-restrict` profile
from `apparmor-profiles` in the guest image. Keep the restriction on
child capabilities and the host policy intact. Confirm a test task runs
as UID 10001 in `/work` with only the intended files.

New workspace overlays are created with mode `0600` before publication.
Use libvirt's per-domain file ownership management or equivalent private
access for QEMU. Check the permissions on previously provisioned disks
while their guests are stopped; an upgrade does not modify them.

For two distinct seats:

1. Submit an API-only task, then a browser task on one seat and a code
   task on the other. Check that only workspace requests boot guests.
   Record each guest identity, disk identity, boot time and successful
   runner readiness check.
2. Verify that an active request and an authorized viewer each prevent
   eviction. Queue another approved request on the full host, close the
   last active reservation and confirm shutdown before reusing the slot.
3. Save an approved file and its digest on each disk. Shut both guests
   down, replace the controller and wake the seats from disk. Check the
   digests and confirm that neither task-only inputs nor the other
   seat's files are available. Confirm that guest contexts receive no
   host controls, application credentials or unintended network access.
4. Keep only redacted timestamps, checksums, transition reasons and
   controlled fixture results. Simulated power markers and scripted
   libvirt replies cannot establish VM isolation or disk persistence.
