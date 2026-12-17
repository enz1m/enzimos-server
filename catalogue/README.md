# The installed app catalogue

The apps the dashboard's store offers, installed with the server at
`/usr/share/enzimos-server/apps/`. System updates bring new apps and
versions. Each folder is one app:

| File | |
| --- | --- |
| `app.toml` | The template (see `crates/enzimos-server-apps`). Its `id` is the folder's name. |
| `icon.svg` | The project's own logo, at most 64 KiB. |
| `screenshots/NN.webp` | Up to six screenshots, each at most 1 MiB, shown in order. |

The root service checks every template against the app policy when it reads
the catalogue and leaves out any that fail. `cargo test -p
enzimos-server-system` checks this folder the same way.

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
