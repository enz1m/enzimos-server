import type { Account } from "../api/generated/Account";
import type { Share } from "../api/generated/Share";
import type { ShareLevel } from "../api/generated/ShareLevel";

export const USER_NAME = /^[a-z][a-z0-9_-]{0,31}$/;

export type UserFilter = "all" | "admins" | "needsSetup";

export function userNeedsSetup(account: Account): boolean {
  return !account.sharePassword;
}

export function userShares(accountName: string, shares: Share[]): Array<{ share: Share; level: ShareLevel }> {
  const result: Array<{ share: Share; level: ShareLevel }> = [];
  for (const share of shares) {
    const grant = share.access.find((a) => a.user === accountName);
    if (grant) result.push({ share, level: grant.level });
  }
  return result;
}

export function sortAccounts(accounts: Account[], currentName: string): Account[] {
  return [...accounts].sort((a, b) => {
    if (a.name === currentName) return -1;
    if (b.name === currentName) return 1;
    if (a.role !== b.role) return a.role === "admin" ? -1 : 1;
    return a.name.localeCompare(b.name);
  });
}

export function filterAccounts(accounts: Account[], query: string, filter: UserFilter): Account[] {
  const q = query.trim().toLowerCase();
  return accounts.filter((a) => {
    if (filter === "admins" && a.role !== "admin") return false;
    if (filter === "needsSetup" && !userNeedsSetup(a)) return false;
    if (!q) return true;
    return a.name.toLowerCase().includes(q) || a.role.toLowerCase().includes(q);
  });
}

/**
 * Builds a `share-set` operation payload updating a single user's access level
 * on `share` while preserving all other users and share settings verbatim.
 */
export function buildUserShareUpdate(
  share: Share,
  userName: string,
  nextLevel: string,
): { operation: string; params: Record<string, unknown> } {
  const filtered = share.access.filter((a) => a.user !== userName);
  const access =
    nextLevel === "read" || nextLevel === "write"
      ? [...filtered, { user: userName, level: nextLevel }]
      : filtered;
  if (share.readOnly) {
    return {
      operation: "share-set",
      params: {
        name: share.name,
        access,
        guest: share.guest,
      },
    };
  }
  return {
    operation: "share-set",
    params: {
      name: share.name,
      dataset: share.source,
      access,
      nfs: share.nfs,
      timeMachine: share.timeMachine,
      previousVersions: share.previousVersions,
      guest: share.guest,
    },
  };
}
