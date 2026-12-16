/** The browser's own time zone, or UTC. */
export function browserTimeZone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  } catch {
    return "UTC";
  }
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

/** "Europe/Dublin" → "Europe / Dublin". */
export const zoneLabel = (zone: string) => zone.replaceAll("_", " ").replaceAll("/", " / ");
