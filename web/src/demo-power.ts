// The UPS, power settings and a settings backup for the demo screens.
import type { PowerOverview, RestoreReport, RestoreSummary, UpsOverview } from "./lib/api/client";
import { devices } from "./demo-devices";

const now = Math.floor(Date.now() / 1000);
const desktop = devices.devices[0]?.id ?? "";

export const ups: UpsOverview = {
  settings: {
    mode: "usb", host: "", port: 3493, name: "ups", user: "", passwordSet: false, charge: 30, runtimeMinutes: 5, afterMinutes: 0,
    share: true, shareUser: "enzimos-share", sharePassword: "kettle-orbit-lantern-7", devices: desktop ? [desktop] : [],
  },
  status: { state: "mains", charge: 100, runtimeSeconds: 2520, load: 18, model: "APC Back-UPS Pro 900", replaceBattery: false },
};

export const upsOnBattery: UpsOverview = {
  ...ups,
  status: { state: "battery", charge: 64, runtimeSeconds: 1140, load: 21, model: "APC Back-UPS Pro 900", replaceBattery: false },
};

export const upsOff: UpsOverview = {
  settings: { ...ups.settings, mode: "off", share: false, sharePassword: null, devices: [] },
};

export const power: PowerOverview = {
  settings: { button: "poweroff", spinDownMinutes: 30, disks: { "wwn-ZA2Q7R8S": 0 } },
  minutes: [0, 10, 15, 20, 30, 60, 120, 180, 240, 300],
  buttons: ["poweroff", "reboot", "ignore"],
  disks: [
    { id: "wwn-5QG4ABCD", name: "sda", model: "WDC WD120EFBX", sizeBytes: 12e12, pool: "tank", minutes: 30, own: false, asleep: false, refused: false },
    { id: "wwn-5QG4EFGH", name: "sdb", model: "WDC WD120EFBX", sizeBytes: 12e12, pool: "tank", minutes: 30, own: false, asleep: false, refused: false },
    { id: "wwn-ZA2Q7R8S", name: "sdf", model: "ST10000VN0008", sizeBytes: 10e12, pool: null, minutes: 0, own: true, asleep: false, refused: false },
    { id: "wwn-ZGY9T1U2", name: "sdh", model: "ST4000VN008", sizeBytes: 4e12, pool: null, minutes: 30, own: false, asleep: false, refused: false },
    { id: "wwn-ZGY9V3W4", name: "sdi", model: "ST4000VN008", sizeBytes: 4e12, pool: null, minutes: 30, own: false, asleep: true, refused: false },
  ],
};

export const restoreSummary: RestoreSummary = {
  server: "tower",
  createdAt: now - 3 * 86400,
  accounts: [{ name: "anna", role: "admin" }, { name: "ben", role: "member" }, { name: "cara", role: "member" }],
  pools: ["tank", "cold"],
  shares: ["media", "photos", "documents", "backups"],
  apps: ["Immich", "Jellyfin", "Paperless-ngx"],
  notifications: ["Phone (ntfy)", "Email"],
  ups: "usb",
  poolStates: { tank: "found", cold: "missing" },
};

export const restoreReport: RestoreReport = {
  accounts: ["anna", "ben", "cara"],
  system: {
    pools: ["tank"],
    missing: [{ name: "cold", kind: "zfs", why: "cannot import 'cold': no such pool available" }],
    shares: 3,
    apps: ["Immich", "Jellyfin", "Paperless-ngx"],
    ups: "usb",
    notes: [],
  },
};
