# The installed app catalogue

The apps the dashboard's store offers, installed with the server at
`/usr/share/enzimos-server-apps/`. System updates bring new apps and
versions. Raise `sequence` with every change. Each folder is one app:

| File | |
| --- | --- |
| `app.toml` | The template (see `crates/enzimos-server-apps`). Its `id` is the folder's name. |
| `icon.svg` | The project's own logo, at most 64 KiB. |
| `screenshots/NN.webp` | Up to six screenshots, each at most 1 MiB, shown in order. |

The root service checks every template against the app policy when it reads
the catalogue. One it can't use is listed as needing a newer server.
`cargo test -p enzimos-server-app-catalog` checks this folder the same way.

A template that uses a key, value, permission, capability or limit that
older servers don't know states a higher `format`, and `FORMAT` in
`crates/enzimos-server-apps/src/catalogue.rs` rises with it.

## Logos and screenshots

The logos and screenshots belong to their projects. They are copied from
each project's own repository, under that repository's licence, to name and
show the app. Open WebUI's screenshot is its welcome screen, captured from
the pinned image.

| App | Logo | Screenshots | Licence |
| --- | --- | --- | --- |
| Audiobookshelf | advplyr/audiobookshelf `client/static/icon.svg` | `images/DemoLibrary.png` | GPL-3.0 |
| Home Assistant | home-assistant/assets `logo/home-assistant-logo.zip` (logomark, colour) | home-assistant/frontend `docs/screenshot.png` | Apache-2.0 |
| Immich | immich-app/immich `design/immich-logo.svg` | `docs/static/img/screenshot-light.webp` | AGPL-3.0 |
| Jellyfin | jellyfin/jellyfin-ux `branding/SVG/icon-transparent.svg` | | CC-BY-SA-4.0 |
| Navidrome | navidrome/navidrome `ui/public/safari-pinned-tab.svg`, in the logo's blue | `.github/screenshots/ss-desktop-player.png` | GPL-3.0 |
| Open WebUI | open-webui/open-webui `static/static/favicon.svg` | captured | Open WebUI License |
| Paperless-ngx | paperless-ngx/paperless-ngx `docs/assets/logo_leaf.svg` | `docs/assets/screenshots/dashboard.png`, `documents-largecards.png` | GPL-3.0 |
| Syncthing | syncthing/syncthing `assets/logo-only.svg` | | MPL-2.0 |
| Tailscale | tailscale/tailscale `client/web/src/assets/icons/tailscale-icon.svg` | | BSD-3-Clause |
| Uptime Kuma | louislam/uptime-kuma `public/icon.svg` | | MIT |
| Vaultwarden | dani-garcia/vaultwarden `resources/vaultwarden-icon.svg` | | AGPL-3.0 |
| Actual Budget | original geometric mark | | MIT |
| AdGuard Home | original geometric mark | | GPL-3.0-only |
| Bazarr | original geometric mark | | GPL-3.0-only |
| Frigate | original geometric mark | | MIT |
| Gitea | original geometric mark | | MIT |
| Gluetun | original geometric mark | | MIT |
| Grafana | original geometric mark | | AGPL-3.0-only |
| Homepage | original geometric mark | | GPL-3.0-only |
| Jellyseerr | original geometric mark | | MIT |
| Kopia | original geometric mark | | Apache-2.0 |
| Linkding | original geometric mark | | MIT |
| Mealie | original geometric mark | | MIT |
| Nextcloud | original geometric mark | | AGPL-3.0-only |
| ntfy | original geometric mark | | Apache-2.0 |
| Pi-hole | original geometric mark | | EUPL-1.2 |
| Plex | original geometric mark | | Proprietary |
| Prometheus | original geometric mark | | Apache-2.0 |
| Prowlarr | original geometric mark | | GPL-3.0-only |
| qBittorrent | original geometric mark | | GPL-2.0-or-later |
| Radarr | original geometric mark | | GPL-3.0-only |
| Scrypted | original geometric mark | | MIT |
| Sonarr | original geometric mark | | GPL-3.0-only |
| Stirling-PDF | original geometric mark | | MIT |

## Maintenance and updates

- Every service image is pinned to an immutable `@sha256:` manifest digest (`policy::pinned_image`).
- **Host networking exception:** `catalogue/tailscale/app.toml` is the sole pre-existing `[network.host]` exception (mesh VPN daemon). Home Assistant uses optional `[network.macvlan]` on `enzimos-lan` (never host networking), and no new catalogue app uses host networking.
- Run `tools/catalogue/check-updates.py` (read-only) to compare pinned digests against upstream OCI registries.
- Routine catalogue refreshes happen monthly; security bumps for credential-holding or network-facing apps happen within 48 hours.
- Every digest bump requires inspecting the OCI image config diff, verifying `cargo test -p enzimos-server-apps -p enzimos-server-system`, reviewing `permissions_diff(old, new)`, and smoke-testing the container healthcheck.

## Project previews

These screenshots show upstream project pages, including setup documentation for headless services. The version identifies the pinned manifest by its digest prefix.

| App | Icon | Preview source | Licence |
| --- | --- | --- | --- |
| SABnzbd | original geometric mark | [Project page](https://sabnzbd.org) | GPL-2.0-or-later |
| Lidarr | original geometric mark | [Project page](https://lidarr.audio) | GPL-3.0-only |
| FreshRSS | original geometric mark | [Project page](https://freshrss.org) | AGPL-3.0-only |
| Calibre-Web | original geometric mark | [Project page](https://github.com/janeczku/calibre-web) | GPL-3.0-only |
| Deluge | original geometric mark | [Project page](https://github.com/deluge-torrent/deluge) | GPL-3.0-or-later |
| Transmission | original geometric mark | [Project page](https://transmissionbt.com) | GPL-2.0-or-later |
| Heimdall | original geometric mark | [Project page](https://heimdall.site) | MIT |
| NZBGet | original geometric mark | [Project page](https://nzbget.com) | GPL-2.0-only |
| Jackett | original geometric mark | [Project page](https://github.com/Jackett/Jackett) | GPL-2.0-only |
| pyLoad | original geometric mark | [Project page](https://github.com/pyload/pyload) | GPL-3.0-only |
| Eclipse Mosquitto | original geometric mark | [Project page](https://mosquitto.org) | EPL-2.0 |
| Zigbee2MQTT | original geometric mark | [Project page](https://www.zigbee2mqtt.io) | GPL-3.0-only |
| Cloudflare Tunnel | original geometric mark | [Project page](https://github.com/cloudflare/cloudflared) | Apache-2.0 |
| Gotify | original geometric mark | [Project page](https://gotify.net) | MIT |
| IT Tools | original geometric mark | [Project page](https://it-tools.tech) | GPL-3.0-only |
| draw.io | original geometric mark | [Project page](https://www.drawio.com) | Apache-2.0 |
| The Lounge | original geometric mark | [Project page](https://thelounge.chat) | MIT |
| Excalidraw | original geometric mark | [Project page](https://excalidraw.com) | MIT |
| Changedetection.io | original geometric mark | [Project page](https://changedetection.io) | Apache-2.0 |
| Distribution Registry | original geometric mark | [Project page](https://distribution.github.io/distribution/) | Apache-2.0 |
