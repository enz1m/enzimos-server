export type ToastTone = "info" | "success" | "warning" | "error";
export type Toast = { id: number; tone: ToastTone; title: string; body?: string };

let next = 1;
const timers = new Map<number, ReturnType<typeof setTimeout>>();

/** The visible toasts, newest last. */
export const toasts = $state<Toast[]>([]);

/** Shows a toast; it dismisses itself after `ms` unless `ms` is 0. */
export function showToast(tone: ToastTone, title: string, body?: string, ms = 6000): number {
  for (let i = toasts.length - 1; i >= 0; i--) {
    const t = toasts[i];
    if (t.tone === tone && t.title === title && (t.body ?? "") === (body ?? "")) {
      dismissToast(t.id);
    }
  }
  const id = next++;
  toasts.push({ id, tone, title, body });
  if (ms > 0) {
    timers.set(id, setTimeout(() => dismissToast(id), ms));
  }
  return id;
}

export function dismissToast(id: number): void {
  const timer = timers.get(id);
  if (timer !== undefined) {
    clearTimeout(timer);
    timers.delete(id);
  }
  const index = toasts.findIndex((t) => t.id === id);
  if (index >= 0) toasts.splice(index, 1);
}

/** Dismisses all transient (non-error) toasts, e.g. on page navigation. */
export function clearTransientToasts(): void {
  for (let i = toasts.length - 1; i >= 0; i--) {
    if (toasts[i].tone !== "error") dismissToast(toasts[i].id);
  }
}
