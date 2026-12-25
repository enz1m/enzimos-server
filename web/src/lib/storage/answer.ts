import { ApiFailure } from "../api/client";

/** How the last question about the pools ended. After "late" the last known
 * state could hide a disk that failed. "offline" says nothing about the pools. */
export type Answer = "fresh" | "starting" | "busy" | "late" | "offline" | "failed";

/** As long as the server itself shows a busy pool as it last was. */
const LATE = 120_000;
/** The server also says "starting" when its storage service hangs. A slow start
 * may take as long as an update waits for the services. */
const START_LATE = 300_000;
/** Without a question for this long, as in a hidden tab, the wait starts again. */
const PAUSE = 90_000;

/** Only a good answer ends the wait, so ask for "fresh" once everything a page needs has arrived. */
export function poolAnswers() {
  let since: number | undefined;
  let last = 0;
  return (error?: unknown, busy = false): Answer => {
    const code = error instanceof ApiFailure ? error.code : undefined;
    const starting = code === "starting";
    if (busy || starting || code === "storage-state-unavailable") {
      const now = Date.now();
      if (since === undefined || now - last > PAUSE) since = now;
      last = now;
      return now - since >= (starting ? START_LATE : LATE) ? "late" : starting ? "starting" : "busy";
    }
    if (error) return code === "unreachable" ? "offline" : "failed";
    since = undefined;
    return "fresh";
  };
}
