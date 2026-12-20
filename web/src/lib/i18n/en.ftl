# enzimOS Server web UI, English.

app-name = enzimOS Server

## Sign-in and setup

setup-title = Set up this server
setup-intro = Enter the 12 digits on the server’s screen to create your administrator account. Spaces and dashes are optional.
setup-code-length = Enter all 12 digits shown on the server’s screen.
startup-retry-hint = If you just started the server, wait a moment. Check that you’re on the same network and try again.
startup-retry = Try again
catalogue-unavailable = Couldn’t load the app catalogue
setup-code = Setup code
setup-name = User name
setup-name-hint = Start with a lowercase letter. Use up to 32 lowercase letters, digits, hyphens or underscores.
setup-password = Password
setup-password-hint = At least 12 characters
setup-password-confirm = Repeat the password
setup-submit = Create administrator
setup-passwords-differ = The passwords are different.
login-title = Sign in to { $server }
login-name = User name
login-password = Password
login-submit = Sign in
login-code-title = Enter your authenticator code
login-code-intro = Open your authenticator app and enter the code for { $server }.
login-code = Six-digit code or a recovery code
login-code-submit = Continue
login-back = Back
sign-out = Sign out

## Errors, by API error code

error-wrong-credentials = Wrong name or password.
error-wrong-code = Wrong code.
error-too-many-attempts = Too many attempts. Try again in { $seconds } seconds.
error-sign-in-expired = That took too long. Sign in again.
error-password-too-short = Use at least 12 characters.
error-invalid-name = Use lowercase letters, digits, - and _, starting with a letter.
error-forbidden = That code is not the one on the server's screen.
error-already-set-up = This server already has an administrator. Sign in instead.
error-unreachable = The server is not answering.
error-generic = Something went wrong ({ $code }).

## Navigation

nav-overview = Overview
nav-notifications = Notifications
nav-group-system = System

## Overview

overview-title = Overview
overview-subtitle = { $server } · running for { $uptime }
stat-cpu = Processor
stat-cpu-detail = { $count ->
    [one] 1 core
   *[other] { $count } cores
} · load { $load }
stat-memory = Memory
stat-memory-detail = { $used } of { $total }
stat-network = Network
stat-network-value = ↓ { $down }/s
stat-network-detail = ↑ { $up }/s sent
stat-uptime = Running for
stat-storage = Storage
stat-storage-detail = { $used } of { $size } in { $count ->
    [one] one pool
   *[other] { $count } pools
}
stat-storage-none = No pools yet
overview-apps = Apps
overview-apps-all = All apps
overview-app-open = Open { $name }
overview-app-start = Start { $name }
overview-app-stop = Stop { $name }
overview-pools = Pools
overview-pools-all = Manage pools
overview-pool-free = { $free } free of { $size }
overview-disks-all = All disks
overview-disks-summary = { $count ->
    [one] One disk
   *[other] { $count } disks
}, { $healthy } healthy
overview-disks-fine = No disk needs attention
disks-title = Disks
disks-description = Every disk in this server and what SMART reports about it.
disks-empty = No disks found.
disks-unavailable = Disk details are not available right now.
disk-subtitle = { $device } · { $size } { $transport } { $kind }{ $temperature ->
    [none] {""}
   *[other] {" "}· { $temperature } °C
}
disk-kind-hdd = hard disk
disk-kind-ssd = SSD
health-good = Healthy
health-attention = Needs attention
health-failing = Failing
health-unknown = No SMART data
notifications-title = Notifications
notifications-empty = Nothing new. Disk warnings and other events appear here.
notifications-mark-read = Mark all as read
notification-unread = Unread

## Durations

uptime-days = { $days ->
    [one] 1 day
   *[other] { $days } days
}, { $hours ->
    [one] 1 hour
   *[other] { $hours } hours
}
uptime-hours = { $hours ->
    [one] 1 hour
   *[other] { $hours } hours
}, { $minutes } min
uptime-minutes = { $minutes } min

## Common

cancel = Cancel
close = Close
loading = Loading…
name-hint = Lowercase letters, digits, - and _
name-invalid = Start with a lowercase letter; then use lowercase letters, digits, - and _.

## Storage and users navigation

nav-group-storage = Storage
nav-disks = Disks
pools-view = Show
pools-tab = Pools ({ $count })
disks-tab = Disks ({ $count })
nav-pools = Pools
nav-shares = Shares
nav-snapshots = Snapshots
nav-import = Import
nav-files = Files
nav-users = Users
storage-unavailable = Storage information is unavailable

## Reviewing a change

change-review = Review
change-back = Back
change-planning = Checking the disks…
change-running = Working…
change-review-again = Review again
change-failed-unchanged = Nothing was changed. Review it again to see what the server finds now.
change-failed-partial = The change started and may be incomplete. Check the disk, then review it again.
change-failed-unknown = The change didn't finish. Check the result, then review it again.
step-checking-disks = Checking that the disks are the ones you reviewed…
step-creating = Creating…
step-importing = Importing read-only…
step-mounting = Mounting read-only…
step-merging = Merging the folders…
step-sharing = Sharing…
step-unsharing = Stopping the shares…
step-unmounting = Unmounting…
step-configuring = Configuring…
step-erasing = Erasing the parity disk…
step-formatting = Formatting…
step-syncing = Computing parity; this can take hours on large disks…
step-replacing = Replacing…
step-resilvering = Copying the data onto the new disk; this can take hours…
step-balancing = Mirroring everything again…
step-replace-format = Formatting the new disk…
step-replace-rebuild = Rebuilding files from parity; this can take hours…
step-replace-check = Checking the rebuilt files…
step-replace-sync = Updating the parity…
plan-erases = Everything on these disks will be erased. Check that the serial numbers match the disks you mean to use.
plan-erases-parity = The old Unraid parity on { $serial } is erased. The files on the data disks are not touched. Check that the serial number matches the disk you mean to use.
plan-erases-replace = Everything on { $serial } is erased. The disk it replaces isn't written to.
plan-erases-disk = Erasing removes the partition table and file system signatures on { $disk } so the disk can be reused. Its files can no longer be opened, and this can't be undone; the data itself may still be recoverable. Check that { $disk } is the disk you mean to erase.
plan-from-parity = Parity was last updated { $when }. Changes to files on { $serial } since then are lost.
plan-replaces = Replaces
plan-replacement = New disk
plan-old-missing = missing
plan-old-missing-disk = Missing disk
plan-from-parity-never = Parity has not been brought up to date yet, so the files can't all be rebuilt.
plan-from-parity-failed = The last parity update failed, so more recent changes may also be lost.
plan-replace-encrypted = The new disk is encrypted too. The array still unlocks with the same Unraid passphrase.
plan-name = Name
plan-layout = Layout
plan-layout-value = { $layout } ({ $kind })
plan-step-zfs-import = Import the pool read-only
plan-step-zfs-mount = Open its file systems read-only; encrypted ones stay locked
plan-step-share-folders = Share each top-level folder read-only
plan-step-unraid-mount = Open each data disk read-only
plan-step-unraid-merge = Combine each folder across the disks into one view
plan-step-lvm-activate = Open the volume group and make every volume read-only
plan-step-lvm-mount = Open each volume's file systems read-only; VM disks through a read-only loop device
plan-step-parity-untouched = Leave the parity disks untouched
plan-step-unshare = Stop sharing its folders
plan-step-unmount = Close the disks; nothing on them changes
plan-step-array-mount = Open each data disk read-write, at every start
plan-step-array-merge = Combine the disks into one pool; new files go to the disk with the most free space
plan-step-array-shares = Share each top-level folder
plan-step-parity-erase = Erase the old parity disk
plan-step-parity-format = Format it for SnapRAID parity
plan-step-parity-config = Protect every data disk with it
plan-step-parity-sync = Compute the parity now, then again every night
plan-step-replace-zfs = Add the new disk in place of the old one
plan-step-replace-resilver = Copy the data onto it from the other disks. Until this finishes the pool has no second copy, so keep the other disks connected
plan-step-replace-btrfs = Copy the data onto the new disk from the other one
plan-step-replace-balance = Make sure everything is mirrored again
plan-step-replace-format = Format the new disk in place of the old one
plan-step-replace-rebuild = Rebuild its files from parity
plan-step-replace-check = Check the rebuilt files against parity
plan-step-replace-sync = Update the parity
plan-adopts = Writing to these disks makes Unraid's parity out of date. The array has no parity until you set it up here. The disks can go back to Unraid later, but Unraid must then rebuild its parity.
plan-writes-nothing = Nothing is written to these disks. You can return them to the system they came from at any time.
plan-keeps-files = The files stay where they are; only the share goes.
plan-capacity = Usable space
plan-path = Location
plan-disks = { $count ->
    [one] 1 disk
   *[other] { $count } disks
}
plan-untouched = { $count ->
    [one] Left untouched
   *[other] Left untouched ({ $count })
}
plan-commands = Commands

## Disks

disks-page-title = Disks
disks-page-description = Every disk in the server and what is on it. A disk with old data is only written when you erase it.
disks-unused-title = Ready for a pool
disks-unused-description = Empty disks, ready for a new pool.
disks-in-use-title = In use
disks-foreign-title = Unused, with old data
disks-foreign-description = Use Add mount for a supported disk, or import old storage read-only. Writing requires explicit permission.
disk-identity-shared = Its identity isn't unique (a second namespace or path), so it can't be erased or used in a pool
disk-line = { $device } · { $size } · { $transport }
disk-unnamed = Unnamed disk
disk-erase = Erase disk…
disk-erase-why = Erase this disk
disk-erase-hint = It still holds old data. Erasing removes the partition table and file system signatures so the disk can be reused.
disk-erase-title = Erase { $disk }?
disk-erase-confirm = Erase disk
disk-erase-done = { $disk } is erased
role-empty = Unused
role-system = System
role-pool = Pool { $pool }
role-zfs = ZFS pool { $pool }
role-unraid-data = Unraid data · { $filesystem }
role-unraid-data-encrypted = Unraid data · encrypted { $filesystem }
role-unraid-data-locked = Unraid data · encrypted
role-unraid-parity = Unraid parity
role-unraid-flash = Unraid flash
role-proxmox = Proxmox LVM
role-plain = { $filesystem }
role-plain-labelled = { $filesystem } “{ $label }”
role-unknown = Unknown
role-in-use = In use
role-note-zfs-host = Last used by { $host }

## Pools

pools-title = Pools
pools-description = Classic pools combine disks using one layout. Keep a separate backup of your files.
pools-new = New pool
pools-none = No pools yet
pools-none-hint = { $count ->
    [one] 1 unused disk is ready for a pool.
   *[other] { $count } unused disks are ready for a pool.
}
pools-none-no-disks = Add an empty disk, or erase one with old data under Disks, to create a pool.
pool-summary = { $kind } · { $layout } · { $disks ->
    [one] 1 disk
   *[other] { $disks } disks
}
pool-usage = { $used } of { $size } used
pool-name = Name
pool-filesystem = File system
pool-layout = Layout
pool-disks = { $count ->
    [one] Disk
   *[other] Disks (at least { $count })
}
pool-create-confirm = { $count ->
    [one] Erase 1 disk and create
   *[other] Erase { $count } disks and create
}
pool-created = Pool { $name } created
pool-review-title = { $count ->
    [one] Erase 1 disk and create “{ $name }”?
   *[other] Erase { $count } disks and create “{ $name }”?
}
kind-zfs = ZFS
kind-btrfs = btrfs
kind-array = Adopted array
layout-independent = No parity
layout-snapraid = SnapRAID parity
array-no-parity = No parity
array-no-parity-hint = If a disk fails, the files on it are lost. The old parity disk is not used.
array-unprotected = Unprotected
array-parity-setup = Set up parity…
array-parity-snapraid = Protected by SnapRAID parity
array-parity-synced = Parity last updated { $when }
array-parity-not-synced = Parity not computed yet
array-parity-title = Set up parity for { $name }
array-parity-intro = SnapRAID keeps parity on the old parity disk and updates it every night. If one disk fails, it can rebuild the files as they were at the last update; changes since then are not protected. Unraid's parity on that disk is erased.
array-parity-review = Erase the parity disk and set up SnapRAID?
array-parity-confirm = Erase and set up parity
array-parity-done = { $name } is protected by SnapRAID parity
pool-locked = Encrypted disks are locked
pool-locked-hint = The disks lock at every restart. Until you unlock them, the files, shares and scheduled checks on { $name } are unavailable.
pool-encrypted-badge = Encrypted
pool-encrypt = Encrypt this pool
pool-encrypt-hint = Encrypts all data at rest (ZFS native AES-256-GCM or per-disk LUKS2 for btrfs). Cannot be turned off later without recreating the pool.
pool-tpm-auto = Automatic TPM2 unlock at boot
pool-tpm-boundary = Automatic TPM2 unlock protects against stolen disks, not theft of the whole running server. Turn this off to require a key after every restart.
pool-passphrase-optional = Optional passphrase
pool-passphrase-hint = Extra credential for manual unlock. Leave blank to use only the recovery key and TPM2.
pool-recovery-generate = Generate recovery key…
pool-recovery-confirmed = Recovery key confirmed
pool-recovery-title = Save your pool recovery key
pool-recovery-warning = This recovery key is shown only once and cannot be retrieved later. Store it offline in a password manager or printed copy. Without it, a lost TPM or motherboard means permanent data loss.
pool-recovery-copy = Copy key
pool-recovery-copied = Recovery key copied
pool-recovery-download = Download .txt
pool-recovery-confirm-label = Re-enter the last two groups to confirm
pool-recovery-confirm-hint = Type the final two 8-character groups separated by a hyphen.
pool-recovery-confirm-btn = Confirm recovery key
pool-reseal-tpm = Re-seal TPM…
pool-reseal-title = Re-seal TPM2 for { $name }
pool-reseal-body = Enter the pool's recovery key to re-bind TPM2 automatic unlock to the current Secure Boot and firmware state.
pool-reseal-confirm = Re-seal TPM2
pool-reseal-done = TPM2 automatic unlock re-sealed for { $name }
pool-unlock-encrypted-body = Enter the pool's recovery key or passphrase. It is used once to unlock the pool and is never stored.
pool-lock-reason-tpm-refused = TPM2 automatic unlock was refused because Secure Boot or firmware state changed. Shares, apps and VMs on { $name } stay paused until unlocked.
pool-lock-reason-manual-unlock-required = Manual unlock is required after every restart. Shares, apps and VMs on { $name } stay paused until unlocked.
pool-lock-reason-missing-member = One or more encrypted member disks are missing. Shares, apps and VMs on { $name } stay paused until all disks are present and unlocked.
pool-lock-reason-default = This encrypted pool is locked. Shares, apps and VMs on { $name } stay paused until unlocked.
pool-unlock = Unlock…
pool-unlock-title = Unlock { $name }
pool-unlock-body = Enter the passphrase you use to start the array in Unraid. It isn't stored.
pool-unlock-confirm = Unlock
pool-disk-missing-title = Missing disk · { $serial }
pool-disk-missing = Missing: not connected or not detected.
pool-disk-risk = { $name } has no second copy until it's replaced.
pool-disk-risk-array = { $name }'s files are unavailable until it's replaced; its files are rebuilt from parity.
pool-size-locked = Size shown after unlocking
pool-checks = Checks
import-adopt-incomplete-title = Not all of the array's disks are here
pool-replace = Replace…
pool-replace-title = Replace a disk in { $name }
pool-replace-intro = { $old } will be replaced. The pool copies its data onto the new disk from the other disks.
pool-replace-intro-array = { $old } will be replaced. Its files are rebuilt onto the new disk from parity.
pool-replace-with = Replace with
pool-replace-no-disk = Connect an empty disk at least as large as the one it replaces.
pool-replace-review = Erase the new disk and replace?
pool-replace-confirm = Erase and replace
pool-replaced = The disk in { $name } is replaced
pool-degraded-unprotected = A disk is missing
pool-degraded-unprotected-hint = This pool keeps no copies or parity, so the disk can't be rebuilt. Reconnect it to reach its files.
check-scrub = Scrub
check-sync = Parity update
check-schedule = { $check } schedule
check-schedule-daily = Daily
check-schedule-weekly = Weekly
check-schedule-monthly = Monthly
check-schedule-off = Off
check-schedule-saved = Schedule saved
check-now = Check now
check-started = Started. It keeps running in the background.
check-running = Running…
check-never = Not run yet
check-next = next { $when }
check-due-now = due now
check-due-days = in { $days ->
    [one] 1 day
   *[other] { $days } days
}
check-last-ok = Last run { $when }: no problems
check-last-repaired = Last run { $when }: damaged data repaired
check-last-failed = Last run { $when }: failed
check-failed = Failed
check-repaired = Repaired
layout-single = Single disk
layout-mirror = Mirror
layout-raidz1 = RAIDZ1
layout-raidz2 = RAIDZ2
layout-single-hint = No redundancy: if the disk fails, its files are lost.
layout-mirror-hint = Every disk holds a full copy. Survives all but one disk failing.
layout-raidz1-hint = One disk's worth of parity. Survives one disk failing.
layout-raidz2-hint = Two disks' worth of parity. Survives two disks failing.
health-pool-online = Healthy
health-pool-degraded = Degraded
health-pool-faulted = Faulted
health-pool-unavailable = Unavailable
health-pool-locked = Locked
pool-open-shares = Open Shares
dataset-new = New dataset
dataset-new-in = New dataset in { $pool }
dataset-name = Name
dataset-hint = Create a folder such as photos here, then open Shares to choose who can use it. Each folder can have its own snapshots.
dataset-create-confirm = Create
dataset-created = Dataset { $name } created

## Shares

shares-title = Shares
shares-description = In Windows, open \\{ $server } in File Explorer. On a Mac, use Finder → Go → Connect to Server and enter smb://{ $server }. When prompted, use your user name and the separate share password set in Users.
shares-new = New share
shares-none = Nothing is shared yet
shares-none-hint = Share a dataset so people can open it from their computers.
shares-none-no-datasets = In Pools, choose New dataset on a classic pool to create a folder, then return here. For a Smart pool, manage access on the folder in Pools.
share-name = Name
share-name-hint = The network name, for example photos. Start with a lowercase letter and use up to 32 lowercase letters, digits, hyphens or underscores.
share-dataset = Dataset
share-access = Who can open it
share-access-for = Access for { $user }
access-none = No access
access-read = Read
access-write = Read and write
share-nobody = Nobody yet
share-anyone = Anyone on the network
share-anyone-badge = Anyone
share-anyone-summary-read = anyone can view
share-anyone-summary-write = anyone can edit
share-anyone-warning-read = Anyone on your network can open and copy these files without a password. Some Windows PCs refuse password-free shares; a share password still works there.
share-anyone-warning-write = Anyone on your network can change or delete these files without a password, including a visitor's phone. Snapshots let you get files back.
plan-guest-read = Anyone on your network can read this share without a password.
plan-guest-write = Anyone on your network can change and delete files in this share without a password.
share-access-summary-read = { $user } can view
share-access-summary-write = { $user } can edit
share-read-only = Read-only
share-edit = Share { $name }
share-save = Save
share-saved = Share { $name } saved
share-remove = Stop sharing
share-remove-title = Stop sharing { $name }?
share-removed = { $name } is no longer shared
share-tm = Use for Time Machine backups
share-tm-badge = Time Machine
share-tm-no-writer = Give at least one person Read and write so they can back up.
share-tm-hint = Macs on your network find this share in Time Machine settings. People who can edit this share can back up to it and can see each other's backups, so turn on Encrypt backups on each Mac.
share-tm-limit = Space for all backups (GB)
share-tm-limit-hint = Leave empty to use the whole share. Time Machine removes old backups when it's full.
share-tm-limit-invalid = Use a whole number of at least 10, or leave it empty
share-nfs = Also share over NFS
share-nfs-badge = NFS
share-nfs-summary = NFS: { $clients }
share-nfs-clients = Computers that may mount it
share-nfs-clients-hint = One or more addresses separated by spaces. 192.168.1.0/24 means every device from 192.168.1.1 to 192.168.1.254.
share-nfs-clients-invalid = Use addresses or networks such as 192.168.1.20 or 192.168.1.0/24. Sharing with every address on the internet isn't allowed.
share-nfs-read-only = Read-only over NFS
share-nfs-warning = NFS has no passwords and ignores the people listed above. Every device at these addresses, including guests on your Wi-Fi, can open the share and change its files unless Read-only over NFS is on. Files written over NFS belong to the share group, not to a person.
share-nfs-mount = On a Linux computer, mount it with:
## Snapshots

snapshots-title = Snapshots
snapshots-description = Snapshots keep earlier versions of a dataset, so deleted or changed files can be brought back.
snapshots-dataset = Dataset
snapshots-no-datasets = Create a dataset to take snapshots of it.
snapshots-schedule = Schedule
snapshots-schedule-hint = Taken automatically on the server’s local hours and days; the oldest are removed when there are more than you keep.
snapshots-schedule-for = Snapshots of { $dataset }
snapshots-change = Change
snapshots-off = No automatic snapshots
snapshots-keep-hint = How many of each to keep. 0 turns that kind off and removes its automatic snapshots.
snapshots-save = Save
snapshots-saved = Schedule saved
snapshots-list = { $count ->
    [one] 1 snapshot
   *[other] { $count } snapshots
}
snapshots-none = No snapshots yet
snapshots-latest = Showing the latest { $count }
snapshots-unavailable = Snapshots are unavailable
keep-hourly = { $count } hourly
keep-daily = { $count } daily
keep-weekly = { $count } weekly
keep-monthly = { $count } monthly
kind-label-hourly = Hourly
kind-label-daily = Daily
kind-label-weekly = Weekly
kind-label-monthly = Monthly
snapshot-manual = Manual
snapshot-take = Take snapshot
snapshot-take-confirm = Take snapshot
snapshot-name = Name
snapshot-name-hint = Such as before-cleanup. Manual snapshots are never removed automatically.
snapshot-taken = Snapshot { $name } taken

## Import

import-title = Import disks
import-description = Disks from Unraid, TrueNAS or Proxmox. Importing read-only changes nothing on them, so you can put them back in the old system at any time. An Unraid array can also be adopted, so you can write to it here.
import-none = Nothing to import
import-none-hint = Connect the disks of another system and they appear here.
import-unraid-found = Unraid array { $name }
import-lvm-found = Proxmox storage { $name } (LVM)
import-zfs-found = ZFS pool { $name }
import-counts = { $data ->
    [one] 1 data disk
   *[other] { $data } data disks
}{ $missing ->
    [0] {""}
   *[other] {" ("}{ $missing } missing{")"}
}{ $untouched ->
    [0] {""}
    [one] {" · 1 parity disk"}
   *[other] {" · "}{ $untouched } parity disks
}{ $gone ->
    [0] {""}
    [one] {" · 1 parity disk (not connected)"}
   *[other] {" · "}{ $gone } parity disks (not connected)
}
import-untouched = Left untouched
import-read-only = Read-only
import-shared-as = Shared read-only as { $shares }
import-show = Import read-only
import-show-title = Import { $name } read-only?
import-shown = { $name } imported read-only
import-release = Stop importing
import-release-title = Stop importing { $name }?
import-released = { $name } is no longer imported
import-note-last-used-by = Last used by { $value }
import-note-parity-untouched = Importing read-only leaves the parity disk untouched, so the array stays valid for Unraid.
import-note-flash-shares = The flash drive lists the shares { $value }.
import-note-incomplete = Not all of the pool's disks are connected.
import-note-pool-state = ZFS reports the pool as { $value }.
import-note-unsupported-features = The pool uses ZFS features this server does not support yet.
import-note-name-taken = This server already has a pool named { $value }.
import-note-zfs-status = { $value }
import-note-lvm-volumes = Each volume becomes its own read-only share: root is the Proxmox system itself, and there is one per VM or container disk. The number in vm-101 is the VM's ID in Proxmox; part2 is its second partition.
import-note-system-pool = This is TrueNAS's own system disk, not your files. Your files are on the other pools, so you usually don't need to import this one.
import-note-missing-disks = Missing from the array: { $value }
import-adopt = Adopt read-write…
import-adopt-title = Adopt { $name } read-write
import-adopt-intro = Unlike a read-only import, this server writes to the array: its data disks become one pool and each top-level folder becomes a share. The files stay where they are. There is no parity until you set it up.
import-adopt-unwell = { $disks } { $count ->
    [one] is reporting errors.
   *[other] are reporting errors.
} Without parity, a failing disk loses the files on it. Copy them elsewhere first, or set up parity right after adopting.
import-adopt-review = Adopt the array as { $name }?
import-adopt-confirm = Adopt
import-adopted = The array is now the pool { $name }
import-missing = Missing
import-not-connected = Not connected
import-dataset-locked = Encrypted · locked. Its files aren't shown until you unlock it.
import-dataset-locked-children = Encrypted · locked. Its files and the { $children ->
    [one] dataset inside
   *[other] { $children } datasets inside
} aren't shown until you unlock it.
import-dataset-unlock = Unlock…
import-dataset-unlock-title = Unlock { $name }
import-dataset-unlock-passphrase = Enter the passphrase you set for this dataset. Its files become read-only shares; nothing on the disks changes. The passphrase isn't stored, so you'll enter it again after the server restarts.
import-dataset-unlock-key = This dataset uses a generated key. Choose the key file you exported from TrueNAS (Datasets › Export Key), or paste the key (64 characters, 0–9 and a–f). Its files become read-only shares; nothing on the disks changes. The key isn't stored, so you'll enter it again after the server restarts.
unlock-key = Key
unlock-key-file = Choose the key file…
unlock-key-file-wrong = This file has no key for { $name }.
unlock-key-file-unreadable = This file isn't a TrueNAS key file.
unlock-key-file-chosen = From { $name }
unlock-key-hint = 64 characters, 0–9 and a–f
unlock-dataset-passphrase-hint = Case-sensitive, at least 8 characters
import-system-badge = TrueNAS system
import-missing-parity = Parity disk, not connected. Importing or adopting doesn't need it.
import-unusable = Not usable
import-missing-missing = Named in the array's configuration but not connected.
import-missing-zfs = Holds ZFS, which an adopted array can't use.
import-missing-reiserfs = Holds ReiserFS, which this server can't read.
import-missing-unrecognised = Its contents aren't recognised{ $detail ->
    [none] .
   *[other] : { $detail }.
}
import-adopt-incomplete = Every disk the array's configuration names is needed to adopt it. Connect the missing disks, or import read-only to see the files on the others.
import-encrypted = Encrypted disks
import-encrypted-hint = Locked. You'll be asked for the Unraid passphrase.
import-unlocked-read-only = Unlocked read-only
import-unlocked-read-write = Unlocked for adoption
import-lock = Lock
import-locked = The disks are locked again
import-unlock = Unlock
import-unlock-title = Unlock { $name }
import-unlock-import = Enter the passphrase you use to start the array in Unraid. The disks are opened read-only; nothing on them changes. The passphrase isn't stored. Key files aren't supported yet.
import-unlock-adopt = Enter the passphrase you use to start the array in Unraid. The disks are opened read-write for adoption. The passphrase isn't stored, so you'll enter it again after each restart. Key files aren't supported yet.
unlock-passphrase = Passphrase
unlock-passphrase-hint = Case-sensitive, exactly as you enter it in Unraid
plan-missing-disks = { $count ->
    [one] { $disks } is missing or not usable, so its files won't appear.
   *[other] { $disks } are missing or not usable, so their files won't appear.
}

## Users

users-title = Users
users-description = Your account, and everyone who can use this server.
users-everyone = Everyone
users-add = New user
user-name = Name
user-role = Role
user-password = Password
user-password-hint = At least 12 characters
user-password-title = Set password for { $name }
user-password-save = Set password
user-password-set = Password for { $name } set
user-remove = Remove
user-remove-title = Remove { $name }?
user-remove-body = They can no longer sign in or open shares. Their files stay.
user-added = { $name } added. Set a share password for file access.
user-removed = { $name } removed
user-you = You
role-admin = Administrator
role-member = Member
snapshot-auto-hourly = Hourly snapshot
snapshot-auto-daily = Daily snapshot
snapshot-auto-weekly = Weekly snapshot
snapshot-auto-monthly = Monthly snapshot

## Account and share passwords

nav-account = Account
account-title = Account
account-description = Your sign-in, two-step sign-in and share password.
account-shares-title = Shares
account-yours = Your account
account-signed-in = Signed in now
account-password-hint = For signing in to this dashboard
account-password-title = Change your sign-in password
account-password-current = Current password
account-password-new = New password
account-password-sessions = You stay signed in here. Every other browser and device signed in as you is signed out.
account-password-changed = Sign-in password changed
account-totp = Two-step sign-in
account-totp-hint = Sign-in also asks for a code from an authenticator app on your phone
account-totp-on-badge = On
account-totp-off-badge = Off
account-totp-short = Two-step sign-in
account-totp-turn-on = Turn on
account-totp-turn-off = Turn off
account-totp-on-title = Turn on two-step sign-in
account-totp-scan = Scan this code with an authenticator app, then enter the six-digit code it shows.
account-totp-qr = QR code for your authenticator app
account-totp-manual = Or type this key into the app:
account-totp-codes-title = Save your recovery codes
account-totp-codes-body = Each code signs you in once if you lose your phone. Keep them somewhere safe: they are shown only now.
account-totp-codes-saved = I saved them
account-totp-off-title = Turn off two-step sign-in?
account-totp-off-body = Enter a code from your authenticator app. Sign-in then asks only for your password.
account-totp-off-done = Two-step sign-in turned off
share-password = Share password
share-password-why = Shares use a separate password, because file sharing stores it less safely than your sign-in password.
share-password-none = Not set · cannot open shares
share-password-none-short = No share password
share-password-set = Set · opens the shares they have access to
share-password-set-self = Set · for the shares you can open
share-password-generate = Generate
share-password-choose = Choose…
share-password-choose-title = Choose a share password
share-password-save = Save
share-password-turn-off = Turn off
share-password-generated-title = New share password
share-password-generated-body = Use this password with the name { $name } when your computer asks to sign in to a share. It is shown only now.
share-password-copy = Copy
share-password-copied = Copied
share-password-copy-failed = Copying is not available here; select the password instead.
share-password-done = Done
share-password-saved = Share password saved
share-password-removed = Share access turned off
share-password-failed = The share password was not changed

## Settings and time zone

nav-settings = Settings
settings-title = Settings
settings-description = Settings for the whole server.
settings-unavailable = Settings are unavailable
settings-time-zone = Time zone
settings-time-zone-hint = Daily, weekly and monthly snapshots follow this zone's days, including daylight-saving changes.
settings-time-zone-saved = Time zone set to { $zone }
settings-time-zone-failed = The time zone was not changed
setup-time-zone = Time zone
setup-time-zone-hint = Snapshot schedules follow this zone's days. You can change it later in Settings.

## Apps

nav-apps = Apps
apps-title = Apps
apps-description = Apps reviewed for enzimOS Server and installed with it. Each runs on its own, with only the storage and access it shows before you install it.
apps-store = Store
apps-installed = { $count ->
    [0] Installed
   *[other] Installed ({ $count })
}
apps-search = Search apps
apps-no-match = No app matches
apps-catalogue-problem = The catalogue could not be refreshed; showing the last one
apps-need-pool = Create a pool first
apps-need-pool-hint = Each app keeps its data in its own dataset on a pool, so it can be snapshotted before updates.
apps-badge-installed = Installed
apps-badge-ai = Uses AI
apps-badge-gpu-required = Needs a GPU
apps-none-installed = No apps yet
apps-none-installed-hint = Install one from the store.
apps-update-available = { $version } available
apps-status-running = Running
apps-status-starting = Starting
apps-status-unhealthy = Not responding
apps-status-stopped = Stopped
apps-open = Open
apps-version-licence = Version { $version } · { $licence }
apps-it-may = What it can do
apps-homepage = Project website
apps-manual-migrations = Updates to this app can change its database, so they are never installed automatically. Its data is snapshotted first.
apps-install = Install
apps-install-title = Install { $name }
apps-install-review = Install { $name }?
apps-installed-toast = { $name } is installed
apps-pool = Pool for its data
apps-pool-hint = The app's own dataset is created here and snapshotted before every update.
apps-share-rw = The app can read and change the files in this share.
apps-share-ro = The app can only read this share.
apps-share-read-only = { $name } (read-only)
apps-share-missing = Create a share for “{ $label }” first.
apps-restore-queued = Reinstalling after restoring your settings
apps-restore-failed = { $reason }
apps-restore-why-download = It couldn't be downloaded or started
apps-restore-why-pool = Its data isn't on a restored pool
apps-restore-why-policy = It no longer meets the store's rules
apps-restore-why-gone = It isn't in the store any more
apps-restore-why-port = Its web port is taken
apps-restore-why-gpu = It needs a GPU this server doesn't have
apps-restore-why-other = Something went wrong
apps-restore-kept = The restore hasn't deleted your app data.
apps-restore-kept-pool = Connect and import the pool that holds this app's data, then try again.
apps-restore-section = From your settings backup
apps-restore-retry-ask = Try again…
apps-restore-failed-title = { $name } couldn't be installed again
apps-restore-failed-because = { $reason }.
apps-restore-details = Details
apps-restore-retry = Try again
apps-restore-retry-title = Install { $name } again?
apps-restore-retry-done = { $name } is installed again
apps-badge-restoring = Installing
apps-badge-restore-failed = Couldn't install
apps-gpu = Use the GPU
apps-gpu-hint = Faster video and photo processing.
apps-gpu-none = This server has no GPU the app can use.
apps-coral = Use a Coral TPU
apps-coral-hint = Hardware object detection via attached Coral USB or PCIe TPU.
apps-coral-none = No Coral TPU is attached to this server.
apps-macvlan-address = Optional dedicated LAN IP (enzimos-lan macvlan)
apps-macvlan-hint = Leave blank for isolated bridge mode. Entering a reserved IPv4 address exposes all container listeners directly on your LAN without host networking.
apps-manage-meta = Version { $version } · data in { $dataset }
apps-update = Update
apps-update-to = Update to { $version }
apps-update-expands = The new version would also be allowed to:
apps-update-snapshot = Its data is snapshotted first; if the new version does not start, the old one comes back with its data.
apps-update-title = Update { $name }?
apps-updated = { $name } is updated
apps-start = Start
apps-stop = Stop
apps-restart = Restart
apps-start-title = Start { $name }?
apps-stop-title = Stop { $name }?
apps-restart-title = Restart { $name }?
apps-start-done = { $name } started
apps-stop-done = { $name } stopped
apps-restart-done = { $name } restarted
apps-categories = Categories
apps-category-all = All
apps-category-ai = AI
apps-category-backup = Backup
apps-category-development = Development
apps-category-documents = Documents
apps-category-files = Files
apps-category-home = Smart home
apps-category-media = Media
apps-category-monitoring = Monitoring
apps-category-music = Music
apps-category-network = Network
apps-category-passwords = Passwords
apps-category-photos = Photos
apps-category-productivity = Productivity
apps-category-security = Security
apps-screenshots = Screenshots
apps-screenshot-n = { $name } screenshot { $n }
apps-screenshot-previous = Previous
apps-screenshot-next = Next
apps-settings = Settings
apps-settings-title = { $name } settings
apps-settings-hint = Choose the shares it uses. Its own data stays in { $dataset }.
apps-settings-none = This app has no settings to change.
apps-settings-confirm = Save and restart
apps-settings-done = { $name } restarted with its new settings
step-app-configure = Saving its settings…
plan-step-app-configure = Save the new settings
plan-app-changes = Changes
plan-app-share-change = { $label }: { $from } → { $to }
plan-app-gpu-on = Use the GPU
plan-app-gpu-off = Stop using the GPU
apps-logs = Logs
apps-version = Version { $version }
apps-licence = Licence: { $licence }
apps-manage = Manage
capability-net-bind-service = Use standard network ports
capability-net-admin = Change network settings
capability-net-raw = Send raw network traffic
capability-net-broadcast = Send broadcasts on the network
capability-sys-admin = Administer the system
capability-chown = Change who owns its files
capability-dac-override = Open any file it can reach
capability-fowner = Change any file's permissions
capability-setuid = Switch to another user
capability-setgid = Switch to another group
capability-sys-nice = Run at a higher priority
capability-kill = Stop other processes
apps-logs-title = { $name } logs
apps-logs-empty = Nothing logged yet.
apps-remove = Remove
apps-remove-title = Remove { $name }?
apps-removed = { $name } is removed
apps-keep-data = Keep its data
apps-keep-data-hint = { $dataset } stays, so a reinstall can use it.
permission-storage-share-ro = Read the share you choose for “{ $label }”
permission-storage-share-rw = Read and change the share you choose for “{ $label }”
permission-storage-data-rw = Keep “{ $label }” in its own dataset
permission-storage-data-ro = Read “{ $label }”
permission-gpu-optional = Use the GPU, if you allow it
permission-gpu-required = Use the GPU
permission-coral-optional = Use an attached Coral USB/PCIe TPU, if you allow it
permission-coral-required = Use an attached Coral USB/PCIe TPU
permission-host-network = Use the server's network directly, to find devices
permission-macvlan = Optional dedicated LAN address on enzimos-lan (macvlan) for local device discovery without host networking
permission-lan-ports = Be found by devices on your home network (ports { $ports })
permission-capabilities = Use these system privileges: { $capabilities }
permission-ai = Use the server's AI
plan-app-version = Version
plan-app-web = Web address
plan-app-share-ro = Read the share { $share } as “{ $label }”
plan-app-share-rw = Read and change the share { $share } as “{ $label }”
plan-app-data = Keep “{ $label }” in its own dataset, { $dataset }
plan-app-images = { $count ->
    [one] Image
   *[other] Images ({ $count })
}
plan-app-host-network = It uses the server's network directly. Reviewed reason: { $reason }
plan-app-expansions = The new version would also be allowed to:
plan-app-migrations = This update can change the app's database. Its data is snapshotted first.
plan-app-delete-data = Its data in { $dataset } is deleted, with its snapshots.
plan-app-keep-data = Its data in { $dataset } is kept.
plan-step-app-dataset = Create its dataset
plan-step-app-pull = Download it
plan-step-app-start = Start it
plan-step-app-health = Check that it starts
plan-step-app-snapshot = Snapshot its data
plan-step-app-rollback-on-failure = If it does not answer, go back to the current version and its data
plan-step-app-stop = Stop it
plan-step-app-keep-data = Keep its data
plan-step-app-delete-data = Delete its data
step-checking = Checking…
step-app-dataset = Creating its dataset…
step-app-pull = Downloading…
step-app-start = Starting…
step-app-health = Waiting for it to answer…
step-app-snapshot = Snapshotting its data…
step-app-rollback = It did not answer; going back…
step-app-stop = Stopping…
step-app-delete-data = Deleting its data…
share-password-none-self = Not set · you cannot open shares
share-password-change = Change…
share-password-change-title = Change the share password
share-password-change-body = Computers that saved the current share password will need the new one.
share-password-off-title = Turn off share access for { $name }?
share-password-off-body = Computers using the current share password can no longer open shares.
user-sign-in-password = Sign-in password
user-sign-in-password-hint = For the dashboard. Ends every session of this account.
user-change = Change…
apps-badge-update = Update available
apps-update-allow = Allow and update
apps-create-pool = Create a pool
plan-app-allowed = It will be allowed to
expansion-storage = Use new storage “{ $key }”
expansion-storage-access = Change what it can do with “{ $key }”

## Devices and pairing
nav-devices = Devices
devices-title = Devices
devices-description = Computers paired with { $server }. Pair a computer from its Settings › Servers page.
devices-unavailable = Devices are not available
devices-list-title = Paired devices
devices-none = No paired computers
devices-none-hint = On an enzimOS computer, open Settings › Servers and choose { $server }.
devices-backups-title = Backups
devices-backups-kept = Backups are kept in { $dataset }
devices-backups-kept-hint = Each computer's backups are encrypted on the computer. The server keeps daily snapshots of them for two weeks.
devices-backups-none = Paired computers cannot back up yet
devices-backups-none-hint = Choose a pool to keep their encrypted backups on.
devices-backups-no-pool = Create a pool first; backups are kept on one.
devices-backups-set-up = Choose pool…
devices-backups-set-up-title = Keep backups on a pool
devices-backups-set-up-body = Paired computers back up to a new dataset on this pool. Their backups are encrypted on each computer, so the server cannot read them.
devices-backups-pool = Pool
devices-backups-set-up-confirm = Set up backups
devices-backups-ready = Paired computers can now back up
device-feature-backups = Backups
device-feature-ai = AI
device-feature-files = Files
device-feature-notifications = Notifications
device-seen = seen { $when }
device-paired = paired { $when }
device-backups = Backups use { $used }
device-backups-of = Backups use { $used } of { $quota }
device-ai-today = { $count ->
    [one] 1 AI request today
   *[other] { $count } AI requests today
}
device-cleanup = Allow cleanup
device-cleanup-until = May delete old backups until { $time }
device-cleanup-stop = Stop cleanup
device-cleanup-allowed = { $name } may delete old backups for an hour
device-cleanup-failed = Cleanup was not allowed
device-quota = Backup space…
device-quota-title = Backup space for { $name }
device-quota-label = Most space, in GB
device-quota-hint = Leave empty for no limit other than the pool's free space.
device-quota-invalid = Enter a whole number of gigabytes
device-quota-save = Save
device-quota-failed = The backup space was not changed
device-remove = Remove…
device-remove-title = Remove { $name }?
device-remove-body = It can no longer reach { $server }. To use the server again, pair it again.
device-remove-backups = Its backups stay on the server, and another computer of { $account } can restore from them.
device-remove-files = { $account }'s share password changes, and { $account }'s other paired computers receive the new one.
device-remove-confirm = Remove
device-removed = { $name } was removed
device-remove-failed = The computer was not removed
pairing-code-title = Pairing { $device }
pairing-code-body = { $account } is pairing { $device }. Type this code on { $device }.
pairing-code-label = Pairing code
pairing-code-expires = Expires in { $time }
pairing-code-hint = If you did not start this, do not share the code, and cancel the pairing. The code works for one try only.
pairing-code-hint-console = If you did not start this, do not share the code. The code works for one try only.
pairing-code-cancel = Cancel pairing
pairing-cancel-failed = The pairing was not cancelled

## Settings: apps and AI
settings-apps-title = Apps
settings-plain-ports = Plain web addresses on the home network
settings-plain-ports-hint = Apps also answer at http://{ $server }.local and their own port. Turn this off to use only their secure addresses.
settings-plain-ports-open-title = Open apps' plain web addresses?
settings-plain-ports-close-title = Close apps' plain web addresses?
settings-plain-ports-open = Open and restart apps
settings-plain-ports-close = Close and restart apps
settings-plain-ports-opened = Apps' plain web addresses are open
settings-plain-ports-closed = Apps answer only at their secure addresses
settings-ai-title = AI
settings-ai-ready = Paired computers and apps can use the server's AI
settings-ai-running = Running
settings-ai-stopped = Not running
settings-ai-models = Models: { $models }
settings-ai-no-models = The server's AI has no models
settings-ai-no-models-hint = Add a model on the server to use it from paired computers and apps.
settings-ai-off = The server's AI is not running
settings-ai-off-hint = Paired computers keep using their own AI. Install the AI service on the server to share larger models.
boot-title = Boot and disk security
boot-description = How this server starts and protects its system disk.
boot-on = On
boot-off = Off
boot-unavailable = Not available
boot-secure = Secure Boot
boot-secure-on = The firmware starts only signed boot software, and the system must carry this server's own key.
boot-secure-off = Turned off in the firmware, so the server would also start software that isn't signed for it.
boot-secure-unavailable = This server's firmware has no Secure Boot, or it started in legacy (BIOS) mode.
boot-lockdown = Kernel lockdown
boot-lockdown-on = Blocks unsigned kernel modules and other ways to change the running kernel, even for administrators.
boot-lockdown-off = Off: this server was installed before lockdown was part of enzimOS Server, or it started a different system.
boot-disk = System disk encryption
boot-encrypted = Encrypted
boot-not-encrypted = Not encrypted
boot-disk-encrypted = The system and this server's keys are encrypted. Storage pools on other disks aren't encrypted by this.
boot-disk-plain = Reinstall the server to encrypt its system disk. Storage pools on other disks are kept.
boot-unlock = Unlocking at start
boot-unlock-automatic = Automatic
boot-unlock-setting-up = Setting up
boot-unlock-recovery = Recovery key
boot-unlock-sealed = The TPM unlocks the disk when the server starts its own signed system, including after updates. If the boot setup changes, the server asks for its recovery key.
boot-unlock-first-start = Unlocks automatically. Setup finishes at the next start.
boot-unlock-custom = The TPM unlocks the disk with a setup made outside the dashboard.
boot-unlock-none = Type the recovery key at the server's screen at every start, or set up automatic unlocking below.
boot-unlock-no-tpm = This server has no TPM: type the recovery key at the server's screen at every start.
boot-rebind = Set up automatic unlocking again
boot-rebind-hint = After the server asked for its recovery key at start, for example after turning on Secure Boot or a firmware update.
boot-rebind-button = Set up…
boot-rebind-title = Unlock automatically again?
boot-rebind-body = The TPM will unlock the disk whenever the server starts the way it started this time. Enter the recovery key you wrote down when installing. It isn't stored.
boot-recovery-key = Recovery key
boot-rebind-confirm = Set up
boot-rebind-done = The disk unlocks automatically again
boot-enable-title = Turn on Secure Boot
boot-enable-note = Turning on Secure Boot changes how the server starts, so at that start it asks for its recovery key. Have the key ready, then set up automatic unlocking again here.
boot-enable-firmware = Connect a screen and keyboard, restart the server and turn on Secure Boot in its firmware settings. If it then won't start, also allow third-party (Microsoft UEFI CA) certificates there.
boot-enable-mok = On the next start, press a key when the blue MOK manager appears. Choose "Enroll key from disk", pick the boot partition, then ENROLL_THIS_KEY.cer.
boot-enable-fingerprint = Check that the fingerprint is:
boot-enable-reboot = Confirm, then choose Reboot.

## System updates
updates-title = Updates
updates-unavailable = Updates are unavailable
updates-description = Which release this server runs, and when it updates.
updates-release = Release { $sequence } · { $released }
updates-release-unknown = Release not known
updates-checking = Checking for updates…
updates-never-checked = Not checked yet.
updates-check-error = The last check failed: { $error }
updates-available = Release { $sequence } is available.
updates-up-to-date = Up to date. Checked { $when }.
updates-check = Check now
updates-checking-short = Checking…
updates-check-failed = Could not check for updates
updates-install = Update…
updates-install-title = Install release { $sequence }
updates-install-confirm = Update and restart
updates-installed = The update is installed. The server restarts.
updates-restore-point = Restore point
updates-restore-point-hint = The system as it was with release { $sequence }, saved { $when }. Your data isn't part of it.
updates-restore-point-hint-unknown = The system as it was before the last update, saved { $when }. Your data isn't part of it.
updates-no-restore-point = No restore point yet
updates-no-restore-point-hint = Each update saves the system as it was, so you can go back. Only the last one is kept.
updates-roll-back = Roll back…
updates-roll-back-title = Return to the restore point
updates-roll-back-confirm = Roll back and restart
updates-rolling-back = The server restarts and returns to the restore point.
updates-automatic = Automatic updates
updates-automatic-hint-on = Installs new releases at this time each day, then restarts. Apps stop for a few minutes.
updates-automatic-hint-off = Off. Updates install only when you choose.
updates-automatic-time = Time of day
updates-schedule-failed = Could not change automatic updates
updates-custom = Custom
updates-custom-source = Updates come from another source
updates-custom-source-hint = { $url }, signed by key { $key }.
updates-default-source = Use the default source
updates-default-source-title = Take updates from enzim.dev again
updates-default-source-done = Updates come from enzim.dev again.
updates-unsupported = This server cannot update itself
updates-unsupported-hint = It was installed before updates existed. To get updates, reinstall it. Pools on other disks are kept and can be imported again. Settings, accounts and paired computers are set up again.
updates-reinstall-needed = Reinstall needed
plan-update-released = Released
plan-update-restore-point = The system as it is now is kept as a restore point. If the updated system does not start, the server returns to it by itself.
plan-update-restore-point-replaced = The system as it is now replaces the current restore point. If the updated system does not start, the server returns to it by itself.
plan-update-restart = The server restarts when the update is installed.
plan-update-restart-apps = The server restarts when the update is installed. { $apps } stop and start again afterwards.
plan-update-packages = { $count ->
    [one] 1 package changes
   *[other] { $count } packages change
}
plan-update-new = new, { $version }
plan-rollback-target = Returns to
plan-rollback-to-unknown = The system as it was before the last update
plan-rollback-keeps = Pools, shares, snapshots and apps' data are not changed.
plan-rollback-undoes = Changes to settings, accounts and paired computers made since the update are undone.
plan-rollback-restart = The server restarts to finish.
plan-rollback-restart-apps = The server restarts to finish. { $apps } stop and start again afterwards.
step-update-verify = Checking that the update is genuine…
step-update-download = Downloading the update…
step-apps-stop = Stopping apps…
step-restore-point = Saving a restore point…
step-update-install = Installing the update…
step-boot-update = Preparing the new system to start…
step-restart = Restarting…

## Linked servers
nav-servers = Servers
nav-network = Network
servers-title = Servers
servers-description = This server and the enzimOS Servers linked to it. Linking needs an administrator of both servers.
servers-link = Link a server
servers-unavailable = Servers are unavailable
servers-this = This server
servers-linked-by = { $host } · linked by { $account } { $when }
servers-none = No other servers are linked
servers-none-hint = Link another enzimOS Server to see both here and on that server's Servers page.
servers-open = Open
servers-unlink = Unlink…
servers-unlink-title = Unlink { $name }?
servers-unlink-body = { $name } and { $server } stop showing each other. Nothing is deleted on either server, and you can link them again.
servers-unlink-confirm = Unlink
servers-unlinked = { $name } unlinked
servers-unlink-failed = Could not unlink the server
servers-linked = { $name } linked
servers-state-good = Good
servers-state-attention = Needs attention
servers-state-unreachable = Not answering
servers-state-unlinked = Unlinked there
servers-unreachable-hint = It did not answer. It may be off or on another network.
servers-unreachable-since = Last answered { $when }. It may be off or on another network.
servers-unlinked-hint = It no longer accepts this server. Unlink it here, then link it again if you want.
servers-apps = Apps
servers-apps-running = { $running } of { $installed } running
servers-computers = Computers
servers-computers-count = { $count ->
    [one] 1 paired
   *[other] { $count } paired
}
servers-processor = Processor
servers-memory = Memory
servers-of = { $used } of { $total }
servers-pool-used = Space used in { $name }
servers-no-pools = No pools yet.
servers-version-uptime = Version { $version } · running for { $uptime }
servers-link-title = Link a server
servers-link-body = Sign in with an administrator account of the other server. That server then shows a six-digit code on its dashboard and screen, which you type here.
servers-link-looking = Looking for servers on this network…
servers-link-nearby = Servers on this network
servers-link-address = Server
servers-link-address-hint = Its name, such as nas.local, or its address.
servers-link-account = Administrator on that server
servers-link-account-hint = An account on the other server, not on this one.
servers-link-totp = That account needs its second factor.
servers-link-totp-label = Code from the authenticator app
servers-link-continue = Continue
servers-link-code-title = Enter the code from { $server }
servers-link-code-body = { $server } now shows a six-digit code on its dashboard and its own screen. Type it here.
servers-link-code = Code
servers-link-confirm = Link
servers-link-unreachable = The other server did not answer. Check its name, and that it is on and on this network.
pairing-link-title = { $device } wants to link
pairing-link-body = { $account } is linking the server { $device } to this one. Type this code on { $device }.
pairing-link-hint = If you did not start this, do not share the code, and cancel the link. The code works for one try only.
pairing-link-hint-console = If you did not start this, do not share the code. The code works for one try only.
pairing-link-cancel = Don't link

## Changing a pool's layout

vdev-mirror = Mirror of { $count } disks
vdev-raidz1 = RAIDZ1 of { $count } disks
vdev-raidz2 = RAIDZ2 of { $count } disks
vdev-raidz3 = RAIDZ3 of { $count } disks
vdev-disk = One disk
vdev-role-data = Data · { $kind }
vdev-role-special = Special (metadata and small files) · { $kind }
vdev-role-cache = Read cache · { $kind }
vdev-role-log = Write log · { $kind }
vdev-role-spare = Spare · { $kind }
vdev-role-dedup = Dedup table · { $kind }
pool-activity = Working in the background
pool-cache-remove = Remove
pool-change = Change pool…
pool-change-title = Change { $name }
pool-change-advanced = Advanced
pool-datasets = Datasets
pool-change-special-disks = Choose 2 or 3 SSDs
pool-change-cache-disks = Choose an SSD
pool-change-no-ssds = No empty SSDs. A read cache and fast SSDs for metadata only help on SSDs, so hard disks aren't offered.
pool-change-disks = { $count ->
    [one] Choose a disk
   *[other] Choose { $count } disks or more
}
pool-change-no-disks = No empty disks. Add a disk to the server, or erase one with old data under Disks.
pool-change-cache = Add an SSD read cache
pool-change-cache-why = Keeps copies of often-read files on a fast disk. Safe: if the disk fails, nothing is lost, so one disk is enough.
pool-change-cache-title = Add a read cache to { $name }
pool-change-cache-hint = Choose a fast disk, such as an NVMe SSD. It speeds up reading files you open often; writes are not faster.
pool-change-cache-confirm = Erase and add as cache
pool-change-cache-done = Read cache added to { $name }
pool-change-space = Add disks for more space
pool-change-space-why = Adds a group of disks with the same protection as the rest of the pool.
pool-change-space-title = Add disks to { $name }
pool-change-space-hint = { $count ->
    [one] Add one disk. The pool spreads new files over all its disks.
   *[other] Add { $count } disks or more, kept the same way as the pool's other disks. Disks of the same size waste no space.
}
pool-change-space-single-warning = This pool has no copies. Adding a disk adds space, but losing either disk loses the whole pool. Add a mirror disk instead to keep a copy.
pool-change-space-confirm = Erase and add
pool-change-space-done = Disks added to { $name }
pool-change-attach-raidz = Add one disk to the RAIDZ
pool-change-attach-raidz-why = RAIDZ expansion: the pool grows by about one disk's space while it stays online. Files written before keep their old parity layout until rewritten.
pool-change-attach-mirror = Add a mirror disk
pool-change-attach-mirror-why = Keeps a full copy of everything on another disk, so the pool survives losing one.
pool-change-attach-title = Add a disk to { $name }
pool-change-attach-hint = Choose a disk at least as large as the pool's disks. Copying runs in the background; the pool stays usable.
pool-change-attach-confirm = Erase and add
pool-change-attach-done = { $name } is taking the new disk in
pool-change-upgrade = Replace a disk with a larger one
pool-change-upgrade-why = Swap disks one at a time while the pool keeps its protection. Once every disk in a group is larger, the pool grows by itself.
pool-change-upgrade-title = Replace a disk of { $name } with a larger one
pool-change-upgrade-hint = The old disk stays in use until the new one holds a full copy, then it leaves the pool with its old data until you erase it. Replace the others the same way.
pool-change-upgrade-old = Disk to take out
pool-change-upgrade-new = Larger disk to put in
pool-change-upgrade-confirm = Erase the new disk and replace
pool-change-upgrade-done = { $name } now uses the larger disk
pool-change-special = Add fast SSDs for folder listings and small files
pool-change-special-why = Puts the pool's metadata and files up to 64 KB on fast SSDs. Mirrored only: if it is lost, the whole pool is lost.
pool-change-special-title = Add fast SSDs to { $name }
pool-change-special-hint = Choose two or three SSDs; they become a mirror. Folder listings and small files get faster.
pool-change-special-warning = The special vdev becomes part of the pool for good. If all its disks fail, every file in { $name } is lost, even on the other disks. Use good SSDs, never USB disks.
pool-change-special-confirm = Erase and add the SSDs
pool-change-special-done = Fast SSDs added to { $name }
pool-change-remove-cache-title = Remove the read cache from { $name }?
pool-change-remove-cache-hint = Nothing is lost: the cache only holds copies. The disk keeps its old data until you erase it.
pool-change-remove-cache-confirm = Remove
pool-change-remove-cache-done = Read cache removed from { $name }
pool-change-delete = Delete this pool
pool-change-delete-why = Removes the pool and its shares and frees its disks. The disks may still hold readable data until you erase them.
pool-change-delete-title = Delete { $name }?
pool-change-delete-hint = The review lists what depends on { $name }. Its shares and the apps that use it are removed first.
pool-change-delete-warning = Every file, snapshot and backup in { $name } is deleted for good. Copy anything you need first.
pool-change-delete-type = Type { $name } to confirm
pool-change-delete-confirm = Delete pool
pool-change-delete-done = { $name } deleted; its disks may still hold readable data until you erase them
step-pool-add = Adding the disks…
step-pool-expand = Starting the expansion…
step-pool-mirror = Attaching the disk…
step-pool-remove-device = Removing the disk…
step-pool-stop-apps = Stopping and removing its apps…
step-pool-remove-shares = Removing its shares…
step-pool-destroy = Deleting the pool…
step-disk-erase = Erasing the disk…
plan-step-checking-disks = Check that the disks are the ones you chose
plan-step-pool-add = Add the disks to the pool
plan-step-pool-expand = Widen the RAIDZ by one disk; it finishes in the background
plan-step-pool-mirror = Attach the disk; the copy finishes in the background
plan-step-pool-remove-device = Take the cache disk out of the pool
plan-step-pool-stop-apps = Stop and remove the apps that use it
plan-step-pool-remove-shares = Remove its shares
plan-step-pool-destroy = Delete the pool
plan-step-disk-erase = Erase the whole disk
plan-added = Adds
plan-cache-safe = A cache only holds copies: losing it never loses data.
plan-special-risk = Losing this special vdev loses the whole pool. It is a mirror, so one of its disks can fail safely.
plan-no-redundancy = The pool keeps no copies: losing any of its disks loses everything.
plan-expands = Files written before the expansion keep their old parity layout until they are rewritten.
plan-destroys = Everything in the pool is deleted.
plan-removes-shares = Shares removed: { $shares }
plan-removes-apps = Apps removed (their data in this pool is deleted): { $apps }
plan-removes-backups = Device backups kept here are deleted: { $dataset }
plan-removes-datasets = Datasets deleted: { $datasets }
plan-removes-snapshots = { $count ->
    [one] One snapshot deleted
   *[other] { $count } snapshots deleted
}
plan-upgrade = The old disk stays in the pool until the new one holds a full copy.
plan-removed-disks = Leaves the pool

## Files

files-title = Files
files-description = The files in the shares you can open, as your computers see them over the network.
files-share = Share
files-location = Location
files-upload-folder = Upload folder
files-upload-failed = Could not upload
files-upload = Upload
files-new-folder = New folder
files-no-shares = No shares to open yet
files-no-shares-hint = An administrator gives you access on the Shares page.
files-read-only = You can view and download from { $share }, but not change it.
files-empty = This folder is empty.
files-empty-writable = This folder is empty. Drop files here or use Upload.
files-drop-hint = Drop files or folders here to upload them.
files-name = Name
files-size = Size
files-modified = Modified
files-select-all = Select everything
files-select = Select { $name }
files-selected = { $count ->
    [one] 1 selected
   *[other] { $count } selected
}
files-download-zip = Download ZIP
files-download = Download
files-rename = Rename
files-move = Move
files-delete = Delete
files-restore = Restore
files-snapshots = Snapshots
files-other-snapshot = Another time
files-snapshots-title = Earlier versions of { $share }
files-snapshots-hint = Open a snapshot to compare it with the current share. Anyone with write access can restore a copy.
files-snapshots-none = No snapshots yet. Turn them on for this share's dataset on the Snapshots page.
files-in-snapshot = Read-only snapshot from { $when }
files-back-to-now = Back to now
files-snapshot-manual = Taken by hand: { $name }
files-uploads = Uploading
files-move-to = Move to
files-move-no-folders = No folders here.
files-mkdir-title = New folder
files-mkdir-confirm = Create
files-mkdir-done = Folder created
files-rename-title = Rename “{ $name }”
files-rename-confirm = Rename
files-rename-done = Renamed
files-move-title = { $count ->
    [one] Move “{ $name }”
   *[other] Move { $count } items
}
files-move-confirm = Move here
files-move-done = { $count ->
    [one] Moved
   *[other] { $count } items moved
}
files-delete-title = { $count ->
    [one] Delete “{ $name }”?
   *[other] Delete { $count } items?
}
files-delete-body = Deleted files are gone for good.
files-delete-body-snapshots = You can get them back from an earlier version while its snapshot is kept.
files-delete-confirm = Delete
files-delete-done = { $count ->
    [one] Deleted
   *[other] { $count } items deleted
}
files-restore-title = { $count ->
    [one] Restore “{ $name }”?
   *[other] Restore { $count } items?
}
files-restore-body = Copy the selection from { $when } to its original location. If a name is taken, the restored copy gets a number.
files-restore-confirm = Restore
files-restored = { $count ->
    [one] Restored
   *[other] { $count } items restored
}

## Maintenance

settings-maintenance = Maintenance
settings-logs = Logs
settings-logs-hint = What the server wrote down, newest last. Useful when something does not work.
settings-logs-source = Which logs
settings-logs-show = Show
settings-logs-refresh = Refresh
settings-logs-empty = Nothing logged.
settings-logs-problems = Warnings and errors
settings-logs-server = enzimOS Server
settings-logs-storage = Pools and disks
settings-logs-shares = Shares
settings-logs-network = Network and VPN
settings-logs-apps = Apps
settings-logs-vms = Virtual machines
settings-logs-updates = Updates
settings-restart = Restart
settings-restart-hint = Apps and shares stop cleanly and start again by themselves.
settings-restart-button = Restart
settings-restart-title = Restart { $server }?
settings-restart-done = Restarting; the dashboard comes back in a minute or two
settings-shutdown = Shut down
settings-shutdown-hint = Turns the server off. Start it again with its power button.
settings-shutdown-button = Shut down
settings-shutdown-title = Shut down { $server }?
settings-shutdown-done = Shutting down
step-power-restart = Restarting…
step-power-shutdown = Shutting down…
plan-step-power-restart = Restart in a few seconds
plan-step-power-shutdown = Shut down in a few seconds
plan-power-restart = Shares and apps are unavailable until the server is back, usually in a minute or two.
plan-power-shutdown = Shares, apps and backups stop until someone turns the server on again with its power button.
plan-power-apps-restart = These apps stop and start again: { $apps }
plan-power-apps-shutdown = These apps stop: { $apps }

## Notification agents

alerts-title = Notifications
alerts-description = Where the server tells you about failing disks, pools, updates and apps, besides this dashboard and your paired computers.
alerts-add = Add a notification service
alerts-unavailable = Notification services can't be loaded
alerts-none = Only this dashboard and paired computers are told
alerts-none-hint = Add email, a phone app such as ntfy or Pushover, or a chat so you hear about problems away from home.
alerts-test = Test
alerts-test-sent = Test sent through { $name }
alerts-test-failed = { $name } could not send the test
alerts-saved = { $name } saved
alerts-removed = { $name } removed
alerts-remove = Remove
alerts-save = Save
alerts-save-test = Save and send a test
alerts-failing = Failing
alerts-off = Off
alerts-last-failed = last send failed: { $error }
alerts-kind = Service
alerts-name = Name
alerts-optional = (optional)
alerts-secret-kept = Saved; leave empty to keep it
alerts-min-level = Level
alerts-level-info = Everything
alerts-level-success = Everything
alerts-level-warning = Warnings and errors
alerts-level-error = Errors only
alerts-events = Send me
alerts-enabled = Send notifications
alerts-summary = Daily summary
alerts-summary-hint = Pools, disks, apps and the day's warnings, once a day, to services that have Daily summary ticked.
alerts-summary-never = Never
alerts-summary-saved = Daily summary at { $hour }
alerts-summary-off-saved = No daily summary
alerts-kind-smtp = Email
alerts-kind-ntfy = ntfy
alerts-kind-gotify = Gotify
alerts-kind-pushover = Pushover
alerts-kind-discord = Discord
alerts-kind-telegram = Telegram
alerts-kind-slack = Slack
alerts-kind-webhook = Webhook
alerts-kind-smtp-hint = Sends email through your mail provider's SMTP server. Most need an app password rather than your normal one.
alerts-kind-ntfy-hint = Pushes to the ntfy app on your phone. Pick a topic name nobody would guess, or use your own ntfy server with a token.
alerts-kind-gotify-hint = Pushes to your own Gotify server. Create an application there and paste its token.
alerts-kind-pushover-hint = Pushes to the Pushover app. Your user key is on pushover.net; create an application there for the token.
alerts-kind-discord-hint = Posts to a Discord channel. In the channel's settings, create a webhook and paste its address.
alerts-kind-telegram-hint = Sends from a Telegram bot. Create one with @BotFather, send it a message, then paste its token and your chat ID.
alerts-kind-slack-hint = Posts to a Slack channel through an incoming webhook.
alerts-kind-webhook-hint = Posts JSON (server, event, level, title, body, time) to any address. With a secret, each request carries an X-Enzimos-Signature HMAC-SHA256 header.
alerts-field-host = SMTP server
alerts-field-port = Port
alerts-field-security = Encryption
alerts-field-user = User name
alerts-field-password = Password
alerts-field-from = From
alerts-field-to = To (several separated by commas)
alerts-field-server = Server
alerts-field-topic = Topic
alerts-field-token = Token
alerts-field-chat = Chat ID
alerts-field-url = Address
alerts-field-secret = Signing secret
alerts-security-starttls = STARTTLS (port 587)
alerts-security-tls = TLS (port 465)
alerts-security-none = None (local relays only)
alerts-event-disks = Disk health
alerts-event-temperature = CPU, board and disk temperatures
alerts-event-smart = SMART tests
alerts-event-burn-in = Disk burn-in
alerts-event-pools = Pool health
alerts-event-checks = Scrubs and parity checks
alerts-event-power = UPS and power
alerts-event-network = Network and VPN
alerts-event-apps = Apps
alerts-event-automation = Automation
alerts-event-replication = Replication
alerts-event-vms = Virtual machines
alerts-event-updates = Updates
alerts-event-backups = Backups
alerts-event-devices = Paired computers
alerts-event-system = Other
alerts-event-summary = Daily summary

## Logs, diagnostics, disk checks and burn-in

settings-logs-since = From
settings-logs-since-hour = The last hour
settings-logs-since-day = The last day
settings-logs-since-boot = Since the server started
settings-logs-since-week = The last week
settings-logs-since-all = Everything kept
settings-logs-search = Search
settings-logs-search-hint = Words to look for
settings-logs-save = Save as a file
settings-diagnostics = Diagnostics
settings-diagnostics-hint = One file to share with someone helping you: logs, storage, disk reports and versions. Names, accounts, serial numbers and addresses are removed.
settings-diagnostics-download = Download
disk-checks-title = Disk checks
disk-checks-description = Disks test themselves while they keep working, and the server warns when they get too warm.
disk-checks-unavailable = Disk checks can't be loaded
disk-checks-short = Quick self-test
disk-checks-short-hint = About two minutes per disk; checks the disk's electronics and a sample of its surface.
disk-checks-long = Full self-test
disk-checks-long-hint = Reads the whole disk; hours on large disks. It runs in the background and slows the disk a little.
disk-checks-temperatures = Warn when disks reach (°C)
disk-checks-hdd-warning = Hard disk: warm
disk-checks-hdd-critical = Hard disk: too hot
disk-checks-ssd-warning = SSD: warm
disk-checks-ssd-critical = SSD: too hot
disk-checks-save = Save
disk-checks-saved = Disk checks saved
disk-checks-not-saved = Disk checks were not saved
disk-smart-none = This disk reports no SMART data
disk-smart-none-hint = USB enclosures and virtual disks often hide it. Its health can't be watched.
disk-temperature = Temperature
disk-hours = Powered on
disk-hours-value = { $hours } hours
disk-years = { $years } years
disk-health = Health
disk-test-short = Run a quick test
disk-test-long = Run a full test
disk-test-unsupported = This disk can't run self-tests.
disk-test-running = A self-test is running: { $remaining }% left
disk-test-started-short = Quick self-test started
disk-test-started-long = Full self-test started
disk-test-minutes = The disk expects it to take { $minutes } minutes.
disk-tests = Self-tests
disk-tests-none = No self-tests recorded yet.
disk-test-kind = Test
disk-test-result = Result
disk-test-at = When
disk-test-hours = at { $hours } hours
disk-attributes = { $count ->
    [one] 1 SMART attribute
   *[other] { $count } SMART attributes
}
disk-attribute = Attribute
disk-attribute-value = Value
disk-attribute-worst = Worst
disk-attribute-threshold = Threshold
disk-attribute-raw = Raw
burn-in = Burn-in
burn-in-why = Test this disk before trusting it with data
burn-in-why-hint = A new or second-hand disk that fails does so most often in its first weeks. A burn-in finds that now.
burn-in-start = Burn in…
burn-in-again = Burn in again…
burn-in-title = Burn in { $model }
burn-in-explain = The server writes and reads back the whole disk, then the disk runs its full self-test. The counters that show wear are compared before and after. You can use the server meanwhile; this disk can't join a pool until it ends.
burn-in-mode = Test
burn-in-mode-write = Write and check (erases the disk)
burn-in-mode-read = Read only (keeps what is on it)
burn-in-mode-write-hint = Four patterns over the whole disk: about { $hours } hours here, plus the self-test. The thorough test for new disks.
burn-in-mode-read-hint = Reads every block once: about { $hours } hours, plus the self-test. Finds unreadable areas but not weak ones.
burn-in-confirm-write = Erase and burn in
burn-in-confirm-read = Start
burn-in-started-toast = Burn-in started; you'll be told when it ends
burn-in-phase-badblocks = Testing every block
burn-in-phase-smart = Waiting for the disk's full self-test
burn-in-phase-done = Finishing
burn-in-started = Started { $when } · { $mode }
burn-in-stop = Stop
burn-in-stop-title = Stop the burn-in?
burn-in-stopped-toast = Burn-in stopped
burn-in-result-passed = Burn-in passed
burn-in-result-failed = Burn-in failed
burn-in-result-stopped = Burn-in stopped before the end
burn-in-badge-passed = Passed burn-in
burn-in-badge-failed = Failed burn-in
burn-in-badge-stopped = Stopped
burn-in-badge-running = Burn-in { $percent }%
burn-in-counter = Counter
burn-in-before = Before
burn-in-after = After
burn-in-bad-blocks = Bad blocks found
burn-in-counter-reallocated = Replaced sectors
burn-in-counter-pending = Unstable sectors
burn-in-counter-uncorrectable = Unreadable sectors
burn-in-counter-crcErrors = Cable errors
burn-in-counter-mediaErrors = Media errors
burn-in-smart-test = Full self-test
burn-in-smart-passed = Passed
burn-in-smart-failed = Failed
burn-in-smart-unavailable = Not available
step-smart-test = Starting the self-test…
step-burn-in-start = Starting the burn-in…
step-burn-in-stop = Stopping the burn-in…
plan-step-smart-test = Start the self-test
plan-step-burn-in-start = Start the burn-in in the background
plan-step-burn-in-stop = Stop the burn-in
plan-burn-in-estimate = About { $hours } hours
plan-takes = Takes
alerts-change = Change { $name }
alerts-remove-title = Remove { $name }?
alerts-remove-body = The server stops sending notifications there. Its settings and secrets are deleted.
alerts-needs-fields = Fill in the fields that aren't optional.
alerts-needs-event = Tick at least one thing to send.
alerts-summary-needs-service = Add a service first
alerts-allow-lan = Allow local network
alerts-allow-lan-warning = Allows deliveries to private LAN addresses (RFC1918 / ULA), for self-hosted ntfy, Gotify, webhooks or mail relays. Loopback and link-local addresses remain blocked.
settings-maintenance-description = Logs, backups, restart and shut down.
disk-checks-hdd = Hard disks
disk-checks-ssd = SSDs
disk-checks-temperature-hint = Warm warns; too hot is an error.
disk-checks-warm = Warm
disk-checks-hot = Too hot
disk-checks-invalid = Warm must be below too hot, between 25 and 95 °C.
disk-test-quick = Quick
disk-test-full = Full
disk-test-passed = Passed
disk-test-just-now = Just now
disk-test-hours-ago = { $hours ->
    [one] An hour ago
   *[other] { $hours } hours ago
}
disk-test-days-ago = { $days } days ago


## Power: UPS, power button, disk spin-down
power-title = Power
power-description = What happens when the power fails, what the power button does, and when idle hard drives rest.
power-unavailable = Power settings are unavailable
power-ups = UPS
power-ups-off-hint = A UPS keeps the server running through short power cuts and lets it shut down cleanly before its battery runs out.
power-ups-unreachable = The server can't reach the UPS
power-ups-state-mains = On mains power
power-ups-state-battery = On battery
power-ups-state-low = Battery low
power-ups-state-unknown = State unknown
power-ups-charge = { $n }% charged
power-ups-runtime = about { $n } min on battery
power-ups-badge-mains = Mains
power-ups-badge-battery = On battery
power-ups-badge-low = Battery low
power-ups-badge-unknown = Unknown
power-ups-badge-unreachable = Not reachable
power-ups-shutting-down = Shutting down
power-ups-replace = Replace battery
power-ups-set-up = Set up…
power-ups-change = Change…
power-ups-title = UPS
power-ups-connection = How the server reads the UPS
power-ups-mode-off = No UPS
power-ups-mode-usb = USB cable
power-ups-mode-network = Over the network
power-ups-mode-off-hint = The server doesn't watch a UPS.
power-ups-mode-usb-hint = The UPS's USB cable is plugged into this server. Most APC, CyberPower and Eaton models work.
power-ups-mode-network-hint = Another machine (a NAS, a router or another server) is connected to the UPS and shares it with NUT.
power-ups-host = Machine sharing the UPS
power-ups-port = Port
power-ups-name = UPS name on that machine
power-ups-name-hint = Often “ups”. The other machine's settings show it.
power-ups-user = User
power-ups-password = Password
power-ups-rules = Shut down on battery
power-ups-rules-hint = The server shuts down cleanly as soon as any of these is reached. Apps and shares stop first.
power-ups-rule-charge = When the battery is down to
power-ups-rule-runtime = When the battery has this long left
power-ups-rule-after = After running on battery for
power-ups-rule-off = Never
power-ups-no-rule = With no rule, the server keeps running until the UPS itself cuts the power.
power-ups-computers = Computers on the same UPS
power-ups-computers-hint = These paired computers are told to shut down too, a little before the server. A laptop running on its own battery stays on.
power-ups-computers-none = No paired computers yet.
power-ups-share = Share this UPS on the network
power-ups-share-hint = Other machines on the same UPS can watch it and shut down in time (NUT, port 3493).
power-ups-share-server = Server
power-ups-share-ups = UPS name
power-ups-share-after-save = The address and password appear here once you save.
power-ups-save = Save
power-ups-saved = UPS settings saved
power-ups-turned-off = The server no longer watches a UPS
power-button = Power button
power-button-hint = What a short press does. Holding it down always turns the server off.
power-button-poweroff = Shut down
power-button-reboot = Restart
power-button-ignore = Nothing
power-spin-down = Spin down idle hard drives
power-spin-down-hint = Hard drives that rest use less power and run cooler. The first file opened after a rest takes a few seconds.
power-spin-down-none = There are no hard drives to spin down; SSDs need no rest.
power-spin-never = Never
power-minutes = { $n } min
power-hours = { $n ->
    [one] 1 hour
   *[other] { $n } hours
}
power-disk-default = Default ({ $time })
power-disk-spin-down = Spin-down for { $disk }
power-disk-asleep = Resting
power-disk-refused = This drive doesn't accept a spin-down timer
power-save = Save power settings
power-saved = Power settings saved
power-not-saved = Power settings weren't saved
disk-asleep = Resting

## Settings backup
config-backup = Settings backup
config-backup-hint = Saves accounts, shares, pools, apps and notifications in one encrypted file, so a new system disk can be set up the same way. Files on the pools aren't included.
config-backup-download = Download…
config-backup-title = Download a settings backup
config-backup-intro = Choose a passphrase to encrypt the file. You'll need it to restore; nobody can recover it for you.
config-backup-passphrase = Passphrase
config-backup-passphrase-hint = At least 12 characters. A few unrelated words work well.
config-backup-confirm = Passphrase again
config-backup-password = Your current password
config-backup-short = Use at least 12 characters.
config-backup-differ = The passphrases don't match.
config-backup-done = Settings backup downloaded
config-backup-done-hint = Keep the encrypted file off this server. Save its passphrase separately in a password manager.

## Restore at setup
setup-restore-question = Moving from an old system disk?
setup-restore = Restore a settings backup
setup-restore-again = Restore the backup again
setup-restore-discard = Discard the unfinished restore
setup-restore-discarded = The unfinished restore is discarded. Its pools stay; its shares are off until you set them up again. Set up the server now.
restore-title = Restore a settings backup
restore-intro = Set this server up the way it was: accounts, shares, pools, apps and notifications come back from the file.
restore-file = Settings backup file
restore-pick-file = Choose the backup file.
restore-passphrase = Backup passphrase
restore-read = Read backup
restore-reading = Reading…
restore-new-instead = Start fresh instead
restore-check-title = Restore this backup?
restore-check-intro = Saved on { $server }, { $date }.
restore-accounts = Accounts
restore-admin = { $name } (administrator)
restore-pools = Pools
restore-shares = Shares
restore-apps = Apps
restore-notifications = Notifications
restore-ups = UPS
restore-none = None
restore-apply = Restore
restore-restoring = Restoring…
restore-done-title = Settings restored
restore-done-intro = Sign in with your account's old password.
restore-apps-starting = { $apps } (starting, which can take a few minutes)
restore-needs-attention = Needs your attention
restore-pair-again = Paired computers and linked servers need to pair again.
restore-sign-in = Sign in
restore-back = Back
restore-choose = Choose file…
restore-no-file = No file chosen
power-drives = { $n ->
    [one] 1 hard drive
   *[other] { $n } hard drives
}
power-drives-own = { $n } with { $n ->
    [one] its own setting
   *[other] their own settings
}
power-drives-resting = { $n } resting now
power-disk-pool = Pool { $pool }
power-ups-show = Show password
power-ups-hide = Hide password
power-ups-copy = Copy password
power-ups-copied = Password copied
restore-connect-first = Connect the disks of your pools before you start: pools whose disks aren't connected are left out, with their shares.
restore-pool-found = disks found
restore-pool-missing = disks not connected
restore-pool-array = adopt again after setup
restore-pool-restored = restored
restore-pool-skipped = not restored
restore-disks-missing = The disks of { $pools } aren't connected
restore-disks-missing-hint = Connect them and read the backup again, or restore without them and import them later from Import.
restore-pool-not-connected = Pool { $pool } wasn't restored because its disks aren't connected. Connect them, then add it from Import.
restore-array-again = Array { $pool } comes back when you adopt it again from Import.
restore-pool-failed = Pool { $pool } couldn't be imported ({ $why }).
config-backup-done-file = Saved as { $file }.
burn-in-badge-incomplete = Burn-in incomplete
burn-in-result-incomplete = Burn-in incomplete
restore-pool-other-system = used by another system
restore-pool-imported = already here
restore-pool-conflict = name already in use
restore-pool-conflict-notice = A different pool with the same name is connected ({ $pools }). Disconnect it, then read the backup again.
restore-pool-not-approved = Pool { $pool } wasn't imported because it wasn't chosen. You can add it later from Import.
restore-approve-title = Pools last used by another system
restore-approve-hint = Make sure the other system is turned off before importing these pools. You can import them later if you're unsure.
restore-approve-pool = Import { $pool }

## Network
net-title = Network
net-description = The server's name, its connections to the home network, and how you reach it from elsewhere.
net-unavailable = The network settings are unavailable
net-name-title = Name
net-name-hint = Computers on the home network reach it as { $host }.
net-rename = Rename…
net-rename-title = Rename the server
net-rename-name = New name
net-rename-hint = Lower-case letters, digits and hyphens, such as “attic”.
net-rename-effect-address = The dashboard moves to the new name; you sign in again there.
net-rename-effect-certificate = The server gets a new certificate. Browsers that trusted the old one need the new one, offered on the next screen.
net-rename-effect-devices = Paired computers that are on switch over automatically; ones that are off must be paired again.
net-renamed-title = The server is now { $name }
net-renamed-body = Open the dashboard at { $host }. Paired computers have been told.
net-renamed-ca = If your browser trusted the old certificate, download the new one and trust it the same way.
net-renamed-download = Download the new certificate
net-renamed-open = Open { $host }
net-interfaces = Connections
net-interfaces-hint = How the server is plugged into your home network. After a change you have two minutes to keep it, or it is undone.
net-primary = Main connection
net-settings = Settings…
net-remove = Remove…
net-remove-title = Remove { $name }?
net-kind-ethernet = Wired
net-kind-wifi = Wi-Fi
net-kind-bond = Bond
net-kind-bridge = Bridge
net-kind-vlan = VLAN
net-kind-wireguard = WireGuard
net-state-connected = Connected
net-state-connecting = Connecting
net-state-disconnected = Not connected
net-state-unavailable = No cable
net-state-unmanaged = Managed elsewhere
net-gbps = { $n } Gb/s
net-mbps = { $n } Mb/s
net-port-of = Part of { $name }
net-ports = ports { $ports }
net-vlan-on = VLAN { $id } on { $parent }
net-auto = Automatic
net-fixed = Fixed
net-off = Off
net-address = Address
net-address-hint = With its prefix, such as 192.168.1.20/24.
net-gateway = Gateway
net-dns = DNS servers
net-dns-override = DNS servers (optional)
net-dns-hint = Separated by commas. Empty: the router's.
net-auto-hint = The router gives the address (DHCP). Reserve it there to keep it the same.
net-v6-off-hint = The server won't use IPv6 on this connection.
net-mtu = MTU
net-mtu-hint = Empty for automatic. 9000 for jumbo frames, if every device on the network supports them.
net-revert-note = If the dashboard can't reach the server afterwards, the old settings come back by themselves after two minutes.
net-address-title = Settings of { $name }
net-review-title = Change the network?
net-apply = Apply
net-applied = Applied. Keep the change from this page within two minutes.
net-bond-add = Use two cables together…
net-bond-title = Use cables together ({ $name })
net-bond-mode = Mode
net-bond-active-backup = Failover
net-bond-lacp = Link aggregation (LACP)
net-bond-balance-alb = Load balancing
net-bond-active-backup-hint = One cable carries the traffic; another takes over if it fails. Works with any switch.
net-bond-lacp-hint = The cables work together for more bandwidth. The switch must support LACP and have it turned on for these ports.
net-bond-balance-alb-hint = Spreads traffic over the cables without switch support.
net-bond-members = Connections
net-vlan-add = Add a VLAN…
net-vlan-title = Add a VLAN
net-vlan-parent = On
net-vlan-id = VLAN ID
net-vlan-id-hint = 1 to 4094, as set on your switch.
net-share-title = Sharing with VMs and apps
net-share-description = A bridge on the wired connection lets virtual machines and apps have their own addresses on the home network.
net-share = Share the network connection with VMs and apps
net-share-on = Bridge { $name } on { $port }.
net-share-off = Off. VMs use their own private network.
net-share-title-dialog = Share the network connection?
net-share-confirm = Share
net-share-stop-title = Stop sharing the network connection?
net-share-stop = Stop sharing
net-pending-title = Keep the new network settings?
net-pending-body = Changed: { $what }. If you don't keep them, the old settings come back in { $time }.
net-reconnecting = Reconnecting to the server…
net-keep = Keep
net-undo = Undo
net-kept = The new network settings are kept
net-undone = The old network settings are back
net-decide-failed = That didn't work
net-tailscale-title = Reach it from anywhere with Tailscale
net-tailscale-hint = Install the Tailscale app: the server joins your tailnet without opening ports on the router.
net-tailscale-open = Get Tailscale…
plan-net-interface = Connection
plan-net-fixed = { $address }, gateway { $gateway }
plan-net-bond = Bond
plan-net-address-from = Takes the address of
plan-net-bridge = Bridge
plan-net-bridge-detail = The server's connection on { $port } moves onto a shared bridge ({ $name }).
plan-net-remove = Removes
plan-net-ports-back = { $ports } get their own connections back
plan-net-cuts-off = This connection carries the dashboard: it drops for a moment while the change is made.
plan-net-revert = If the dashboard can't reach the server afterwards, the old settings come back after { $seconds } seconds.

## VPN
vpn-title = VPN (WireGuard)
vpn-description = Reach the server away from home. Paired computers connect automatically; add phones and other laptops here.
vpn-unavailable = The VPN settings are unavailable
vpn-off = Off
vpn-off-hint = Turn it on to reach the dashboard, shares and apps from anywhere.
vpn-set-up = Set up…
vpn-change = Change…
vpn-on = On at { $endpoint }
vpn-reach-server = Peers reach this server only.
vpn-reach-lan = Peers reach this server and the home network ({ $networks }).
vpn-not-running = Not running
vpn-router = Forward the port on your router
vpn-router-hint = Forward UDP port { $port } on your router to this server, or peers can't connect from outside.
vpn-add = Add a phone or laptop…
vpn-peer-name = Name
vpn-peer-name-placeholder = Anna's phone
vpn-add-hint = The next screen shows a QR code for the WireGuard app, once.
vpn-add-create = Create
vpn-added-title = Connect { $name }
vpn-added-scan = In the WireGuard app, add a tunnel and scan this code, or import the file.
vpn-added-once = This code holds the device's private key. It is shown only now; the server doesn't keep it.
vpn-added-download = Download the file
vpn-added-done = Done
vpn-qr = QR code with the WireGuard configuration
vpn-peer-seen = last seen { $when }
vpn-peer-never = never connected
vpn-peer-paired = Paired computer
vpn-peer-remove = Remove
vpn-peer-remove-title = Remove { $name } from the VPN?
vpn-peer-removed = { $name } removed from the VPN
vpn-no-peers = No phones or laptops yet
vpn-no-peers-hint = Add one to get its QR code.
vpn-settings-title = VPN
vpn-settings-save = Save
vpn-settings-saved = VPN settings saved
vpn-enabled = VPN on
vpn-endpoint = Internet address of your home
vpn-endpoint-hint = The name or address phones dial, such as a dynamic DNS name. It must reach your router.
vpn-port = Port
vpn-port-hint = The UDP port to forward on the router. 51820 is usual.
vpn-lan = Reach the home network too
vpn-lan-hint = Peers can also use the printer, the router and other devices at home, not only this server.
plan-vpn-on = On at { $endpoint }:{ $port }
plan-vpn-off = Off; every peer disconnects
plan-vpn-lan-yes = Yes, through this server
plan-vpn-lan-no = No, this server only
net-advanced = Advanced
net-rename-confirm = Rename
net-share-explain = The server's wired connection moves onto a shared bridge, so virtual machines and apps can join the home network directly.
net-share-effect-move = The server keeps its address; the router sees the same device.
net-share-effect-drop = The dashboard drops for a moment while the change is made.
net-share-effect-vms = VMs and apps set to “home network” get addresses from your router.
vpn-peers = Phones and laptops
vpn-peer-remove-button = Remove…
nav-automation = Automation

## Virtual machines

nav-vms = Virtual machines
nav-system-devices = System devices
vms-title = Virtual machines
vms-description = { $count ->
    [0] Run Windows, Linux and other systems on this server
   *[other] { $running } of { $count } running
}
vms-machines = Machines
vms-library = Image library
vms-new = New VM
vms-unavailable = Virtual machines are unavailable
vms-no-kvm = This server can’t run virtual machines
vms-none = No virtual machines yet
vms-none-hint = Start with an installer or import a disk image.
vms-need-pool = Virtual machines live on a pool. Create a pool first.
vms-jobs = In progress
vms-templates = Templates
vms-templates-hint = Starting points for new VMs. Templates can’t be started.
vms-autostart-badge = Starts with server
vm-size = { $cpus ->
    [one] 1 CPU
   *[other] { $cpus } CPUs
} · { $memory }
vm-state-running = Running
vm-state-paused = Paused
vm-state-shuttingDown = Shutting down
vm-state-stopped = Off
vm-state-crashed = Crashed
vm-state-unavailable = Unavailable
vm-os-windows11 = Windows 11
vm-os-linux = Linux
vm-os-generic = Other system
vm-os-windows11-hint = UEFI with Secure Boot, a TPM and the VirtIO drivers
vm-os-linux-hint = Fast virtio devices that every current distribution supports
vm-os-generic-hint = Emulated devices that work without extra drivers
vm-template = Template
vm-back = Back to virtual machines
vm-unavailable = This virtual machine is unavailable
vm-tabs = Virtual machine
vm-tab-overview = Overview
vm-tab-console = Screen
vm-tab-hardware = Hardware
vm-tab-snapshots = Snapshots
vm-tab-backups = Backups
vm-tab-logs = Logs
vm-tab-settings = Settings
vm-about = About
vm-addresses = Network addresses
vm-no-address = No address reported yet
vm-overview-stopped = Live figures appear while the VM runs.
vm-change = Change…
vm-remove = Remove
vm-save = Save
vm-saved = Saved
vm-next = Next
vm-working = Working…
vm-used-by = Used by { $vms }
vm-rate = { $rate }/s
vm-plan-vm = Virtual machine
vm-name = Name
vm-name-hint = Lowercase letters, digits and dashes, starting with a letter.
vm-name-invalid = Use lowercase letters, digits and dashes, starting with a letter.
vm-name-taken = A VM with this name exists.
vm-pool = Pool
vm-pool-hint = The VM’s disks, firmware settings and TPM are kept here, so snapshots and backups include them.
vm-deleted = { $name } was deleted

## Power

vm-action-start = Start
vm-action-shutdown = Shut down
vm-action-reboot = Restart
vm-action-pause = Pause
vm-action-resume = Resume
vm-action-force-off = Force off
vm-action-reset = Reset
vm-power-done-start = { $name } is starting
vm-power-done-shutdown = { $name } is shutting down
vm-power-done-reboot = { $name } is restarting
vm-power-done-pause = { $name } is paused
vm-power-done-resume = { $name } is running again
vm-power-done-force-off = { $name } was turned off
vm-power-done-reset = { $name } was reset
vm-power-failed = { $name } didn’t respond to that
vm-force-off-title = Force { $name } off?
vm-force-off-body = This is like pulling the power cord. Unsaved work in the VM is lost, and its file systems may need checking at the next start.

## Live figures

vm-stat-cpu = CPU
vm-stat-cpu-detail = { $count ->
    [one] Of its virtual CPU
   *[other] Of its { $count } virtual CPUs
}
vm-stat-memory = Memory
vm-stat-memory-detail = Of { $total }
vm-stat-disk = Disk
vm-stat-disk-detail = Read { $read }/s · write { $write }/s
vm-stat-network = Network
vm-stat-network-detail = ↓ { $down }/s · ↑ { $up }/s

## Screen

vm-console-idle = Not connected
vm-console-connecting = Connecting…
vm-console-connected = Connected
vm-console-closed = Disconnected
vm-console-failed = Connection lost
vm-console-off = The VM is off
vm-console-lost = The connection to the VM’s screen was lost.
vm-console-stopped = Start the VM to see its screen.
vm-console-cad = Ctrl+Alt+Del
vm-console-fullscreen = Full screen
vm-console-reconnect = Reconnect
vm-console-hint = The screen is relayed through the dashboard’s secure connection. Click it to type; keys go to the VM until you click outside.

## Hardware

vm-hw-stop-first = Shut the VM down to change its hardware. While it runs you can change the CD/DVD drive, and the memory if it’s adjustable.
vm-hw-processor = Processor and memory
vm-hw-cpu-value = { $count ->
    [one] 1 virtual CPU
   *[other] { $count } virtual CPUs
}
vm-hw-topology = { $sockets } socket × { $cores } cores × { $threads } threads
vm-hw-pinned = pinned to { $cpus }
vm-hw-balloon-on = Adjustable, starts with { $current }
vm-hw-balloon-off = Fixed size
vm-hw-hugepages = Huge pages
vm-hw-tpm-on = TPM 2.0
vm-hw-tpm-off = No TPM
vm-hw-storage = Disks and drives
vm-hw-disk-volume = { $id } · { $size }
vm-hw-disk-physical = { $id } · { $model }
vm-hw-disk-used = { $used } used on the pool
vm-hw-grow = Grow…
vm-hw-passthrough = Physical disk
vm-hw-cdrom = CD/DVD drive
vm-hw-cdrom-empty = Empty
vm-hw-cdrom-live = Changing the disc while the VM runs is like swapping it in a real drive.
vm-hw-cdrom-add = Add drive
vm-hw-disk-add = Add disk
vm-hw-network = Network
vm-hw-nic-add = Add network adapter
vm-hw-no-network = No network adapter
vm-hw-mac-auto = MAC chosen automatically
vm-hw-passthrough-title = Passed-through devices
vm-hw-no-passthrough = No PCI or USB devices
vm-hw-pci-choose = PCI devices…
vm-hw-usb-choose = USB devices…
vm-hw-rom = ROM { $rom }
vm-hw-folders = Shared folders
vm-hw-folders-hint = Server shares the VM can mount with virtiofs.
vm-hw-no-folders = No shared folders
vm-hw-folder-add = Add shared folder
vm-hw-folder-mount = Mount tag { $tag }
vm-hw-read-only = Read-only
vm-hw-apply = Apply
vm-hw-done = { $name } was changed
vm-hw-cpu-title = Processor of { $name }
vm-hw-memory-title = Memory of { $name }
vm-hw-firmware-title = Firmware of { $name }
vm-hw-disk-resize = Grow the disk
vm-hw-disk-remove = Remove this disk from { $name }?
vm-hw-cdrom-title = CD/DVD drive
vm-hw-cdrom-remove = Remove this drive?
vm-hw-nic-title = Network adapter
vm-hw-nic-remove = Remove this network adapter?
vm-hw-pci-title = PCI devices for { $name }
vm-hw-usb-title = USB devices for { $name }
vm-hw-folder-remove = Stop sharing this folder?
vm-firmware = Firmware
vm-firmware-bios = BIOS
vm-firmware-uefi = UEFI
vm-firmware-uefiSecureBoot = UEFI with Secure Boot
vm-tpm = TPM 2.0
vm-tpm-hint = An emulated TPM, kept with the VM’s disks. Windows 11 needs one.
vm-cpu-sockets = Sockets
vm-cpu-cores = Cores
vm-cpu-threads = Threads per core
vm-cpu-total = { $count ->
    [one] 1 virtual CPU
   *[other] { $count } virtual CPUs
}
vm-cpu-total-host = { $count ->
    [one] 1 virtual CPU
   *[other] { $count } virtual CPUs
} of this server’s { $host }
vm-cpu-invalid = Enter whole numbers of at least 1.
vm-cpu-pinning = Pin to host CPUs
vm-cpu-pinning-hint = Optional: choose { $count } host CPUs, one per virtual CPU ({ $chosen } chosen). Without pinning, the server schedules them freely.
vm-cpu-chip = Core { $core }, socket { $socket }
vm-cpu-unpin = Don’t pin
vm-memory-max = Memory (GiB)
vm-memory-host = This server has { $total }; { $free } is free now.
vm-memory-balloon = Adjustable memory
vm-memory-balloon-hint = The server can take back memory the VM isn’t using.
vm-memory-current = Starting memory (GiB)
vm-memory-live = Applied to the running VM at once.
vm-memory-hugepages = Huge pages
vm-memory-hugepages-hint = Faster memory for demanding guests. Reserved while the VM runs; not with adjustable memory.
vm-disk-kind = Kind
vm-disk-kind-volume = New virtual disk on the pool
vm-disk-kind-physical = A whole physical disk
vm-disk-size = Size (GiB)
vm-disk-size-hint = Space on { $pool } is used only as the VM writes.
vm-disk-grow-hint = Disks can only grow. Grow the partition inside the VM afterwards.
vm-disk-format = Image format
vm-disk-format-hint = Used on btrfs pools. ZFS pools always use a volume.
vm-format-raw = Raw (fastest)
vm-format-qcow2 = qcow2
vm-disk-physical = Disk
vm-disk-physical-hint = The VM can read and change everything on it.
vm-disk-physical-none = No disk is free: disks in pools, the system disk and imported disks can’t be given to a VM.
vm-disk-bus = Connection
vm-bus-virtio = VirtIO (fastest)
vm-bus-sata = SATA (works without drivers)
vm-bus-scsi = VirtIO SCSI
vm-net-mode = Network
vm-net-nat = Private network (NAT)
vm-net-lan = Home network
vm-net-bridge = Bridge
vm-net-lan-on = Home network through { $iface }
vm-net-bridge-on = Bridge { $bridge }
vm-net-nat-hint = The VM reaches the internet through the server. Nothing on the home network can reach the VM.
vm-net-lan-hint = The VM gets its own address from your router. The server itself can’t reach it this way; other devices can.
vm-net-bridge-hint = The VM joins an existing network bridge on the server.
vm-net-interface = Wired interface
vm-net-uplink = { $name } (the server’s connection)
vm-net-bridge-name = Bridge
vm-net-model = Network card
vm-nic-virtio = VirtIO (fastest)
vm-nic-e1000e = Intel e1000e (works without drivers)
vm-net-mac = MAC address
vm-net-mac-hint = Leave empty to choose one automatically.
vm-pci-hint = Devices in one IOMMU group can only be given to a VM together, so choosing one selects its group. The plan lists anything else to know.
vm-pci-group = IOMMU group { $id }
vm-pci-no-group = Not in an IOMMU group
vm-pci-rom = Option ROM (vBIOS)
vm-pci-rom-none = The card’s own
vm-pci-rom-hint = Some GPUs need a ROM file to start in a VM. Upload ROMs in the image library.
pci-kind-gpu = GPU
pci-kind-audio = Audio
pci-kind-usb = USB controller
pci-kind-network = Network
pci-kind-storage = Storage
pci-kind-bridge = Bridge
pci-kind-other = Other
pci-no-driver = no driver
pci-host-use = The server needs it: it { $use }
vm-usb-none = No USB devices are connected.
vm-usb-detail = { $id } on port { $port }
vm-usb-hint = A chosen device is matched by its IDs, so it follows the VM to any port. The VM still starts when it’s unplugged.
vm-folder-share = Share
vm-folder-tag = Mount tag
vm-folder-tag-hint = In Linux: mount -t virtiofs { $tag } /mnt

## Snapshots and copies

vm-snap-title = { $count ->
    [0] No snapshots
    [one] 1 snapshot
   *[other] { $count } snapshots
}
vm-snap-description = A snapshot keeps the disks, firmware settings, TPM and configuration as they are now.
vm-snap-none = Take a snapshot before trying something risky.
vm-snap-used = Uses { $used }
vm-snap-while-running = Taken while running
vm-snap-take = Take snapshot
vm-snap-take-title = Snapshot of { $name }
vm-snap-taken = Snapshot of { $name } taken
vm-snap-label = Label
vm-snap-label-placeholder = Before the update
vm-snap-running-hint = The VM is running: the snapshot is like a sudden power cut. Shut it down first for a clean one.
vm-snap-rollback = Roll back
vm-snap-rollback-title = Roll { $name } back?
vm-snap-rollback-hint = The VM returns to how it was on { $when }. Changes since then are lost.
vm-snap-rollback-later = { $count ->
    [one] The newer snapshot is removed too.
   *[other] The { $count } newer snapshots are removed too.
}
vm-snap-rolled-back = { $name } was rolled back
vm-snap-delete-title = Delete this snapshot?
vm-snap-deleted = Snapshot deleted
vm-copies-title = Copies
vm-copies-hint = A clone is a new VM with the same disks. A template is a starting point for new VMs.
vm-copies-template-hint = New VMs made from this template start as copies of it.
vm-copies-clone = Clone
vm-copies-clone-hint = A new VM with new network addresses and identity.
vm-copies-clone-button = Clone…
vm-copies-clone-title = Clone { $name }
vm-copies-template = Save as template
vm-copies-template-row-hint = A copy that can’t start, for making more VMs like this one.
vm-copies-template-button = Save as template
vm-copies-template-title = Template from { $name }
vm-copies-from-template = New VM from this template
vm-copies-from-template-hint = It starts with this template’s disks and hardware.
vm-copies-new-vm = New VM…
vm-copies-as-template = Make it a template
vm-copies-as-template-hint = Templates can’t start; new VMs are made from them.
vm-copies-done = { $name } was created
vm-copies-dependents = Made from this one: { $vms }
vm-copies-dependents-hint = They share its disk blocks, so this VM can’t be deleted while they exist.

## Backups

vm-backup-title = Backups
vm-backup-description = Copies of the VM’s disks, firmware settings, TPM and configuration on a pool, with a SHA-256 for every file.
vm-backup-schedule-off = No scheduled backups
vm-backup-schedule-daily = Every day at { $hour } to the pool “{ $pool }”, keeping { $keep }
vm-backup-schedule-weekly = Every { $day } at { $hour } to the pool “{ $pool }”, keeping { $keep }
vm-backup-schedule-hint = A server that was off at that time catches up when it starts.
vm-backup-schedule-title = Scheduled backups of { $name }
vm-backup-schedule-on = Back up on a schedule
vm-backup-schedule-saved = Schedule saved
vm-backup-frequency = How often
vm-backup-daily = Every day
vm-backup-weekly = Every week
vm-backup-weekday = Day
vm-backup-hour = Time
vm-backup-keep = Backups to keep
vm-backup-pool = Pool
vm-backup-pool-hint = Backups go to this pool’s vm-backups dataset.
vm-backup-same-pool = Backups on the VM’s own pool are lost with that pool. Choose another pool if you have one.
vm-backup-physical = Physical disks given to the VM are not backed up.
vm-backup-now = Back up now
vm-backup-now-title = Back up { $name }
vm-backup-started = Backing up { $name }
vm-backup-list = { $count ->
    [0] No backups
    [one] 1 backup
   *[other] { $count } backups
}
vm-backup-none = No backups yet.
vm-backup-where = On pool “{ $pool }” · { $size }
vm-backup-incomplete = Incomplete
vm-backup-files = { $count ->
    [one] 1 file and its SHA-256
   *[other] { $count } files and their SHA-256
}
vm-backup-restore = Restore…
vm-backup-restore-title = Restore a backup
vm-backup-restore-hint = Restores the VM as it was on { $when }, as a new VM.
vm-backup-restore-name-hint = Use a new name, or delete the original VM first to restore it under its own name.
vm-backup-restore-started = Restoring { $name }
vm-backup-delete-title = Delete this backup?
vm-backup-deleted = Backup deleted
vm-job-backup = Backing up { $vm }
vm-job-restore = Restoring { $vm }

## Settings

vm-settings-start = Starting
vm-settings-autostart = Start with the server
vm-settings-autostart-on = Starts with the server
vm-settings-autostart-off = Doesn’t start with the server
vm-settings-autostart-hint = VMs start in order, lowest first, after the server’s storage is ready.
vm-settings-autostart-detail = Order { $order }, then waits { $delay } s before the next VM
vm-settings-start-title = Starting { $name }
vm-settings-order = Order
vm-settings-order-hint = Lower starts first.
vm-settings-delay = Wait afterwards (seconds)
vm-settings-delay-hint = Before starting the next VM.
vm-settings-about = About this VM
vm-settings-no-description = No description
vm-settings-description = Description
vm-settings-description-title = Description
vm-settings-created = Created { $when }
vm-settings-is-template = This is a template
vm-settings-make-template = Convert to template
vm-settings-is-template-hint = Turn it back into a VM to start it.
vm-settings-make-template-hint = This VM itself becomes the template; nothing is copied. It can no longer start, and new VMs are made from it.
vm-settings-template-do = Convert
vm-settings-template-undo = Make VM
vm-settings-template-do-title = Convert { $name } into a template?
vm-settings-template-undo-title = Turn { $name } back into a VM?
vm-settings-danger = Delete
vm-settings-delete = Delete this VM
vm-settings-delete-hint = Its virtual disks and snapshots are deleted. Physical disks given to it are not changed. Backups are kept.
vm-settings-delete-button = Delete VM
vm-settings-delete-title = Delete { $name }?
vm-logs-empty = Nothing logged yet.
vm-logs-refresh = Refresh

## New VM

vm-create-title = New virtual machine
vm-create-step = Step { $step } of { $count }: { $name }
vm-create-steps = Steps
vm-create-step-os = System
vm-create-step-basics = Name and installer
vm-create-step-cpu = Processor and memory
vm-create-step-storage = Disk
vm-create-step-network = Network
vm-create-no-pool = Create a pool first: virtual machines live on a pool.
vm-create-no-library = Add an installer or disk image to the library first, or create the VM with an empty drive.
vm-library-open = Open the image library
vm-create-iso = Installer image
vm-create-no-iso = None (empty drive)
vm-create-iso-hint = From the image library.
vm-iso-downloading-name = { $name } (downloading)
vm-create-drivers-offer = Windows needs the VirtIO drivers for fast disks and networking.
vm-create-drivers-download = Download them
vm-create-drivers-downloading = Downloading the VirtIO drivers into the library. They’re attached as a second drive.
vm-create-drivers-ready = The VirtIO drivers are attached as a second drive.
vm-create-more-later = Pinning, huge pages, passthrough and shared folders are in the VM’s Hardware tab once it exists.
vm-create-virtio-windows = Windows Setup sees a VirtIO disk only after you load the driver from the VirtIO drive (“Load driver”).
vm-create-drives = CD/DVD drives: { $isos }
vm-create-review = Create { $name }?
vm-create-confirm = Create VM
vm-created = { $name } was created

## Image library

vm-lib-title = Image library
vm-lib-setup-title = Set up the image library
vm-lib-setup-hint = Disk images, installers and GPU ROMs are kept in a dataset on a pool.
vm-lib-need-pool = Create a pool first.
vm-lib-setup = Set up
vm-lib-setup-pool-hint = The library is the dataset vm-library on this pool.
vm-lib-ready = The image library is ready
vm-lib-images = { $count ->
    [0] Library images
    [one] 1 library image
   *[other] { $count } library images
}
vm-lib-description = Kept in { $dataset }
vm-lib-empty = The library is empty
vm-lib-empty-hint = Upload or download an ISO, QCOW2, VMDK, VHDX or raw disk image.
vm-lib-upload = Upload image
vm-lib-download = Download
vm-lib-download-title = Download an ISO
vm-lib-url = Address
vm-lib-file-name = Save as
vm-lib-file-name-hint = Use .iso, .qcow2, .vmdk, .vhdx, .img or .raw.
vm-lib-sha = Expected SHA-256 (optional)
vm-lib-sha-hint = From the download page. The download fails if the image differs.
vm-lib-progress = { $received } of { $total }
vm-lib-verifying = Checking the SHA-256…
vm-lib-downloading = Downloading
vm-lib-failed = Failed
vm-lib-uploading = Uploading: { $sent } of { $total }
vm-lib-uploaded = { $name } was added
vm-lib-upload-failed = { $name } wasn’t added
vm-lib-iso-invalid-name = { $name } isn’t an image name the library accepts
vm-lib-rom-invalid-name = { $name } isn’t a .rom file
vm-lib-source = From
vm-lib-roms = { $count ->
    [0] GPU ROMs
    [one] 1 GPU ROM
   *[other] { $count } GPU ROMs
}
vm-lib-roms-hint = Option ROM (vBIOS) files for passed-through GPUs that need one, 2 KiB to 4 MiB.
vm-lib-roms-empty = No ROM files
vm-lib-rom-upload = Upload ROM
vm-lib-remove-title = Remove { $name }?
vm-lib-remove-body = The file is deleted from the library.
vm-lib-remove-failed = The file wasn’t removed

## System devices

devices-sys-title = System devices
devices-sys-description = Hardware the server can give to virtual machines
devices-sys-save = Apply at next start…
devices-sys-save-title = Change how the server starts?
devices-sys-saved = Saved. Restart the server to apply it.
devices-sys-restart = These settings apply when the server restarts.
devices-sys-status = Virtualization
devices-sys-iommu-on = IOMMU on
devices-sys-iommu-off = IOMMU off
devices-sys-iommu-on-hint = { $count } IOMMU groups. Devices can be passed through.
devices-sys-on = On
devices-sys-off = Off
devices-sys-cpu = Processor
devices-sys-kvm-on = Hardware virtualization is on.
devices-sys-iommu-option = Let VMs use this server’s hardware directly
devices-sys-iommu-option-hint = Needed to give a graphics card or controller to a VM. Requires VT-d (or AMD-Vi) in the firmware.
devices-sys-pci = PCI devices
devices-sys-pci-hint = Bind a device to vfio-pci at boot so the server’s own driver never takes it, which most GPUs need. Devices in one group are bound together.
devices-sys-pci-none = No PCI devices can be listed.
devices-sys-group-together = { $count } devices bound together
devices-sys-bind = Bind { $name } to vfio-pci at boot
devices-sys-usb = USB devices
devices-sys-usb-hint = Give single USB devices to a VM in its Hardware tab. To give a whole USB controller, bind it above.
devices-sys-isolate = CPU isolation
devices-sys-isolate-hint = Keep the server’s own work off chosen CPUs, so pinned VMs run undisturbed. The server keeps the rest.
devices-sys-isolated = CPUs { $cpus } are kept for VMs; the server keeps { $left }.
devices-sys-isolated-none = No CPUs are kept for VMs.
devices-sys-advanced = Advanced
devices-sys-acs = ACS override
devices-sys-acs-warning = Splits IOMMU groups that the board puts together. It weakens the isolation between devices: a VM could reach memory of devices that stay with the server. Use it only if you understand and accept that.
devices-sys-acs-hint = Use only when a device you want to pass through shares a group with something the server needs.
devices-sys-acs-unsupported = Not available: the server’s kernel doesn’t include the ACS override patch.

workloads-title = Apps and virtual machines
workloads-summary = { $apps } of { $appsTotal } apps and { $vms } of { $vmsTotal } VMs running
overview-vms = Virtual machines
overview-vms-summary = { $vms } of { $vmsTotal } running
weekday-0 = Monday
weekday-1 = Tuesday
weekday-2 = Wednesday
weekday-3 = Thursday
weekday-4 = Friday
weekday-5 = Saturday
weekday-6 = Sunday
vm-bus-short-virtio = VirtIO
vm-bus-short-sata = SATA
vm-bus-short-scsi = VirtIO SCSI

## Progress of VM operations
step-changing = Changing…
step-start = Starting…
step-shutdown = Asking the guest to shut down…
step-force-off = Turning it off…
step-reboot = Restarting…
step-reset = Resetting…
step-pause = Pausing…
step-resume = Resuming…
step-deleting = Deleting…
step-snapshotting = Taking a snapshot…
step-restoring = Going back to the snapshot…
step-copying = Copying…
step-writing = Writing the boot settings…
step-signing = Rebuilding and signing the kernel image…
vm-confirm-shutdown = Shut down { $name }?
vm-confirm-reboot = Restart { $name }?
vm-confirm-pause = Pause { $name }?
vm-confirm-body = The guest system is asked to do this itself, as if its power button were pressed.
vms-machines-heading = Machines
vms-library-line = { $count ->
    [one] 1 installer image
   *[other] { $count } installer images
} · { $free } free
vm-os-on-pool = { $os } on pool { $pool }
vm-logs-title = Log
vm-logs-hint = Technical log from the virtualization service, newest last.
vm-create-choose = Choose one to continue.
vm-cpu-count = Virtual CPUs
vm-cpu-topology = Sockets, cores and threads
vm-settings-stop-first = Shut the VM down first.
vm-settings-delete-type = Type { $name } to confirm
vm-snap-stop-to-roll-back = Shut the VM down to roll back to a snapshot.
vm-lib-download-from = Download from address…
vm-lib-details = Details
vm-lib-in-use = Used by { $vms }; remove it there first to delete it
vm-lib-retry = Try again
vm-lib-retry-failed = { $name } couldn’t be downloaded again
vm-lib-failed-unknown = The download stopped without a reason.
devices-sys-screen-title = Give the server’s own graphics to VMs?
devices-sys-screen-warning = The server’s screen will stay black after restart. Manage it from this dashboard only.
devices-sys-screen-confirm = Bind it anyway

## Review fixes
vm-pci-console-confirm = The server's own screen stays dark while this VM runs
vm-pci-console-confirm-hint = A device you chose shows the server's screen. Manage the server from this dashboard while the VM runs.
vms-foreign-title = { $count ->
    [one] A VM on { $pool } from elsewhere
   *[other] { $count } VMs on { $pool } from elsewhere
}
vms-foreign-hint = { $vms }. They are not used until you import them: { $reason }
vms-foreign-import = Import…
vms-foreign-import-title = Import the VMs on { $pool }?
vms-foreign-imported = VMs imported
step-importing-vms = Importing…

smart-intro = Smart pools let you choose protection for each folder. Classic pools use one layout.
smart-safe = Safe
smart-superSafe = Super safe
smart-fast = Fast
smart-safe-help = Keeps two copies on different disks. With both copies healthy, files can survive one disk failing.
smart-superSafe-help = Keeps three copies on different disks. With all copies healthy, files can survive two disks failing.
smart-fast-help = No protection. One failed disk can cost you every Fast folder.

share-previous-versions = Windows Previous Versions
files-live-missing = Missing from the current share
files-live-different = Different file type now
files-live-folder = Same modification time
files-live-same = Same size and modification time
files-live-now = Now · { $details }
files-restore-progress = Restoring… { $count } files copied · { $size }

share-previous-help = Older versions keep the permissions they had at the time. Changing access to a file now may leave older copies readable over SMB.
files-load-more = Load more

app-backups = Backups
app-backup-title = App data backups
app-backup-description = Choose a private destination on another disk if possible. Save settings, secrets and app data. Running containers stop while copying, then restart. Shared folders and VM disks are excluded.
app-backup-source = App or virtual machine
app-backup-target = Backup destination
app-backup-no-target = Enable a Smart home, create a ZFS or btrfs dataset, or connect a writable, unshared mount under Disks.
app-backup-now = Back up now
app-backup-key = Download recovery key
app-backup-link = Set up ZFS replication
app-backup-key-help = Store the key separately. You need it on a new server. For offsite copies, replicate a dedicated ZFS dataset with a quota after the backup finishes.
app-backup-schedule = Daily schedule
app-backup-off = Manual backups only
app-backup-hour = Start time
app-backup-daily = Daily copies to keep (0–365)
app-backup-weekly = Weekly copies to keep (0–104)
app-backup-save = Save schedule
app-backup-stop = Turn off schedule
app-backup-saved = Schedule saved. Missed backups run when the server is available.
app-backup-disabled = Schedule turned off. Existing copies are kept.
app-backup-archives = Restore from this destination
app-backup-restore-help = Choose a backup from the selected destination. On a linked server, recover the replicated dataset first. Manual copies are kept until you remove them.
app-backup-foreign-key = Recovery key from another server (optional)
app-backup-unreadable = Cannot open { $count } backups. Check the recovery key and file integrity.
app-backup-automatic = Scheduled
app-backup-manual = Manual
app-backup-restore = Restore
app-backup-empty = No readable backups here
app-backup-review = Restore this backup?
app-backup-replace = This replaces current app data and can start the app. Use a trusted backup. Recreate required shares with their original names first. For an existing installation, choose its current pool.
app-backup-pool = Installation pool
app-backup-vm = Review the VM settings before applying them. Existing disks are kept. A new VM receives empty volumes. Autostart stays off.
app-backup-custom = Restore to a matching approved stack. To install it first, review its definition and secrets, then return here to restore its data.
app-backup-stack = Approved stack
app-backup-review-stack = Review stack definition
app-backup-vm-review = Review virtual machine settings
app-backup-vm-done = Virtual machine settings restored
app-backup-waiting = Waiting for other changes
app-backup-copying = Backing up
app-backup-stopping = Stopping services
app-backup-restarting = Restarting services
app-backup-restoring = Restoring data
app-backup-activating = Applying configuration
app-backup-complete = Complete
app-backup-check = Check result
app-backup-vm-name = Virtual machine · { $id }
app-backup-stack-name = Custom stack · { $id }

mount-title = Unassigned devices and remote shares
mount-description = Connect a disk or a network share without adding it to a pool.
mount-add = Add mount
mount-local = Local disk
mount-empty = No active mounts
mount-supported = One ext4, NTFS, exFAT, btrfs or XFS filesystem per disk. Network shares use SMB or NFS.
mount-kind = Source
mount-name = Mount name (lowercase)
mount-disk = Unassigned disk
mount-server = Server IPv4 address
mount-share = SMB share name
mount-export = NFS export path
mount-user = Remote username
mount-password = Remote password
mount-local-help = Eject before unplugging. Local disks stay unmounted after a restart.
mount-remote-help = Saved connections retry automatically. SMB credentials are encrypted on this server.
mount-write = Allow changes
mount-warning = This can modify the original files. Leave sharing blank to use this mount for app backups.
mount-smb = Share via SMB with account (optional)
mount-nfs = NFS client address or subnet (optional)
mount-publish = Sharing uses the mount name. File permissions still apply.
mount-nfs-warning = NFS clients do not need a password.
mount-ro = Mount read-only
mount-rw = Mount read-write
mount-working = Connecting…
mount-eject = Eject
mount-disconnect = Disconnect
mount-released = Disk unmounted. It is safe to unplug.
mount-removed = Disconnected and removed the saved connection.
mount-online = Connected
mount-retry = Reconnecting
mount-missing = Detached
mount-attention = Check settings
mount-credentials = Needs new credentials
mount-target = App backup target

ssh-title = SSH access
ssh-help = Give a trusted account a separate, unprivileged shell. Changes can disconnect active SSH sessions.
ssh-add = Add key
ssh-listener = Key-only login · Port 22
ssh-no-keys = Add a public key before enabling SSH. Removing the last key turns it off.
ssh-policy = Passwords, root login and forwarding are disabled.
ssh-on = Listening
ssh-off = Off
ssh-unavailable = Stopped
ssh-disable = Disable SSH
ssh-enable = Enable SSH
ssh-interface = Network interface
ssh-interface-hint = Limit connections to one LAN or VPN interface. Firewall settings stay unchanged.
ssh-any = All interfaces
ssh-apply = Apply
ssh-host = Server fingerprint · Ed25519
ssh-verify = Check this fingerprint before accepting the host on first connection.
ssh-login = SSH login · { $login }
ssh-remove = Remove key
ssh-refresh = Retry
ssh-revoke = Remove this key from { $user }? SSH turns off if this is the last key.
ssh-user = Server account
ssh-public = Public key
ssh-upload = Upload public key
ssh-invalid = Enter one OpenSSH public key without options. Never upload a private key.
ssh-formats = Paste a public key or choose a .pub file. Ed25519, ECDSA and RSA (2048 bits or more) are supported.
sensors-title = Hardware sensors
sensors-more = Show all readings
sensors-less = Show summary
sensors-cpu = CPU temperature
sensors-board = Board temperature
sensors-fan = Fan speed
sensors-power = Power draw
sensors-disk = Disk temperature
sensors-limits = Warning at { $warning } °C · Critical at { $critical } °C
sensors-asleep = Last reading before sleep
sensors-empty = No sensor readings available
sensors-failed = Hardware readings unavailable
sensors-warning = Warning
sensors-critical = Critical

workload-homes = Smart storage for apps and virtual machines
workload-hint = App data, VM disks and backup archives stay separate from shared folders. If storage loses write access, affected workloads stop. Check pool health before enabling writes again.
workload-ready = Ready
workload-paused = Writes paused · Verify this home before starting workloads.
workload-use = Enable workloads
smart-history-title = Smart folder snapshots
smart-history-help = Review snapshots here. To browse their files, sign in with access to the shared folder.
smart-history-open = Browse files
smart-history-confirm = Type the folder name to take a snapshot
smart-history-back = Back to snapshots
smart-history-versions = Windows Previous Versions enabled
smart-history-no-versions = Windows Previous Versions disabled
smart-history-private = Share this folder with your account to browse its snapshots.
smart-history-created = Folder snapshot created
workload-unavailable = No eligible home. Check pool health or add a FastMirror or SSD-cached home under Pools.
workload-replication = Native snapshot replication requires ZFS at both ends. For Smart pools, use Apps → Backups with a writable remote mount, or back up to a ZFS dataset and replicate that dataset.
workload-stop = Pause
workload-stop-confirm = Stop VMs and apps using this home and disconnect its shares? If the Docker engine lives here, all containers will stop. Shut down workloads first to avoid losing unsaved changes.
smart-history-busy = To take a snapshot, pause workloads under Apps or VMs and remove editor access on this pool. Existing versions remain available to authorized readers.

workload-withdrawing = Withdrawing
workload-drain-backup = Waiting for backup files to close. The server will retry automatically.
workload-drain-busy = Storage is still in use. Close open files. The server will retry automatically.
workload-drain-closing = Stopping workloads and disconnecting shares.
workload-drain-verifying = Checking storage before releasing the home. Check pool health if this continues.
workload-resume = Enable or resume
app-backup-bound = The approved stack uses { $home }.
app-backup-mismatch = Select the approved stack’s home to restore its data, or review a new stack on the chosen home.

# Storage, sharing and app operations
ops-keep = Leave unchanged
ops-delete = Delete dataset
ops-snapshot-delete = Delete snapshot
ops-rollback = Roll back
ops-clone = Clone
ops-properties = Properties
ops-done = Changes saved
ops-warn-delete = This permanently removes the dataset and all its files. Remove shares and snapshots first.
ops-warn-snapshot-delete = This permanently removes this recovery point.
ops-warn-rollback = This replaces all current files with the snapshot. Changes made since then will be lost. Stop writers and remove shares first. ZFS requires the newest snapshot.
ops-type = Type { $name } to confirm
ops-quota = Quota (GiB)
ops-quota-help = Leave blank to keep the current limit. Enter 0 to remove it.
ops-recordsize = Record size
ops-compression = Compression
ops-no-disks = No unused disks are available. Connect an empty disk or review the Disks tab.
ops-browse = Browse files
ops-nav = Navigation
ops-close-nav = Close navigation
ops-smart-access = Open Pools and choose a folder to manage read and write access.
ops-on = Enable
ops-off = Disable
ops-recycle = SMB Recycle Bin retention (days)
ops-recycle-help = Enter 1–365 days, or 0 to turn off recycling. Deleted files go to .recycle in the share. Expired files are permanently removed.
ops-general = General
ops-access = Access
ops-choose = Choose…
ops-storage-unavailable = Cannot load storage.
ops-source = Dedicated filesystem
ops-target = Destination ZFS pool
ops-no-zfs = Create or unlock a ZFS pool in Pools first.
ops-review = Review replication change
ops-prune = Permanently remove recovery point { $point } on this server?
ops-retire = Stop replication and release temporary snapshots? A new target will be required.
ops-revoke = Revoke access to this replication target?
ops-confirm = Confirm
ops-custom = Custom
ops-shell = Container shell
ops-shell-hint = This opens an interactive shell inside the selected service. Full access and a fresh authenticator code are required. The session is audited.
ops-code = Authenticator code
ops-totals = CPU { $cpu }% · RAM { $ram }

ui-certificate-dashboard-certificate = Dashboard certificate
ui-certificate-use-a-domain-you-own-for = Use a domain you own for trusted HTTPS. Your private address and paired devices keep working.
ui-certificate-private-certificate = Private certificate
ui-certificate-let-s-encrypt-renews-automatically-expires = Let’s Encrypt · Renews automatically · Expires
ui-certificate-trust-the-server-s-private-ca = Trust the server’s private CA on each browser or set up a public certificate.
ui-certificate-trusted = Trusted
ui-certificate-change = Change
ui-certificate-set-up = Set up
ui-certificate-verifying = Verifying
ui-certificate-could-not-verify = Could not verify
ui-certificate-domain-verification = Domain verification
ui-certificate-check-dns-or-port-80-next = Check DNS or port 80. Next retry
ui-certificate-use-private-ca = Use private CA
ui-certificate-wildcard-ready-publish-individual-apps-in = Wildcard ready. Publish individual apps in Network.
ui-certificate-waiting-for-wildcard-verification = Waiting for wildcard verification.
ui-certificate-dynamic-dns = Dynamic DNS
ui-certificate-update-failed-retrying-automatically = Update failed. Retrying automatically.
ui-certificate-checking-external-ipv4-address = Checking external IPv4 address…
ui-certificate-last-checked = Last checked
ui-certificate-use-the-private-ca = Use the private CA?
ui-certificate-trusted-https = Trusted HTTPS
ui-certificate-stop-renewal-and-dynamic-dns-withdraw = Stop renewal and dynamic DNS, withdraw public apps and remove the saved DNS credentials. Open the dashboard at its local address before switching. Browsers may warn at the public address.
ui-certificate-let-s-encrypt-publishes-the-domain = Let’s Encrypt publishes the domain in public certificate logs. This setting does not open ports or change firewall rules.
ui-certificate-use-saved-dns-credentials-for = Use saved DNS credentials for
ui-certificate-dashboard-domain = Dashboard domain
ui-certificate-home-example-com = home.example.com
ui-certificate-account-email = Account email
ui-certificate-owner-example-com = owner@example.com
ui-certificate-verify-ownership = Verify ownership
ui-certificate-verification-method = Verification method
ui-certificate-cloudflare-api-token = Cloudflare API token
ui-certificate-allow-zone-read-and-dns-edit = Allow Zone Read and DNS Edit for this zone only. Credentials are encrypted on this server.
ui-certificate-dns-update-server = DNS update server
ui-certificate-ns-example-com-53 = ns.example.com:53
ui-certificate-tsig-key-name = TSIG key name
ui-certificate-acme-example-com = acme.example.com.
ui-certificate-tsig-secret = TSIG secret
ui-certificate-allow-the-challenge-txt-record-and = Allow the challenge TXT record and, for dynamic DNS only, the dashboard A record. Use HMAC-SHA256.
ui-certificate-public-dns-must-point-to-this = Public DNS must point to this server. Port 80 must already reach the HTTP redirect listener.
ui-certificate-include-a-wildcard-for-app-subdomains = Include a wildcard for app subdomains
ui-certificate-update-this-domain-s-ipv4-address = Update this domain’s IPv4 address automatically
ui-certificate-checks-ipify-every-five-minutes-and = Checks ipify every five minutes and replaces the dashboard A record. Use a dedicated hostname with a single A record. Stopping updates leaves the last record in place.
ui-certificate-i-accept-the = I accept the
ui-certificate-let-s-encrypt-subscriber-agreement = Let’s Encrypt subscriber agreement
ui-certificate-cancel = Cancel
ui-certificate-save-dns-options = Save DNS options
ui-certificate-request-certificate = Request certificate
ui-automation-access-automation = Automation
ui-automation-access-root-scripts-and-terminals-can-erase = Root scripts and terminals can erase disks, read secrets and permanently change the server.
ui-automation-access-full-access = Full access
ui-automation-access-full-access-is-on = Full access is on
ui-automation-access-full-access-is-off = Full access is off
ui-automation-access-turning-off-disarms-all-full-access = Turning off disarms all full-access schedules and closes root terminals. It cannot undo changes.
ui-automation-access-press-alt-f2-on-this-server = Press Alt+F2 on this server to enroll a root authenticator. Anyone at the keyboard can replace it.
ui-automation-access-turn-off = Turn off
ui-automation-access-refresh = Refresh
ui-automation-run-bash-scripts-schedule-recurring-tasks = Run Bash scripts, schedule recurring tasks and open a terminal.
ui-automation-new-script = New script
ui-automation-open-terminal = Open terminal
ui-automation-delete-script = Delete script?
ui-automation-arm-schedule = Arm schedule?
ui-automation-run-once = Run once?
ui-automation-full-access-root = Full access (root)
ui-automation-sandbox = Sandbox
ui-automation-approval-by = Approval by
ui-automation-this-schedule-survives-sign-out-and = . This schedule survives sign-out and account changes until disarmed or edited. Turning off full access or rotating the authenticator revokes root schedules.
ui-automation-full-access-root-can-erase-disks = Full access (root) can erase disks, read secrets and permanently change this server.
ui-automation-fresh-root-authenticator-code = Fresh root authenticator code
ui-automation-each-code-works-once-wait-for = Each code works once. Wait for the next code if you just used one.
ui-automation-confirm = Confirm
ui-automation-terminal = Terminal
ui-automation-interactive-bash = Interactive Bash
ui-automation-no-transcripts-closes-after-10-minutes = No transcripts. Closes after 10 minutes without input or one hour total.
ui-automation-terminal-mode = Terminal mode
ui-automation-scripts = Scripts
ui-automation-full-access-is-available-new-scripts = Full access is available. New scripts use Sandbox.
ui-automation-full-access-is-off-press-alt = Full access is off. Press Alt+F2 on this server to enroll.
ui-automation-armed = · Armed
ui-automation-disk-check-example = Disk check example
ui-automation-rsync-preview = Rsync preview
ui-automation-name = Name
ui-automation-mode = Mode
ui-automation-armed-2 = Armed
ui-automation-disarmed = Disarmed
ui-automation-example-output-media-87-no-output = Example output · media 87%. No output means no reported disk reached 80%. Each launch refreshes /report.json.
ui-automation-preview-only-no-files-copied-set = Preview only — no files copied. Set both mount paths before running.
ui-automation-bash-source = Bash source
ui-automation-cron-schedule-optional = Cron schedule (optional)
ui-automation-time-zone = Time zone
ui-automation-next-run = Next run
ui-automation-next-if-armed = Next if armed
ui-automation-no-matching-time-in-eight-years = No matching time in eight years.
ui-automation-minute-hour-day-of-month-month = Minute, hour, day of month, month, weekday. Saving disarms this script. Run and Arm use the saved revision.
ui-automation-save = Save
ui-automation-run-once-2 = Run once
ui-automation-disarm = Disarm
ui-automation-arm-schedule-2 = Arm schedule
ui-automation-delete = Delete
ui-automation-run-history = Run history
ui-automation-preview-only-no-files-copied = Preview only — no files copied ·
ui-automation-report-age-at-refresh = Report age at refresh ·
ui-automation-stop = Stop
ui-automation-no-runs-yet = No runs yet.
ui-terminal-close-terminal = Close terminal
ui-custom-apps-custom-apps = Custom apps
ui-custom-apps-install-an-image-or-bring-a = Install an image or bring a Compose stack. You choose the publisher and permissions.
ui-custom-apps-paste-from-readme = Paste from README
ui-custom-apps-add-container = Add container
ui-custom-apps-custom-supplied-by-you = Custom · supplied by you
ui-custom-apps-standard = Standard
ui-custom-apps-gib-data-limit = GiB data limit
ui-custom-apps-review-update = Review update
ui-custom-apps-review-and-start = Review and start
ui-custom-apps-review-previous-definition = Review previous definition
ui-custom-apps-replace-definition = Replace definition
ui-custom-apps-remove = Remove
ui-custom-apps-explicitly-reuse-existing-retained-data-folder = Explicitly reuse existing retained data folder(s) for rollback:
ui-custom-apps-confirm-rollback-review = Confirm rollback review
ui-custom-apps-no-custom-apps-yet = No custom apps yet
ui-custom-apps-start-with-a-single-image-or = Start with a single image, or paste a docker run command or Compose file. Imports stay in your browser until you request a review.
ui-custom-apps-stop-and-remove-the-containers-and = Stop and remove the containers and their stored secrets. Shared folders are kept.
ui-custom-apps-permanently-delete-the-active-app-dataset = Permanently delete the active app dataset. Separate snapshots remain. ZFS blocks deletion while snapshots exist.
ui-custom-apps-full-access-data-stays-on-the = Full-access data stays on the pool for local inspection.
ui-custom-apps-remove-app = Remove app
ui-custom-apps-review = Review
ui-custom-apps-this-restores-the-prior-image-digests = This restores the prior image digests, service settings and secrets. Active app data stays in place. Check compatibility before continuing.
ui-custom-apps-this-stack-can-control-the-server = This stack can control the server permanently. Your code approves this exact revision for supervised restarts until stopped or revoked. Disabling access stops managed root containers. It cannot undo their changes.
ui-custom-apps-public-images-linux-amd64-publisher-unverified = Public images · linux/amd64 · publisher unverified. These digests pin the reviewed bytes. Services can contact their project peers, the host, your LAN and the internet where routing allows.
ui-custom-apps-uid = · UID
ui-custom-apps-previous-manifest = Previous manifest
ui-custom-apps-reviewed-manifest = Reviewed manifest
ui-custom-apps-starts = Starts
ui-custom-apps-mib-memory = MiB memory ·
ui-custom-apps-cpu = CPU ·
ui-custom-apps-processes = processes ·
ui-custom-apps-mib-scratch-30-mib-logs = MiB scratch · 30 MiB logs
ui-custom-apps-read-only = Read only
ui-custom-apps-can-write = Can write
ui-custom-apps-receives = Receives
ui-custom-apps-the-container-can-read-and-log = . The container can read and log these values.
ui-custom-apps-full-access = Full access ·
ui-custom-apps-root-user = root user
ui-custom-apps-host-network = host network
ui-custom-apps-host-pid = host PID
ui-custom-apps-host-ipc = host IPC
ui-custom-apps-host-path = host path
ui-custom-apps-all-listeners-on = All listeners on
ui-custom-apps-may-be-reachable-from-the-lan = may be reachable from the LAN, including UDP. The host cannot directly reach that macvlan address through its parent.
ui-custom-apps-gib-on = GiB on
ui-custom-apps-a-pre-update-snapshot-covers-managed = . A pre-update snapshot covers managed app data only. Share writes and host changes are outside rollback.
ui-custom-apps-previous-revision = Previous revision
ui-custom-apps-reviewed-plan-without-secret-values = Reviewed plan without secret values
ui-custom-apps-i-approve-these-permissions-and-network = I approve these permissions and network exposure.
ui-custom-apps-root-authenticator-code = Root authenticator code
ui-custom-apps-back = Back
ui-custom-apps-request-code = Request code
ui-custom-apps-apply-reviewed-revision = Apply reviewed revision
ui-custom-apps-import-from-a-readme = Import from a README
ui-custom-apps-custom-container = Custom container
ui-custom-apps-app-name = App name
ui-custom-apps-pool = Pool
ui-custom-apps-data-limit-gib = Data limit (GiB)
ui-custom-apps-docker-run-or-compose = docker run or Compose
ui-custom-apps-paste-a-definition-without-passwords-no = Paste a definition without passwords. No commands run and no referenced files are opened.
ui-custom-apps-use-example = Use example
ui-custom-apps-check-and-convert = Check and convert
ui-custom-apps-image-and-tag = Image and tag
ui-custom-apps-busybox-1-37 = busybox:1.37
ui-custom-apps-command-arguments-one-per-line = Command arguments, one per line
ui-custom-apps-clear-image-default-command-explicit-empty = Clear image default command (explicit empty list)
ui-custom-apps-entrypoint-override-one-per-line = Entrypoint override, one per line
ui-custom-apps-override-image-entrypoint = Override image entrypoint
ui-custom-apps-explicit-empty-list = (explicit empty list)
ui-custom-apps-memory-mib = Memory (MiB)
ui-custom-apps-cpus = CPUs
ui-custom-apps-processes-2 = Processes
ui-custom-apps-scratch-mib = Scratch (MiB)
ui-custom-apps-the-container-image-is-read-only = The container image is read-only. Temporary writes go to bounded /tmp within the memory limit.
ui-custom-apps-host-address = Host address
ui-custom-apps-host-port = Host port
ui-custom-apps-container-port = Container port
ui-custom-apps-protocol = Protocol
ui-custom-apps-remove-port = Remove port
ui-custom-apps-publish-a-port = Publish a port
ui-custom-apps-add-folder = Add folder
ui-custom-apps-access = Access
ui-custom-apps-app-data = App data
ui-custom-apps-share = Share
ui-custom-apps-host-root = Host · root
ui-custom-apps-select = Select
ui-custom-apps-source = Source
ui-custom-apps-destination = Destination
ui-custom-apps-remove-folder = Remove folder
ui-custom-apps-environment-variable-name = Environment variable name
ui-custom-apps-add-variable = Add variable
ui-custom-apps-make-secret = Make secret
ui-custom-apps-secret = Secret ·
ui-custom-apps-device-paths-one-per-line = Device paths, one per line
ui-custom-apps-run-as-root = Run as root
ui-custom-apps-privileged-container = Privileged container
ui-custom-apps-host-network-2 = Host network
ui-custom-apps-host-processes = Host processes
ui-custom-apps-host-ipc-2 = Host IPC
ui-custom-apps-give-one-service-its-own-lan = Give one service its own LAN address
ui-custom-apps-parent-enzimos-lan-remove-published-ports = Parent · enzimos-lan. Remove published ports first. Your switch must allow multiple MAC addresses. No host shim is added. Direct host access on this parent is unavailable.
ui-custom-apps-service = Service
ui-custom-apps-lan-ipv4 = LAN IPv4
ui-custom-apps-i-reserved-this-address-outside-dhcp = I reserved this address outside DHCP. Offline devices may not respond to checks.
ui-custom-apps-allow-lan-access-to-all-listening = Allow LAN access to all listening ports, including UDP.
ui-custom-apps-also-contact = Also contact
ui-custom-apps-over-https-for-this-review = over HTTPS for this review.
ui-custom-apps-explicitly-reuse-existing-retained-data-folder-2 = Explicitly reuse existing retained data folder(s):
ui-custom-apps-this-stack-needs-full-access-enroll = This stack needs full access. Enroll at the server with Alt+F2.
ui-custom-apps-resolving-images = Resolving images…
ui-custom-apps-contact-registries-and-review = Contact registries and review
ui-replication-zfs-replication = ZFS replication
ui-replication-send-snapshots-of-one-dedicated-zfs = Send snapshots of one dedicated ZFS filesystem to a linked server. The receiving owner chooses which recovery points to keep.
ui-replication-schedule-a-send = Schedule a send
ui-replication-receive-snapshots = Receive snapshots
ui-replication-encrypted-raw-send = Encrypted raw send
ui-replication-tls-transfer = TLS transfer
ui-replication-awaiting-receiver-confirmation = · Awaiting receiver confirmation
ui-replication-held = held ·
ui-replication-pending-cleanup = pending cleanup
ui-replication-next-run = Next run ·
ui-replication-skipped-scheduled-run = Skipped scheduled run ·
ui-replication-missed-runs-are-not-replayed = . Missed runs are not replayed.
ui-replication-last-success = Last success ·
ui-replication-never = Never
ui-replication-min-ago = min ago
ui-replication-run-now = Run now
ui-replication-retire-job = Retire job
ui-replication-source-encryption-preserved = Source encryption preserved
ui-replication-gib-limit = GiB limit ·
ui-replication-verified = verified
ui-replication-cleanup-pending = Cleanup pending
ui-replication-uncommitted-transfer = Uncommitted transfer
ui-replication-receiving-enabled = Receiving enabled
ui-replication-revoked = Revoked
ui-replication-uncommitted-transfer-expires = Uncommitted transfer expires
ui-replication-revoke-access = Revoke access
ui-replication-recovery-points = Recovery points
ui-replication-create-isolated-clone = Create isolated clone
ui-replication-prune = Prune
ui-replication-keep-at-least-two-verified-points = Keep at least two verified points. Clones and holds can prevent pruning.
ui-replication-linked-server = Linked server
ui-replication-five-field-cron = Five-field cron
ui-replication-choose-a-managed-leaf-filesystem-with = Choose a managed leaf filesystem with a finite ZFS quota. Set the quota in the dataset properties in Pools. All contents travel over mutual TLS. Encrypted datasets use raw sends. Keep your own recovery key.
ui-replication-the-destination-owner-must-accept-this = The destination owner must accept this offer. At most two temporary snapshots are held for seven days, subject to a 10 GiB snapshot budget, 85% pool fullness and at least 10 GiB free. A safety stop may require a new full send.
ui-replication-load-offers = Load offers
ui-replication-encrypted-raw-stream-recovery-needs-the = Encrypted raw stream. Recovery needs the independent source key.
ui-replication-tls-protects-transfer-the-receiving-pool = TLS protects transfer. The receiving pool determines encryption at rest.
ui-replication-quota-including-snapshots-gib = Quota including snapshots (GiB)
ui-replication-incoming-data-stays-unmounted-and-unshared = Incoming data stays unmounted and unshared. Deleting source files changes future snapshots. Previously verified points remain until you prune them here.
ui-replication-remote-console-sha-256-fingerprint = Remote console SHA-256 fingerprint
ui-replication-i-checked-the-fingerprint-at = I checked the fingerprint at
ui-replication-and-approve-this-data-transfer = and approve this data transfer.
ui-replication-offer-replication = Offer replication
ui-replication-approve-receive = Approve receive
ui-smart-pool-replace-cache-ssd = Replace cache SSD ·
ui-smart-pool-access-pauses-while-the-cache-is = Access pauses while the cache is copied and verified. Keep both disks connected. The old disk stays in the pool.
ui-smart-pool-replace = Replace
ui-smart-pool-choose-an-ssd = Choose an SSD
ui-smart-pool-add-another-ssd-to-the-pool = Add another SSD to the pool first
ui-smart-pool-replace-ssd = Replace SSD
ui-smart-pool-smart-pool = Smart pool
ui-smart-pool-connected = connected
ui-smart-pool-missing = missing
ui-smart-pool-new-folder = New folder
ui-smart-pool-in = in
ui-smart-pool-change-pool = Change pool
ui-smart-pool-read-only = Read-only
ui-smart-pool-access-paused = Access paused
ui-smart-pool-affected-folders = Affected folders:
ui-smart-pool-technical-details = Technical details
ui-smart-pool-fast-mirror = Fast mirror
ui-smart-pool-0-failures-tolerated = · 0 failures tolerated.
ui-smart-pool-side = side
ui-smart-pool-ssd-cache = SSD cache
ui-smart-pool-fenced-offline = fenced offline
ui-smart-pool-bypassed-write-through = bypassed (write-through)
ui-smart-pool-detach-ssd-cache = Detach SSD cache
ui-smart-pool-ssd-cache-active = SSD cache active (
ui-smart-pool-write-back = Write-back
ui-smart-pool-write-through = Write-through
ui-smart-pool-mounted-and-healthy = Mounted and healthy
ui-smart-pool-changes-are-blocked-for = Changes are blocked for
ui-smart-pool-still-read-only-one-more-disk = Still read-only. One more disk needs replacing.
ui-smart-pool-can-open-locally = Can open locally ·
ui-smart-pool-reconnect-missing-disks-and-check-the = Reconnect missing disks and check the pool at the console.
ui-smart-pool-resume-cache-replacement = Resume cache replacement
ui-smart-pool-review-surviving-disks = Review surviving disks
ui-smart-pool-for = for
ui-smart-pool-cancel-replacement-and-restore-original-cache = Cancel replacement and restore original cache
ui-smart-pool-readable = Readable
ui-smart-pool-unavailable = Unavailable
ui-smart-pool-writes-blocked = Writes blocked
ui-smart-pool-writable = Writable
ui-smart-pool-changes-paused = Changes paused
ui-smart-pool-recently-deleted-and-old-copies = Recently deleted and old copies
ui-smart-pool-disks-in = Disks in
ui-smart-pool-check-recovery-for = Check recovery for
ui-smart-pool-inspect-disk-loss-export-a-kit = Inspect disk loss, export a kit or find rescue instructions
ui-smart-pool-checks = Checks ·
ui-smart-pool-every = Every
ui-smart-pool-days = days
ui-smart-pool-off = Off
ui-smart-pool-last-completed = · Last completed
ui-smart-pool-unknown = Unknown
ui-smart-pool-failed = · Failed
ui-smart-pool-next-due = · Next due
ui-smart-pool-estimated-available = Estimated available ·
ui-smart-pool-physical-disks = Physical disks ·
ui-smart-pool-before-reserves = Before reserves ·
ui-smart-pool-additional-allocation = Additional allocation ·
ui-smart-pool-recovery-reserve = Recovery reserve ·
ui-smart-pool-available-for-allocation = available for allocation
ui-smart-pool-levels-share-the-same-disks-their = Levels share the same disks. Their estimates cannot be added together.
ui-smart-pool-snapshots = snapshots ·
ui-smart-pool-files-outside-protection-checks = files outside protection checks
ui-smart-pool-file-coverage-not-checked = File coverage not checked
ui-smart-pool-distributed-parity-folders-are-read-only = Distributed parity folders are read-only over SMB. People can open and copy files, but cannot save changes over the network.
ui-smart-pool-folders-are-read-only-over-smb = folders are read-only over SMB. People can open and copy files, but cannot save changes over the network.
ui-smart-pool-shared-with = Shared with
ui-smart-pool-can-edit = · Can edit ·
ui-smart-pool-published-read-only-for = Published read-only for
ui-smart-pool-not-shared = Not shared
ui-smart-pool-sharing-unknown = Sharing unknown
ui-smart-pool-change-layout = Change layout
ui-smart-pool-add-or-remove-disks-or-switch = Add or remove disks, or switch preset with a live before/after preview
ui-smart-pool-missing-2 = Missing
ui-smart-pool-retired-data-may-remain = Retired · data may remain
ui-smart-pool-unused-in = Unused in
ui-smart-pool-pool-id = Pool ID ·
ui-smart-pool-no-verified-history-is-available-here = No verified history is available here. Do not initialize these disks. Check the original members at the console.
ui-smart-pool-take-the-pool-offline-and-deactivate = Take the pool offline and deactivate excluded disks at the console.
ui-smart-pool-no-verified-history-is-available-do = No verified history is available. Do not initialize these disks.
ui-smart-pool-read-only-rescue-at-the-server = Read-only rescue at the server console
ui-smart-pool-take-the-pool-offline-use-the = Take the pool offline. Use the pool ID and verified storage mount with the console rescue tool. The “Before recovery” view skips log replay and can omit recent changes. Recovered view needs every disk and temporary overlay space. Copy files to separate storage. Never replay on the originals.
ui-smart-pool-download-recovery-kit = Download recovery kit
ui-smart-pool-keep-this-sensitive-file-elsewhere-it = Keep this sensitive file elsewhere. It describes the pool and contains no file data.
ui-smart-pool-simulate-losing-disks = Simulate losing disks
ui-smart-pool-simulate-disk-loss = Simulate disk loss
ui-smart-pool-simulation = Simulation ·
ui-smart-pool-check-again = Check again
ui-smart-pool-close = Close
ui-smart-folder-old-copy = Old copy
ui-smart-folder-deleted = Deleted
ui-smart-folder-kept-until = · Kept until
ui-smart-folder-snapshots = snapshots
ui-pools-smart-pools-couldn-t-be-checked = Smart pools couldn’t be checked
ui-pools-check-the-storage-service-and-disk = Check the storage service and disk identities at the console.
ui-pools-retry = Retry
ui-pools-change-in-progress = Change in progress
ui-pools-checking-whether-the-change-started = Checking whether the change started
ui-pools-waiting-for-a-verified-result-do = Waiting for a verified result. Do not repeat this change. If it persists, check the operation at the server console. ID ·
ui-pools-review-again = Review again
ui-pools-choose-protection-for-each-folder = Choose protection for each folder
ui-pools-classic-pool = Classic pool
ui-pools-use-one-layout-for-the-whole = Use one layout for the whole pool
ui-pools-import-smart-pool = Import Smart pool
ui-pools-verify-an-existing-recovery-kit = Verify an existing recovery kit
ui-pools-dataset-quota-in-gib-optional = Dataset quota in GiB (optional)
ui-pools-includes-snapshots-replication-requires-a-finite = Includes snapshots. Replication requires a finite quota and free space for snapshots.
ui-shares-smart-folder-sharing = Smart folder sharing
ui-shares-open-pools = Open Pools
ui-shares-ready-to-share = Ready to share:
ui-shares-smb-multichannel = SMB Multichannel ·
ui-shares-filter-shares = Filter shares…
ui-shares-filter-shares-by-type = Filter shares by type
ui-shares-all = All ·
ui-shares-attention = Attention ·
ui-shares-smart-folder-sharing-in-pools = Smart folder sharing in Pools
ui-shares-no-shares-match-your-filter = No shares match your filter.
ui-shares-locked = Locked
ui-shares-online = Online
ui-shares-encrypted = Encrypted
ui-shares-is-locked = is locked.
ui-shares-this-share-stays-offline-until-the = This share stays offline until the encrypted pool is unlocked.
ui-shares-smb-address = SMB address
ui-shares-open-without-a-password-over-smb = Open without a password over SMB
ui-shares-unsaved-changes-for = Unsaved changes for
ui-shares-all-changes-saved-for = All changes saved for
ui-shares-reset = Reset
ui-users-filter-users = Filter users…
ui-users-filter-users-2 = Filter users
ui-users-needs-setup = Needs setup ·
ui-users-no-users-match-your-filter = No users match your filter.
ui-users-two-step-sign-in-on = Two-step sign-in on
ui-users-two-step-sign-in-off = Two-step sign-in off
ui-users-share-password-set = share password set
ui-users-no-share-password = no share password
ui-users-security-credentials = Security & credentials
ui-users-on = On
ui-users-folder-access-for = Folder access for
ui-app-access-connect-this-server-to-your-tailnet = Connect this server to your tailnet. Each app stays private until you choose to share it.
ui-app-access-connected = Connected
ui-app-access-connecting-to-tailscale = Connecting to Tailscale
ui-app-access-tailscale-is-off = Tailscale is off
ui-app-access-finish-signing-in-below = Finish signing in below.
ui-app-access-waiting-for-the-tailscale-node = Waiting for the Tailscale node…
ui-app-access-use-the-built-in-client-without = Use the built-in client without changing host DNS or firewall rules.
ui-app-access-retry-login = Retry login
ui-app-access-disconnect = Disconnect
ui-app-access-scan-to-sign-in-to-tailscale = Scan to sign in to Tailscale
ui-app-access-scan-the-code-or-open-this = Scan the code or open this private sign-in link.
ui-app-access-app-access = App access
ui-app-access-public-https-uses-the-dashboard-listener = Public HTTPS uses the dashboard listener. Tailscale Serve uses the app’s port inside the encrypted tailnet.
ui-app-access-enable-a-wildcard-certificate-for-public = Enable a wildcard certificate for public HTTPS
ui-app-access-choose-a-dns-provider-under-dashboard = Choose a DNS provider under Dashboard certificate.
ui-app-access-settings = Settings
ui-app-access-app-stopped = App stopped
ui-app-access-public-https-off = Public HTTPS off
ui-app-access-stop-https = Stop HTTPS
ui-app-access-share-https = Share HTTPS
ui-app-access-stop-tailscale = Stop Tailscale
ui-app-access-share-on-tailscale = Share on Tailscale
ui-app-access-no-web-apps-installed = No web apps installed
ui-app-access-start-the-native-client-and-sign = Start the native client and sign in with Tailscale. No app is shared automatically.
ui-app-access-stop-this-node-and-remove-all = Stop this node and remove all of its app shares. Public HTTPS is unchanged.
ui-app-access-stop-new-connections-to-this-app = Stop new connections to this app through the selected address.
ui-app-access-anyone-who-can-reach-the-dashboard = Anyone who can reach the dashboard listener can reach this app. Enable the app’s own authentication first. Point
ui-app-access-to = to
ui-app-access-with-a-cname-access-starts-when = with a CNAME. Access starts when the wildcard certificate is ready.
ui-app-access-tailnet-peers-allowed-by-your-access = Tailnet peers allowed by your access rules can reach this app on port
ui-app-access-the-app-handles-its-own-sign = . The app handles its own sign-in.
ui-app-access-enable = Enable
ui-plan-review-locally-configured-source = Locally configured source
ui-plan-review-signing-key-unchanged = · Signing key unchanged
ui-plan-review-ipv4-dns = IPv4 DNS
ui-plan-review-ipv6-dns = IPv6 DNS
ui-plan-review-all = All
ui-plan-review-replication-datasets-recovery-points-and-clones = replication datasets, recovery points and clones below will be permanently deleted.
ui-plan-review-review-names-and-guids = Review names and GUIDs
ui-plan-review-dataset-quota-including-snapshots = Dataset quota including snapshots
ui-smart-pool-folder = Folder
ui-smart-pool-space-and-protection = Space and protection
ui-smart-pool-check-recovery = Check recovery
ui-smart-pool-pool-disks = Pool disks
ui-smart-pool-server-did-not-return-a-valid-operation = Server did not return a valid operation plan.
ui-smart-pool-disk-calibration-is-unavailable-while-the-pool = Disk calibration is unavailable while the pool has an active job or unhealthy parity set.
ui-smart-pool-calibrating-pool-disks = Calibrating pool disks…
ui-smart-pool-disk-calibration-did-not-return-a-valid = Disk calibration did not return a valid result.
ui-smart-pool-disk-calibration-failed = Disk calibration failed.
ui-smart-pool-server-did-not-return-a-matching-diagnostic = Server did not return a matching diagnostic evidence bundle.
ui-smart-pool-verification-did-not-confirm-writable-return-to = Verification did not confirm writable return to service; parity set remains read-only.
ui-smart-pool-distributed-parity-sets-on-this-pool-are = Distributed parity sets on this pool are quarantined. Resolve the recovery banner first.
ui-smart-pool-an-existing-parity-set-on-these-exact = An existing parity set on these exact disks is not writable right now. Resolve its recovery banner before adding a folder.
ui-smart-pool-no-existing-protection-area-matches-this-exact = No existing protection area matches this exact layout and disk set yet. Set up Safe, Super safe, or Fast under Change pool first.
ui-smart-pool-ssd-cache-is-only-supported-on-single = SSD cache is only supported on single-disk (Unsafe) or distributed parity folders.
ui-smart-pool-select-one-disk-and-an-initial-size = Select one disk and an initial size to create an Unsafe folder.
ui-smart-pool-server-did-not-confirm-the-new-unsafe = Server did not confirm the new Unsafe folder.
ui-smart-pool-server-did-not-confirm-ssd-cache-attachment = Server did not confirm SSD cache attachment.
ui-smart-pool-enter-an-initial-per-disk-size-to = Enter an initial per-disk size to create a new distributed parity set.
ui-smart-pool-server-did-not-confirm-the-new-distributed = Server did not confirm the new distributed parity folder.
ui-smart-pool-server-did-not-confirm-the-new-fast = Server did not confirm the new Fast mirror folder.
ui-smart-pool-layout-change-did-not-confirm-the-requested = Layout change did not confirm the requested area and disk set.
ui-smart-pool-this-layout-transition-requires-a-matching-target = This layout transition requires a matching target area on the pool. Set up that area under Change pool first.
ui-smart-pool-could-not-complete-layout-change = Could not complete layout change.
ui-smart-pool-enroll-a-spare-disk-without-increasing-usable = Enroll a spare disk without increasing usable space.
ui-smart-pool-increase-space-on-an-existing-protection-level = Increase space on an existing protection level.
ui-smart-pool-move-data-from-a-member-to-an = Move data from a member to an enrolled spare.
ui-smart-pool-inventory-unavailable = Inventory unavailable.
ui-smart-pool-this-pool-already-has-32-disks = This pool already has 32 disks.
ui-smart-pool-this-is-the-last-disk = This is the last disk.
ui-smart-pool-no-disk-can-be-removed-while-maintaining = No disk can be removed while maintaining protection.
ui-smart-pool-add-a-spare-disk-first = Add a spare disk first.
ui-smart-pool-a-source-disk-with-a-serial-number = A source disk with a serial number is required.
ui-smart-pool-the-limit-is-256-snapshots = The limit is 256 snapshots.
ui-smart-pool-set-up-another-protection-level-first = Set up another protection level first.
ui-smart-pool-checking = Checking…
ui-smart-pool-the-current-pool-could-not-be-verified = The current pool could not be verified. Check recovery at the console.
ui-smart-pool-replacement-cancelled-the-original-cache-was-retained = Replacement cancelled. The original cache was retained.
ui-smart-pool-cache-maintenance-completed-the-old-ssd-is = Cache maintenance completed. The old SSD is still a pool member.
ui-smart-pool-drained-and-detached-ssd-cache-cleanly = Drained and detached SSD cache cleanly.
ui-smart-pool-no-protection = No protection
ui-smart-pool-protection-hasn-t-been-checked = Protection hasn’t been checked
ui-smart-pool-queued-operation-arg1 = Queued (operation { $arg1 })…
ui-smart-pool-still-running-arg1 = Still running ({ $arg1 })…
ui-smart-pool-operation-arg1-status-is-unavailable-refresh-before = Operation { $arg1 } status is unavailable; refresh before retrying.
ui-smart-pool-still-running-operation-arg1-wait-for-completion = Still running (operation { $arg1 }). Wait for completion on the Pools page before retrying.
ui-smart-pool-disk-calibration-complete-arg1-disks-measured = Disk calibration complete ({ $arg1 } disks measured).
ui-smart-pool-parity-set-arg1-verified-and-returned-to = Parity set { $arg1 } verified and returned to writable service — local server writes are available again (SMB remains read-only).
ui-smart-pool-created-unsafe-folder-arg1-with-arg2-ssd = Created Unsafe folder { $arg1 } with { $arg2 } SSD cache.
ui-smart-pool-created-unsafe-folder-arg1-but-ssd-cache = Created Unsafe folder { $arg1 }, but SSD cache attach did not confirm ({ $arg2 }). Refresh pool status to check whether the cache attached and whether the folder is online.
ui-smart-pool-created-unsafe-folder-arg1-on-1-disk = Created Unsafe folder { $arg1 } on 1 disk.
ui-smart-pool-created-distributed-parity-folder-arg1-with-arg2 = Created distributed parity folder { $arg1 } with { $arg2 } SSD cache.
ui-smart-pool-created-distributed-parity-folder-arg1-but-ssd = Created distributed parity folder { $arg1 }, but SSD cache attach did not confirm ({ $arg2 }). Refresh pool status to check whether the cache attached and whether the folder is online.
ui-smart-pool-created-distributed-parity-folder-arg1-across-arg2 = Created distributed parity folder { $arg1 } across { $arg2 } disks.
ui-smart-pool-created-folder-arg1-on-the-existing-distributed = Created folder { $arg1 } on the existing distributed parity set.
ui-smart-pool-created-super-fast-fast-mirror-folder-arg1 = Created Super fast (Fast mirror) folder { $arg1 } across { $arg2 } SSD(s) and { $arg3 } HDD(s).
ui-smart-pool-updated-layout-for-arg1-across-arg2-disks = Updated layout for { $arg1 } across { $arg2 } disks.
ui-smart-pool-no-replacement-arg1-disk-is-available-in = No replacement { $arg1 } disk is available in { $arg2 }.
ui-smart-pool-rebuilt-fast-mirror-arg1-side-on-arg2 = Rebuilt Fast mirror { $arg1 } side on { $arg2 }.
ui-smart-pool-change-layout-arg1 = Change layout · { $arg1 }
ui-smart-pool-distributed-parity = Distributed parity
ui-smart-pool-unsafe = Unsafe
ui-smart-folder-shared-read-only = Shared read-only ·
ui-pools-burn-in-in-progress = Burn-in in progress
ui-pools-checking-burn-in-status = Checking burn-in status
ui-pools-pending-change = Pending change
ui-pools-storage-change-in-progress = Storage change in progress.
ui-pools-changes-blocked = Changes blocked.
ui-pools-this-plan-expired-nothing-was-changed = This plan expired. Nothing was changed.
ui-pools-change-completed = Change completed.
ui-pools-the-service-was-interrupted-check-recovery-before = The service was interrupted. Check recovery before making another change.
ui-automation-disk-check = Disk check
ui-automation-could-not-read-the-run-history = Could not read the run history.
ui-automation-automation-is-unavailable = Automation is unavailable.
ui-automation-request-failed = Request failed.
ui-automation-cannot-request-approval = Cannot request approval.
ui-terminal-terminal-closed-or-disconnected = Terminal closed or disconnected.
ui-replication-created-isolated-unmounted-clone-name-review-its = Created isolated, unmounted clone { $name }. Review its keys, accounts and ACLs locally before exporting any data.
ui-replication-unlinked-server = Unlinked server
ui-replication-replication-status-is-unavailable = Replication status is unavailable.
ui-replication-replication-request-failed = Replication request failed.
ui-automation-access-could-not-verify-full-access-check-the = Could not verify full access. Check the local console.
ui-certificate-dynamic-dns-rfc-2136 = Dynamic DNS (RFC 2136)
ui-certificate-http-on-port-80 = HTTP on port 80
ui-custom-apps-custom-apps-are-unavailable = Custom apps are unavailable.
ui-custom-apps-the-app-change-failed = The app change failed.
ui-custom-apps-use-a-unique-variable-name = Use a unique variable name.
ui-app-access-connect-tailscale = Connect Tailscale
ui-app-access-disconnect-tailscale = Disconnect Tailscale
ui-app-access-stop-sharing = Stop sharing
ui-shares-anyone-arg1-arg2 = Anyone ({ $arg1 }), { $arg2 }

# Dashboard redesign & notifications inbox
overview-online-pill = Online · { $uptime }
overview-range-label = History range
overview-telemetry-tabs = Telemetry view
overview-tab-throughput = Throughput & CPU
overview-tab-memory = Memory
overview-tab-disk = Disk I/O
overview-kpi-cpu-cores = CPU ({ $count ->
    [one] 1 core
   *[other] { $count } cores
})
overview-kpi-network = Network RX / TX
overview-kpi-storage = Storage used
overview-bays-title = Drive bays & thermals
overview-bays-subtitle = SMART health & live bay temperatures
overview-bays-count = { $count ->
    [one] 1 disk
   *[other] { $count } disks
}
overview-bay-sleep = Sleep
overview-thermal-cpu = CPU package
overview-thermal-fan = Chassis fan
overview-thermal-ups = UPS
overview-pools-and-disks = Pools & { $count ->
    [one] 1 disk
   *[other] { $count } disks
}
overview-pool-encrypted = Encrypted { $kind }
overview-of-total = of { $total }
overview-pool-unlock = Unlock
overview-pool-scrub-running = Scrub running
overview-pool-scrub-ok = Scrub passed { $when }
overview-pool-scrub-failed = Scrub failed { $when }
overview-backups-activity = Backups & activity
overview-activity-empty = No recent backup or maintenance activity.
overview-activity-cloud-ok = Cloud backup completed
overview-activity-cloud-failed = Cloud backup needs attention
overview-activity-uploaded = { $size } uploaded
overview-activity-update-available = Update { $version } available
overview-activity-update-current = Update { $version } installed
overview-activity-update-ready = Ready to install
overview-activity-up-to-date = System up to date
overview-activity-drives = { $healthy } of { $total } drives healthy
overview-activity-peak-temp = Peak drive temp { $temp } °C
overview-workloads-title = Active workloads
overview-workloads-all = Apps & VMs
overview-workloads-empty = No apps or virtual machines yet.
overview-app-open-short = Open
overview-app-start-short = Start
overview-app-restart = Restart
overview-vm-job = { $kind } { $pct }%

notifications-unread-count = { $count ->
    [one] 1 unread notification
   *[other] { $count } unread notifications
}
notifications-unread-badge = { $count } unread
notifications-pinned-heading = Pinned · Needs attention
notifications-pinned-count = { $count } pinned
notifications-pinned-tag = Pinned
notifications-recent-heading = Recent
notifications-dismiss = Dismiss { $title }
notifications-dismiss-short = Dismiss
notifications-dismissed-tag = Dismissed
notifications-see-all = See all notifications
notifications-all-clear = You're all caught up
notifications-page-subtitle = Alerts, hardware health warnings, and recent server events grouped by category.
notifications-filter-state = Notification state
notifications-filter-active = Active
notifications-filter-all = All
notifications-filter-severity = Filter by severity
notifications-severity-all = All
notifications-severity-critical = Critical
notifications-severity-warning = Warning
notifications-severity-info = Info
notifications-showing-count = { $count ->
    [one] Showing 1 notification
   *[other] Showing { $count } notifications
}
notifications-mark-one-read = Mark read
notifications-cat-disks = Disks & SMART
notifications-cat-storage = Storage pools
notifications-cat-backups = Backups
notifications-cat-apps = Apps
notifications-cat-vms = Virtual machines
notifications-cat-network = Network
notifications-cat-security = Security
notifications-cat-updates = Updates
notifications-cat-power = Power & UPS
notifications-cat-system = System
overview-pool-other = Other
overview-disks-failed = Could not read disk health.
