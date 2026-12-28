export type Source = { id: string; path: string; writable: boolean; name?: string | null; bytes?: number | null; /** Only its data is left of this app. */ removed?: boolean };

type Labels = { original: string; choose: string; shared: (name: string) => string };

/** Where a cloud file or folder can go. A shared folder is never preselected: the backup may hold private app data. */
export function restoreChoices(file: string, sources: Source[], folder: boolean, labels: Labels) {
  const writable = sources.filter(s => s.writable);
  const original = !folder && writable.some(s => file.startsWith(s.path + "/"));
  const shares = writable
    .filter(s => s.id.startsWith("share:") || s.id.startsWith("smart:"))
    // The server only lists Smart folders that people can open over the network.
    .map(s => ({ value: s.id, label: labels.shared(s.id.startsWith("smart:") ? "Smart · " + s.path : s.id.slice(6)) }));
  const first = original
    ? { value: "original", label: labels.original }
    : { value: "", label: labels.choose };
  return {
    options: original || shares.length ? [first, ...shares] : [],
    destination: first.value,
    name: "Recovered-" + file.slice(file.lastIndexOf("/") + 1),
  };
}
