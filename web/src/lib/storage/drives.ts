type Text = (key: string, args?: Record<string, string | number>) => string;
type Kinded = { rotational: boolean; transport: string };
type Named = Partial<Kinded> & { model: string; sizeBytes: number };
type Tagged = Named & { id: string; name?: string; serial?: string; slot?: number | null };

export type DriveKind = "hdd" | "ssd" | "m2" | "usb";

export function driveKind(disk: Partial<Kinded>): DriveKind {
  if (disk.transport === "usb") return "usb";
  if (disk.rotational) return "hdd";
  return disk.transport === "nvme" ? "m2" : "ssd";
}

const MAKERS: [RegExp, string][] = [
  [/^WDC\s+(?=WD)/i, ""],
  [/^WDC\s+/i, "WD "],
  [/^WD_BLACK\b/i, "WD Black"],
  [/^ST(?=\d{3,}[A-Z])/, "Seagate ST"],
  [/^CT(?=\d+[A-Z])/, "Crucial CT"],
  [/^(HU[HSA]\d)/, "HGST $1"],
  [/^TOSHIBA\b/, "Toshiba"],
  [/^KINGSTON\b/, "Kingston"],
  [/^SAMSUNG\b/, "Samsung"],
  [/^INTEL\b/, "Intel"],
];

const driveSize = (n: number) => (n >= 1e12 ? `${Number((n / 1e12).toFixed(1))} TB` : `${Math.round(n / 1e9)} GB`);

/** Maker and model in short form, such as "Samsung 980 PRO", or "8 TB hard disk" when it has no model. */
export function driveName(disk: Named, t: Text): string {
  let name = disk.model.trim().replace(/\s+/g, " ");
  for (const [pattern, maker] of MAKERS) name = name.replace(pattern, maker);
  name = name
    .replace(/ SSD\b/, "")
    .replace(/ \d+(\.\d+)? ?[GT]B$/i, "")
    .replace(/(\w{6,})-\w{4,}$/, "$1")
    .trim();
  return name || t(`drive-unnamed-${driveKind(disk)}`, { size: driveSize(disk.sizeBytes) });
}

/**
 * Tells a drive from others of the same name: its bay, or the end of its serial number.
 * Drives that report the same serial number keep their device name.
 */
export function driveTag(disk: Tagged, all: Tagged[], t: Text): string {
  const twins = all.filter((d) => d.id !== disk.id && driveName(d, t) === driveName(disk, t));
  if (!twins.length) return "";
  if (disk.slot != null) return t("disk-bay", { slot: disk.slot });
  const serial = (disk.serial || disk.id).trim();
  if (disk.name && twins.some((d) => (d.serial || d.id).trim() === serial)) return disk.name;
  let length = 4;
  while (length < serial.length && twins.some((d) => (d.serial || d.id).trim().endsWith(serial.slice(-length)))) length += 2;
  return length + 3 < serial.length ? `…${serial.slice(-length)}` : serial;
}

/** The name of a drive in a sentence. */
export const driveLabel = (disk: Tagged, all: Tagged[], t: Text) => [driveName(disk, t), driveTag(disk, all, t)].filter(Boolean).join(" ");
