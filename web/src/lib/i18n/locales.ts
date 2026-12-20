/** Try the exact locale before its base language and load each at most once. */
export function localeChain(preferred: readonly string[]): string[] {
  const tags = new Set<string>();
  for (const tag of preferred) {
    const lower = tag.toLowerCase();
    tags.add(lower);
    tags.add(lower.split("-")[0]);
  }
  return [...tags.add("en-us").add("en")];
}
