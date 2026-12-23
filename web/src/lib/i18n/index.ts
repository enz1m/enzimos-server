// Strings come from Fluent catalogues, like the desktop apps, so translators
// work the same way. Any `<tag>.ftl` placed in this directory is discovered
// automatically, with English fallback for every missing key.
import { FluentBundle, FluentResource, type FluentVariable } from "@fluent/bundle";

import english from "./en.ftl?raw";
import { formattingLocale, localeChain } from "./locales";
import { activeLocale, bumpLocale, localeRevision } from "./state.svelte";

const loaders = new Map<string, () => Promise<string>>();
const canonicalTags = new Map<string, string>([["en", "en"]]);
const catalogs = import.meta.glob<string>(["./*.ftl", "!./en.ftl"], {
  query: "?raw",
  import: "default",
});
for (const [path, load] of Object.entries(catalogs)) {
  const rawTag = path.slice(2, -4);
  const lower = rawTag.toLowerCase();
  loaders.set(lower, load);
  canonicalTags.set(lower, rawTag);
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
async function resolveChain(preferred: readonly string[]): Promise<{ chain: FluentBundle[]; primary: string }> {
  const loaded = await Promise.all(
    localeChain(preferred).map(async (tag) => {
      if (tag === "en") return { tag, bundle: sourceBundle };
      const load = loaders.get(tag);
      if (!load) return;
      try {
        return { tag: canonicalTags.get(tag) ?? tag, bundle: parse(tag, await load()) };
      } catch (error) {
        console.warn("Unavailable translation", tag, error);
      }
    }),
  );
  const found = loaded.filter((l) => !!l);
  // English is there at once, but only counts when nothing before it loads.
  return { chain: found.map((l) => l.bundle), primary: found[0]?.tag ?? "en" };
}

function readStoredLocale(): string | null {
  if (typeof localStorage === "undefined") return null;
  try {
    const saved = localStorage.getItem("enzimos-locale");
    if (saved && canonicalTags.has(saved.toLowerCase())) {
      return canonicalTags.get(saved.toLowerCase())!;
    }
  } catch {
    // localStorage unavailable.
  }
  return null;
}

const initialPreference: readonly string[] = (() => {
  const stored = readStoredLocale();
  if (stored) return [stored];
  return typeof navigator !== "undefined" ? navigator.languages ?? [navigator.language] : ["en"];
})();

const initial = await resolveChain(initialPreference);
let activeChain = initial.chain;
bumpLocale(initial.primary);

/** Lists all discovered locale tags in canonical casing (e.g. `zh-Hans`). */
export function availableLocales(): string[] {
  return [...canonicalTags.values()].sort((a, b) => a.toLowerCase().localeCompare(b.toLowerCase()));
}

/** Normalizes any tag to its canonical catalog casing (`zh-hans` -> `zh-Hans`). */
export function canonicalLocale(tag: string): string {
  return canonicalTags.get(tag.trim().toLowerCase()) ?? tag;
}

/** Returns the currently active canonical locale tag. */
export function currentLocale(): string {
  return activeLocale();
}

/** The locale for dates, times and numbers. */
export function dateLocale(): string {
  return formattingLocale(activeLocale(), typeof navigator === "undefined" ? [] : navigator.languages);
}

/** Switches the active locale preference chain, always falling back to English. */
export async function setLocale(preferred: string | readonly string[]): Promise<void> {
  const resolved = await resolveChain(typeof preferred === "string" ? [preferred] : preferred);
  activeChain = resolved.chain;
  bumpLocale(resolved.primary);
}

/** The translated message `id`, with `args` filled in and English fallback. Missing ids show the id. */
export function t(id: string, args?: Record<string, FluentVariable>): string {
  void localeRevision();
  for (const bundle of activeChain) {
    const message = bundle.getMessage(id);
    if (message?.value) {
      return bundle.formatPattern(message.value, args);
    }
  }
  return id;
}
