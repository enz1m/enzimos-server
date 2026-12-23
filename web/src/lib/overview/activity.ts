import { request } from "../api/client";
import { t } from "../i18n";
import { activityLabel } from "./telemetry";

/** One entry of the server's activity log. */
export type ActivityEntry = {
  at: number;
  actor: string | null;
  action: string;
  outcome: string;
  /** The AI agent it was done by or is about. */
  agent?: string | null;
};

export const loadActivity = (limit: number) => request<ActivityEntry[]>("GET", `/activity?limit=${limit}`);

export function activityTitle(entry: ActivityEntry): string {
  const { key, ok } = activityLabel(entry);
  return ok || key.endsWith("sign-in-failed") ? t(key) : t("overview-activity-action-failed", { action: t(key) });
}

export function activityIcon(entry: ActivityEntry): string {
  if (!activityLabel(entry).ok) return "triangle-alert";
  return entry.agent ? "sparkles" : "history";
}
