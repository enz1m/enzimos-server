export type NotificationCategory =
  | "storage"
  | "disks"
  | "backups"
  | "apps"
  | "vms"
  | "network"
  | "security"
  | "updates"
  | "power"
  | "system";

export type NotificationSeverity = "critical" | "warning" | "info";

export type NotificationSourceKind =
  | "pool"
  | "disk"
  | "app"
  | "vm"
  | "backup"
  | "share"
  | "ups"
  | "update";

export type NotificationSource = {
  kind: NotificationSourceKind;
  id: string;
  name: string;
};

export type NotificationAction = {
  label: string;
  route: string;
};

export type InboxNotification = {
  id: string;
  category: NotificationCategory;
  severity: NotificationSeverity;
  pinned: boolean;
  title: string;
  body: string;
  source?: NotificationSource | null;
  action?: NotificationAction | null;
  /** The disk an active notice reports missing. */
  missing_disk?: string | null;
  created_at: string;
  updated_at: string;
  active: boolean;
  read: boolean;
  dismissed: boolean;
};

export type NotificationsResponse = {
  unread: number;
  items: InboxNotification[];
};

export type NotificationsSummary = {
  unread: number;
  pinned: number;
};

export type NotificationStateFilter = "active" | "all";

export type NotificationsClient = {
  list: (opts?: { state?: NotificationStateFilter; limit?: number }) => Promise<NotificationsResponse>;
  summary: () => Promise<NotificationsSummary>;
  markRead: (id: string) => Promise<void>;
  markAllRead: () => Promise<void>;
  dismiss: (id: string) => Promise<void>;
};

export const CATEGORY_ORDER: readonly NotificationCategory[] = [
  "disks",
  "storage",
  "apps",
  "vms",
  "backups",
  "power",
  "security",
  "network",
  "updates",
  "system",
];

export const CATEGORY_ICON: Record<NotificationCategory, string> = {
  disks: "hard-drive",
  storage: "database",
  apps: "package",
  vms: "monitor",
  backups: "history",
  power: "zap",
  security: "shield",
  network: "network",
  updates: "download",
  system: "server",
};

const SEVERITY_RANK: Record<NotificationSeverity, number> = {
  critical: 3,
  warning: 2,
  info: 1,
};

export function sortNotifications(items: readonly InboxNotification[]): InboxNotification[] {
  return [...items].sort((a, b) => {
    if (a.pinned !== b.pinned) return a.pinned ? -1 : 1;
    if (a.pinned && b.pinned && a.severity !== b.severity) {
      return SEVERITY_RANK[b.severity] - SEVERITY_RANK[a.severity];
    }
    const ta = Date.parse(a.created_at) || 0;
    const tb = Date.parse(b.created_at) || 0;
    return tb - ta;
  });
}

export type CategoryGroup = {
  category: NotificationCategory;
  items: InboxNotification[];
  hasPinned: boolean;
  maxSeverity: number;
  unreadCount: number;
};

export function groupByCategory(items: readonly InboxNotification[]): CategoryGroup[] {
  const map = new Map<NotificationCategory, InboxNotification[]>();
  for (const item of sortNotifications(items)) {
    const list = map.get(item.category);
    if (list) list.push(item);
    else map.set(item.category, [item]);
  }
  const groups: CategoryGroup[] = [];
  for (const [category, list] of map.entries()) {
    const hasPinned = list.some((n) => n.pinned && !n.dismissed);
    const maxSeverity = list.reduce((m, n) => Math.max(m, SEVERITY_RANK[n.severity]), 0);
    const unreadCount = list.filter((n) => !n.read && !n.dismissed).length;
    groups.push({ category, items: list, hasPinned, maxSeverity, unreadCount });
  }
  return groups.sort((a, b) => {
    if (a.hasPinned !== b.hasPinned) return a.hasPinned ? -1 : 1;
    if (a.maxSeverity !== b.maxSeverity) return b.maxSeverity - a.maxSeverity;
    return CATEGORY_ORDER.indexOf(a.category) - CATEGORY_ORDER.indexOf(b.category);
  });
}

/** Maps an in-app notification route (e.g. `/storage/pools/tank`) to a dashboard page id. */
export function routeToPage(route: string): string {
  const clean = route.replace(/^\/+/, "").split("?")[0].split("#")[0];
  if (!clean) return "overview";
  const parts = clean.split("/");
  const head = parts[0];
  if (head === "disks") return "disks";
  if (head === "storage") {
    if (parts[1] === "disks") return "disks";
    if (parts[1] === "shares") return "shares";
    if (parts[1] === "snapshots") return "snapshots";
    if (parts[1] === "import") return "import";
    return "pools";
  }
  if (head === "pools") return "pools";
  if (head === "shares") return "shares";
  if (head === "snapshots" || head === "backups") return "snapshots";
  if (head === "apps") return "apps";
  if (head === "vms") return parts[1] ? `vm:${parts[1]}` : "vms";
  if (head === "network") return "network";
  if (head === "users") return "users";
  if (head === "devices") return "devices";
  if (head === "servers") return "servers";
  if (head === "automation") return "automation";
  if (head === "updates" || head === "power" || head === "security" || head === "settings") return "settings";
  if (head === "notifications") return "notifications";
  return "overview";
}

export function parseTimestampSeconds(iso: string): number {
  const ms = Date.parse(iso);
  return Number.isNaN(ms) ? Math.floor(Date.now() / 1000) : Math.floor(ms / 1000);
}

export function createInMemoryNotificationsClient(seed: readonly InboxNotification[]): NotificationsClient {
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
