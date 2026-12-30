/** The browser's own time zone, or UTC. */
export function browserTimeZone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  } catch {
    return "UTC";
  }
}

/** The browser's zone as a first choice, or nothing when it only has UTC, as on a server nobody told where it stands. */
export function suggestedTimeZone(own = browserTimeZone()): string {
  return ["UTC", "Etc/UTC", "GMT", "Etc/GMT"].includes(own) ? "" : own;
}

/** Zones the browser knows, for choosing before the server can be asked. */
export function browserTimeZones(): string[] {
  const own = browserTimeZone();
  let zones: string[] = [];
  try {
    zones = (Intl as unknown as { supportedValuesOf?: (key: string) => string[] }).supportedValuesOf?.("timeZone") ?? [];
  } catch {
    zones = [];
  }
  return [...new Set([own, "UTC", ...zones])].sort((a, b) => a.localeCompare(b));
}

export const zoneLabel = (zone: string) => zone.replaceAll("_", " ").replaceAll("/", " / ");
