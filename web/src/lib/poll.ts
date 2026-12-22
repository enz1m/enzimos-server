/**
 * Repeats `run` while the page can be seen. A hidden page asks for nothing and
 * catches up once when it is shown again. Returns what stops it.
 */
export function pollVisible(run: () => unknown, ms: number) {
  let last = Date.now();
  const tick = () => {
    if (document.hidden) return;
    last = Date.now();
    void run();
  };
  const shown = () => {
    if (Date.now() - last >= ms) tick();
  };
  const timer = setInterval(tick, ms);
  document.addEventListener("visibilitychange", shown);
  return () => {
    clearInterval(timer);
    document.removeEventListener("visibilitychange", shown);
  };
}
