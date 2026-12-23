import { dateLocale, t } from "../i18n";

/** That what is left of a mirror may be an older state, with its date once known. */
export function olderState(lastChange: number | null): string {
  if (lastChange === null) return t("pool-older-state");
  return t("pool-older-state-date", {
    date: new Date(lastChange * 1000).toLocaleString(dateLocale(), { dateStyle: "medium", timeStyle: "short" }),
  });
}
