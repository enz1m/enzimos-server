import { holdPage } from "./updated";

export type Leaving = { title: string; text: string; confirm: string };

const guards = new Set<() => Leaving | null>();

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
  const release = holdPage();
  addEventListener("beforeunload", ask);
  return () => {
    release();
    removeEventListener("beforeunload", ask);
  };
}

/** Asks before this page is left while `question` has something to say. Call it while a component starts. */
export function askBeforeLeaving(question: () => Leaving | null): void {
  $effect(() => {
    guards.add(question);
    return () => guards.delete(question);
  });
}
