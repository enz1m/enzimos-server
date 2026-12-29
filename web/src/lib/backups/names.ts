import { homeLabel, type Home } from "../storage/homes";
import { t } from "../i18n";
import type { CloudStatus } from "./model";

export function cloudTitle(dest: CloudStatus, homes: Home[] = []): string {
  return dest.label || cloudProviderLabel(dest.plan, homes);
}

export function cloudProviderLabel(plan?: { kind: string; endpoint: string }, homes: Home[] = []): string {
  if (!plan) return "";
  const [, area, disk] = plan.endpoint.match(/^\/srv\/(enzimos-mounts|pools)\/([^/]+)/) ?? [];
  if (plan.kind === "local") return t(area === "pools" ? "backups-place-pool" : "backup-setup-disk", { name: homeLabel(homes, disk ?? "") });
  if (plan.kind === "sftp") return t("backups-over", { name: "SFTP" });
  const name = { gdrive: "Google Drive", onedrive: "OneDrive", dropbox: "Dropbox" }[plan.kind];
  if (name) return name;
  const ep = plan.endpoint.toLowerCase();
  if (ep.includes("backblazeb2") || ep.startsWith("b2:") || ep.includes("b2.")) return "Backblaze B2";
  if (ep.includes("r2.cloudflarestorage")) return "Cloudflare R2";
  if (ep.includes("amazonaws.com") || ep.startsWith("s3:")) return "Amazon S3";
  if (ep.includes("wasabisys")) return "Wasabi";
  return t("backups-over", { name: "S3" });
}

/** Says which names belong to data that a removed app left. */
export const named = <T extends { id: string; name?: string | null; removed?: boolean }>(items: T[]): T[] =>
  items.map((i) => (i.removed ? { ...i, name: t("backups-removed-name", { name: i.name ?? i.id.split(/[:/]/).pop()! }) } : i));

export function appDisplayName(item: string, appNames: Record<string, string>): string {
  const [kind, id] = item.split(":");
  if (kind === "app" || kind === "custom") return appNames[id] ?? appNames[""] ?? id;
  if (kind === "vm") return t("app-backup-vm-settings", { id });
  return id || item;
}
