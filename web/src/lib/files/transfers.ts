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

// The server saves each file to the disks before it answers. Sending several
// small files together keeps the connection busy and lets the disks save them
// together. A large file still goes alone.
const AT_ONCE = 4;
const BYTES_AT_ONCE = 64 * 1024 * 1024;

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
  let current = "";
  let stopped: unknown;
  const sending = new Map<UploadItem, number>();
  const jobs = new Set<Promise<void>>();
  const report = (item: UploadItem, done: number) => {
    current = item.path;
    sending.set(item, done);
    let sum = completed;
    for (const part of sending.values()) sum += part;
    progress(item.path, sum / items.length);
  };
  const finish = (item: UploadItem) => {
    sending.delete(item);
    completed++;
  };
  const drain = async () => { while (jobs.size) await Promise.all(jobs); };
  // `job` must not reject.
  async function enter(size: number, job: () => Promise<void>) {
    const busy = () => {
      let bytes = size;
      for (const item of sending.keys()) bytes += item.file?.size ?? 0;
      return jobs.size >= AT_ONCE || bytes > BYTES_AT_ONCE;
    };
    while (jobs.size && busy()) await Promise.race(jobs);
    const running: Promise<void> = job().finally(() => jobs.delete(running));
    jobs.add(running);
  }

  async function loose(item: UploadItem, group: UploadItem[]) {
    const settled = () => {
      group.splice(group.indexOf(item), 1);
      if (!group.length) groups.delete(item.path);
    };
    try {
      signal?.throwIfAborted();
      report(item, 0);
      if (parts(item.path).pop() !== item.file!.name) throw new Error(item.path);
      await api.upload(share, destination, item.file!, done => report(item, done), signal);
      settled();
    } catch (error) {
      if (signal?.aborted) {
        sending.delete(item);
        stopped ??= error;
        return;
      }
      settled();
      failed(item.path, error, [item]);
    }
    finish(item);
  }

  async function folder(root: string, group: UploadItem[]) {
    const end = completed + group.length;
    const stop = new AbortController();
    const relay = () => stop.abort(signal?.reason);
    signal?.addEventListener("abort", relay, { once: true });
    let stage = "";
    let failure: { path: string; error: unknown } | undefined;
    let at = root;
    try {
      signal?.throwIfAborted();
      at = group[0].path;
      parts(at);
      at = root;
      progress(root, completed / items.length);
      const {stage: name} = await api.startFolder(share, destination, root, signal);
      if (!/^\.enzimos-upload-folder-[a-f0-9-]+$/.test(name)) throw new Error("Invalid upload folder");
      stage = destination ? destination + "/" + name : name;
      const created = new Set<string>();
      for (const item of group) {
        if (failure) break;
        signal?.throwIfAborted();
        at = item.path;
        const dirs = parts(at);
        if (item.file && dirs.pop() !== item.file.name) throw new Error(at);
        if (dirs.shift() !== root) throw new Error(at);
        let path = stage;
        for (const name of dirs) {
          if (name.startsWith(".enzimos-upload-")) throw new Error(at);
          const next = path + "/" + name;
          if (!created.has(next)) {
            await api.mkdir(share, path, name, stop.signal);
            created.add(next);
          }
          path = next;
        }
        if (!item.file) {
          report(item, 0);
          finish(item);
          continue;
        }
        const file = item.file;
        await enter(file.size, async () => {
          try {
            stop.signal.throwIfAborted();
            report(item, 0);
            await api.upload(share, path, file, done => report(item, done), stop.signal);
            finish(item);
          } catch (error) {
            failure ??= { path: item.path, error };
            stop.abort();
          }
        });
      }
      await drain();
      if (!failure) {
        at = root;
        signal?.throwIfAborted();
        await api.rename(share, stage, root, signal);
      }
    } catch (error) {
      failure ??= { path: at, error };
      stop.abort();
    }
    // Nothing may still be written into the folder that is removed.
    await drain();
    signal?.removeEventListener("abort", relay);
    for (const item of group) sending.delete(item);
    completed = end;
    if (failure) {
      if (stage) void api.remove(share, [stage]).catch(() => {});
      if (signal?.aborted) {
        current = failure.path;
        stopped ??= failure.error;
        return;
      }
      failed(failure.path, failure.error, group);
    }
    groups.delete(root);
  }

  for (const [root, group] of [...groups]) {
    if (signal?.aborted) break;
    if (group.every(item => item.file && item.path === root)) {
      // The server numbers a name that is taken, but only once the first is there.
      for (const item of [...group]) {
        if (group.length > 1) await drain();
        await enter(item.file!.size, () => loose(item, group));
      }
    } else {
      await drain();
      await folder(root, group);
    }
  }
  await drain();
  if (signal?.aborted && groups.size) failed(current || items[0].path, stopped ?? signal.reason, [...groups.values()].flat());
}
