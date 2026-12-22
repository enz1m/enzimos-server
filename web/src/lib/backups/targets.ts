import { t } from "../i18n";

/** App backup destinations for a select: the private folders first, shared ones marked. */
export function targetOptions(
  inventory: { targets: string[]; shared?: Record<string, string[]> } | null | undefined,
  name = (target: string) => target,
) {
  return (inventory?.targets ?? []).map((target) => ({
    value: target,
    label: target.endsWith("/app-backups")
      ? t("backups-private-folder", { pool: name(target).split("/")[0] })
      : inventory?.shared?.[target]
        ? t("backups-shared-folder", { folder: name(target) })
        : name(target),
  }));
}
