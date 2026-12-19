// Strings come from Fluent catalogues, like the desktop apps, so translators
// work the same way. Any `<tag>.ftl` placed in this directory is discovered
// automatically, with English fallback for every missing key.
import { FluentBundle, FluentResource, type FluentVariable } from "@fluent/bundle";

const rawCatalogs = import.meta.glob<string>("./*.ftl", {
  query: "?raw",
  import: "default",
  eager: true,
});

const bundles = new Map<string, FluentBundle>();
for (const [path, source] of Object.entries(rawCatalogs)) {
  const match = /^\.\/([^/]+)\.ftl$/.exec(path);
  if (!match) continue;
  const tag = match[1];
  const bundle = new FluentBundle(tag === "en" ? "en-US" : tag, {
    useIsolating: false,
  });
  const errors = bundle.addResource(new FluentResource(source));
  if (errors.length) console.error(`translation errors (${tag})`, errors);
  bundles.set(tag.toLowerCase(), bundle);
}

const sourceBundle = bundles.get("en");
const usEnglishBundle = bundles.get("en-us");

function resolveChain(preferred: readonly string[]): FluentBundle[] {
  const chain: FluentBundle[] = [];
  const seen = new Set<FluentBundle>();
  const push = (b: FluentBundle | undefined) => {
    if (b && !seen.has(b)) {
      seen.add(b);
      chain.push(b);
    }
  };
  for (const tag of preferred) {
    const lower = tag.toLowerCase();
    push(bundles.get(lower));
    const base = lower.split("-")[0];
    if (base) push(bundles.get(base));
  }
  push(usEnglishBundle);
  push(sourceBundle);
  return chain;
}

let activeChain: FluentBundle[] = resolveChain(
  typeof navigator !== "undefined" ? navigator.languages ?? [navigator.language] : ["en"],
);

/** Lists all discovered locale tags. */
export function availableLocales(): string[] {
  return [...bundles.keys()].sort();
}

/** Switches the active locale preference chain, always falling back to English. */
export function setLocale(preferred: string | readonly string[]): void {
  activeChain = resolveChain(typeof preferred === "string" ? [preferred] : preferred);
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
