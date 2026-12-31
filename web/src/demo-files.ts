// A share's files for the demo screens, with a catalogue screenshot as the photo to preview.
import { files, type FileEntry } from "./lib/api/client";

const now = Math.floor(Date.now() / 1000);
const day = 86400;
const folder = (name: string, days: number): FileEntry => ({ name, kind: "folder", size: 0, modified: now - days * day });
const file = (name: string, size: number, days: number): FileEntry => ({ name, kind: "file", size, modified: now - days * day });
const tree: Record<string, FileEntry[]> = {
  "": [
    folder("Holidays", 3),
    folder("Recipes", 12),
    folder("Scans", 40),
    file("album.zip", 2_318_221_004, 31),
    file("beach.jpg", 4_812_331, 0.09),
    file("birthday.mp4", 812_440_102, 6),
    file("garden in the morning.jpg", 3_120_400, 8),
    file("House insurance renewal and contract 2025–2026, signed copy.pdf", 1_920_000, 370),
    file("House insurance renewal and contract 2026–2027, signed copy.pdf", 1_940_000, 9),
    file("packing list.txt", 1_204, 9),
  ],
  Holidays: [folder("Lisbon", 3), file("holiday-list.txt", 2_010, 20), file("tram.jpg", 3_901_221, 3)],
  Scans: [file("holiday insurance.pdf", 640_000, 60)],
};

const restore = { review: "1", missing: 12, changed: 3, equal: 1840, skipped: 0, kept: 0, issues: [], needed: 214_000_000, available: 1_900_000_000_000, fits: true, done: false, copied: 0 };

export function demoFiles(photo: string, interrupted = false): typeof files {
  return {
    ...files,
    shares: async () => [
      { name: "family", level: "write", readOnly: false, snapshots: true, interrupted: interrupted ? { snapshot: "before-cleanup", path: "" } : null },
      { name: "films", level: "read", readOnly: false, snapshots: true },
      { name: "work", level: "write", readOnly: false, snapshots: false },
    ],
    list: async (share, path, snapshot) => ({
      share, path, writable: !snapshot && share !== "films",
      entries: (share === "family" ? tree[path] ?? [] : []).map((entry) => !snapshot ? entry : {
        ...entry,
        current: entry.name === "Scans" ? null : entry.name === "packing list.txt"
          ? { ...entry, modified: now - 3600, size: 2431 } : entry,
      }),
    }),
    search: async (query, within, found) => {
      const entries = Object.entries(tree).flatMap(([path, list]) => list.map((entry) => ({ ...entry, path: path ? path + "/" + entry.name : entry.name })));
      found({ share: "family", entries: entries.filter((entry) => entry.path.startsWith(within?.path ?? "") && entry.name.toLowerCase().includes(query.toLowerCase())) });
    },
    snapshots: async () => [
      { name: "auto-daily-20261217-0000", createdAt: now - 14 * 3600 },
      { name: "auto-daily-20261216-0000", createdAt: now - 38 * 3600 },
      { name: "auto-weekly-20261214-0000", createdAt: now - 3 * day - 14 * 3600 },
      { name: "before-cleanup", createdAt: now - 9 * day },
    ],
    restoreFolder: async (_share, _snapshot, _path, merge) => ({
      restored: [],
      merge: merge === "review" ? restore : { ...restore, done: true, copied: 14, kept: 1, issues: [{ path: "Holidays/tram.jpg", kept: true }] },
    }),
    deleted: async (share) => ({
      everyone: true, networkDays: 14,
      items: share !== "family" ? [] : [
        { id: "a", path: "Recipes/apple cake.txt", deletedAt: now - 2 * 3600, deletedBy: "ann" },
        { id: "b", path: "Holidays/old tickets.pdf", deletedAt: now - day },
        { id: "c", path: "Scans/school report.pdf", deletedAt: now - 2 * day, deletedBy: "ben", network: true },
      ],
    }),
    url: () => photo,
  };
}
