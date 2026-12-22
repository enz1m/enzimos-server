import type { FileShare } from "../api/client";

type Named = Pick<FileShare, "name" | "displayName" | "pool">;
const plain = (s: Named) => s.displayName || s.name;

/** A share's name, with its pool only when another share has the same name. */
export function shareTitle(share: Named, all: Named[]): string {
  const name = plain(share);
  const twin = all.some((s) => s.name !== share.name && plain(s).toLowerCase() === name.toLowerCase());
  return twin && share.pool ? `${name} (${share.pool})` : name;
}
