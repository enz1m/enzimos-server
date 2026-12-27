import { dateLocale, t } from "../i18n";

const shown = (time: number) => new Date(time * 1000).toLocaleString(dateLocale(), { dateStyle: "medium", timeStyle: "short" });

export const olderCopy = (time: number) => t("pool-older-copy-date", { date: shown(time) });

export const lastUsed = (disk: string, time: number | null) => time === null ? disk : t("pool-split-disk", { disk, date: shown(time) });

export function olderState(lastChange: number | null): string {
  return lastChange === null ? t("pool-older-state") : t("pool-older-state-date", { date: shown(lastChange) });
}
