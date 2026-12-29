type Page<T> = { entries: T[]; next?: string | null };

/** Every entry of a folder, without having to show each page. */
export async function everything<T extends { name: string }>(page: Page<T>, fetch: (cursor: string) => Promise<Page<T>>, current: () => boolean) {
  const entries = new Map<string, T>();
  const cursors = new Set<string>();
  while (current()) {
    for (const entry of page.entries) entries.set(entry.name, entry);
    if (!page.next) return [...entries.values()];
    if (cursors.has(page.next)) throw new Error("Directory listing did not advance");
    cursors.add(page.next);
    page = await fetch(page.next);
  }
}

export const tooLarge = (body: object) => new TextEncoder().encode(JSON.stringify(body)).length > 4 * 1024 * 1024;
