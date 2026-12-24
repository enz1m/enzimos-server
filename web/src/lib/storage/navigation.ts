import { t } from "../i18n";
import { AVAILABLE as SANDBOXES } from "../sandboxes/source";
import type { SidebarGroup } from "../ui";

/**
 * The sidebar. Everyone has the overview, their files, devices and their
 * account; administrators also run apps, storage and the system. Pools come
 * first under storage, since they are where the data lives; disks are a page
 * inside pools.
 */
export function navigation(admin: boolean): SidebarGroup[] {
  if (!admin) {
    return [
      {
        items: [
          { id: "overview", label: t("nav-overview"), icon: "layout-dashboard" },
          { id: "files", label: t("nav-files"), icon: "folder-open" },
          { id: "devices", label: t("nav-devices"), icon: "laptop" },
          { id: "users", label: t("nav-account"), icon: "user" },
        ],
      },
    ];
  }
  return [
    {
      items: [
        { id: "overview", label: t("nav-overview"), icon: "layout-dashboard" },
        { id: "apps", label: t("nav-apps"), icon: "package" },
        { id: "app-store", label: t("apps-store"), icon: "sparkles" },
        { id: "local-ai", label: t("nav-local-ai"), icon: "cpu" },
        { id: "files", label: t("nav-files"), icon: "folder-open" },
        { id: "devices", label: t("nav-devices"), icon: "laptop" },
      ],
    },
    {
      label: t("nav-group-storage"),
      items: [
        { id: "pools", label: t("nav-pools"), icon: "database" },
        { id: "shares", label: t("nav-shares"), icon: "share-2" },
        { id: "snapshots", label: t("nav-snapshots"), icon: "history" },
        { id: "import", label: t("nav-import"), icon: "hard-drive-download" },
      ],
    },
    {
      label: t("nav-group-system"),
      items: [
        { id: "vms", label: t("nav-vms"), icon: "monitor" },
        ...(SANDBOXES ? [{ id: "developer", label: t("nav-developer"), icon: "box" }] : []),
        { id: "network", label: t("nav-network"), icon: "network" },
        { id: "automation", label: t("nav-automation"), icon: "calendar-clock" },
        { id: "servers", label: t("nav-servers"), icon: "server" },
        { id: "users", label: t("nav-users"), icon: "users" },
        { id: "system-devices", label: t("nav-system-devices"), icon: "cpu" },
        { id: "settings", label: t("nav-settings"), icon: "settings" },
      ],
    },
  ];
}

