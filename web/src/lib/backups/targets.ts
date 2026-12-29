import { homeOptions, type Home } from "../storage/homes";
import { t } from "../i18n";

export function targetOptions(
  inventory: { targets: string[]; shared?: Record<string, string[]> } | null | undefined,
  homes: Home[],
  keep: string[] = [],
) {
  return homeOptions(homes, inventory?.targets ?? [], keep).map(({ value: target, label }) => ({
    value: target,
    label: target.endsWith("/app-backups")
      ? t("backups-private-folder", { pool: label.split("/")[0] })
      : inventory?.shared?.[target]
        ? t("backups-shared-folder", { folder: label })
        : label,
  }));
}
