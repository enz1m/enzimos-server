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

/** How to write dates in the chosen language: as the reader's browser does when it speaks that language too. */
export function formattingLocale(chosen: string, browser: readonly string[]): string {
  const spoken = (tag: string) => {
    try {
      const { language, script } = new Intl.Locale(tag).maximize();
      return `${language}-${script}`;
    } catch {
      return ""; // Some browsers list tags such as `en-US@posix`.
    }
  };
  return browser.find((tag) => spoken(tag) === spoken(chosen)) ?? chosen;
}
