import type { FileEntry, FileOrder } from "../api/client";

/** A listed or found entry together with where it is. */
export type Item = FileEntry & { share: string; path: string };
export type Action = { id: string; label: string; icon?: string; key?: string; danger?: boolean; run: () => void };

export const join = (...parts: string[]) => parts.filter(Boolean).join("/");
export const keyOf = (item: Item) => item.share + "/" + item.path;
export const folderOf = (item: Item) => item.path.slice(0, Math.max(0, item.path.lastIndexOf("/")));

const EXTENSIONS = {
  image: ["jpg", "jpeg", "png", "gif", "webp", "avif", "svg"],
  video: ["mp4", "m4v", "webm", "mov"],
  audio: ["mp3", "m4a", "ogg", "opus", "flac", "wav"],
  text: ["txt", "md", "log", "csv", "json", "toml", "yaml", "yml", "ini", "conf", "srt"],
};
export type Kind = "folder" | "file" | keyof typeof EXTENSIONS;

export function kindOf(entry: FileEntry): Kind {
  if (entry.kind === "folder") return "folder";
  const ext = entry.name.split(".").pop()?.toLowerCase() ?? "";
  return (Object.keys(EXTENSIONS) as (keyof typeof EXTENSIONS)[]).find((kind) => EXTENSIONS[kind].includes(ext)) ?? "file";
}
export const ICONS: Record<Kind, string> = { folder: "folder", image: "image", video: "film", audio: "film", text: "file-text", file: "file" };

/** The order the server lists in, for found entries. */
export function compare(order: FileOrder) {
  const value = (item: Item) => (order.sort === "modified" ? item.modified : order.sort === "size" && item.kind !== "folder" ? item.size : 0);
  return (a: Item, b: Item) =>
    Number(a.kind !== "folder") - Number(b.kind !== "folder") ||
    (value(a) - value(b) || a.name.localeCompare(b.name)) * (order.down ? -1 : 1);
}

/** A name in two parts, so that a shortened one keeps its end and extension. */
export function halves(name: string): [string, string] {
  const letters = Array.from(name);
  return letters.length > 28 ? [letters.slice(0, -12).join(""), letters.slice(-12).join("")] : [name, ""];
}

/** Leaves out what is inside another of the folders, which takes it along. */
export function tops(items: Item[]): Item[] {
  const folders = new Set(items.filter((item) => item.kind === "folder").map(keyOf));
  return items.filter((item) => {
    const parts = keyOf(item).split("/");
    return !parts.some((_, end) => end > 0 && folders.has(parts.slice(0, end).join("/")));
  });
}

/** The first name that is there more than once. */
export const repeated = (names: string[]) => (new Set(names).size < names.length ? names.find((name, i) => names.indexOf(name) !== i) : undefined);

/** Whether this folder is one of `items` or inside one. */
export const within = (items: Item[], share: string, path: string) =>
  items.some((item) => item.share === share && (path === item.path || path.startsWith(item.path + "/")));

/** Whether any of `items` is already in this folder, so that a copy here is a second one. */
export const among = (items: Item[], share: string, path: string) =>
  items.some((item) => item.share === share && folderOf(item) === path);

/** Whether `items` can go into this folder: not into themselves, and only as copies where they are. */
export const fits = (items: Item[], share: string, path: string, cut: boolean) =>
  !within(items, share, path) && !(cut && among(items, share, path));

const mac = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform);
export const shortcut = (letter: string) => (mac ? "⌘" + letter : "Ctrl " + letter);
export const deleteKey = mac ? "⌘⌫" : "Del";
export const isDelete = (e: KeyboardEvent) => e.key === "Delete" || (mac && e.metaKey && e.key === "Backspace");
