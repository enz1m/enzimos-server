// Sample linked servers for design review pages.
import type { NearbyServer } from "./lib/api/generated/NearbyServer";
import type { PeerList } from "./lib/api/generated/PeerList";

const now = Math.floor(Date.now() / 1000);
const TB = 1_000_000_000_000;
const GiB = 1024 ** 3;

export const peers: PeerList = {
  this: {
    name: "tower", version: "0.1.0", uptimeSeconds: 12 * 86400 + 5 * 3600, condition: "good", attention: [],
    pools: [{ name: "tank", health: "ONLINE", sizeBytes: 16 * TB, usedBytes: 6.2 * TB }, { name: "fast", health: "ONLINE", sizeBytes: 2 * TB, usedBytes: 0.4 * TB }],
    poolsBusy: false, appsInstalled: 5, appsRunning: 5, devices: 3, cpuPercent: 7, memoryTotalBytes: 32 * GiB, memoryAvailableBytes: 19 * GiB,
  },
  peers: [
    {
      id: "p1", name: "backup-box", host: "backup-box.local", port: 443, linkedAt: now - 9 * 86400, linkedBy: "anna", lastSeen: now - 30, state: "online",
      summary: {
        name: "backup-box", version: "0.1.0", uptimeSeconds: 40 * 86400, condition: "attention", attention: ["Pool vault is degraded"],
        pools: [{ name: "vault", health: "DEGRADED", sizeBytes: 24 * TB, usedBytes: 21.9 * TB }],
        poolsBusy: false, appsInstalled: 1, appsRunning: 1, devices: 0, cpuPercent: 2, memoryTotalBytes: 16 * GiB, memoryAvailableBytes: 12 * GiB,
      },
    },
    { id: "p2", name: "cabin", host: "cabin.local", port: 443, linkedAt: now - 60 * 86400, linkedBy: "ben", lastSeen: now - 3 * 86400, state: "unreachable" },
  ],
};

export const nearby: NearbyServer[] = [
  { name: "tower", host: "tower.local", port: 443, linked: true },
  { name: "nas", host: "nas.local", port: 443, linked: false },
  { name: "garage", host: "garage.local", port: 443, linked: false },
];
