# Smart admission module

Build only this package. The stock Samba and smbclient packages own every
Samba binary and library. Samba's external VFS interface is versioned and
requires matching source headers. It is not a stable cross-release SDK.

Use the Arch build environment for samba 2:4.25.3-1. Set SAMBA_SRC to the
pristine samba-4.25.3 source tree (tarball SHA-256
c16093f019b82c36b18e261d7719e6ccb3a9cbe4c86da3c94f2474f7629f0f34)
with the matching configured and generated headers in bin/default.
SAMBA_ROOT may point at a read-only extraction of the two signature-checked
stock packages when cross-staging. Otherwise it defaults to the build root.
Run makepkg in this directory. The only installed payload is
/usr/lib/samba/vfs/enzim_smart.so. No Samba source or library is patched.
The linker resolves the VFS entry points against stock exports, including
the versioned libraries shipped under /usr/lib/samba.

For every package update, including a pkgrel change, check the exact Samba
and smbclient dependencies, vfs.h digest, interface number, smbd base
digest, generated headers and the module callback table. Review new
mutation routes, async and offload paths and default module behavior.
Rebuild this package, then rerun the locked Dell cases in
tools/smart-pools/epoch/smb before accepting the new pin. Keep editing
unavailable if the pin or the package ownership checks fail. Never bypass
the dependency pins on installed systems.
