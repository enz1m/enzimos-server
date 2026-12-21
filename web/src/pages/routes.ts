export const pages = {
  setup: () => import("./Setup.svelte"),
  login: () => import("./Login.svelte"),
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
  "system-devices": () => import("./vms/SystemDevices.svelte"),
  apps: () => import("./apps/Apps.svelte"),
  pools: () => import("./storage/Pools.svelte"),
  shares: () => import("./storage/Shares.svelte"),
  import: () => import("./storage/Import.svelte"),
  snapshots: () => import("./Backups.svelte"),
};

export function preload(page: string) {
  const key = page.startsWith("vm:") ? "vms"
    : page === "app-store" ? "apps"
    : page === "backups" ? "snapshots"
    : page;
  if (Object.hasOwn(pages, key)) {
    // A speculative failure must not interrupt the current page.
    void pages[key as keyof typeof pages]().catch(() => {});
  }
}
