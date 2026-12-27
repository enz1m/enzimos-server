import { request } from "../api/client";
import { t } from "../i18n";
import { activityLabel } from "./telemetry";

export type ActivityEntry = {
  at: number;
  actor: string | null;
  action: string;
  outcome: string;
  agent?: string | null;
  detail?: string | null;
};

export const loadActivity = (limit: number) => request<ActivityEntry[]>("GET", `/activity?limit=${limit}`);

export function activityTitle(entry: ActivityEntry): string {
  const { key, ok } = activityLabel(entry);
  const [, did, name] = entry.detail?.match(/^(start|stop|restart|shutdown|pause|resume|change|update|snapshot|make|delete) (.+)$/) ?? [];
  const action = did ? t(`overview-activity-did-${did}`, { name }) : t(key);
  if (ok || key.endsWith("sign-in-failed")) return action;
  const outcome = entry.agent && ["refused", "cancelled", "unknown"].includes(entry.outcome) ? entry.outcome : "failed";
  return t(`overview-activity-action-${outcome}`, { action });
}

export function activityIcon(entry: ActivityEntry): string {
  if (!activityLabel(entry).ok) return "triangle-alert";
  return entry.agent ? "sparkles" : "history";
}
