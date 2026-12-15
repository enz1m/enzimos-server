// Strings come from Fluent catalogues, like the desktop apps, so translators
// work the same way. Only English exists so far.
import { FluentBundle, FluentResource, type FluentVariable } from "@fluent/bundle";
import en from "./en.ftl?raw";

const bundle = new FluentBundle("en-US", { useIsolating: false });
const errors = bundle.addResource(new FluentResource(en));
if (errors.length) console.error("translation errors", errors);

/** The translated message `id`, with `args` filled in. Missing ids show the id. */
export function t(id: string, args?: Record<string, FluentVariable>): string {
  const message = bundle.getMessage(id);
  if (!message?.value) return id;
  return bundle.formatPattern(message.value, args);
}
