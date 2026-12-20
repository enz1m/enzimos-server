import type { files } from "../api/client";

type Item = { path: string; file?: File };
type TransferApi = Pick<typeof files, "mkdir" | "upload">;

function parts(path: string) {
  const names = path.split("/");
  if (names.some(n => !n || n === "." || n === ".." || n.includes("\0"))) throw new Error(path);
  return names;
}

export function picked(list: FileList | File[]): Item[] {
  return Array.from(list, file => ({path: file.webkitRelativePath || file.name, file}));
}

async function collect(entry: FileSystemEntry, parent: string, items: Item[]) {
  const path = parent + entry.name;
  if (entry.isFile) {
    const file = await new Promise<File>((resolve, reject) => (entry as FileSystemFileEntry).file(resolve, reject));
    items.push({path, file});
  } else if (entry.isDirectory) {
    items.push({path});
    const reader = (entry as FileSystemDirectoryEntry).createReader();
    for (;;) {
      const batch = await new Promise<FileSystemEntry[]>((resolve, reject) => reader.readEntries(resolve, reject));
      if (!batch.length) break;
      for (const child of batch) await collect(child, path + "/", items);
    }
  } else throw new Error(path);
}

export async function dropped(data: DataTransfer): Promise<Item[]> {
  // All handles must be acquired before the drop event returns.
  const entries = Array.from(data.items).filter(item => item.kind === "file").map(item => item.webkitGetAsEntry?.());
  if (!entries.some(entry => entry?.isDirectory)) return picked(data.files);
  const items: Item[] = [];
  for (const entry of entries) {
    if (!entry) throw new Error("Missing file");
    await collect(entry, "", items);
  }
  return items;
}

export async function transfer(api: TransferApi, share: string, destination: string, items: Item[],
    progress: (path: string, done: number) => void, failed: (path: string, error: unknown) => void) {
  const created = new Set<string>();
  const blocked = new Set<string>();
  for (const [index, item] of items.entries()) {
    let path = destination;
    let relative = "";
    const report = (done: number) => progress(item.path, (index + done) / items.length);
    report(0);
    try {
      const dirs = parts(item.path);
      if (item.file && dirs.pop() !== item.file.name) throw new Error(item.path);
      for (const name of dirs) {
        relative = relative ? relative + "/" + name : name;
        if (blocked.has(relative)) break;
        if (!created.has(relative)) {
          // A name collision must never merge the upload into an existing tree.
          await api.mkdir(share, path, name);
          created.add(relative);
        }
        path = path ? path + "/" + name : name;
      }
      if (item.file && !blocked.has(relative)) await api.upload(share, path, item.file, report);
    } catch (error) {
      if (relative && !created.has(relative)) {
        blocked.add(relative);
        failed(relative, error);
      } else failed(item.path, error);
    }
  }
}
