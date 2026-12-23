# Packaging

| Path | Installed as |
| --- | --- |
| `arch/PKGBUILD` | Split packages `enzimos-server` (meta), `enzimos-server-api`, `enzimos-server-system`, `enzimos-server-console`, `enzimos-server-policy` |
| `systemd/` | `enzimos-server-api.service` (unprivileged, hardened), `enzimos-server-system.service` (root, D-Bus activated), `enzimos-server-sandboxes.service` (root, D-Bus activated, starts nothing by itself), `enzimos-server-console.service` (tty1, the display manager) |
| `dbus/` | Bus policy and activation for `dev.enzim.ServerSystem1`: only root and `enzimos-server` may call it. `dev.enzim.ServerSandboxes1` takes calls only from root |
| `sysusers/`, `tmpfiles/` | The `enzimos-server` account, the `enzimos-console` group and `/run/enzimos-server-console` |
| `firewalld/` | The `enzimos-server` zone (dashboard, mDNS, DHCPv6) and the `enzimos-server-web` service (TCP 443 and 80), for an administrator who turns firewalld on: it is off by default, and features keep themselves off the network where they must |
| `update/` | The archive key as pacman and update-channel keyring; `make-channel` lays out a release for `iso/sign channel` |
| `policy/` | Journal limits, service presets, mDNS left to avahi (systemd-resolved's turned off) and masked LVM auto-activation and mdadm incremental assembly rules (Smart pools inspect their members before assembling arrays); `enzimos-server-firewall-zone.service` makes the server zone the firewall default once |
| `etc/server.toml` | `/etc/enzimos-server/server.toml`, the administrator's settings (all commented defaults) |
| `zfs/PKGBUILD` | `enzimos-zfs` (OpenZFS userland, `provides=zfs-utils`) and `enzimos-driver-zfs` (the module for one exact Arch `linux` release) |
| `storage-tools/` | `enzimos-mergerfs` and `enzimos-snapraid`, for adopted Unraid arrays |
| `firecracker/` | `enzimos-firecracker`, the programs sandboxes run in |
| `networkmanager/` | Keeps NetworkManager away from the sandboxes' interfaces |
| `sandbox/` | The Ubuntu image sandboxes start from. Not part of a package: a server downloads it when sandboxes are turned on |

## mergerfs and SnapRAID

An adopted Unraid array keeps its data disks as they are and merges them with
mergerfs; SnapRAID can then keep parity on the old parity disk. Arch does not
ship either, so the server builds both from their upstream releases:

```sh
packaging/storage-tools/build . storage-tools-out/
```

## Firecracker

Sandboxes run in Firecracker, repackaged from the project's own release:

```sh
packaging/firecracker/build . firecracker-out/
```

Arch's package isn't used. It is built against glibc, and Firecracker's build
then puts in a system-call filter that allows everything; only the project's
static build has the real one. `arch/test-install` checks that the programs
are static.

`firecracker/PKGBUILD` pins the version and the checksum of the release.
Arch's updates don't cover it, so whoever releases the server follows
[Firecracker's releases](https://github.com/firecracker-microvm/firecracker/releases)
and [security advisories](https://github.com/firecracker-microvm/firecracker/security/advisories):
for a new version, change `pkgver` and `sha256sums`, build and publish the
package.

## Sandbox image

Sandboxes share one read-only Ubuntu image and its kernel. Docker is all the
build needs:

```sh
packaging/sandbox/build . sandbox-out/
```

`sandbox/versions` pins everything that goes in: the base image by digest,
Ubuntu's packages to one moment of its snapshot archive, Node.js and rustup by
checksum. To update the image, change that file, build again and copy the new
`image.json` over `sandbox/image.json`. It goes into the server package and
names the version, its size and the digests, so publish `image.squashfs` and
`vmlinux` at its `url` before that package. Servers download them when
sandboxes are on and refuse anything that differs. Never change a published
version, and keep old ones as long as servers may still have the package that
names them. The image
holds no keys and no machine ID; each sandbox gets its own on its disk, which
`sandbox/init` lays over the image.

## ZFS

Arch does not ship ZFS, so the server builds OpenZFS itself, from the signed
upstream release, against the current Arch `linux` kernel:

```sh
packaging/zfs/build . zfs-out/
```

`enzimos-driver-zfs` depends on the exact `linux` it was built for, so
pacman refuses a kernel update until the matching module is published with
it. `enzimos-zfs` depends on `ZFS-MODULE=<version>`, which every module build
of the same OpenZFS release provides. The preset enables
`zfs-import-cache.service` and disables `zfs-import-scan.service`: at boot ZFS
imports only the pools this server created (they are in its cache file),
never a pool from another system that happens to be connected.

Build the server packages, including the [Smart VFS module](samba/README.md),
with the Arch builder image described in `arch/build` and Docker access to
`archlinux:base`. Use a fresh output directory.

```sh
packaging/arch/build . out/
```

The build pins **samba and smbclient to 2:4.25.3-1**. It downloads both
packages and their Arch signatures from the Arch Linux Archive, verifies
them and builds the matching VFS module in a disposable container. No
preconfigured Samba tree or local package cache is required. Keep the two
`.pkg.tar.zst.sig` files with the packages when staging `out/` for
`arch/test-install`, `iso/build repo` and `update/make-channel`. The ISO and
channel repositories carry the stock packages with their original Arch
signatures so a newer mirror version cannot replace the pinned ABI.

`/run/enzimos-server-console` is readable only by the API account and the
`enzimos-console` group. The API copies its CA certificate there and, until
the first administrator exists, the setup code, so the local console can show
them while no network client can read them.

## Local console

`enzimos-server-console.service` opens a logind session on tty1 as
`enzimos-console` and runs `console/enzimos-server-console-session`: the
dashboard full screen in `cage` with `enzimos-server-kiosk` (WPE WebKit) when a
display works, otherwise `enzimos-server-tty`, a text screen with the
addresses, a QR code, the setup code and the CA fingerprint. The kiosk shows
only the local origin and accepts only certificates the server's CA issued.
Nothing it stores survives a restart.

The root-owned tty2 menu is separate. Ctrl+Alt+F2 at the server keyboard
opens it, Ctrl+Alt+F1 returns to the dashboard. Without Ctrl, the graphical
console keeps the keys to itself. Anyone with physical console access can use
the menu. It does two things:

- **A new password for an administrator.** The menu asks the API over
  `/run/enzimos-server-local/way-back.sock`, which answers only a root process
  of `enzimos-server-full-access.service`. The API makes a one-time password,
  keeps only its hash in memory, and tells the administrators. It works once
  and for 30 minutes, and ends when another one is made or the API restarts.
  Signing in with it leads to choosing an own password. Until then nothing
  changes.
- **Full access:** enroll, rotate or disable the server authenticator. This
  works without the API, and its QR code never goes to the console exchange
  directory.

Check the installed packages in a fresh container:

```sh
packaging/arch/test-install out/ zfs-out/
```

## Installer image

`iso/build` and `iso/sign` make the installer ISO in five steps. The two
signing steps need private keys, so they run on the machine that holds them,
in a container without network; the others see public keys only:

```sh
packaging/iso/build repo PACKAGE_DIR REPO_DIR                  # resolve and download
packaging/iso/sign repo REPO_DIR GNUPG_HOME KEY_ID SB_KEY SB_CERT [PASSPHRASE_FILE]
packaging/iso/build image REPO_DIR PUBLIC_KEY SHIM_DIR STAGE_DIR   # live system, unsigned boot files
packaging/iso/sign boot STAGE_DIR SHIM_DIR SB_KEY SB_CERT
packaging/iso/build assemble STAGE_DIR OUTPUT_DIR              # the UEFI-only ISO
```

- `PACKAGE_DIR` holds the packages from `arch/build` and the ZFS packages
  built for the current `linux`. The repository step checks Arch's own
  signatures and refuses a ZFS module built for another kernel.
- `sign repo` signs the ZFS kernel modules with the Secure Boot key (a kernel
  in lockdown loads only signed modules), then the server packages and the
  repository database with the pacman key. The image step refuses a
  repository signed by any key other than `PUBLIC_KEY`.
- `SHIM_DIR` holds the reviewed `shimx64.efi.signed` and `mmx64.efi.signed`.
  `sign boot` checks them and signs systemd-boot and the unified kernel image
  (kernel, microcode, initramfs and a command line with
  `lockdown=integrity`).
- For test keys, `build all PACKAGE_DIR OUT_DIR GNUPG_HOME KEY_ID SB_KEY
  SB_CERT SHIM_DIR` runs every step.

The installed system trusts the pacman media key only while it installs: the
installer removes it from the new system's keyring.

## Secure Boot

The medium and the installed server boot the same way: shim, signed for the
Microsoft UEFI CA, starts systemd-boot (as `grubx64.efi`), which starts one
signed unified kernel image with `lockdown=integrity`.

- **The medium** is signed with the media key. With Secure Boot on, its first
  start shows the MOK manager: enroll `ENROLL_THIS_KEY.cer` from the medium.
- **The installed server** gets its own owner key
  (`/etc/enzimos-server/secure-boot`, readable by root only). It signs
  systemd-boot and the kernel image. The installer shows the key's
  fingerprint and puts its certificate on the boot disk as
  `ENROLL_THIS_KEY.cer`, to enroll on the first start.
- **Updates keep it signed.** mkinitcpio builds the initramfs for every
  kernel (`/usr/share/enzimos-server/linux.preset`; it stays on the
  encrypted partition), and its post hook builds and signs the unified kernel
  image with `ukify`. A pacman hook signs systemd-boot again when systemd
  updates it.
- **ZFS** comes signed with the media key, which a server keeps in MokList
  from booting the medium. A server installed with Secure Boot off that turns
  it on later must enroll both certificates.
- Without Secure Boot, the same files boot unchanged.

## Disk encryption

The system partition is LUKS2, with the system and the server's keys on it;
only the ESP (shim, the boot loader, the signed kernel image) is plain.

- **The installer** adds a recovery key, shown once on screen and never
  written down by the server, and, with a TPM, a key the TPM releases to any
  kernel image signed with this server's PCR key (PCR 11, a signed policy
  that `ukify` embeds in each image). Then it wipes the temporary key it
  installed with.
- **The first start** (`enzimos-server-tpm-seal.service`) binds the TPM key
  to the boot chain as well (PCR 7): the installer can't, because shim
  measures the owner certificate, which is enrolled only at that start.
- **Every start after that** unlocks unattended while the boot chain is the
  same and the kernel image is the server's own, including after kernel
  updates. If the boot chain changes (Secure Boot turned on or off, a
  firmware or key-database change), the console asks for the recovery key.
  Then Settings › Boot and disk security binds the TPM to the new boot with
  the recovery key.
- **Without a TPM**, type the recovery key at every start.
- **The console** takes the key as it was shown, with its capitals and dashes.
  The web page takes it in any case, with or without dashes.
- **Settings › Boot and disk security** checks the key against the disk and
  replaces it. The old key works until the new one is confirmed.

Storage pools on other disks are not encrypted by this.
