export type Source = { id: string; path: string; writable: boolean };

export function restoreChoices(file: string, sources: Source[], folder = false) {
  const writable = sources.filter(s => s.writable);
  const original = folder ? undefined : writable.find(s => file.startsWith(s.path + "/"));
  const shares = writable.filter(s => s.id.startsWith("share:") || (!folder && s.id.startsWith("smart:")));
  const preferred = shares.find(s => s === original) ?? shares[0];
  const options = shares.map(s => ({
    value: s.id,
    label: s.id.startsWith("smart:") ? "Smart · " + s.path : s.id.slice(6),
  }));
  if (original) {
    if (!preferred) options.push({value: "", label: "Choose a location…"});
    options.push({value: "original", label: "Original location"});
  }
  return {
    options,
    destination: preferred?.id ?? "",
    name: "Recovered-" + file.slice(file.lastIndexOf("/") + 1),
  };
}
