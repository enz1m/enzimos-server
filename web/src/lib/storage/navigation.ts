import { t } from "../i18n";
import type { SidebarGroup } from "../ui";

/** The sidebar groups administrators see below the overview. */
export function adminGroups(): SidebarGroup[] {
  return [
    { items: [{ id: "apps", label: t("nav-apps"), icon: "package" }] },
    {
      label: t("nav-group-storage"),
      items: [
        { id: "disks", label: t("nav-disks"), icon: "hard-drive" },
        { id: "pools", label: t("nav-pools"), icon: "database" },
        { id: "shares", label: t("nav-shares"), icon: "share-2" },
        { id: "snapshots", label: t("nav-snapshots"), icon: "history" },
        { id: "import", label: t("nav-import"), icon: "hard-drive-download" },
      ],
    },
    {
      label: t("nav-group-system"),
      items: [
        { id: "servers", label: t("nav-servers"), icon: "server" },
        { id: "users", label: t("nav-users"), icon: "users" },
        { id: "settings", label: t("nav-settings"), icon: "settings" },
      ],
    },
  ];
}
