// Where the Developer page gets its data: the server's API, or sample data
// on the demo page.
import { sandboxApi } from "../api/client";

export type SandboxSource = typeof sandboxApi;

export let source: SandboxSource = sandboxApi;

/** The demo page replaces the API with sample data. */
export function useSandboxes(next: SandboxSource): void {
  source = next;
}

/** Whether the page is there at all. Off until everything behind it is. */
export const AVAILABLE = import.meta.env.VITE_SANDBOXES === "1";
