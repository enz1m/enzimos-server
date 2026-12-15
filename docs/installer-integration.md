# Installing enzimOS Server from the enzimOS media

enzimOS Server is installed by the same installer as the desktop. This note
describes the changes needed in the installer, the ISO builder and the release
tooling. Those repositories own the media format, so the changes land there as
reviewed branches.

## What already exists

- The installer answer `ENZIMOS_DESKTOP` accepts `preview` (install the desktop
  overlay) and `none` (no desktop). `ENZIMOS_FLATPAKS=no` skips the offline apps.
- The desktop is an overlay payload, separate from the shared system image, and
  the installer configures it in `desktop_configuration.rs` (greetd, PAM,
  graphical target).
- The media manifest is a strict, versioned contract. The installer admits only
  the fields it knows and verifies every package row against the media signer.

## Proposed changes

### Installer backend (`enzimos-installer`)

1. `ENZIMOS_DESKTOP=server`: no desktop overlay and no Flatpaks, plus a server
   configuration step.
2. A new `server_configuration.rs`, beside `desktop_configuration.rs`, with the
   same receipt and recheck discipline. It:
   - installs the server packages from the medium's offline pool, or verifies
     they are in the image;
   - enables `enzimos-server-api`, `enzimos-server-system` and
     `enzimos-server-console` (the console is the display manager), plus
     firewalld and NetworkManager;
   - sets `graphical.target`;
   - records the result in `server-config.json`.
3. In `erase.rs`, refuse `server` before touching any disk when the medium has
   no server payload. This mirrors the existing check for a missing desktop
   payload.
4. The capacity check counts the server payload, which is small (about 160 MB
   with WPE WebKit).

### Media manifest (`enzimos-build` and the installer)

A new optional manifest field `server`, written by `build_install_iso.py` and
admitted by `media_plan::manifest`:

```json
"server": {"packages": [{"name": "enzimos-server-api", "version": "0.1.0-1",
                          "sha256": "…", "release": "…"}, …],
           "arch_packages": ["cage", "wpewebkit", …]}
```

The rows use the same `Declared` admission as `surface_touch`
(`native_media::image_extras`), so each package is verified by digest and
signature before it is installed. The server packages stay out of the shared
system image, so desktop installs do not carry them.

### Release tooling (`enzimos-arch`)

`tools/build-os-repo` lists the server packages in `SYSTEM` (optional until
the first server release), so they are published to `enzimos-os` with the
rest of the system. `build_iso.py` then picks them up like other optional
components.

### Installer UI (`enzimos-installer-ui`)

- An edition choice near the start (Desktop or Server).
- With Server, the desktop and app steps are hidden, and the final page shows
  the dashboard address and explains that the setup code appears on the
  server's own screen.

## Order of work

1. The release allowlist and a first signed server package release in
   `enzimos-os`.
2. The manifest field in the ISO builder and the installer, behind the server
   answer.
3. The server configuration step and its tests.
4. The installer UI edition step, with a design review.
5. Qualification: install from the media in a KVM VM with data disks attached,
   check that the data disks' raw checksums are unchanged, and check the
   console, the dashboard and the firewall zone after the first boot.

Until then, `packaging/arch/build`, `packaging/arch/test-install` and a
disposable VM image built with `pacstrap` exercise the same packages on a real
boot.
