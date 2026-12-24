import { t } from "../i18n";
import type { DiskEntry } from "./standing";

const REASONS: Partial<Record<DiskEntry["standing"], string>> = {
  missing: "import-not-connected",
  silent: "disk-silent",
  failing: "health-failing",
  attention: "health-attention",
  unknown: "health-unknown",
};

/** Why a disk isn't fine. */
export function diskReason(entry: DiskEntry): string {
  const notes = entry.notes ?? [];
  if (entry.standing === "hot") return [t("disk-too-hot"), ...notes].join(" · ");
  if (entry.standing === "failing" || entry.standing === "attention") return notes.join(" · ") || t(REASONS[entry.standing]!);
  if (entry.standing === "missing" && notes.length) return notes.join(" · ");
  return entry.standing === "good" ? "" : t(REASONS[entry.standing]!);
}
