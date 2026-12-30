import type { AssistantLink } from "../api/generated/AssistantLink";
import type { AssistantPage } from "../api/generated/AssistantPage";
import { hasPage, type PageId } from "../../pages/routes";
import { t } from "../i18n";
import type { SettingsTab } from "../settings/settings";

type Place = { page: PageId; label: string; icon: string; tab?: SettingsTab; view?: "deleted" | "snapshots" };

const PLACES: Record<AssistantPage, Place> = {
  app: { page: "apps", label: "nav-apps", icon: "package" },
  apps: { page: "apps", label: "nav-apps", icon: "package" },
  appStore: { page: "app-store", label: "apps-store", icon: "sparkles" },
  backups: { page: "snapshots", label: "nav-snapshots", icon: "history" },
  developer: { page: "developer", label: "nav-developer", icon: "box" },
  devices: { page: "devices", label: "nav-devices", icon: "laptop" },
  files: { page: "files", label: "nav-files", icon: "folder-open" },
  filesDeleted: { page: "files", label: "files-recent", icon: "trash-2", view: "deleted" },
  filesSnapshots: { page: "files", label: "files-snapshots", icon: "history", view: "snapshots" },
  import: { page: "import", label: "nav-import", icon: "hard-drive-download" },
  localAi: { page: "local-ai", label: "nav-local-ai", icon: "cpu" },
  pool: { page: "pools", label: "nav-pools", icon: "database" },
  pools: { page: "pools", label: "nav-pools", icon: "database" },
  settingsAgents: { page: "settings", label: "settings-tab-agents", icon: "settings", tab: "agents" },
  settingsBackup: { page: "settings", label: "settings-tab-backup", icon: "settings", tab: "backup" },
  settingsSystem: { page: "settings", label: "settings-tab-system", icon: "settings", tab: "system" },
  shares: { page: "shares", label: "nav-shares", icon: "share-2" },
  users: { page: "users", label: "nav-users", icon: "users" },
  vms: { page: "vms", label: "nav-vms", icon: "monitor" },
};

export const linkShown = (link: AssistantLink) => hasPage(PLACES[link.page]?.page);
export const linkIcon = (link: AssistantLink) => PLACES[link.page].icon;

export function linkText({ page, name }: AssistantLink): string {
  const { page: route, label, view } = PLACES[page];
  if (route === "files" && !name) return t("assistant-choose-folder");
  if (view) return t("assistant-open-place", { place: t(label), name: name! });
  return t("assistant-open-page", { page: name ?? t(label) });
}

/** What the dashboard's navigation understands. */
export function linkTarget({ page, target }: AssistantLink): string {
  const { page: route, tab, view } = PLACES[page];
  if (tab) return `settings:${tab}`;
  if (!target) return route;
  if (route === "files") return `files:${view ?? ""}:${target}`;
  return `${page}:${target}`;
}
