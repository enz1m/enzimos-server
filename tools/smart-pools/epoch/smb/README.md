# Samba writer cut regression

Run only through the locked M0 Dell runner on fresh guests. Use the same
base as the parent fixture, with Samba 4.25.4 and the dev service built
with m0-guest. Stage three files under the runner's m3/wire area.

* enzimos-server-system from that build
* enzimos-smart-vfs.pkg.tar.zst built with packaging/samba/PKGBUILD
* discovery.tar containing the signed image repository packages for wsdd,
  python-systemd, python-defusedxml, nftables, libnftnl, libmnl and jansson

Copy the m3 guest scripts alongside m3epoch.sh and the M1 scripts to
dell/probes. Run TIMEOUT=5600 bash run-probe.sh M1-M3WireEpoch.
The offline guest verifies the stock package versions and library digest,
then installs the separate VFS package and discovery dependencies with pacman.
Never replace a Samba file. The Stock control installs the package too, because
every share loads enzim_list, but leaves Smart Pools without the write filter.

The service initializes the ACL and opens the writer epoch. Two real Samba
accounts create, overwrite, rename and delete. The read-only account reads
the exact payload and must be denied a write. The second editor writes a
fresh witness through SMB. Preserve the client digest in the harness, cut
the guest before incident persistence and repeat with a failed marker.
The parent verification checks the cold read-only interval and scrub.
This is a guest reset test with matching returning replicas. It makes no
claim about sudden loss of physical drive power or the shipping image.

## Reopen controls

Copy the remaining shell and Python guest scripts into guest and the two
additional probes into dell/probes. M1-M3Reopen repeats both loss cuts and
checks the acknowledged digest, SID, UID and inode through a fresh SMB
connection. Revocation must disconnect an established tree that just
proved it could read. The other account remains a positive control.
M1-M3Queue also launches four independent SMB clients and compares their
digests after recovery. It resets the guest again after revocation and
repeats the denial and control with the original user list.

Only the disposable guest stores its random test credentials, in a
root-only file outside the fetched evidence folder. Credentials expire
with the guest. The workstation saves the attempt sources, boot IDs,
guard diffs and console evidence.

M1-M3Reauth also attempts to restrict and broaden the permissions on an
archive member. Confirm the share disables SMB3 Unix extensions, the
attempts fail, and the named reader can fetch the same bytes with the
original ACL before and after the editors renew their grants.

## Growth controls

Saves get room ahead, and the storage grows once about 1 GiB of it is left. So
both cases save enough to get there. M1-M3GrowQueue keeps four clients saving
while it grows. M1-M3GrowCut resets the guest after the first lvextend, while a
large save is waiting. Both disks must have grown alike, by one or more whole
steps. After the cut, require the usual blocked-write interval, clean
verification and the prior SMB witness. The pending save was never acknowledged.

## Acknowledged load and file operations

On the isolated Dell runner, use TIMEOUT=5600 with M1-M3Load for the
32 MiB smoke or M1-M3FullLoad for four independent 600 MiB uploads.
Store the original unfiltered console log. Only a client success followed
by a matching SHA-256 after reset counts. M1-M3Edit also tests explicit
offset writes via libsmbclient, replacement, deletion and rename.
M1-M3Retire changes access while the writer epoch is still active.

Run receipt-check.py with the enzimOS Server evidence directory and one
or more load attempt IDs. Run budget-report.py with one attempt directory
beneath smart-pools/m0a/results/attempts. It checks each admission against
the charged budget and reports live growth latency in milliseconds.
The initial pre-publication expansion is outside that latency sample.
The nearest-rank p99 on fewer than 100 observations is the maximum.
Metadata backing includes a physical reserve on both legs. Neither this
calculation nor a passing upload proves kernel allocation under arbitrary
fragmentation. Do not treat this guest workload as a bandwidth claim.

M1-M3Acl deliberately puts an unmanaged file in the unpublished folder
before requesting editors. Verify the setup error, explicitly refresh the
shares and inspect both the effective include and mount. No write list or
writable mount may appear. This is a refusal test, not permission migration.

M1-M3Reauth starts with the edit workload. After the reset it checks
that a write fails before the new grant, renews the same editor roles,
compares the unchanged ACL and owner, and tests another acknowledged write
before revoking the connected editor. M1-M3Classic mounts blank fixture
disk c as Btrfs and seeds the disposable guest's Classic share settings.
Check Classic writes before and after the Smart service dies.

M1-M3Exhaust starts with two 3 GiB members and a 512 MiB recovery floor.
The paired legs can take exactly one additional growth step once the
folder is published. Run exhaust-report.py with the resulting attempt
directory. Require a local disk-full refusal followed by an intact prior
file, successful deletion and another acknowledged write.

M1-M3Close repeats M1-M3Exhaust with an 8 MiB client window. The
default 16 MiB window can submit two outstanding writes. Do not conflate
the status of a pipelined client's close with the server's admission
decision. The single-request control additionally requires a clean close.

M1-M3Stock leaves the guest's distro library in place and the writer
marker absent. A 32 MiB tmpfs below a separate Classic Btrfs share
supplies a reproducible disk-full error. Compare default and single-write
client windows for a secondary close diagnostic. Only disk full is required
from the control. Preserve the observed close messages for comparison.

## Production geometry

Run geometry-run.py from the workstation with the M0 guest directory and
the private artifact directory as arguments. Set SMART_GEOMETRY_SSH to the
approved SSH command and use a temporary agent containing only a fresh
Ed25519 identity. The guest receives its public key for ephemeral vsock SSH. The artifact directory contains the stripped service built with
--release and no guest features. Its sibling wire directory holds the VFS
package and discovery.tar. Stage stock.zst in the private /srv/smart-pools
directory from the verified base.qcow2 using zstd. The host checks the
original image hash, acquires the shared lock with a 90-minute bound and
limits guest time to 30 minutes. Use this runner only with prior host
approval. It uses one 8 GiB guest without a NIC or TPM, two preallocated
48 GiB test members, a fresh guest UUID and the M0 serial and token guards.
Verify 16 GiB initial legs and 32 GiB after opening admission. Require four
successful transfers and the live retirement check, then verify teardown.
The controller never forwards the workstation agent to the host.

## Host cuts

host-phase.sh runs on the dedicated Dell under its own task lock. It must
only be used by a workstation controller with explicit host-crash approval.
The controller records the launch manifest digest and the final SMB receipt
outside the Dell before triggering the cut. The recovery phase accepts only
an unchanged manifest, a different host boot ID, the stored limits, regular
preallocated disks and a matching acknowledged witness. Recheck the host
inventory and remove any temporary unlock token. This procedure cannot
qualify removal of power from volatile drive caches.

### Review fault cases

Use the guarded M0 runner with the debug guest service and the separately
packaged filter. All injected markers live inside the disposable
guest. Keep the host guard snapshots and the per-attempt service log.

- M1-M3Review checks the depth boundary, a denied reader, a save after a check
  was asked for, and an account withdrawn while its client is frozen in a large
  save. The save must not finish, and the other editors go on.
- M1-M3Isolation stops the authenticated smbd worker at permit delivery,
  unplugs a guest member and faults the folder remount and close-share.
  Require the client to fail, the worker to exit, no ready or closing
  markers and each mount to be detached or read-only. Samba must never stop
  and the Classic share must work.
- M1-M3Escalate also faults the second remount, ordinary unmount and
  withdrawal retry, and the record of the lost disk. Samba is stopped then.
  Verify emergency isolation, and that the Classic share works again by itself
  or once the shares are refreshed, as the dashboard does all the time.
- M1-M3LossBack cuts the guest after the loss of a disk is on record and brings
  the disk back. Nothing may be written before its files are compared, and
  editing must return by itself afterwards.
- M1-M3WireEpoch also cuts the guest with every disk in place. That must not
  record a lost disk. In cases that pull a disk just before the cut a record
  may exist, but only of that disk.
- M1-M3Close issues a real unaligned ftruncate at the final growth step.
  Verify the resulting content, or an unchanged file if the full pool refuses,
  then delete the file and save again.
- M1-M3Restart stops the system service cleanly via SIGTERM, reboots the
  guest, and verifies that SMB editing resumes automatically with
  no `editingHold`. It then issues a hard QEMU `system_reset` with an open
  writer epoch and verifies that the acknowledged file is intact and that
  editing returns by itself.
