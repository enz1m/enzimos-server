import {
  sortNotifications,
  type InboxNotification,
  type NotificationsClient,
} from "./lib/notifications/types";

const nowMs = Date.now();
const minsAgo = (m: number) => new Date(nowMs - m * 60_000).toISOString();
const hoursAgo = (h: number) => new Date(nowMs - h * 3_600_000).toISOString();
const daysAgo = (d: number) => new Date(nowMs - d * 86_400_000).toISOString();

export const initialDemoNotifications: InboxNotification[] = [
  {
    id: "disk-sdc-smart",
    category: "disks",
    severity: "critical",
    pinned: true,
    title: "Disk WDC WD40EFRX (sdc) has 12 bad sectors",
    body: "SMART reports 12 reallocated sectors on /dev/sdc (bay 4). Data is still readable, but sector reallocation is trending upward. Back up critical folders and plan a replacement drive.",
    source: { kind: "disk", id: "wwn-WCC4N5P6", name: "sdc" },
    action: { label: "Inspect disk", route: "/disks" },
    created_at: minsAgo(14),
    updated_at: minsAgo(14),
    active: true,
    read: false,
    dismissed: false,
  },
  {
    id: "app-uptime-kuma-unhealthy",
    category: "apps",
    severity: "critical",
    pinned: true,
    title: "Uptime Kuma is not responding",
    body: "Health check failed 3 consecutive times after container restart (exit code 137 — out of memory). Review container logs or raise its memory limit.",
    source: { kind: "app", id: "uptime-kuma", name: "Uptime Kuma" },
    action: { label: "Open app", route: "/apps" },
    created_at: minsAgo(28),
    updated_at: minsAgo(28),
    active: true,
    read: false,
    dismissed: false,
  },
  {
    id: "storage-vault-locked",
    category: "storage",
    severity: "warning",
    pinned: false,
    title: "Encrypted pool vault is locked",
    body: "Pool vault requires manual unlock after boot before its shares (documents, finance) become available.",
    source: { kind: "pool", id: "vault", name: "vault" },
    action: { label: "Unlock pool", route: "/storage/pools/vault" },
    created_at: hoursAgo(3),
    updated_at: hoursAgo(3),
    active: true,
    read: false,
    dismissed: false,
  },
  {
    id: "backup-b2-completed",
    category: "backups",
    severity: "info",
    pinned: false,
    title: "Cloud backup to Backblaze B2 completed",
    body: "14.2 GB uploaded across 4 datasets (media, photos, documents, appdata) in 18m 42s with zero verification errors.",
    source: { kind: "backup", id: "b2-nightly", name: "Backblaze B2" },
    action: { label: "View snapshots", route: "/snapshots" },
    created_at: hoursAgo(2),
    updated_at: hoursAgo(2),
    active: true,
    read: true,
    dismissed: false,
  },
  {
    id: "updates-0-9-4",
    category: "updates",
    severity: "info",
    pinned: false,
    title: "System update 0.9.4 installed",
    body: "Applied kernel and ZFS maintenance packages cleanly. Next scheduled update check runs tomorrow at 03:00.",
    source: { kind: "update", id: "0.9.4", name: "enzimOS Server 0.9.4" },
    action: { label: "Update settings", route: "/settings" },
    created_at: hoursAgo(2),
    updated_at: hoursAgo(2),
    active: true,
    read: true,
    dismissed: false,
  },
  {
    id: "apps-jellyfin-update",
    category: "apps",
    severity: "info",
    pinned: false,
    title: "Jellyfin 12.4 is available",
    body: "Installed version 12.3 can be updated to 12.4. Review the new UDP port 1900 discovery permission before applying.",
    source: { kind: "app", id: "jellyfin", name: "Jellyfin" },
    action: { label: "Review update", route: "/apps" },
    created_at: hoursAgo(5),
    updated_at: hoursAgo(5),
    active: true,
    read: false,
    dismissed: false,
  },
  {
    id: "security-ssh-key",
    category: "security",
    severity: "warning",
    pinned: false,
    title: "New SSH key added for anna",
    body: "An ed25519 key (SHA256:k9xQ…8mR2) was authorized for administrator access from 192.168.1.24.",
    source: null,
    action: { label: "Review access", route: "/settings" },
    created_at: hoursAgo(9),
    updated_at: hoursAgo(9),
    active: true,
    read: true,
    dismissed: false,
  },
  {
    id: "power-ups-selftest",
    category: "power",
    severity: "info",
    pinned: false,
    title: "APC Back-UPS 900 self-test passed",
    body: "Battery charge is at 100% with an estimated 42 minutes of runtime under the current 62 W load.",
    source: { kind: "ups", id: "apc-900", name: "APC Back-UPS 900" },
    action: { label: "Power settings", route: "/settings" },
    created_at: daysAgo(1),
    updated_at: daysAgo(1),
    active: true,
    read: true,
    dismissed: false,
  },
  {
    id: "vms-ha-backup",
    category: "vms",
    severity: "info",
    pinned: false,
    title: "Scheduled backup started for home-assistant",
    body: "Streaming disk0 snapshot to pool backup (64% complete, 5.8 of 9.0 GB transferred).",
    source: { kind: "vm", id: "home-assistant", name: "home-assistant" },
    action: { label: "Open VM", route: "/vms/home-assistant" },
    created_at: minsAgo(8),
    updated_at: minsAgo(8),
    active: true,
    read: true,
    dismissed: false,
  },
  {
    id: "storage-tank-scrub",
    category: "storage",
    severity: "info",
    pinned: false,
    title: "Monthly scrub of pool tank completed",
    body: "Scanned 4.8 TB across mirror-0 in 1h 30m with 0 checksum errors and 0 bytes repaired.",
    source: { kind: "pool", id: "tank", name: "tank" },
    action: { label: "Manage pools", route: "/storage/pools/tank" },
    created_at: daysAgo(9),
    updated_at: daysAgo(9),
    active: false,
    read: true,
    dismissed: true,
  },
];

export function createDemoNotificationsClient(
  seed: InboxNotification[] = initialDemoNotifications,
): NotificationsClient {
  let items = seed.map((n) => ({ ...n }));

  return {
    async list(opts = {}) {
      const state = opts.state ?? "active";
      const filtered = state === "all" ? items : items.filter((n) => !n.dismissed);
      const sorted = sortNotifications(filtered);
      const limited = opts.limit !== undefined ? sorted.slice(0, opts.limit) : sorted;
      return {
        unread: items.filter((n) => !n.read && !n.dismissed).length,
        items: limited.map((n) => ({ ...n })),
      };
    },

    async summary() {
      const active = items.filter((n) => !n.dismissed);
      return {
        unread: active.filter((n) => !n.read).length,
        pinned: active.filter((n) => n.pinned).length,
      };
    },

    async markRead(id: string) {
      items = items.map((n) => (n.id === id ? { ...n, read: true } : n));
    },

    async markAllRead() {
      items = items.map((n) => (n.dismissed ? n : { ...n, read: true }));
    },

    async dismiss(id: string) {
      items = items.map((n) => (n.id === id ? { ...n, dismissed: true, read: true } : n));
    },
  };
}
