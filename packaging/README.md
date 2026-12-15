# Packaging

| Path | Installed as |
| --- | --- |
| `arch/PKGBUILD` | Split packages `enzimos-server` (meta), `enzimos-server-api`, `enzimos-server-system`, `enzimos-server-policy` |
| `systemd/` | `enzimos-server-api.service` (unprivileged, hardened), `enzimos-server-system.service` (root, D-Bus activated) |
| `dbus/` | Bus policy and activation for `dev.enzim.ServerSystem1`: only root and `enzimos-server` may call it |
| `sysusers/`, `tmpfiles/` | The `enzimos-server` account, the `enzimos-console` group and `/run/enzimos-server-console` |
| `firewalld/` | The `enzimos-server` zone (dashboard, mDNS, DHCPv6) and the `enzimos-server-web` service (TCP 443 and 80) |
| `policy/` | NetworkManager default zone, journal limits, service presets |

Build the packages in an Arch container:

```sh
packaging/arch/build . out/
```

`/run/enzimos-server-console` is readable only by the API account and the
`enzimos-console` group. The API copies its CA certificate there and, until
the first administrator exists, the setup code, so the local console can show
them while no network client can read them.
