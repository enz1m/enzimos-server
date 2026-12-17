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
    { id: "home-assistant", name: "Home Assistant", version: "2026.12.2", summary: "Run your smart home locally, without a cloud", categories: ["home"], license: "Apache-2.0", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Configuration")], hostNetwork: true }) },
    { id: "paperless-ngx", name: "Paperless-ngx", version: "3.6.1", summary: "Scan, file and search your paper documents", categories: ["documents"], license: "GPL-3.0-only", hasIcon: true, manualMigrations: true, permissions: p({ storage: [share("inbox", "rw", "Scans inbox"), data("Archive and search index")], capabilities: ["CHOWN", "DAC_OVERRIDE", "FOWNER", "SETGID", "SETUID"] }) },
    { id: "vaultwarden", name: "Vaultwarden", version: "1.37.5", summary: "Passwords for the whole household, with Bitwarden apps", categories: ["passwords"], license: "AGPL-3.0-only", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Vaults")] }) },
    { id: "open-webui", name: "Open WebUI", version: "main", summary: "Chat with AI models in your browser", categories: ["ai"], license: "BSD-3-Clause", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Conversations and settings")], ai: true }) },
    { id: "navidrome", name: "Navidrome", version: "0.65.0", summary: "Stream your music collection anywhere", categories: ["music"], license: "GPL-3.0-only", hasIcon: true, manualMigrations: false, permissions: p({ storage: [share("music", "ro", "Music folder"), data("Library database")] }) },
    { id: "syncthing", name: "Syncthing", version: "2.2.0", summary: "Keep folders in sync between your devices", categories: ["files"], license: "MPL-2.0", hasIcon: true, manualMigrations: false, permissions: p({ storage: [share("sync", "rw", "Folder to sync"), data("Settings")], lanPorts: ["21027/udp", "22000/tcp", "22000/udp"] }) },
    { id: "audiobookshelf", name: "Audiobookshelf", version: "2.39.0", summary: "Audiobooks and podcasts, with progress synced", categories: ["media"], license: "GPL-3.0-only", hasIcon: true, manualMigrations: false, permissions: p({ storage: [share("books", "ro", "Audiobooks folder"), data("Settings and progress")] }) },
    { id: "uptime-kuma", name: "Uptime Kuma", version: "2", summary: "Know when your websites and devices go down", categories: ["monitoring"], license: "MIT", hasIcon: true, manualMigrations: false, permissions: p({ storage: [data("Monitors and history")] }) },
  ],
  installed: [
    { id: "jellyfin", name: "Jellyfin", version: "12.3", status: "running", webUrl: "https://tower-jellyfin.local", webPort: 8096, plainUrl: "http://tower.local:8096", dataset: "tank/app-jellyfin", gpu: true, storage: [["media", "media"], ["data", "/srv/pools/tank/app-jellyfin/data"]], update: "12.4", updateExpansions: [{ kind: "port", value: "1900/udp" }, { kind: "capability", value: "NET_BIND_SERVICE" }], manualMigrations: false, hasIcon: true },
    { id: "vaultwarden", name: "Vaultwarden", version: "1.37.5", status: "running", webUrl: "https://tower-vaultwarden.local", webPort: 8080, plainUrl: "http://tower.local:8080", dataset: "tank/app-vaultwarden", gpu: false, storage: [], updateExpansions: [], manualMigrations: false, hasIcon: true },
    { id: "uptime-kuma", name: "Uptime Kuma", version: "2", status: "unhealthy", webUrl: "https://tower-uptime-kuma.local", webPort: 3001, plainUrl: "http://tower.local:3001", dataset: "tank/app-uptime-kuma", gpu: false, storage: [], updateExpansions: [], manualMigrations: false, hasIcon: true },
    { id: "immich", name: "Immich", version: "3.4.2", status: "running", webUrl: "https://tower-immich.local", webPort: 2283, plainUrl: "http://tower.local:2283", dataset: "tank/app-immich", gpu: true, storage: [["photos", "photos"]], updateExpansions: [], manualMigrations: true, hasIcon: true },
    { id: "syncthing", name: "Syncthing", version: "2.2.0", status: "stopped", webUrl: "https://tower-syncthing.local", webPort: 8384, plainUrl: "http://tower.local:8384", dataset: "tank/app-syncthing", gpu: false, storage: [["sync", "documents"]], updateExpansions: [], manualMigrations: false, hasIcon: true },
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
