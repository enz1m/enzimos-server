# Packaging

| Path | Installed as |
| --- | --- |
| `arch/PKGBUILD` | Split packages `enzimos-server` (meta), `enzimos-server-api`, `enzimos-server-system`, `enzimos-server-console`, `enzimos-server-policy` |
| `systemd/` | `enzimos-server-api.service` (unprivileged, hardened), `enzimos-server-system.service` (root, D-Bus activated), `enzimos-server-console.service` (tty1, the display manager) |
| `dbus/` | Bus policy and activation for `dev.enzim.ServerSystem1`: only root and `enzimos-server` may call it |
| `sysusers/`, `tmpfiles/` | The `enzimos-server` account, the `enzimos-console` group and `/run/enzimos-server-console` |
| `firewalld/` | The `enzimos-server` zone (dashboard, mDNS, DHCPv6) and the `enzimos-server-web` service (TCP 443 and 80) |
| `policy/` | Journal limits and service presets; `enzimos-server-firewall-zone.service` makes the server zone the firewall default once |
| `etc/server.toml` | `/etc/enzimos-server/server.toml`, the administrator's settings (all commented defaults) |
| `zfs/PKGBUILD` | `enzimos-zfs` (OpenZFS userland, `provides=zfs-utils`) and `enzimos-driver-zfs` (the module for one exact `linux-lts` release) |

## ZFS

Arch does not ship ZFS, so the server builds OpenZFS itself, from the signed
upstream release, against the current `linux-lts`:

```sh
packaging/zfs/build . zfs-out/
```

`enzimos-driver-zfs` depends on the exact `linux-lts` it was built for, so
pacman refuses a kernel update until the matching module is published with
it. `enzimos-zfs` depends on `ZFS-MODULE=<version>`, which every module build
of the same OpenZFS release provides. The preset enables
`zfs-import-cache.service` and disables `zfs-import-scan.service`: at boot ZFS
imports only the pools this server created (they are in its cache file),
never a pool from another system that happens to be connected.

Build the packages in an Arch container:

```sh
packaging/arch/build . out/
```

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

Check the installed packages in a fresh container:

```sh
packaging/arch/test-install out/ zfs-out/
```

## Installer image

`iso/build` makes the installer ISO in three steps. Only the middle step needs
the private media key, so it can run on the machine that holds the key:

```sh
packaging/iso/build repo PACKAGE_DIR REPO_DIR            # resolve and download, no keys
GNUPGHOME=… packaging/iso/sign-repo REPO_DIR KEY_ID      # sign the server packages and the database
packaging/iso/build image REPO_DIR PUBLIC_KEY OUT_DIR    # assemble the ISO with the public key only
```

`PACKAGE_DIR` holds the packages from `arch/build` and the ZFS packages built
for the current `linux-lts`. The repository step checks Arch's own signatures
and refuses a ZFS module built for another kernel. The image step refuses a
repository signed by any key other than `PUBLIC_KEY`. For a test key,
`packaging/iso/build all PACKAGE_DIR OUT_DIR GNUPG_HOME KEY_ID` runs all three.

The installed system trusts the media key only while it installs: the
installer removes it from the new system's keyring.
