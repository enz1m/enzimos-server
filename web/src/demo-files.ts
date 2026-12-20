// A share's files for the demo screens, with a catalogue screenshot as the
// photo to preview.
import { files, type FileEntry } from "./lib/api/client";

const now = Math.floor(Date.now() / 1000);
const day = 86400;
const tree: Record<string, FileEntry[]> = {
  "": [
    { name: "Holidays", kind: "folder", size: 0, modified: now - 3 * day },
    { name: "Family", kind: "folder", size: 0, modified: now - 12 * day },
    { name: "Scans", kind: "folder", size: 0, modified: now - 40 * day },
    { name: "beach-2026.jpg", kind: "file", size: 4_812_331, modified: now - 2 * 3600 },
    { name: "birthday.mp4", kind: "file", size: 812_440_102, modified: now - 6 * day },
    { name: "packing list.txt", kind: "file", size: 1_204, modified: now - 9 * day },
    { name: "album.zip", kind: "file", size: 2_318_221_004, modified: now - 31 * day },
  ],
  Holidays: [
    { name: "Lisbon", kind: "folder", size: 0, modified: now - 3 * day },
    { name: "tram.jpg", kind: "file", size: 3_901_221, modified: now - 3 * day },
  ],
};

/** The file API against the sample tree; `photo` is the image previews show. */
export function demoFiles(photo: string): typeof files {
  return {
    ...files,
    shares: async () => [
      { name: "photos", level: "write", readOnly: false, snapshots: true },
      { name: "media", level: "read", readOnly: false, snapshots: true },
    ],
    list: async (share, path, snapshot) => ({
      share, path, writable: !snapshot && share === "photos",
      entries: (tree[path] ?? []).map((entry) => !snapshot ? entry : {
        ...entry,
        current: entry.name === "Scans" ? null : entry.name === "packing list.txt"
          ? { ...entry, modified: now - 3600, size: 2431 } : entry,
      }),
    }),
    snapshots: async () => [
      { name: "auto-daily-20261217-0000", createdAt: now - 14 * 3600 },
      { name: "auto-daily-20261216-0000", createdAt: now - 38 * 3600 },
      { name: "auto-weekly-20261214-0000", createdAt: now - 3 * day - 14 * 3600 },
      { name: "before-cleanup", createdAt: now - 9 * day },
    ],
    url: () => photo,
  };
}
