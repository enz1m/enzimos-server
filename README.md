# enzimOS Server

enzimOS Server is the server edition of enzimOS. It installs from its own
installer image onto one boot disk and leaves every other disk untouched. You
manage it from a web dashboard on your local network, and its own screen shows
the same dashboard full screen. A paired enzimOS desktop backs up to it, opens
its shares in Files, sends AI requests to it and receives its notifications.

**Status: Alpha.** Expect missing features, rough edges and breaking changes.
Nothing here is production-ready yet — always keep a separate backup of
anything you store on it.

## What it does

- **Storage.** Creates Smart Pools (mixed-size drives with Safe, Parity and
  Fast Mirror folders plus optional SSD caching) and ZFS pools, and imports
  existing Unraid, TrueNAS and Proxmox storage read-only first. Shares are
  served over SMB and NFS, with scheduled snapshots and off-site backups.
- **Desktop backups.** Paired desktops back up through their own Backups
  settings. Each desktop has a separate repository that only it can open.
- **Apps.** Installs apps from a signed online catalogue (checked about once a
  day) or an installed local copy, plus custom Docker Compose apps. Images are
  pinned by digest, containers run under policy enforced by the system service,
  and app data is snapshotted before updates. `/etc/enzimos-server/server.toml`
  can turn the online catalogue off.
- **Virtual machines.** Runs KVM/QEMU virtual machines through libvirt with
  web console access, snapshots, and optional USB or GPU passthrough.
- **AI offload.** Paired desktops can send AI requests to models running on
  the server.
- **Updates.** Installs releases from a signed update channel after keeping the
  previous system as a restore point. If an updated system fails to start, the
  server returns to the restore point automatically. Storage pools are never
  rolled back.
- **Pairing and linked servers.** The local console shows a setup code and a
  pairing code. Paired desktops and linked servers pin the server's own
  certificate authority, constrained to the server's local names and private
  addresses.

## Install

Use an x86-64 machine with UEFI, at least 4 GiB of RAM and a boot disk of at least 16 GiB.

Download the [Server installer](https://enzim.dev/download#server),
write it to a USB stick and boot the server from it. The installer asks for the
boot disk, hostname and network, encrypts the system disk, and shows its
recovery key once — write it down. Automatic unlock requires a supported TPM and an
unchanged enrolled boot chain. Otherwise, use the recovery key. Open the address shown on the server's console and
create the first administrator with the setup code.

With Secure Boot enabled, the first boot of
the installer medium and of the installed server opens the MOK manager: choose
"Enroll key from disk" and enroll `ENROLL_THIS_KEY.cer` after checking the
fingerprint shown on the download page or installer screen. See
[packaging/README.md](packaging/README.md#secure-boot).

## Build and test

Requires Linux, Git, a C compiler and linker, pkg-config, the Rust toolchain in `rust-toolchain.toml`, Node.js 26, Go
(for `tools/tailnet` and `tools/netbird`), and `dbus-daemon` and `restic` for
the test suite.

```sh
cargo build --locked --workspace
RESTIC_REQUIRED=1 cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cd web && npm ci && npm run check && npm run build && npm test
```

Run the API locally with the built web UI (for development on loopback):

```sh
cargo run -p enzimos-server-api -- --plain-http --listen 127.0.0.1:8080 --state-dir /tmp/enzimos-server-dev --ui-dir web/dist
```

`cargo test` regenerates the TypeScript API types in
`web/src/lib/api/generated/`. After updating the enzUI pin in
`tools/theme-export/Cargo.toml`, run
`cargo run -p enzimos-server-theme-export` to regenerate
`web/src/lib/theme/tokens.css` and `web/src/lib/icons/generated.ts`.

The component kit in `web/src/lib/ui/` mirrors the enzUI widgets. `web/kit.html`
shows every component (`?theme=light` or `?theme=dark`) and is not installed in
packages.

UI strings live in Fluent catalogues under `web/src/lib/i18n/`.

### Building packages and images

Build the Arch Linux packages (including the Samba VFS module) using Docker and
the builder image in `packaging/arch/Dockerfile`:

```sh
docker build -t enzimos-server-arch:latest packaging/arch
packaging/arch/build . out/
```

See [packaging/README.md](packaging/README.md) for ZFS, storage tools,
installer ISO and update channel builds. Full installer ISO builds also require
companion packages (`enzimos-server-apps`, `enzimos-sandboxes`, and Local AI
packages) whose repositories are not public yet.

## Repository layout

| Path | Contents |
| --- | --- |
| `crates/enzimos-server-api` | Unprivileged HTTPS API and web UI host |
| `crates/enzimos-server-system` | Privileged `dev.enzim.ServerSystem1` D-Bus service (storage, shares, backups, apps, updates) |
| `crates/enzimos-server-protocol` | Shared API types; generates the web UI's TypeScript types |
| `crates/enzimos-server-apps` | App template schema, policy checks and Compose renderer |
| `crates/enzimos-server-vms` | Virtual machine management and libvirt integration |
| `crates/enzimos-server-agents` | Supervised AI agent workspace and egress helpers |
| `crates/enzimos-server-console` | Text fallback console (addresses, QR code, setup code, CA fingerprint) |
| `crates/enzimos-server-installer` | Disk and system installer used on the installer medium |
| `crates/enzimos-pairing` | Six-digit pairing handshake |
| `crates/enzimos-server-client` | Pairing and pinned HTTPS client for linked servers and desktops (`enzimos-server-link`, not public yet) |
| `crates/enzimos-server-cli` | Command-line administration client |
| `console/` | Local full-screen WPE WebKit kiosk and console session launcher |
| `web/` | Web dashboard and installer UI (Svelte and TypeScript) |
| `docs/` | Operational notes for custom apps, networking and VMs |
| `packaging/` | Arch packages, systemd units, ZFS, Samba VFS module, installer ISO and update channel scripts |
| `tools/app-catalog` | Validates, builds and publishes the app catalogue (`enzimos-server-apps`, not public yet) |
| `tools/theme-export` | Exports the enzUI theme tokens and icons for the web UI |
| `tools/tailnet`, `tools/netbird` | Embedded Tailscale and NetBird network helpers |

## Reporting problems and security issues

- **Bugs and feature requests:** open an issue on this repository, or email
  `hello@enzim.dev`.
- **Security vulnerabilities:** do not open a public issue. Report privately
  through GitHub's **Report a vulnerability** button on the Security tab or by
  email to `hello@enzim.dev`. See [SECURITY.md](SECURITY.md) for scope and
  security boundaries, and [CONTRIBUTING.md](CONTRIBUTING.md) for contribution
  guidelines.

## Community

Questions, ideas or something to show? Join the [enzimOS forum](https://forum.enzim.dev).

## Licence

enzimOS Server's own code is licensed under the [MIT licence](LICENSE), with
these separately packaged or bundled components under their own licences:

- **Samba VFS module (`packaging/samba/`):** licensed under **GPL-3.0-or-later**
  and packaged separately as `enzimos-smart-vfs` (loaded by stock `smbd`; it
  communicates with `enzimos-server-system` over a Unix socket and is not linked
  into the MIT binaries). See [SECURITY.md](SECURITY.md#smart-smb-write-acknowledgements)
  for Smart SMB write acknowledgement semantics.
- **Network helpers:** `tools/tailnet` uses Tailscale (`BSD-3-Clause`, see
  [tools/tailnet/LICENSE.tailscale](tools/tailnet/LICENSE.tailscale)) and
  `tools/netbird` uses NetBird (`BSD-3-Clause`, see
  [tools/netbird/LICENSE.netbird](tools/netbird/LICENSE.netbird)).
- **Web UI assets:** noVNC (MPL-2.0), Lucide icons (ISC), Adwaita Sans, Archivo
  and Noto fonts (SIL Open Font License 1.1), and xterm.js (MIT); see
  [web/THIRD_PARTY.md](web/THIRD_PARTY.md).
- **Third-party OS packages:** OpenZFS (`packaging/zfs/`, CDDL-1.0),
  VfioIgdPkg/edk2 (`packaging/igd-rom/`, BSD-2-Clause / BSD-2-Clause-Patent),
  mergerfs (`packaging/storage-tools/mergerfs/`, ISC), and SnapRAID
  (`packaging/storage-tools/snapraid/`, GPL-3.0-or-later). Samba, Docker and
  other base components come from Arch Linux unmodified under their own licences.
