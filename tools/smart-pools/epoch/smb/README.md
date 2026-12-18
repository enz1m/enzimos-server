# Samba writer cut regression

Run only through the locked M0 Dell runner on fresh guests. Use the same
base as the parent fixture, with Samba 4.25.3 and the dev service built
with m0-guest. Stage three files under the runner's m3/wire area.

* enzimos-server-system from that build
* libsmbd-base-private-samba.so from the matching Arch Samba source after
  applying packaging/samba/apply.py, with its private dependencies resolved
  from /usr/lib/samba
* discovery.tar containing the signed image repository packages for wsdd,
  nftables, libnftnl, libmnl and jansson as individual .pkg.tar.zst files

Place m3wire.py and m3wire.sh next to m3epoch.sh in guest, and the probe
in dell/probes. Run TIMEOUT=950 bash run-probe.sh M1-M3WireEpoch.
Never replace the host's Samba library. The probe installs it only after
the guest checks pass. The minimal guest has no external network.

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

## Growth controls

M1-M3GrowQueue raises the early growth target by a single quantum during
the concurrent submit phase. M1-M3GrowCut stops the guest after the first
lvextend and before the next write permit. Both compare observed device
sizes with the two recorded starting sizes. The initial reserve can already
have grown when the first client is admitted. After the cut, require the
usual blocked-write interval, clean verification and the prior SMB witness.
The pending write was never acknowledged.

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
