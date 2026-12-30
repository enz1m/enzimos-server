# Smart admission module

`packaging/arch/build` calls `packaging/samba/build OUTPUT_DIR` automatically.
Run the latter directly to rebuild only the Smart VFS module and its two
stock dependencies. It uses a fresh Arch container, verifies the upstream
package signatures and versions, and checks the Samba 4.25.4 source digest
before generating headers with the Arch configuration. Only the module
is built for installation. The Samba binaries and libraries come from the
unmodified **samba and smbclient 2:4.25.4-1** packages.

The VFS interface is versioned and requires matching source headers.
`build-in-container` sets `SAMBA_SRC` to the configured source tree and
`SAMBA_ROOT` to the extracted Arch packages. The PKGBUILD checks the
header and library hashes, links against the stock exports and runs the
permissions and names tests. It installs `enzim_smart.so`, and `enzim_list.so`
for every share: Samba leaves out what it cannot read, and a client that
mirrors the folder then deletes its own copies. The module lists such an entry
with its name and type, and refuses a folder whose names cannot all be read.
It stands first in `vfs objects`, because Samba also leaves out a file for
which `fruit` finds no data.
Samba also reports a file as missing if it cannot open the file's folder; the
module turns that into an access error.
It also makes long lists faster. Samba looks at one entry after the other,
which takes seconds if they are spread over a hard disk, so threads look ahead
and leave the entries in the kernel's cache. For each name that a folder does
not have, Samba reads the whole folder to look for other capitals. The module
remembers hashes from that search. A hit always leaves the decision to Samba.
On Btrfs the folders share one inotify instance per Samba process. A watch
starts before the listing. The module adds a name when
the only event is its own create or incoming rename and the directory grew
by twice the name length. For a matching removal it keeps the hash, so a
surviving alias always gets a full search. The next complete search on a
hash hit replaces that table. Unexpected events invalidate the folder,
and queue overflow invalidates every watched table. Without a watch the existing
change-time rule applies. A process caches up to eight folders with at most
262,144 names each. The hash tables use at most 2 MiB per folder.
The package test checks folding and a concurrent change of the same size.

For a copy to a new file, the module passes COPYCHUNK requests of up to
1 MiB to Samba under the destination's normal write permit. Each tree keeps
up to 16 resume keys, one per open source. Closing the source removes
its key. A displaced key falls back to the client. Across shares,
both open files must belong to the same user and session on live mounts.
The service supplies the mount IDs and the pool and area identifiers with
each permit. In one storage area both permits cover the direct copy.
Between two areas, which are different file systems, the kernel refuses a
direct copy. Samba then reads and writes in the server, and each of the two
gets its own admission from the read and write hooks.
The destination must be newly created and have room for the source size.
Samba still checks the key, handles and byte locks. If a check fails or
the write must go alone, the client can copy with reads and writes.

Files publishes copies from a hidden directory. A leading dot alone does
not prevent a direct copy. The module checks each component on both open
files for staging names reserved by the server, previous versions and trash.
A share with a custom hide or veto list still falls back to the client.

When updating Samba, check the two open IDs in the resume key and that the default module still makes the direct
copy and starts its first buffered read inside offload_write_send, and that both use the VFS hooks. Across
shares in one area the module refuses that read so no source I/O outlives its permit.
The permit accounts for the entire chunk
even on a partial failure. Any later asynchronous writes must go through
the ordinary VFS write hooks and obtain their own admission.

`ahead.c` makes large files faster to read on folders that Btrfs keeps on
several disks. Btrfs takes a file from one of its two copies only, and the
disks wait each time it fetches more checksums. For a client that quickly reads
a large file from start to end, threads fetch the checksums first and then
large pieces from both copies into the kernel's cache. One of them becomes root
to search in the checksums, which nobody else may do. On striped folders each
request stays within one stripe, because Linux 7.3 can lose the error of a
damaged block when Btrfs splits a request. A folder can't be closed while a
disk still has to deliver something, so the threads only ask for more once what
they asked for before appears in cache and stop when a disk gets slow.
Closing a file signals the workers without waiting on the Samba event loop.
Each group holds a shared lock until it closes its duplicate file descriptor.
Share withdrawal checks that lock within its usual 12-second deadline and
reports the folder busy if a worker is still stuck. Samba still reads the file itself, so nothing changes
in what a client may read, and the kernel checks every block as before.
If a piece still has not arrived after 150 ms of waiting, that Samba process
starts no more helpers for 30 seconds. Each pool has a shared activity page in
the service runtime directory. A read of another file in the last three seconds,
in this or another Samba process, or a save in the last ten seconds stops
speculative requests. Pending asynchronous writes
and flushes hold off helpers until completion with a 130-second expiry.
Activity is recorded before waiting for a permit. The hints expire if a
client disappears and have no part in permission or durability decisions.
A client with a read lease keeps what it read until Samba takes the lease back,
and Samba only does that for changes by other clients. The module watches such
files and takes the lease back when a program on the server changes one, also
after a client lost its connection and came back. It gives no read lease for a
file that changed in the last minute: a Linux client that still has the smaller
size from a list fills the rest with zeros then. It does not notice writes
through a memory map or straight to one disk of an adopted array, leaves the
lease of a client that has the file open for writing alone, and gives a lease
for a moment before it takes it back when the system has no watches left.
Stock Samba 4.25.4 needs talloc 2.6.0 without saying so in its package, so
the module package asks for it.

For every package update, including a pkgrel change, check the exact Samba
and smbclient dependencies, vfs.h digest, interface number, smbd base
digest, generated headers and the module callback table. Review new
mutation routes, async and offload paths and default module behavior.
Rebuild and test this package before accepting the new pin. Keep editing
unavailable if the pin or the package ownership checks fail. Never bypass
the dependency pins on installed systems.
