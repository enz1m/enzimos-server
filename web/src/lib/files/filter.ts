export function matchingEntries<T extends { name: string }>(entries: T[], query: string): T[] {
  const needle = query.trim().normalize().toLocaleLowerCase();
  return needle ? entries.filter((entry) => entry.name.normalize().toLocaleLowerCase().includes(needle)) : entries;
}

type Page = { entries: { name: string }[]; next?: string | null };

// Keep only matching names. Selecting a large folder need not render every row.
export async function selection(page: Page, query: string, fetch: (cursor: string) => Promise<Page>, current: () => boolean) {
  const names = new Set<string>();
  const cursors = new Set<string>();
  while (current()) {
    for (const entry of matchingEntries(page.entries, query)) names.add(entry.name);
    if (!page.next) return [...names];
    if (cursors.has(page.next)) throw new Error("Directory listing did not advance");
    cursors.add(page.next);
    page = await fetch(page.next);
  }
}

export const tooLarge = (body: object) => new TextEncoder().encode(JSON.stringify(body)).length > 4 * 1024 * 1024;
