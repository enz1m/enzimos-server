// Strings come from Fluent catalogues, like the desktop apps, so translators
// work the same way. Any `<tag>.ftl` placed in this directory is discovered
// automatically, with English fallback for every missing key.
import { FluentBundle, FluentResource, type FluentVariable } from "@fluent/bundle";

import english from "./en.ftl?raw";
import { localeChain } from "./locales";

const loaders = new Map<string, () => Promise<string>>();
const catalogs = import.meta.glob<string>(["./*.ftl", "!./en.ftl"], {
  query: "?raw",
  import: "default",
});
for (const [path, load] of Object.entries(catalogs)) {
  loaders.set(path.slice(2, -4).toLowerCase(), load);
}

function parse(tag: string, source: string): FluentBundle {
  const bundle = new FluentBundle(tag === "en" ? "en-US" : tag, { useIsolating: false });
  const errors = bundle.addResource(new FluentResource(source));
  if (errors.length) console.error(`translation errors (${tag})`, errors);
  return bundle;
}

// Keep English in the entry bundle so a missing translation chunk can
// never prevent login. Fetch only the requested translations, in parallel.
const sourceBundle = parse("en", english);
async function resolveChain(preferred: readonly string[]): Promise<FluentBundle[]> {
  const chain = await Promise.all(localeChain(preferred).map(async (tag) => {
    if (tag === "en") return sourceBundle;
    const load = loaders.get(tag);
    if (!load) return;
    try {
      return parse(tag, await load());
    } catch (error) {
      console.warn("Unavailable translation", tag, error);
    }
  }));
  return chain.filter((bundle): bundle is FluentBundle => !!bundle);
}

let activeChain = await resolveChain(
  typeof navigator !== "undefined" ? navigator.languages ?? [navigator.language] : ["en"],
);

/** Lists all discovered locale tags. */
export function availableLocales(): string[] {
  return ["en", ...loaders.keys()].sort();
}

/** Switches the active locale preference chain, always falling back to English. */
export async function setLocale(preferred: string | readonly string[]): Promise<void> {
  activeChain = await resolveChain(typeof preferred === "string" ? [preferred] : preferred);
}

/** The translated message `id`, with `args` filled in and English fallback. Missing ids show the id. */
export function t(id: string, args?: Record<string, FluentVariable>): string {
  for (const bundle of activeChain) {
    const message = bundle.getMessage(id);
    if (message?.value) {
      return bundle.formatPattern(message.value, args);
    }
  }
  return id;
}
