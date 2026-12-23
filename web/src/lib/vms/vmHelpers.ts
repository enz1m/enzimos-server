// Pure helpers for the Virtual Machines master-detail workspace: filtering,
// host headroom, OS visual metadata, icon-only badge classification, uptime
// formatting, and New VM form validation.
import type { VmAutostart } from "../api/generated/VmAutostart";
import type { VmHost } from "../api/generated/VmHost";
import type { VmOs } from "../api/generated/VmOs";
import type { VmState } from "../api/generated/VmState";
import type { VmSummary } from "../api/generated/VmSummary";

export type VmFilter = "all" | "running" | "installing" | "stopped";

export const VM_NAME_RE = /^[a-z](?:[a-z0-9-]{0,30}[a-z0-9])?$/;

export const DISK_IMAGE_RE = /\.(raw|img|qcow2|vmdk|vhdx)$/i;
export const ISO_IMAGE_RE = /\.iso$/i;
/** Whether an installer or disk image is named like Microsoft names Windows. */
export const isWindowsImage = (name: string) => /(^|[^a-z])win(dows)?[ _.-]*(1[01]|20\d\d|server)|[ _.-]server_eval_/i.test(name);

export type VmBadgeKind = "gpu" | "usb" | "pci" | "autostart" | "secure" | "installing" | "iso";
export type VmBadgeTone = "accent" | "purple" | "neutral" | "success" | "warning";

export interface VmIconBadgeItem {
  id: string;
  kind: VmBadgeKind;
  icon: string;
  tone: VmBadgeTone;
  labelKey: string;
  labelVars?: Record<string, string | number>;
}

export interface OsVisual {
  glyph: "windows" | "home-assistant" | "ubuntu" | "debian" | "linux" | "generic";
  bg: string;
  fg: string;
  shortLabel: string;
}

export interface HostHeadroom {
  activeVcpus: number;
  totalThreads: number;
  vcpuPercent: number;
  allocatedRamBytes: number;
  totalRamBytes: number;
  freeRamBytes: number;
  ramPercent: number;
}

export function isActiveState(state: VmState): boolean {
  return state === "running" || state === "paused" || state === "shuttingDown";
}

export function isStoppedState(state: VmState): boolean {
  return state === "stopped" || state === "crashed" || state === "unavailable";
}

export function filterVms(vms: VmSummary[], query: string, filter: VmFilter): VmSummary[] {
  const q = query.trim().toLowerCase();
  return vms.filter((vm) => {
    if (vm.template) return false;
    if (filter === "running" && !isActiveState(vm.state)) return false;
    if (filter === "installing" && !vm.installing) return false;
    if (filter === "stopped" && !isStoppedState(vm.state)) return false;
    if (!q) return true;
    const hay = [
      vm.name,
      vm.description,
      vm.pool,
      vm.os,
      ...vm.addresses,
      ...vm.passthrough,
    ]
      .join(" ")
      .toLowerCase();
    return hay.includes(q);
  });
}

export function computeHostHeadroom(vms: VmSummary[], host: VmHost): HostHeadroom {
  const active = vms.filter((v) => !v.template && isActiveState(v.state));
  const activeVcpus = active.reduce((sum, v) => sum + v.vcpus, 0);
  const totalThreads = Math.max(1, host.cpus.filter((c) => c.online).length);
  const allocatedRamBytes = active.reduce((sum, v) => sum + v.memoryBytes, 0);
  const totalRamBytes = Math.max(1, host.memoryTotalBytes);
  const freeRamBytes = Math.max(0, host.memoryAvailableBytes);
  return {
    activeVcpus,
    totalThreads,
    vcpuPercent: Math.min(100, Math.round((activeVcpus / totalThreads) * 100)),
    allocatedRamBytes,
    totalRamBytes,
    freeRamBytes,
    ramPercent: Math.min(100, Math.round((allocatedRamBytes / totalRamBytes) * 100)),
  };
}

export function classifyPassthrough(deviceName: string): { kind: "gpu" | "usb" | "pci"; icon: string; tone: "accent" | "purple" } {
  const lower = deviceName.toLowerCase();
  if (/(rtx|gtx|geforce|radeon|rx\s*\d|quadro|arc\s|gpu|nvidia|vga|graphics)/i.test(lower)) {
    return { kind: "gpu", icon: "zap", tone: "purple" };
  }
  if (/(usb|zigbee|dongle|bluetooth|receiver|coral|serial|tty|conbee|sonoff)/i.test(lower)) {
    return { kind: "usb", icon: "usb", tone: "accent" };
  }
  return { kind: "pci", icon: "sliders-horizontal", tone: "accent" };
}

export function vmIconBadges(
  passthrough: string[],
  autostart: VmAutostart,
  opts?: { firmware?: string; tpm?: boolean; installing?: boolean; isoAttached?: boolean },
): VmIconBadgeItem[] {
  const out: VmIconBadgeItem[] = [];
  if (opts?.installing) {
    out.push({
      id: "installing",
      kind: "installing",
      icon: "hard-drive-download",
      tone: "warning",
      labelKey: "vm-badge-installing",
    });
  } else if (opts?.isoAttached) {
    out.push({
      id: "iso",
      kind: "iso",
      icon: "archive",
      tone: "neutral",
      labelKey: "vm-badge-iso",
    });
  }
  for (let i = 0; i < passthrough.length; i++) {
    const dev = passthrough[i];
    const c = classifyPassthrough(dev);
    const labelKey =
      c.kind === "gpu" ? "vm-badge-gpu" : c.kind === "usb" ? "vm-badge-usb" : "vm-badge-pci";
    out.push({
      id: `pt-${i}`,
      kind: c.kind,
      icon: c.icon,
      tone: c.tone,
      labelKey,
      labelVars: { device: dev },
    });
  }
  if (autostart.enabled) {
    out.push({
      id: "autostart",
      kind: "autostart",
      icon: "power",
      tone: "neutral",
      labelKey: autostart.delaySeconds > 0 ? "vm-badge-autostart-delay" : "vm-badge-autostart",
      labelVars: { order: autostart.order, delay: autostart.delaySeconds },
    });
  }
  if (opts?.firmware === "uefiSecureBoot" && opts?.tpm) {
    out.push({
      id: "secure",
      kind: "secure",
      icon: "shield-check",
      tone: "success",
      labelKey: "vm-badge-secure-tpm",
    });
  } else if (opts?.firmware === "uefiSecureBoot") {
    out.push({
      id: "secure",
      kind: "secure",
      icon: "shield-check",
      tone: "success",
      labelKey: "vm-badge-secure",
    });
  } else if (opts?.tpm) {
    out.push({
      id: "secure",
      kind: "secure",
      icon: "shield-check",
      tone: "success",
      labelKey: "vm-badge-tpm",
    });
  }
  return out;
}

export function osVisual(os: VmOs, name: string, description = ""): OsVisual {
  const hay = `${name} ${description}`.toLowerCase();
  if (os === "windows11" || /\bwin(dows)?\b/.test(hay)) {
    return { glyph: "windows", bg: "#0078d4", fg: "#ffffff", shortLabel: "Windows" };
  }
  if (/home[- ]?assistant|\bhaos\b/.test(hay)) {
    return { glyph: "home-assistant", bg: "#18bcf2", fg: "#ffffff", shortLabel: "Home Assistant" };
  }
  if (/ubuntu/.test(hay)) {
    return { glyph: "ubuntu", bg: "#e95420", fg: "#ffffff", shortLabel: "Ubuntu" };
  }
  if (/debian/.test(hay)) {
    return { glyph: "debian", bg: "#a80030", fg: "#ffffff", shortLabel: "Debian" };
  }
  if (os === "linux") {
    return { glyph: "linux", bg: "#3b82f6", fg: "#ffffff", shortLabel: "Linux" };
  }
  return { glyph: "generic", bg: "#64748b", fg: "#ffffff", shortLabel: "VM" };
}

export function validateVmName(name: string, taken: string[]): "empty" | "invalid" | "taken" | null {
  if (!name) return "empty";
  if (!VM_NAME_RE.test(name)) return "invalid";
  if (taken.includes(name)) return "taken";
  return null;
}

export function isIpv4(addr: string): boolean {
  return /^\d{1,3}(?:\.\d{1,3}){3}$/.test(addr);
}

export function primaryAddress(addresses: string[]): string | null {
  return addresses.find(isIpv4) ?? addresses[0] ?? null;
}

export function formatUptime(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const days = Math.floor(s / 86400);
  const hours = Math.floor((s % 86400) / 3600);
  const mins = Math.floor((s % 3600) / 60);
  if (days > 0) return hours > 0 ? `${days}d ${hours}h` : `${days}d`;
  if (hours > 0) return mins > 0 ? `${hours}h ${mins}m` : `${hours}h`;
  return `${Math.max(1, mins)}m`;
}

export function parseWholeNumber(value: string | number | null | undefined): number {
  const text = String(value ?? "").trim();
  return /^\d+$/.test(text) ? Number(text) : NaN;
}

/** True only when KVM is available and at least one usable pool (classic or active Smart Pool) exists. */
export function canCreateVm(kvm: boolean, usablePools: number): boolean {
  return kvm && usablePools > 0;
}
