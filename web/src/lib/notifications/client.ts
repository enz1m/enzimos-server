import { request } from "../api/client";
import type { Notification as LegacyNotification } from "../api/generated/Notification";
import {
  sortNotifications,
  type InboxNotification,
  type NotificationsClient,
  type NotificationsResponse,
  type NotificationsSummary,
  type NotificationSeverity,
  type NotificationStateFilter,
} from "./types";

function isInboxResponse(value: unknown): value is NotificationsResponse {
  return (
    typeof value === "object" &&
    value !== null &&
    Array.isArray((value as NotificationsResponse).items) &&
    typeof (value as NotificationsResponse).unread === "number"
  );
}

function legacyLevelToSeverity(level: LegacyNotification["level"]): NotificationSeverity {
  if (level === "error") return "critical";
  if (level === "warning") return "warning";
  return "info";
}

export function normalizeLegacyNotification(n: LegacyNotification): InboxNotification {
  const iso = new Date(n.at * 1000).toISOString();
  const severity = legacyLevelToSeverity(n.level);
  return {
    id: String(n.id),
    category: "system",
    severity,
    pinned: severity === "critical",
    title: n.title,
    body: n.body,
    source: null,
    action: null,
    created_at: iso,
    updated_at: iso,
    active: true,
    read: n.read,
    dismissed: false,
  };
}

export function normalizeNotificationList(raw: unknown): NotificationsResponse {
  if (isInboxResponse(raw)) {
    return {
      unread: raw.unread,
      items: sortNotifications(raw.items),
    };
  }
  if (Array.isArray(raw)) {
    const items = sortNotifications((raw as LegacyNotification[]).map(normalizeLegacyNotification));
    return {
      unread: items.filter((n) => !n.read && !n.dismissed).length,
      items,
    };
  }
  return { unread: 0, items: [] };
}

export const notificationsApi: NotificationsClient = {
  async list(opts: { state?: NotificationStateFilter; limit?: number } = {}): Promise<NotificationsResponse> {
    const params = new URLSearchParams();
    params.set("state", opts.state ?? "active");
    if (opts.limit !== undefined) params.set("limit", String(opts.limit));
    const raw = await request<unknown>("GET", `/notifications?${params.toString()}`);
    return normalizeNotificationList(raw);
  },

  async summary(): Promise<NotificationsSummary> {
    try {
      return await request<NotificationsSummary>("GET", "/notifications/summary");
    } catch {
      const fallback = await notificationsApi.list({ state: "active", limit: 50 });
      return {
        unread: fallback.unread,
        pinned: fallback.items.filter((n) => n.pinned && !n.dismissed).length,
      };
    }
  },

  async markRead(id: string): Promise<void> {
    await request<void>("POST", `/notifications/${encodeURIComponent(id)}/read`, {});
  },

  async markAllRead(): Promise<void> {
    await request<void>("POST", "/notifications/read-all", {});
  },

  async dismiss(id: string): Promise<void> {
    await request<void>("POST", `/notifications/${encodeURIComponent(id)}/dismiss`, {});
  },
};
