// Sample paired computers for design review pages.
import type { DeviceList } from "./lib/api/generated/DeviceList";
import type { PendingPairing } from "./lib/api/generated/PendingPairing";

const now = Math.floor(Date.now() / 1000);

export const devices: DeviceList = {
  devices: [
    { id: "a1", name: "anna-laptop", account: "anna", features: ["ai", "backups", "files", "notifications"], pairedAt: now - 40 * 86400, lastSeen: now - 120, backupBytes: 212_000_000_000, cleanupUntil: 0, quotaBytes: 1_000_000_000_000, aiRequestsToday: 32 },
    { id: "b2", name: "ben-desktop", account: "ben", features: ["backups", "files"], pairedAt: now - 12 * 86400, lastSeen: now - 26 * 3600, backupBytes: 48_500_000_000, cleanupUntil: now + 2400, quotaBytes: 0, aiRequestsToday: 0 },
    { id: "c3", name: "kitchen-tablet", account: "anna", features: ["notifications"], pairedAt: now - 3 * 86400, lastSeen: now - 3 * 86400, backupBytes: 0, cleanupUntil: 0, quotaBytes: 0, aiRequestsToday: 0 },
  ],
  pending: [],
  backupsReady: true,
};

export const pairing: PendingPairing = { id: "p1", account: "anna", deviceName: "anna-laptop", code: "482 913", expiresAt: now + 272, serverLink: false };
export const linkPairing: PendingPairing = { id: "p2", account: "anna", deviceName: "backup-box", code: "730 258", expiresAt: now + 281, serverLink: true };
