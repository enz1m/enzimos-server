/**
 * After an update the server can answer in a form that a page loaded before it doesn't know.
 * Such a page is loaded again, but never while someone could lose something.
 */
const QUIET = 30_000;
const KEY = "enzimos-loaded-again-for";
/** What is lost or cut off by loading the page again. */
const OPEN = "dialog[open], .xterm, canvas, video, audio, iframe";
const FIELDS = "input, textarea, select, [aria-checked], [aria-pressed], form button[type=button]";

/** The fields someone went to outside a dialog, with what they held before and the page they are on. */
const visited = new Map<Element, { before: string; page: string }>();
const held = new Set<symbol>();
let lastInput = 0;

/** Keeps the page from being loaded again until the returned function runs. */
export function holdPage(): () => void {
  const hold = Symbol();
  held.add(hold);
  return () => void held.delete(hold);
}

function content(element: Element): string {
  // A form's own buttons can add and remove parts of it, so using one always counts.
  if (element.matches("button:not([aria-checked], [aria-pressed])")) return String(lastInput);
  const { value, checked } = element as HTMLInputElement;
  return JSON.stringify([value, checked, element.getAttribute("aria-checked"), element.getAttribute("aria-pressed")]);
}

function changed(): boolean {
  for (const [element, { before, page }] of visited) {
    // A page can keep what was typed after it takes the field away.
    if (!element.isConnected && page !== location.pathname) visited.delete(element);
    else if (content(element) !== before) return true;
  }
  return false;
}

const harmless = () =>
  !held.size && Date.now() - lastInput >= QUIET && !document.querySelector(OPEN) && !changed();

/** Notices what someone does on the page. Returns what stops it. */
export function watchInput(): () => void {
  const used = (event: Event) => {
    const target = event.target instanceof Element ? event.target : null;
    const field = target?.closest("label")?.control ?? target?.closest(FIELDS);
    if (field && !visited.has(field) && !field.closest("dialog")) visited.set(field, { before: content(field), page: location.pathname });
    lastInput = Date.now();
  };
  const events = ["pointerdown", "keydown", "focusin", "input", "wheel"];
  for (const name of events) addEventListener(name, used, { capture: true, passive: true });
  return () => {
    for (const name of events) removeEventListener(name, used, { capture: true });
  };
}

const start = (from: Document) => from.querySelector("script[type=module][src]")?.getAttribute("src");

/** Whether the server has another page than this one and it can be loaded now. Says so once for each. */
export async function shouldLoadAgain(): Promise<boolean> {
  if (!harmless()) return false;
  try {
    // Replaces the browser's copy too, or loading again could show the old page.
    const response = await fetch(location.pathname, { cache: "reload", credentials: "same-origin" });
    if (!response.ok) return false;
    const next = start(new DOMParser().parseFromString(await response.text(), "text/html"));
    if (!next || next === start(document) || !harmless() || sessionStorage.getItem(KEY) === next) return false;
    sessionStorage.setItem(KEY, next);
    return true;
  } catch {
    // Without storage nothing would stop a loop.
    return false;
  }
}
