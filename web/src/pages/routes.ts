import { AVAILABLE as SANDBOXES } from "../lib/sandboxes/source";

export const pages = {
  setup: () => import("./Setup.svelte"),
  login: () => import("./Login.svelte"),
  "connect-agent": () => import("./ConnectAgent.svelte"),
  overview: () => import("./Overview.svelte"),
  notifications: () => import("./Notifications.svelte"),
  devices: () => import("./Devices.svelte"),
  "local-ai": () => import("./LocalAi.svelte"),
  automation: () => import("./Automation.svelte"),
  network: () => import("./Network.svelte"),
  servers: () => import("./Servers.svelte"),
  files: () => import("./Files.svelte"),
  users: () => import("./Users.svelte"),
  settings: () => import("./Settings.svelte"),
  vms: () => import("./vms/Vms.svelte"),
  developer: () => import("./Developer.svelte"),
  "system-devices": () => import("./vms/SystemDevices.svelte"),
  apps: () => import("./apps/Apps.svelte"),
  pools: () => import("./storage/Pools.svelte"),
  shares: () => import("./storage/Shares.svelte"),
  import: () => import("./storage/Import.svelte"),
  snapshots: () => import("./Backups.svelte"),
};

const PAGE_IDS = [
  "overview",
  "notifications",
  "activity",
  "apps",
  "app-store",
  "local-ai",
  "files",
  "devices",
  "pools",
  "shares",
  "snapshots",
  "import",
  "vms",
  "network",
  "automation",
  "servers",
  "users",
  "system-devices",
  "settings",
  "developer",
] as const;
export type PageId = (typeof PAGE_IDS)[number];

const KNOWN_PAGES = new Set<string>(PAGE_IDS.filter((id) => SANDBOXES || id !== "developer"));
export const hasPage = (id: string) => KNOWN_PAGES.has(id);

export function parseLocation(pathname: string, hash = ""): { page: string; poolTab: string } {
  const clean = pathname.replace(/\/+$/, "") || "/";
  if (clean === "/" || clean === "/index.html") {
    return { page: hash.startsWith("#settings") ? "settings" : "overview", poolTab: "pools" };
  }
  if (clean === "/disks") return { page: "pools", poolTab: "disks" };
  if (clean === "/backups" || clean === "/snapshots") return { page: "snapshots", poolTab: "pools" };
  if (clean.startsWith("/vms/")) {
    const rest = clean.slice(5);
    if (rest && !rest.includes("/")) {
      try {
        return { page: `vm:${decodeURIComponent(rest)}`, poolTab: "pools" };
      } catch {
        return { page: "not-found", poolTab: "pools" };
      }
    }
    return { page: "not-found", poolTab: "pools" };
  }
  const opened = SANDBOXES && clean.match(/^\/developer\/([a-z0-9]{8})$/);
  if (opened) return { page: `sandbox:${opened[1]}`, poolTab: "pools" };
  const slug = clean.slice(1);
  if (KNOWN_PAGES.has(slug)) return { page: slug, poolTab: "pools" };
  return { page: "not-found", poolTab: "pools" };
}

export function routePath(page: string, poolTab = "pools"): string {
  if (page === "overview") return "/";
  if (page === "pools") return poolTab === "disks" ? "/disks" : "/pools";
  if (page === "snapshots" || page === "backups") return "/backups";
  if (page.startsWith("vm:")) return `/vms/${encodeURIComponent(page.slice(3))}`;
  if (page.startsWith("sandbox:")) return `/developer/${page.slice(8)}`;
  return `/${page}`;
}

export function preload(page: string) {
  const key = page.startsWith("vm:") ? "vms"
    : page.startsWith("sandbox:") ? "developer"
    : page === "app-store" ? "apps"
    : page === "backups" ? "snapshots"
    : page === "activity" ? "notifications"
    : page;
  if (Object.hasOwn(pages, key)) {
    // A speculative failure must not interrupt the current page.
    void pages[key as keyof typeof pages]().catch(() => {});
  }
}
