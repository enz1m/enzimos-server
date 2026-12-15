# Installing enzimOS Server from its own ISO

enzimOS Server ships on its own installer ISO. The desktop ISO and its
installer get no server option, and the two never share media. The server
ISO reuses the installer crates and the `enzimos-build` code, so disk
handling, verification and boot setup are the same well-tested code; what it
installs and the questions it asks are its own. This note describes the work,
planned for milestone 5 (chunk 26).

## What can be reused

- The installer backend crates: the disk plan with its retained identities,
  erasing only the selected boot disk, extracting the shared system image,
  boot entries and the encrypted root. A server install uses them unchanged.
- The media verification: the manifest is a strict, versioned contract, and
  every package row is checked against the media signer before installation.
- `enzimos-build`'s image pipeline: verified package inputs, the shared
  system image, signing and ISO assembly.

## What is new

### A server profile in `enzimos-build`

A `server` profile builds `enzimos-server-<version>.iso`:

- the shared system image, with no desktop overlay and no offline Flatpaks;
- the server packages (`enzimos-server` and its split packages,
  `enzimos-zfs` and `enzimos-driver-zfs` for the image's exact `linux-lts`)
  and their Arch dependencies (`cage`, `wpewebkit`, `samba`, ...);
- a server media manifest. It reuses the manifest schema with a `server`
  payload section and its own media kind, so the desktop installer refuses
  server media and the server installer refuses desktop media.

The ISO builder checks the ZFS module against the image's kernel and refuses
to build if they differ.

### A server installer flow

A server installer (`enzimos-server-installer`, from the installer crates)
asks only what a server needs:

1. The boot disk. Every other disk is listed by model and serial, marked
   "left untouched", and the plan refuses to touch it. Disks the inventory
   recognises (Unraid, TrueNAS, Proxmox) say so, as a reassurance that
   they can be imported read-only after installation.
2. Hostname, and the network (DHCP or a static address).
3. Boot drive, or (beta) the USB image mode.

It then installs the server packages from the medium, enables the server's
units (the API, the root service, the console as the display manager,
firewalld, NetworkManager), sets `graphical.target`, and records the result
in its receipt. The first administrator is created later, on the dashboard,
with the setup code the console shows.

### Release tooling (`enzimos-arch`)

The server packages and the ZFS packages are published to `enzimos-os` with
the rest of the system. A kernel update and its rebuilt ZFS module are
published in the same snapshot; `enzimos-driver-zfs` depends on the exact
kernel, so pacman refuses a kernel that arrives alone.

## Order of work

1. Publish the server and ZFS packages in `enzimos-os`.
2. The `server` profile and the server media manifest in `enzimos-build`.
3. The server installer flow and its tests, on branches with signed merges,
   after the installer's own suites pass; a design review of its screens.
4. Qualification: install from the server ISO in a KVM VM with data disks
   attached, check that the data disks' raw checksums are unchanged, and check
   the console, the dashboard and the firewall zone after the first boot.
   Check that the desktop ISO is byte-for-byte unaffected by the server
   profile and that each installer refuses the other's media.

Until then, `packaging/arch/build`, `packaging/arch/test-install` and a
disposable VM image built with `pacstrap` exercise the same packages on a real
boot.
