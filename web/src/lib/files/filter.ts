export function matchingEntries<T extends { name: string }>(entries: T[], query: string): T[] {
  const needle = query.trim().normalize().toLocaleLowerCase();
  return needle ? entries.filter((entry) => entry.name.normalize().toLocaleLowerCase().includes(needle)) : entries;
}
