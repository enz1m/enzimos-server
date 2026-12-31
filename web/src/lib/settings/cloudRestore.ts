export type Source = { id: string; path: string; writable: boolean; name?: string | null; bytes?: number | null; /** Only its data is left of this app. */ removed?: boolean; /** The signed-in person can't open this shared folder. */ closed?: boolean };

type Labels = { original: string; choose: string; shared: (name: string) => string };

const isShared = (s: Source) => s.id.startsWith("share:") || s.id.startsWith("smart:");

/** Marks the shared folders that are not among `open`, the names of those the person can open. */
export function markClosed(sources: Source[], open: string[] | null): Source[] {
  return !open ? sources : sources.map((s) => (s.id.startsWith("share:") && !open.includes(s.id.slice(6)) ? { ...s, closed: true } : s));
}

/** Where a cloud file or folder can go. A shared folder is never preselected: the backup may hold private app data. */
export function restoreChoices(file: string, sources: Source[], folder: boolean, labels: Labels) {
  const writable = sources.filter(s => s.writable);
  const origins = folder ? [] : writable.filter(s => file.startsWith(s.path + "/"));
  const original = origins.length > 0;
  const closed = original && origins.every(s => s.closed);
  const places = writable.filter(isShared).sort((a, b) => Number(!!a.closed) - Number(!!b.closed));
  const shares = places
    // The server only lists Smart folders that people can open over the network.
    .map(s => ({ value: s.id, label: labels.shared(s.id.startsWith("smart:") ? "Smart · " + s.path : s.id.slice(6)) }));
  const choose = { value: "", label: labels.choose };
  const back = { value: "original", label: labels.original };
  const first = !original ? [choose] : closed ? [choose, back] : [back];
  return {
    options: original || shares.length ? [...first, ...shares] : [],
    closed: [...(closed ? ["original"] : []), ...places.filter(s => s.closed).map(s => s.id)],
    destination: first[0].value,
    name: "Recovered-" + file.slice(file.lastIndexOf("/") + 1),
  };
}
