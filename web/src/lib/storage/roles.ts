import type { DiskRole } from "../api/generated/DiskRole";
import type { StorageDisk } from "../api/generated/StorageDisk";
import { t } from "../i18n";

type Tone = "neutral" | "accent" | "success" | "warning" | "error";

/** A short label and badge tone for what a disk holds. */
export function roleLabel(role: DiskRole): { label: string; tone: Tone } {
  switch (role.kind) {
    case "empty":
      return { label: t("role-empty"), tone: "neutral" };
    case "system":
      return { label: t("role-system"), tone: "neutral" };
    case "pool":
      return { label: t("role-pool", { pool: role.pool }), tone: "neutral" };
    case "replaced":
      return { label: t("role-replaced", { pool: role.pool }), tone: "warning" };
    case "unfinished":
      return { label: t("role-unfinished", { pool: role.pool }), tone: "warning" };
    case "zfsMember":
      return { label: t("role-zfs", { pool: role.pool || "?" }), tone: "neutral" };
    case "unraidData":
      if (role.encrypted && !role.unlocked) return { label: t("role-unraid-data-locked"), tone: "neutral" };
      if (role.encrypted) return { label: t("role-unraid-data-encrypted", { filesystem: role.filesystem }), tone: "neutral" };
      return { label: t("role-unraid-data", { filesystem: role.filesystem }), tone: "neutral" };
    case "unraidCache":
      return { label: t("role-unraid-cache", { name: role.pool }), tone: "neutral" };
    case "unraidParity":
      return { label: t("role-unraid-parity"), tone: "neutral" };
    case "unraidFlash":
      return { label: t("role-unraid-flash"), tone: "neutral" };
    case "proxmoxLvmThin":
      return { label: t("role-proxmox"), tone: "neutral" };
    case "plainData":
      return { label: role.label ? t("role-plain-labelled", { filesystem: role.filesystem, label: role.label }) : t("role-plain", { filesystem: role.filesystem }), tone: "neutral" };
    case "vm":
      return { label: t("role-vm", { vm: role.vm }), tone: "neutral" };
    case "inUse":
      return { label: t("role-in-use"), tone: "neutral" };
    case "unknown":
      return { label: t("role-unknown"), tone: "warning" };
  }
}

const HEALTH_TONES = { good: "success", attention: "warning", failing: "error", unknown: "neutral" } as const;
/** How a disk is, for its badge. */
export function diskState(disk: StorageDisk): { label: string; tone: Tone } {
  return disk.silent
    ? { label: t("disk-silent"), tone: "error" }
    : { label: t(`health-${disk.disk.health}`), tone: HEALTH_TONES[disk.disk.health] };
}

/** A sentence about what the server will do with the disk. */
export function roleNote(role: DiskRole): string {
  switch (role.kind) {
    case "zfsMember":
      return role.lastHost ? t("role-note-zfs-host", { host: role.lastHost }) : "";
    case "replaced":
      return t(role.changed ? "role-note-replaced-changed" : "role-note-replaced", { pool: role.pool });
    case "unfinished":
      return t("role-note-unfinished", { pool: role.pool });
    case "vm":
      return t(role.away ? "role-note-vm-away" : "role-note-vm", { vm: role.vm, pool: role.pool });
    case "inUse":
    case "unknown":
      return role.reason;
    default:
      return "";
  }
}

const TRANSPORTS: Record<string, string> = { nvme: "NVMe", sata: "SATA", sas: "SAS", usb: "USB", virtio: "VirtIO", ata: "ATA" };
export const transportName = (transport: string) => TRANSPORTS[transport] ?? transport.toUpperCase();
