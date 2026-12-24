// The installer's own small catalogues, which its text version reads too.
// They hold only plain `key = text with { $name }` messages.
const files = import.meta.glob<string>("./i18n/*.ftl", { query: "?raw", import: "default", eager: true });

function parse(text: string): Map<string, string> {
  const lines = text.split("\n").filter((line) => /^[a-z]/.test(line));
  return new Map(lines.map((line) => line.split(/ = (.*)/s, 2) as [string, string]));
}

const catalogues = new Map(Object.entries(files).map(([path, text]) => [path.slice("./i18n/".length, -".ftl".length), parse(text)]));

/** A message from the installer itself, in no language yet. */
export type Text = { key: string; args: [string, string][] };

export function say(language: string, key: string, args: Record<string, string | number> = {}): string {
  const text = catalogues.get(language)?.get(key) ?? catalogues.get("en")?.get(key) ?? key;
  return text.replace(/\{ \$(\w+) \}/g, (_, name: string) => String(args[name] ?? ""));
}

/** The browser's language, where the installer speaks it. */
export function preferred(): string {
  for (const wanted of navigator.languages) {
    const base = wanted.toLowerCase().split("-")[0];
    const found = [...catalogues.keys()].find((tag) => tag.toLowerCase().split("-")[0] === base);
    if (found) return found;
  }
  return "en";
}
