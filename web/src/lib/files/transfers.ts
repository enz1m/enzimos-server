import type { files } from "../api/client";

export type UploadItem = { path: string; file?: File };
type TransferApi = Pick<typeof files, "startFolder" | "mkdir" | "upload" | "rename" | "remove">;

function parts(path: string) {
  const names = path.split("/");
  if (names.some(n => !n || n === "." || n === ".." || n.includes("\0"))) throw new Error(path);
  return names;
}

export function picked(list: FileList | File[]): UploadItem[] {
  return Array.from(list, file => ({path: file.webkitRelativePath || file.name, file}));
}

async function collect(entry: FileSystemEntry, parent: string, items: UploadItem[]) {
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

export async function dropped(data: DataTransfer): Promise<UploadItem[]> {
  // All handles must be acquired before the drop event returns.
  const entries = Array.from(data.items).filter(item => item.kind === "file").map(item => item.webkitGetAsEntry?.());
  if (!entries.some(entry => entry?.isDirectory)) return picked(data.files);
  const items: UploadItem[] = [];
  for (const entry of entries) {
    if (!entry) throw new Error("Missing file");
    await collect(entry, "", items);
  }
  return items;
}

export async function transfer(api: TransferApi, share: string, destination: string, items: UploadItem[],
    progress: (path: string, done: number) => void, failed: (path: string, error: unknown, items: UploadItem[]) => void,
    signal?: AbortSignal) {
  const groups = new Map<string, UploadItem[]>();
  for (const item of items) {
    const root = item.path.split("/", 1)[0];
    const group = groups.get(root) ?? [];
    group.push(item);
    groups.set(root, group);
  }

  let completed = 0;
  const ordered = [...groups];
  for (const [index, [root, group]] of ordered.entries()) {
    let stage = "";
    let current = root;
    const report = (done: number) => progress(current, (completed + done) / items.length);
    const end = completed + group.length;
    try {
      signal?.throwIfAborted();
      report(0);
      current = group[0].path;
      parts(current);
      current = root;
      if (group.some(item => !item.file || item.path !== root)) {
        const {stage: name} = await api.startFolder(share, destination, root, signal);
        if (!/^\.enzimos-upload-folder-[a-f0-9-]+$/.test(name)) throw new Error("Invalid upload folder");
        stage = destination ? destination + "/" + name : name;
      }
      const created = new Set<string>();
      for (const item of group) {
        signal?.throwIfAborted();
        current = item.path;
        report(0);
        const dirs = parts(current);
        if (item.file && dirs.pop() !== item.file.name) throw new Error(current);
        if (stage && dirs.shift() !== root) throw new Error(current);
        let path = stage || destination;
        for (const name of dirs) {
          if (name.startsWith(".enzimos-upload-")) throw new Error(current);
          const next = path + "/" + name;
          if (!created.has(next)) {
            await api.mkdir(share, path, name, signal);
            created.add(next);
          }
          path = next;
        }
        if (item.file) await api.upload(share, path, item.file, report, signal);
        completed++;
      }
      current = root;
      if (stage) {
        signal?.throwIfAborted();
        await api.rename(share, stage, root, signal);
      }
    } catch (error) {
      if (stage) void api.remove(share, [stage]).catch(() => {});
      if (signal?.aborted) {
        failed(current, error, ordered.slice(index).flatMap(([, pending]) => pending));
        return;
      }
      failed(current, error, group);
    }
    completed = end;
  }
}
