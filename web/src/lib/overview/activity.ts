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

type Change = { target?: string; verb?: string; reason?: string; operation?: string };

export function changeOf(entry: ActivityEntry): Change {
  if (!entry.agent && entry.detail?.startsWith("{")) {
    try { return JSON.parse(entry.detail); } catch { return {}; }
  }
  return {};
}

export function destination(action: string) {
  if (/^apps?-/.test(action)) return "apps";
  if (/^vm-/.test(action)) return "vms";
  if (/^(share|smb)-/.test(action)) return "shares";
  if (/^(pool|dataset|smart|array)-/.test(action)) return "pools";
  if (/^disks?-/.test(action)) return "disks";
  if (/^(snapshot|backup|replication)-/.test(action)) return "snapshots";
  if (/^network-/.test(action)) return "network";
  if (/^(system-|settings-|update-)/.test(action)) return "settings";
  return "";
}

const verbs: Record<string, string> = {
  install: "apps-install", remove: "apps-remove", update: "apps-update",
  create: "dataset-create-confirm", delete: "files-delete", restore: "files-restore",
  rename: "files-rename", backup: "vm-backup-now", configure: "access-edit",
  set: "access-edit", start: "apps-start", stop: "apps-stop", restart: "apps-restart",
  shutdown: "vm-action-shutdown", pause: "vm-action-pause", resume: "vm-action-resume",
  reboot: "vm-action-reboot", "force-off": "vm-action-force-off", reset: "vm-action-reset",
};

export function activityTitle(entry: ActivityEntry): string {
  const { key } = activityLabel(entry);
  const [, did, name] = entry.detail?.match(/^(start|stop|restart|shutdown|pause|resume|change|update|snapshot|make|delete) (.+)$/) ?? [];
  if (did) return t(`overview-activity-did-${did}`, { name });
  const change = changeOf(entry);
  const verb = change.verb || entry.action.split("-").at(-1)!;
  const specific = entry.action === "share-remove" ? "share-remove" :
    entry.action === "backup-run" ? "activity-backup" : Object.hasOwn(verbs, verb) ? verbs[verb] : undefined;
  if (specific || change.target) return [t(specific ?? "activity-general"), change.target].filter(Boolean).join(" ");
  if (entry.outcome === "submitted" || key.endsWith("-settings") || !activityLabel(entry).ok && !key.endsWith("sign-in-failed")) return t("activity-general");
  return t(key);
}

export function activitySubtitle(entry: ActivityEntry): string {
  const section = destination(entry.action);
  if (!section) {
    const person = entry.actor ?? "";
    if (activityLabel(entry).ok) return person;
    return person ? t("overview-activity-action-failed", { action: person }) : t("check-failed");
  }
  const page = t("nav-" + section);
  const outcome = ["refused", "cancelled", "unknown"].includes(entry.outcome) ? entry.outcome : "failed";
  const status = entry.outcome === "submitted" ? t("activity-submitted", { action: page })
    : entry.outcome === "started" ? [page, t("vms-jobs")].join(" · ")
    : activityLabel(entry).ok ? [page, t("done")].join(" · ")
    : t(`overview-activity-action-${outcome}`, { action: page });
  return [status, entry.actor, entry.agent].filter(Boolean).join(" · ");
}

export function activityIcon(entry: ActivityEntry): string {
  if (!activityLabel(entry).ok) return "triangle-alert";
  if (entry.agent) return "sparkles";
  const icons: Record<string, string> = { apps: "box", vms: "monitor", pools: "hard-drive", shares: "folder", snapshots: "archive", disks: "hard-drive" };
  return icons[destination(entry.action)] ?? "history";
}
