# Network

The server's network is managed with NetworkManager. The dashboard's
**Network** page changes addresses, DNS, IPv6 and the MTU of each interface,
makes bonds and VLANs, and shares the wired connection with VMs and apps
through a bridge.

## Changes that undo themselves

Every change goes through the `network-change` operation and runs inside a
NetworkManager checkpoint covering all devices. The change waits up to two
minutes for the dashboard to keep it:

- `POST /api/v1/network/confirm` keeps it. The browser can only send this if
  it still reaches the server after the change.
- `POST /api/v1/network/undo` puts the old settings back at once.
- With neither, NetworkManager restores the old settings by itself, deletes
  connections the change added and disconnects devices it brought up.

Only one change waits at a time; planning another while one waits is refused
with `network-pending`. `GET /api/v1/network` reports the waiting change as
`pending: {what, revertAt}`.

`network-change` parameters, by `change`:

| `change` | Parameters |
| --- | --- |
| `address` | `interface`; `ipv4: {method: auto \| manual, address: "A.B.C.D/P", gateway, dns: [..]}`; `ipv6: {method: auto \| manual \| off, address, gateway}`; optional `mtu` (1280–9000, 0 for automatic) on wired interfaces and bonds |
| `bond` | `name` (`bond0`, …), `mode` (`active-backup`, `802.3ad`, `balance-alb`), `members` (two or more free wired interfaces). The bond takes the address settings of the member that carried the default route |
| `vlan` | `parent`, `id` (1–4094), `ipv4`, `ipv6` as for `address`. The interface is `PARENT.ID`, or `vlanID` when that is longer than 15 bytes |
| `lan-bridge` | none: shares the wired connection that carries the default route |
| `remove` | `interface`: a bond, VLAN or bridge this server made. Member interfaces get their own connections back |

## The LAN bridge

Turning on **Share the network connection with VMs and apps** creates the
bridge `enzimos-lan`:

- The wired connection (or bond) carrying the default route becomes its port.
- Its address settings move onto the bridge.
- The bridge takes the port's MAC address, so the router keeps handing out
  the same address.

The server adds `DOCKER-USER -m physdev --physdev-is-bridged -j ACCEPT` when
Docker is running, the same idempotent rule the VM manager adds, so frames
crossing the bridge get past Docker's forwarding policy.

## Bridges for VMs and apps

`GET /api/v1/network/bridges` (administrators) lists the bridges VMs and apps
can attach to:

```json
[
  {
    "name": "enzimos-lan",
    "ports": ["enp1s0"],
    "addresses": ["192.168.1.20/24", "fd00::20/64"],
    "purpose": "lan",
    "managed": true
  }
]
```

- `purpose` is `lan` for `enzimos-lan`, `vlan` for a bridge whose port is a
  VLAN, and `other` for anything else.
- `managed` is true for bridges this server made.
- Docker's and libvirt's own bridges (`docker0`, `br-…`, `virbr…`) are not
  listed.
