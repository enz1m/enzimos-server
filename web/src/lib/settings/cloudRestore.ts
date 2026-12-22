export type Source = { id: string; path: string; writable: boolean };

/** Where a cloud file or folder can go. A shared folder is never preselected: the backup may hold private app data. */
export function restoreChoices(file: string, sources: Source[], folder = false, shared = (name: string) => name) {
  const writable = sources.filter(s => s.writable);
  const original = !folder && writable.some(s => file.startsWith(s.path + "/"));
  const shares = writable
    .filter(s => s.id.startsWith("share:") || s.id.startsWith("smart:"))
    .map(s => ({ value: s.id, label: s.id.startsWith("smart:") ? "Smart · " + s.path : shared(s.id.slice(6)) }));
  const first = original
    ? { value: "original", label: "Original location" }
    : { value: "", label: "Choose a location…" };
  return {
    options: original || shares.length ? [first, ...shares] : [],
    destination: first.value,
    name: "Recovered-" + file.slice(file.lastIndexOf("/") + 1),
  };
}
