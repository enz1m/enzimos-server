// Sample apps for the demo screens.
import type { AppDetails } from "./lib/api/generated/AppDetails";
import type { AppPermissions } from "./lib/api/generated/AppPermissions";
import type { AppsOverview } from "./lib/api/generated/AppsOverview";

const p = (over: Partial<AppPermissions>): AppPermissions => ({ storage: [], gpu: "none", hostNetwork: false, lanPorts: [], capabilities: [], ai: false, ...over });
const data = (label: string) => ({ key: "data", kind: "data", access: "rw", label });
const share = (key: string, access: string, label: string) => ({ key, kind: "share", access, label });

export const apps: AppsOverview = {
  catalogue: [
    { id: "immich", name: "Immich", version: "3.4.2", summary: "Photos and videos from every phone, with search", categories: ["photos"], license: "AGPL-3.0-only", hasIcon: true, manualMigrations: true, permissions: p({ storage: [data("Uploaded photos and database"), share("photos", "ro", "Existing photos folder")], gpu: "optional", ai: true }) },
    { id: "jellyfin", name: "Jellyfin", version: "12.4", summary: "Your films, series and music, on every screen", categories: ["media"], license: "GPL-2.0-only", hasIcon: true, manualMigrations: false, permissions: p({ storage: [share("media", "ro", "Media folder"), data("Library and settings")], gpu: "optional", lanPorts: ["7359/udp"] }) },
    { id: "home-assistant", name: "Home Assistant", version: "2026.12.2", summary: "Run your smart home locally, without a cloud", categories: ["home"], license: "Apache-2.0", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Configuration")], macvlan: true }) },
    { id: "paperless-ngx", name: "Paperless-ngx", version: "3.6.1", summary: "Scan, file and search your paper documents", categories: ["documents"], license: "GPL-3.0-only", hasIcon: true, manualMigrations: true, permissions: p({ storage: [share("inbox", "rw", "Scans inbox"), data("Archive and search index")], capabilities: ["CHOWN", "DAC_OVERRIDE", "FOWNER", "SETGID", "SETUID"] }) },
    { id: "vaultwarden", name: "Vaultwarden", version: "1.37.5", summary: "Passwords for the whole household, with Bitwarden apps", categories: ["passwords"], license: "AGPL-3.0-only", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Vaults")] }) },
    { id: "open-webui", name: "Open WebUI", version: "main", summary: "Chat with AI models in your browser", categories: ["ai"], license: "BSD-3-Clause", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Conversations and settings")], ai: true }) },
    { id: "navidrome", name: "Navidrome", version: "0.65.0", summary: "Stream your music collection anywhere", categories: ["music"], license: "GPL-3.0-only", hasIcon: true, manualMigrations: false, permissions: p({ storage: [share("music", "ro", "Music folder"), data("Library database")] }) },
    { id: "syncthing", name: "Syncthing", version: "2.2.0", summary: "Keep folders in sync between your devices", categories: ["files"], license: "MPL-2.0", hasIcon: true, manualMigrations: false, permissions: p({ storage: [share("sync", "rw", "Folder to sync"), data("Settings")], lanPorts: ["21027/udp", "22000/tcp", "22000/udp"] }) },
    { id: "audiobookshelf", name: "Audiobookshelf", version: "2.39.0", summary: "Audiobooks and podcasts, with progress synced", categories: ["media"], license: "GPL-3.0-only", hasIcon: true, manualMigrations: false, permissions: p({ storage: [share("books", "ro", "Audiobooks folder"), data("Settings and progress")] }) },
    { id: "uptime-kuma", name: "Uptime Kuma", version: "2", summary: "Know when your websites and devices go down", categories: ["monitoring"], license: "MIT", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Monitors and history")] }) },
    { id: "plex", name: "Plex", version: "1.41", summary: "Stream your films, TV shows and music to any device", categories: ["media"], license: "Proprietary", hasIcon: true, manualMigrations: false, permissions: p({ storage: [share("media", "ro", "Media folder"), data("Library and settings")], gpu: "optional", lanPorts: ["32410/udp", "32412/udp", "32413/udp", "32414/udp"], capabilities: ["CHOWN", "DAC_OVERRIDE", "FOWNER", "KILL", "SETGID", "SETUID"] }) },
    { id: "pihole", name: "Pi-hole", version: "2026.02", summary: "Network-wide ad and tracker blocking over DNS", categories: ["network", "security"], license: "EUPL-1.2", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Blocklists and DNS settings")], macvlan: true, lanPorts: ["5354/tcp", "5354/udp"], capabilities: ["CHOWN", "DAC_OVERRIDE", "FOWNER", "KILL", "NET_BIND_SERVICE", "SETGID", "SETUID"] }) },
    { id: "adguard-home", name: "AdGuard Home", version: "0.107", summary: "Privacy-focused DNS server with ad blocking and DoT/DoH", categories: ["network", "security"], license: "GPL-3.0-only", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Filter lists and configuration")], macvlan: true, lanPorts: ["853/tcp"], capabilities: ["DAC_OVERRIDE", "FOWNER", "NET_BIND_SERVICE"] }) },
    { id: "nextcloud", name: "Nextcloud", version: "30", summary: "Self-hosted files, calendars, contacts and collaboration", categories: ["files", "productivity"], license: "AGPL-3.0-only", hasIcon: true, manualMigrations: true, permissions: p({ storage: [share("files", "rw", "Shared files folder"), data("Nextcloud app data and database")], capabilities: ["CHOWN", "DAC_OVERRIDE", "FOWNER", "NET_BIND_SERVICE", "SETGID", "SETUID"] }) },
    { id: "qbittorrent", name: "qBittorrent", version: "5.0", summary: "BitTorrent client with a fast web interface", categories: ["files", "media"], license: "GPL-2.0-or-later", hasIcon: true, manualMigrations: false, permissions: p({ storage: [share("downloads", "rw", "Downloads folder"), data("Settings and torrent state")], lanPorts: ["6881/tcp", "6881/udp"], capabilities: ["CHOWN", "DAC_OVERRIDE", "FOWNER", "KILL", "SETGID", "SETUID"] }) },
    { id: "sonarr", name: "Sonarr", version: "4", summary: "Organise and track your TV series library", categories: ["media"], license: "GPL-3.0-only", hasIcon: true, manualMigrations: false, permissions: p({ storage: [share("downloads", "rw", "Downloads folder"), share("media", "rw", "TV library folder"), data("Database and settings")], capabilities: ["CHOWN", "DAC_OVERRIDE", "FOWNER", "KILL", "SETGID", "SETUID"] }) },
    { id: "radarr", name: "Radarr", version: "5", summary: "Organise and track your movie collection", categories: ["media"], license: "GPL-3.0-only", hasIcon: true, manualMigrations: false, permissions: p({ storage: [share("downloads", "rw", "Downloads folder"), share("media", "rw", "Movies library folder"), data("Database and settings")], capabilities: ["CHOWN", "DAC_OVERRIDE", "FOWNER", "KILL", "SETGID", "SETUID"] }) },
    { id: "prowlarr", name: "Prowlarr", version: "1", summary: "Central indexer manager for Sonarr and Radarr", categories: ["media"], license: "GPL-3.0-only", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Indexer configuration")], capabilities: ["CHOWN", "DAC_OVERRIDE", "FOWNER", "KILL", "SETGID", "SETUID"] }) },
    { id: "bazarr", name: "Bazarr", version: "1.5", summary: "Automatic subtitles for your TV and movie libraries", categories: ["media"], license: "GPL-3.0-only", hasIcon: true, manualMigrations: false, permissions: p({ storage: [share("media", "rw", "Media folder"), data("Subtitle settings and history")], capabilities: ["CHOWN", "DAC_OVERRIDE", "FOWNER", "KILL", "SETGID", "SETUID"] }) },
    { id: "jellyseerr", name: "Jellyseerr", version: "2", summary: "Media discovery and request portal for Jellyfin and Plex", categories: ["media"], license: "MIT", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Requests and settings")] }) },
    { id: "frigate", name: "Frigate", version: "0.15", summary: "Local NVR with real-time AI object detection for IP cameras", categories: ["home", "security"], license: "MIT", hasIcon: true, manualMigrations: false, permissions: p({ storage: [share("recordings", "rw", "Camera recordings"), data("Camera configuration and database")], gpu: "optional", coral: "optional", lanPorts: ["8554/tcp", "8555/tcp", "8555/udp"], capabilities: ["CHOWN", "DAC_OVERRIDE", "FOWNER", "KILL", "SETGID", "SETUID"] }) },
    { id: "grafana", name: "Grafana", version: "11", summary: "Dashboards, metrics and visualisations for your server", categories: ["monitoring"], license: "AGPL-3.0-only", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Dashboards and plugins")] }) },
    { id: "prometheus", name: "Prometheus", version: "3", summary: "Time-series metrics collection and alerting engine", categories: ["monitoring"], license: "Apache-2.0", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Time-series database")] }) },
    { id: "gitea", name: "Gitea", version: "1.22", summary: "Lightweight self-hosted Git forge and issue tracker", categories: ["development"], license: "MIT", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Git repositories and database")], lanPorts: ["2222/tcp"] }) },
    { id: "mealie", name: "Mealie", version: "2", summary: "Self-hosted recipe manager and meal planner", categories: ["productivity", "home"], license: "MIT", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Recipes and database")] }) },
    { id: "actual-budget", name: "Actual Budget", version: "25", summary: "Local-first envelope budgeting with multi-device sync", categories: ["productivity"], license: "MIT", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Budget files")] }) },
    { id: "stirling-pdf", name: "Stirling-PDF", version: "0.44", summary: "Local PDF toolkit for merging, splitting, OCR and signing", categories: ["documents", "productivity"], license: "MIT", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Settings and logs")] }) },
    { id: "ntfy", name: "ntfy", version: "2", summary: "Self-hosted push notifications over HTTP", categories: ["network", "monitoring"], license: "Apache-2.0", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Notification cache and configuration")] }) },
    { id: "linkding", name: "Linkding", version: "1.39", summary: "Minimal, fast self-hosted bookmark manager", categories: ["productivity"], license: "MIT", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Bookmarks database")] }) },
    { id: "homepage", name: "Homepage", version: "1.0", summary: "Fast, customisable start page for your home server", categories: ["home", "monitoring"], license: "GPL-3.0-only", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Dashboard YAML configuration")] }) },
  ],
  catalogueChecking: false,
  newerApps: [],
  installed: [
    { id: "jellyfin", name: "Jellyfin", version: "12.3", status: "running", webUrl: "https://tower-jellyfin.local", webPort: 8096, plainUrl: "http://tower.local:8096", dataset: "tank/app-jellyfin", gpu: true, storage: [["media", "media"], ["data", "/srv/pools/tank/app-jellyfin/data"]], update: "12.4", updateExpansions: [{ kind: "port", value: "1900/udp" }, { kind: "capability", value: "NET_BIND_SERVICE" }], manualMigrations: false, hasIcon: true },
    { id: "vaultwarden", name: "Vaultwarden", version: "1.37.5", status: "running", webUrl: "https://tower-vaultwarden.local", webPort: 8080, plainUrl: "http://tower.local:8080", dataset: "tank/app-vaultwarden", gpu: false, storage: [], updateExpansions: [], manualMigrations: false, hasIcon: true },
    { id: "uptime-kuma", name: "Uptime Kuma", version: "2", status: "unhealthy", webUrl: "https://tower-uptime-kuma.local", webPort: 3001, plainUrl: "http://tower.local:3001", dataset: "tank/app-uptime-kuma", gpu: false, storage: [], updateExpansions: [], manualMigrations: false, hasIcon: true },
    { id: "immich", name: "Immich", version: "3.4.2", status: "running", webUrl: "https://tower-immich.local", webPort: 2283, plainUrl: "http://tower.local:2283", dataset: "tank/app-immich", gpu: true, storage: [["photos", "photos"]], updateExpansions: [], manualMigrations: true, hasIcon: true },
    { id: "syncthing", name: "Syncthing", version: "2.2.0", status: "stopped", webUrl: "https://tower-syncthing.local", webPort: 8384, plainUrl: "http://tower.local:8384", dataset: "tank/app-syncthing", gpu: false, storage: [["sync", "documents"]], updateExpansions: [], manualMigrations: false, hasIcon: true },
  ],
  smartFolders: [
    { value: "smart:5b8f0c1d2e3a4b5c6d7e8f9012345678", name: "Family photos", pool: "home", person: "Anna" },
    { value: "smart:0a1b2c3d4e5f60718293a4b5c6d7e8f9", name: "Films", pool: "home" },
  ],
  plainWebPorts: true,
};

export const immichDetails: AppDetails = {
  id: "immich",
  name: "Immich",
  version: "3.4.2",
  description: "Backs up photos and videos from your phones and shows them in one timeline, with faces, places and search. It can also show an existing photos folder read-only.",
  homepage: "https://immich.app",
  permissions: apps.catalogue[0].permissions,
  webPort: 2283,
  gpuAvailable: true,
  screenshots: 1,
};

export const installPlan = {
  id: "immich",
  name: "Immich",
  version: "3.4.2",
  pool: "tank",
  dataset: "tank/app-immich",
  path: "/srv/pools/tank/app-immich",
  storage: [
    { key: "library", label: "Uploaded photos and database", kind: "data", access: "rw", share: null },
    { key: "photos", label: "Existing photos folder", kind: "share", access: "ro", share: "photos" },
  ],
  gpu: true,
  webPort: 2283,
  webUrl: "https://tower-immich.local",
  lanPorts: [],
  capabilities: [],
  images: [
    "ghcr.io/immich-app/immich-server:v3.4.2@sha256:fc880c1bf665b4aab1e74c15e56ab871225989cd546536e6b77e771869af06bd",
    "ghcr.io/immich-app/immich-machine-learning:v3.4.2@sha256:739405742a79bd7447227c553bb62ed5491aa36acf00bc667af7f9c93b6fae91",
  ],
  hostNetwork: null,
  ai: true,
  stepIds: ["app-dataset", "app-pull", "app-start", "app-health"],
};
