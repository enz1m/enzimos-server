# enzimOS Server

enzimOS Server is the server edition of enzimOS. It installs from its own
installer image onto one boot disk and leaves every other disk untouched. You
run it from a web dashboard on your home network, and its own screen shows the
same dashboard full screen. A paired enzimOS desktop backs up to it, opens its
shares in Files, sends AI requests to it and receives its notifications.

Status: alpha. Expect missing features and breaking changes, and keep another
copy of anything you store on it.

## What it does

- **Storage.** It creates ZFS pools on the disks you choose and imports
  existing Unraid, TrueNAS and Proxmox storage read-only first. Shares are
  served over SMB, and you can schedule snapshots.
- **Desktop backups.** A paired desktop backs up through the desktop's own
  Backups settings. Each desktop has a separate repository that only it can
  open.
- **Apps.** Apps come from a signed online catalogue that the server
  checks about once a day. A copy is installed with the server. Both come
  from [enzimos-server-apps](https://github.com/enz1m/enzimos-server-apps).
  Apps run in Docker under policies the server enforces. Images are pinned by
  digest, and each app's data is snapshotted before it updates.
  `/etc/enzimos-server/server.toml` can turn the online catalogue off.
- **AI offload.** Paired desktops can send AI requests to models that run on
  the server.
- **Updates.** The server installs releases from its signed update channel,
  after keeping the system as it was as a restore point. If the updated
  system does not start, the server returns to the restore point by itself,
  and an administrator can return to it from Settings. Pools are never
  rolled back.
- **Pairing.** The server's console shows a setup code and a pairing code. A
  desktop pins the server's own certificate authority, which may only name
  the server on the local network.
- **Several servers.** An administrator of two servers can link them once.
  Each server's Servers page then shows how every linked server is doing.

## Install

Download the installer image from [enzim.dev](https://enzim.dev) and write it
to a USB stick, then start the server from it. The installer asks for the boot
disk, the hostname and the network, then encrypts the system disk and shows
its recovery key once: write it down. With a TPM, the server unlocks its disk
by itself at every start. Then open the address the console shows and create
the first administrator with the setup code.

The server needs UEFI. With Secure Boot on, the first start of the medium,
and then of the installed server, shows the MOK manager: choose "Enroll key
from disk" and enroll `ENROLL_THIS_KEY.cer`, checking the fingerprint the
download page or the installer shows. See
[packaging/README.md](packaging/README.md#secure-boot).

## Layout

| Path | Contents |
| --- | --- |
| `crates/enzimos-server-api` | HTTPS API and host of the web UI |
| `crates/enzimos-server-system` | Root service `dev.enzim.ServerSystem1` that performs reviewed operations (storage, shares, backups, apps) |
| `crates/enzimos-server-protocol` | API types; the web UI's TypeScript types are generated from them |
| `crates/enzimos-server-apps` | App template schema, policy checks and the compose renderer |
| `crates/enzimos-server-console` | The text console: address, QR code, setup code and certificate fingerprint |
| `crates/enzimos-server-installer` | The installer on the installer image |
| `crates/enzimos-pairing` | The pairing handshake, by a six-digit code |
| `crates/enzimos-server-client` | Pairing with a server and HTTPS pinned to it, for linked servers and for desktops, whose side is [enzimos-server-link](https://github.com/enz1m/enzimos-server-link) |
| `crates/enzimos-server-cli` | Command-line administration |
| `tools/app-catalog` | Checks, builds and publishes the app catalogue kept in [enzimos-server-apps](https://github.com/enz1m/enzimos-server-apps) |
| `tools/theme-export` | Exports the enzUI theme as CSS custom properties |
| `web/` | The web UI (Svelte and TypeScript) |
| `packaging/` | Arch packages, units, the ZFS packages and the installer image; see [packaging/README.md](packaging/README.md) |

## Build and test

Requires Linux, the Rust toolchain in `rust-toolchain.toml`, Node.js 26, and
`dbus-daemon` and `restic` for the tests.

```sh
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cd web && npm ci && npm run check && npm run build
```

The component kit in `web/src/lib/ui/` mirrors the enzUI widgets. `web/kit.html`
shows every component (append `?theme=light` or `?theme=dark`), and
`web/demo.html` shows the real pages with sample data
(`?screen=setup|login|code|overview`). Neither is installed. The demo takes app
logos and screenshots from a checkout of `enzimos-server-apps` beside this
repository, and the build leaves it out without one.

UI strings live in Fluent catalogues under `web/src/lib/i18n/`.

`cargo test` regenerates the TypeScript API types in
`web/src/lib/api/generated/`. After moving the enzUI pin in
`tools/theme-export/Cargo.toml`, run
`cargo run -p enzimos-server-theme-export` to regenerate
`web/src/lib/theme/tokens.css` (including colours enzUI widgets derive at
runtime) and the icons listed in `web/src/lib/icons/names.txt`. CI fails when
either is stale.

Run the API with the built UI:

```sh
cargo run -p enzimos-server-api -- --ui-dir web/dist
```

## Releases and updates

An installed server follows an update channel: a channel file signed with the
archive key names a release number, the server's package repository for that
release, and the dated Arch archive snapshot its other packages come from.
The kernel and the ZFS module for it always change in one transaction. A ZFS
module built for a new `linux` kernel needs a higher `pkgrel` in
`packaging/zfs/PKGBUILD` than the one before, or servers keep the old module.

```sh
packaging/update/make-channel OUT PACKAGE_DIR alpha SEQUENCE YYYY-MM-DD \
  https://archive.archlinux.org/repos/YYYY/MM/DD https://packages.enzim.dev/server
packaging/iso/sign channel OUT GNUPG_HOME KEY_ID SB_KEY SB_CERT
```

`OUT/server` is then uploaded as it is. An installer medium is built from the
same release: pass the signed channel file (as `channel.json`, with
`channel.json.sig`) to `packaging/iso/build repo`, which takes the medium's
Arch packages from the same snapshot.

## Licence

enzimOS Server's own code is under the [MIT licence](LICENSE). The web UI
bundles Lucide icons (ISC) and Adwaita Sans (SIL Open Font License 1.1); see
[web/THIRD_PARTY.md](web/THIRD_PARTY.md). The ZFS packages are built from
unmodified OpenZFS sources, which are under the CDDL-1.0. Samba, Docker and the
other system components come from Arch Linux unmodified, under their own
licences. Apps in the catalogue are third-party software under their own
licences; their logos and screenshots are listed in
[enzimos-server-apps](https://github.com/enz1m/enzimos-server-apps/blob/main/SOURCES.md).

See [CONTRIBUTING.md](CONTRIBUTING.md) to contribute and
[SECURITY.md](SECURITY.md) to report a vulnerability.

### Smart SMB saves

Smart editing uses a separately packaged VFS filter for stock Samba.
The share requests durable handles and synchronous writes. After a
disconnect, reopen as the same authorized user and check the file before
retrying. A save may survive even when its reply is lost. Samba may also
deliver an earlier success after access is revoked. See [the security
policy](SECURITY.md#smart-smb-write-acknowledgements) for the precise
boundary and restart behavior.
