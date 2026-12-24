import { dateLocale, t } from "../i18n";

const shown = (time: number) => new Date(time * 1000).toLocaleString(dateLocale(), { dateStyle: "medium", timeStyle: "short" });

/** When something was last saved on the connected copy of a pool. */
export const olderCopy = (time: number) => t("pool-older-copy-date", { date: shown(time) });

/** A disk with when it was last used, if that is known. */
export const lastUsed = (disk: string, time: number | null) => time === null ? disk : t("pool-split-disk", { disk, date: shown(time) });

/** That what is left of a mirror may be an older state, with its date once known. */
export function olderState(lastChange: number | null): string {
  return lastChange === null ? t("pool-older-state") : t("pool-older-state-date", { date: shown(lastChange) });
}
