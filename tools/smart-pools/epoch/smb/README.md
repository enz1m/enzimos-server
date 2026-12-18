# Samba writer cut regression

Run only through the locked M0 Dell runner on fresh guests. Use the same
base as the parent fixture, with Samba 4.25.3 and the dev service built
with m0-guest. Stage three files under the runner's m3/wire area.

* enzimos-server-system from that build
* libsmbd-base-private-samba.so from the matching Arch Samba source after
  applying packaging/samba/apply.py, with its private dependencies resolved
  from /usr/lib/samba
* discovery.tar containing the signed image repository packages for wsdd,
  nftables, libnftnl, libmnl and jansson as individual .pkg.tar.zst files

Place m3wire.py and m3wire.sh next to m3epoch.sh in guest, and the probe
in dell/probes. Run TIMEOUT=950 bash run-probe.sh M1-M3WireEpoch.
Never replace the host's Samba library. The probe installs it only after
the guest checks pass. The minimal guest has no external network.

The service initializes the ACL and opens the writer epoch. Two real Samba
accounts create, overwrite, rename and delete. The read-only account reads
the exact payload and must be denied a write. The second editor writes a
fresh witness through SMB. Preserve the client digest in the harness, cut
the guest before incident persistence and repeat with a failed marker.
The parent verification checks the cold read-only interval and scrub.
This is a guest reset test with matching returning replicas. It makes no
claim about sudden loss of physical drive power or the shipping image.
