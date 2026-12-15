# Packaging

| Path | Installed as |
| --- | --- |
| `arch/PKGBUILD` | Split packages `enzimos-server` (meta), `enzimos-server-api`, `enzimos-server-system`, `enzimos-server-console`, `enzimos-server-policy` |
| `systemd/` | `enzimos-server-api.service` (unprivileged, hardened), `enzimos-server-system.service` (root, D-Bus activated), `enzimos-server-console.service` (tty1, the display manager) |
| `dbus/` | Bus policy and activation for `dev.enzim.ServerSystem1`: only root and `enzimos-server` may call it |
| `sysusers/`, `tmpfiles/` | The `enzimos-server` account, the `enzimos-console` group and `/run/enzimos-server-console` |
| `firewalld/` | The `enzimos-server` zone (dashboard, mDNS, DHCPv6) and the `enzimos-server-web` service (TCP 443 and 80) |
| `policy/` | Journal limits and service presets; `enzimos-server-firewall-zone.service` makes the server zone the firewall default once |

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
packaging/arch/test-install out/
```
