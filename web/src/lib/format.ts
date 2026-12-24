import { dateLocale, t } from "./i18n";

const UNITS = ["B", "KB", "MB", "GB", "TB", "PB"];
const BINARY_UNITS = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];

/** Binary sizes, as memory is counted: 32 GiB. */
export function binaryBytes(n: number, digits = 1): string {
  let value = n;
  let unit = 0;
  while (value >= 1024 && unit < BINARY_UNITS.length - 1) {
    value /= 1024;
    unit++;
  }
  const shown = unit === 0 || value >= 100 ? Math.round(value).toString() : value.toFixed(digits).replace(/\.0$/, "");
  return `${shown} ${BINARY_UNITS[unit]}`;
}

/** Decimal sizes, as disk makers label them: 4 TB, 512 GB. */
export function bytes(n: number, digits = 1): string {
  let value = n;
  let unit = 0;
  while (value >= 1000 && unit < UNITS.length - 1) {
    value /= 1000;
    unit++;
  }
  const shown = unit === 0 || value >= 100 ? Math.round(value).toString() : value.toFixed(digits).replace(/\.0$/, "");
  return `${shown} ${UNITS[unit]}`;
}

/** A coarse duration: 3 d 4 h, 5 h 12 min, 42 min. */
export function duration(seconds: number): string {
  const d = Math.floor(seconds / 86400);
  const h = Math.floor((seconds % 86400) / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  if (d > 0) return `${d} d ${h} h`;
  if (h > 0) return `${h} h ${m} min`;
  return `${m} min`;
}

export function relativeTime(unixSeconds: number, now = Date.now() / 1000): string {
  const age = Math.max(0, now - unixSeconds);
  const format = new Intl.RelativeTimeFormat(dateLocale(), { numeric: "auto" });
  if (age < 60) return format.format(0, "minute");
  if (age < 3600) return format.format(-Math.floor(age / 60), "minute");
  if (age < 86400) return format.format(-Math.floor(age / 3600), "hour");
  return format.format(-Math.floor(age / 86400), "day");
}

/** When something is about to happen: in 30 minutes, in 2 days. */
export function untilTime(unixSeconds: number, now = Date.now() / 1000): string {
  const left = Math.max(60, unixSeconds - now);
  const format = new Intl.RelativeTimeFormat(dateLocale());
  if (left < 3600) return format.format(Math.round(left / 60), "minute");
  if (left < 86400) return format.format(Math.round(left / 3600), "hour");
  return format.format(Math.round(left / 86400), "day");
}

/** An amount of time in words: 30 minutes, 3 days. */
export function amount(count: number, unit: "minute" | "hour" | "day"): string {
  return new Intl.NumberFormat(dateLocale(), { style: "unit", unit, unitDisplay: "long" }).format(count);
}

/** A `YYYY-MM-DD` date as the reader writes dates: 16 Dec 2026. */
export function day(iso: string): string {
  const date = new Date(`${iso}T12:00:00Z`);
  return Number.isNaN(date.getTime()) ? iso : new Intl.DateTimeFormat(dateLocale(), { dateStyle: "medium" }).format(date);
}

/** How long a server has been running: 4 days, 7 hours. */
export function uptime(seconds: number): string {
  const days = Math.floor(seconds / 86400);
  const hours = Math.floor((seconds % 86400) / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  if (days > 0) return t("uptime-days", { days, hours });
  if (hours > 0) return t("uptime-hours", { hours, minutes });
  return t("uptime-minutes", { minutes });
}
