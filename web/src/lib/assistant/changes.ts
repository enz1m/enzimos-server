import { onMount } from "svelte";
import type { AssistantChat } from "../api/generated/AssistantChat";

const changes = new EventTarget();

export function onAssistantChange(refresh: () => void) {
  onMount(() => {
    changes.addEventListener("change", refresh);
    return () => changes.removeEventListener("change", refresh);
  });
}

export function notifyChanges(previous: AssistantChat | null, next: AssistantChat) {
  if (!previous || previous.id !== next.id) return;
  const pending = new Set(previous.items.filter(({ entry }) =>
    entry.kind === "card" && (entry.card.state === "waiting" || entry.card.state === "running")
  ).map(({ id }) => id));
  if (next.items.some(({ id, entry }) => pending.has(id) && entry.kind === "card" &&
    (entry.card.state === "done" || entry.card.state === "started"))) {
    changes.dispatchEvent(new Event("change"));
  }
}
