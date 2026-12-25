// What a page still has to lose: a running upload or changes that aren't saved.
export type Leaving = { title: string; text: string; confirm: string };

const guards = new Set<() => Leaving | null>();

/** The question to ask before the page changes, if there is one. */
export function leaving(): Leaving | null {
  for (const guard of guards) {
    const question = guard();
    if (question) return question;
  }
  return null;
}

/** The browser asks before the tab is closed or loaded again, until the returned function runs. */
export function holdTab(): () => void {
  const ask = (event: BeforeUnloadEvent) => event.preventDefault();
  addEventListener("beforeunload", ask);
  return () => removeEventListener("beforeunload", ask);
}

/** Asks before this page is left while `question` has something to say. Call it while a component starts. */
export function askBeforeLeaving(question: () => Leaving | null): void {
  $effect(() => {
    guards.add(question);
    return () => guards.delete(question);
  });
}
