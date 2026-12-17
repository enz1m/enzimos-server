// Sample system updates for design review pages.
import type { UpdateStatus } from "./lib/api/generated/UpdateStatus";

const now = Math.floor(Date.now() / 1000);

export const updates: UpdateStatus = {
  supported: true,
  checking: false,
  kernel: "6.18.68-1-lts",
  installed: { channel: "alpha", sequence: 1, released: "2030-03-01" },
  lastCheck: {
    at: now - 300,
    release: { channel: "alpha", sequence: 2, released: "2030-03-15" },
    summary: "A newer long-term kernel and ZFS module, and fixes for the dashboard.",
    changes: [
      { name: "enzimos-driver-zfs", from: "2.4.5-1", to: "2.4.5-2" },
      { name: "enzimos-server", from: "0.1.0-1", to: "0.1.1-1" },
      { name: "enzimos-server-api", from: "0.1.0-1", to: "0.1.1-1" },
      { name: "linux-lts", from: "6.18.68-1", to: "6.18.68-2" },
    ],
  },
  restorePoint: undefined,
  schedule: { enabled: true, time: "03:30" },
  source: { url: "https://packages.enzim.dev/server/channel/alpha.json", custom: false },
};

export const upToDate: UpdateStatus = {
  ...updates,
  restorePoint: { createdAt: now - 2 * 86400, before: { channel: "alpha", sequence: 1, released: "2030-03-01" } },
  installed: { channel: "alpha", sequence: 2, released: "2030-03-15" },
  lastCheck: { at: now - 300, release: { channel: "alpha", sequence: 2, released: "2030-03-15" }, summary: "", changes: [] },
  schedule: { enabled: false, time: "03:30" },
};

export const unsupported: UpdateStatus = { ...upToDate, supported: false, restorePoint: undefined };

export const updatePlan = {
  sequence: 2,
  released: "2030-03-15",
  summary: "A newer long-term kernel and ZFS module, and fixes for the dashboard.",
  changes: updates.lastCheck!.changes,
  apps: ["immich", "jellyfin"],
  restart: true,
  replacesRestorePoint: true,
};

export const rollbackPlan = {
  restorePoint: { createdAt: now - 3600, before: { channel: "alpha", sequence: 1, released: "2030-03-01" } },
  current: { channel: "alpha", sequence: 2, released: "2030-03-15" },
  apps: ["immich", "jellyfin"],
  restart: true,
};
