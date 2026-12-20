# Virtual machines

enzimOS Server runs virtual machines with QEMU/KVM under libvirt's system
driver (`qemu:///system`). This page describes how they are stored, how the
dashboard talks to them, and the HTTP API, including the Overview's
`/workloads` endpoint that lists apps and VMs together.

## Why libvirt

libvirt already does the parts that are easy to get subtly wrong: it starts
swtpm for each VM's TPM, runs virtiofsd for shared folders, binds and unbinds
passthrough devices from their host drivers (`managed='yes'`), confines each
QEMU process to its own files (DAC labels, a private `/dev` and cgroups) and
reports statistics. A small supervisor of our own would have to repeat all of
that. libvirt is used narrowly: the server owns each VM's configuration and
writes the libvirt domain from it before every start. Nothing is configured in
libvirt by hand, and libvirt's own autostart is not used, so start order and
delays are the server's.

## Where a VM lives

Every VM belongs to a ZFS or btrfs pool and keeps everything on it. Arrays
of separate disks hold no VMs: they have no volumes, snapshots or clones.

| ZFS pool | btrfs pool | Holds |
| --- | --- | --- |
| dataset `POOL/vms/NAME` | subvolume `POOL/vms/NAME` | `vm.json` (the configuration), `nvram.fd` (UEFI variables), `tpm/` (swtpm state) |
| zvol `POOL/vms/NAME/diskN` (sparse, 16K blocks, lz4) | `diskN.raw` or `diskN.qcow2`, copy-on-write off | the virtual disks |

One recursive ZFS snapshot, or one btrfs snapshot, therefore captures disks,
firmware variables, the TPM and the configuration at the same instant. A
return to a system restore point (system updates) never rolls a VM back, and
a pool moved to another enzimOS Server brings its VMs with it.

Backups go to `POOL/vm-backups/VM/STAMP/` on any pool: compressed qcow2
images of each virtual disk, the UEFI variables, the TPM state, `vm.json` and
a `manifest.json` with the SHA-256 of every file. Physical disks given to a
VM are not backed up.

### Which VM state is trusted

A VM's configuration decides what QEMU opens on root's behalf, so the root
service only acts on configurations from a VM root it created itself:
`POOL/vms`, owned by root and the `enzimos-vm` group with mode 0710, with a marker holding this server's
machine id. Every directory from the pool's mount point down to `vm.json`
must belong to root and be writable by nobody else, and none may be a
symbolic link. Storage refuses to create, share or otherwise reach the
reserved datasets `vms`, `vm-library` and `vm-backups`, and refuses to put
a disk that a VM is given into a pool. A `vms` dataset found on a pool
without the marker (another server's pool, files copied in) is listed as
foreign and never used until an administrator imports it (`vm-import`),
which refuses links and special files, strips physical disks, PCI and USB
devices, shared folders, drive images, autostart and backup schedules, and
gives everything to root. The import checks the folder again when it runs
and refuses if anything changed since it was reviewed, refuses images
that name a backing or data file, and writes the trust marker only after
every VM is defined; a failure leaves the folder untrusted.

Only QEMU's and swtpm's accounts (`libvirt-qemu`, `tss`) are in
`enzimos-vm`. They may pass through `vms` and each VM's folder (both 0710),
nobody may list them, and everything inside a VM's folder is private to
its owner (files 0600, folders 0700, snapshots in a 0700 `.snapshots`).
libvirt gives a VM's disks and variables to QEMU's account while it runs.

Every loaded configuration is validated against
the host as it is now before libvirt is given it, and again before every
start.

The ISO library is the dataset `POOL/vm-library`, mounted at
`/srv/vm-library` for the API, which writes uploads and downloads into it.
GPU option ROMs are in its `vbios/` folder. Only the API account lists the
library. The VM group may traverse it to open named files (0710). When the
API prepares a NoCloud seed, the system service tightens existing library
permissions before publishing the ISO as `libvirt-qemu` (0600).

Disk imports share the library's 32 GiB transfer ceiling. The worker checks
the size again before hashing the input. Inspection has 30 seconds and a
1 MiB output limit. The virtual disk must fit the first managed volume.
Conversion has two hours. Both deadlines allow five seconds for termination
before a forced stop. Failure discards the staged VM and leaves the source
in the library.

## Privileges

The API runs unprivileged and never touches libvirt. Every change is an
operation of the root service `dev.enzim.ServerSystem1`, planned, reviewed
and submitted by digest like any other change, and audited by the API with
the acting administrator. The console is the one exception to the
plan/submit flow: the API asks the root service's `dev.enzim.ServerSystem1.Vms`
interface to `OpenConsole(name)`, which connects to the VM's VNC socket (a
Unix socket, never a TCP port) and passes the connected descriptor back over
D-Bus. The API relays it to the browser's WebSocket on the dashboard's own
HTTPS port, after a single-use ticket check.

## Operations

All are planned with `POST /api/v1/operations` and submitted with
`POST /api/v1/operations/{id}/submit`. Each plan has a `vm` object
(`{name, action, uuid}`), `commands` (what will run), `warnings` and, where
it applies, `changes` (plain-language list) and `erases`.

A plan applies only to the VM it was made for: it records the VM's UUID
and its generation (the dataset's own id and the digest of `vm.json`), and
the run refuses with `plan-stale` when either differs. Steps that need a
stopped VM ask libvirt and go ahead only on a positive "shut off" or "not
defined"; a failed query refuses. The operation queue, the backup and
restore jobs and autostart share per-VM locks and name reservations. New
VMs (created, restored, cloned) are built in a staging dataset and
published by an exclusive rename, so a failure only removes what that work
created. Copies get a new TPM and new UEFI variables and none of the
original's passthrough or USB devices. A backup restored under its own
name, once the original is gone, is the same VM again, with its TPM and
variables; restored under another name it is a new VM, like a copy. A
deletion erases exactly the snapshots it was reviewed with, and a backup
is written to a staging folder and published without replacing another.
A snapshot of a running VM records the guest as possibly frozen before it
asks the guest agent to freeze, with a deadline on every agent call, so an
interrupted snapshot is thawed later. A freeze whose answer was lost
is thawed too, and the VM's page says so while a thaw has not succeeded.
A roll back restores the snapshot's machine but keeps the VM's current
host-side choices (autostart, USB, PCI, physical disks, shared folders,
networks, drive media, backups): a snapshot may predate an import. The
settings it keeps are recorded in a journal bound to this server and the
VM before anything changes; until the rollback completes, the server
uses them (never the restored files), a retry keeps them, and the VM
does not start. A rollback refuses a snapshot of another VM and binds
the restored configuration to the VM's current pool and name. A new
snapshot first settles a guest still recorded as possibly frozen, and is
refused while it cannot be thawed.
Imported content loses any trust marker it carries before anything is
changed, and the new marker is written atomically, last. Restores choose
USB devices again, also for the same VM. VMs with USB or PCI devices
start with the server only once NetworkManager reports the server's own
network up; otherwise they wait, with the reason on their page.

| Operation | Parameters |
| --- | --- |
| `vm-create` | `{config: VmConfig}`; empty `uuid` and MACs are filled in |
| `vm-update` | `{name, config: VmConfig}`; hardware changes need the VM stopped, except the drive's ISO and the ballooned memory |
| `vm-power` | `{name, action}`: `start`, `shutdown`, `force-off`, `reboot`, `reset`, `pause`, `resume` |
| `vm-delete` | `{name}`; refused while running or while clones depend on it; backups are kept |
| `vm-snapshot` | `{name, label}` |
| `vm-snapshot-rollback` | `{name, snapshot}`; the VM must be stopped; later snapshots are removed (ZFS) |
| `vm-snapshot-delete` | `{name, snapshot}` |
| `vm-clone` | `{name, newName, template}`; `template: true` makes a template; cloning a template makes a VM |
| `vm-backup` | `{name, pool}`; queues a background job and completes at once |
| `vm-backup-restore` | `{backup, name, pool}`; queues a job |
| `vm-backup-delete` | `{backup}` |
| `vm-library-setup` | `{pool}` |
| `vm-boot-options` | `{vfio, isolatedCpus, acsOverride, iommu, acceptConsoleLoss}`; applied at the next start, with a fallback |
| `vm-import` | `{pool}`: adopts a foreign `vms` dataset |
| `vm-media-delete` | `{name, kind}` (`iso` or `rom`): the API's `DELETE` routes use it, so removal is serialised with VMs being given the file |

## HTTP API

Administrators only, except `/workloads`. Types are in
`web/src/lib/api/generated/` and come from `crates/enzimos-server-protocol/src/vms.rs`.

| Method and path | Answer |
| --- | --- |
| `GET /api/v1/vms` | `VmsOverview`: KVM availability, every VM, running jobs |
| `GET /api/v1/vms/host` | `VmHost`: CPUs, memory, interfaces, PCI devices with IOMMU groups, USB devices, disks that can be passed through, pools, shares, boot options |
| `GET /api/v1/vms/presets?os=windows11\|linux\|generic&name=&pool=&iso=` | `VmConfig`: a starting configuration |
| `GET /api/v1/vms/{name}` | `VmDetails` |
| `GET /api/v1/vms/{name}/stats` | `VmStats`: samples every two seconds while someone watches |
| `GET /api/v1/vms/{name}/logs?lines=N` | `{logs}`: QEMU's log for the VM |
| `POST /api/v1/vms/{name}/power` | `{action}`: plans and submits `vm-power` in one step; answers the `Operation` |
| `POST /api/v1/vms/{name}/console` | `ConsoleTicket`, valid 30 seconds, once |
| `GET /api/v1/vms/{name}/console/ws?ticket=T` | WebSocket (`binary`): the VM's VNC stream for noVNC |
| `GET /api/v1/vms/library` | `IsoLibrary` |
| `PUT /api/v1/vms/library/{file}.iso` | body: the image; answers the `IsoImage` with its SHA-256 |
| `PUT /api/v1/vms/library/vbios/{file}.rom` | body: a GPU option ROM (2 KiB–4 MiB, starting `55 AA`) |
| `POST /api/v1/vms/library/downloads` | `IsoDownloadRequest`; follow it in `GET /vms/library` |
| `DELETE /api/v1/vms/library/{file}` | removes an image no VM uses (`vbios/{file}` for ROMs) |

### `GET /api/v1/workloads`

For the Overview: apps and VMs in one list, so the page needs neither the
Apps nor the VM API. Members get an empty list.

```json
{
  "items": [
    {"kind": "app", "id": "jellyfin", "name": "Jellyfin", "status": "running",
     "detail": "10.11.2", "url": "https://tower-jellyfin.local/", "page": "apps"},
    {"kind": "vm", "id": "win11", "name": "win11", "status": "running",
     "detail": "4 CPUs · 8 GiB", "url": "", "page": "vms"}
  ],
  "appsRunning": 1, "appsTotal": 1, "vmsRunning": 1, "vmsTotal": 2
}
```

`status` for VMs is a `VmState` (`running`, `paused`, `shuttingDown`,
`stopped`, `crashed`, `unavailable`). `page` is the sidebar page that manages
the item; the dashboard's VM page is `vms` and opens a VM with `vm:NAME`.

## Media

A drive is bound to the content of its image: the SHA-256 when it is given
an image from the library, or the transfer id while the image downloads.
Before every start the root service hashes the file itself and refuses a
mismatch, so a file uploaded later under the same name never boots. ROMs
are bound the same way. Finished transfers are published with a hard link,
which never replaces a file that appeared meanwhile.

Downloads go hop by hop: every address, including each redirect target,
must be http or https without credentials, and every address its name
resolves to must be public (no loopback, private, link-local, shared,
multicast or reserved ranges, also as IPv4 inside IPv6). The connection is
pinned to the address checked, and proxies from the environment are not
used. Transfers are limited to 32 GiB and six hours, two at a time; each
reserves its space on the library's pool (the announced size, or what the
pool can spare), always leaving 2 GiB free, and a transfer that writes more
than its reservation is cut off and its partial file removed.

## Console

The WebSocket accepts only an `Origin` of `https://` plus the request's own
host, and a single-use ticket bound to the session. While open, the relay
checks every five seconds that the session still exists, has not timed out
and belongs to an enabled administrator, and closes the console otherwise.

## Boot options (System devices)

`vm-boot-options` changes `/etc/kernel/cmdline`, writes udev rules that give
chosen PCI addresses to `vfio-pci` (by address, through `driver_override`)
and adds them with the vfio modules to the initramfs. It then runs
`mkinitcpio -P`, whose post hook rebuilds the unified kernel image and signs
it with the server's own owner key, so Secure Boot and the TPM's signed PCR 11
policy keep working. It is refused unless the owner and PCR keys are
present, while a system update is in progress, waits for its restart or is
being undone, and while a counted kernel image waits to be tried.

The change is applied like an update: the current image is first rebuilt as
`enzimos-server-fallback.efi` from the current command line and initramfs
(`IMAGE_VERSION` 1.5, below the normal image), then the new image goes into
the boot menu with three tries. Once it has started and the dashboard
answers, systemd marks it good and the fallback is removed. If it fails
three times, the firmware starts the fallback, and the root service puts
the previous files back, builds the normal image from them and shows a
notice on the System devices page. An interruption while the files and
images change is undone at the next start. System updates and returns to a
restore point wait while a boot change is pending, also when they were
planned before it. Devices are bound by address and by the vendor and
device ids they had when chosen, and the binding is planned again against
the host when it is applied. The fallback image is removed only after the
previous files are back and the normal image is rebuilt from them.

The server keeps every interface with an address or the default route,
and the devices below its bridges, bonds and VLANs, whatever their names,
including USB network adapters. Devices and disks that cannot be checked
count as in use.

- `iommu`: `intel_iommu=on iommu=pt` on Intel, `iommu=pt` on AMD.
- `isolatedCpus`: `isolcpus=domain,managed_irq,LIST nohz_full=LIST rcu_nocbs=LIST`
  and `irqaffinity` for the other CPUs.
- `acsOverride`: `pcie_acs_override=downstream,multifunction`. Only kernels
  with the ACS override patch honour it; the LTS kernel the server ships does
  not, and the dashboard says so instead of offering it.

## Networking

- **NAT** uses the libvirt network `enzimos-nat` (bridge `virbr-enzim`) on the
  first free `192.168.X.0/24` of 122, 123, 124, 150, 151, 200 and 201.
- **Home network** gives the VM a macvtap on a wired interface: the router
  gives it an address. Docker's apps use the host's network stack or their
  own bridges, which macvtap bypasses, so the two never interfere; the one
  limit is that the server itself cannot reach a macvtap VM.
- **Bridge** attaches to an existing Linux bridge.

Docker sets the kernel's forwarding policy to drop and runs every
forwarded packet through `DOCKER-USER` first. The root service keeps that
chain's VM exceptions in line with the running VMs: new connections only
from the NAT subnet out through the server's uplinks, replies only back in,
and bridged frames only on bridges running VMs are attached to. Nothing
lets connections into the guests or towards Docker's own bridges. The rules
carry a comment, go after the administrator's own rules in the chain, and
are replaced, never duplicated, when a VM starts or stops and whenever
Docker starts (a drop-in for `docker.service`). They do not depend on the
host firewall, which is off by default.

## Not possible to test without hardware

GPU and other PCI passthrough need real hardware and an IOMMU. The planning
(IOMMU groups, companions, devices the host needs, busy devices) is covered by
unit tests against a recorded sysfs tree.
