import type { Account } from "../api/generated/Account";
import type { EffectiveAccess } from "../api/generated/EffectiveAccess";
import type { Share } from "../api/generated/Share";
import type { ShareGroup } from "../api/generated/ShareGroup";

export const USER_NAME = /^[a-z][a-z0-9_-]{0,31}$/;

type ChangeRequest = { operation: string; params: Record<string, unknown> };

export type UserFilter = "all" | "admins" | "needsSetup";

export function userNeedsSetup(account: Account): boolean {
  return !account.sharePassword;
}

/** The shares an account can open, for whatever reason. */
export function userShares(accountName: string, shares: Share[]): Array<{ share: Share; access: EffectiveAccess }> {
  return shares.flatMap((share) => {
    const access = share.effective.find((e) => e.user === accountName);
    return access && access.level !== "none" ? [{ share, access }] : [];
  });
}

export function groupNameValid(name: string): boolean {
  const length = [...name.trim()].length;
  return length >= 1 && length <= 40;
}

export function groupNameError(
  name: string,
  accounts: Pick<Account, "name">[],
  groups: Pick<ShareGroup, "name">[],
): string {
  const trimmed = name.trim();
  if (!trimmed) return "";
  if ([...trimmed].length > 40) return "Up to 40 characters.";
  const lower = trimmed.toLowerCase();
  if (accounts.some((a) => a.name.toLowerCase() === lower)) {
    return "A person already has this name. Choose a different name for the group.";
  }
  if (groups.some((g) => g.name.toLowerCase() === lower)) {
    return "A group already has this name.";
  }
  return "";
}

/** Builds a `share-group-set` payload adding or removing one member. */
export function buildMembershipUpdate(group: ShareGroup, user: string, member: boolean): ChangeRequest {
  const others = group.members.filter((m) => m !== user);
  return {
    operation: "share-group-set",
    params: { id: group.id, name: group.name, members: member ? [...others, user] : others },
  };
}

function withAccess(share: Share, entries: Record<string, unknown>): ChangeRequest {
  entries = { ...entries, expectedAccess: share.access, expectedGroups: share.groups, expectedGuest: share.guest ?? null };
  if (share.readOnly) return { operation: "share-set", params: { name: share.name, ...entries } };
  return {
    operation: "share-set",
    params: {
      name: share.name,
      dataset: share.source,
      nfs: share.nfs,
      timeMachine: share.timeMachine,
      previousVersions: share.previousVersions,
      ...entries,
    },
  };
}

/** Builds a `share-set` payload changing one group's level on `share`, which makes a public share restricted. */
export function buildGroupShareUpdate(share: Share, group: string, nextLevel: string): ChangeRequest {
  const others = share.groups.filter((g) => g.group !== group);
  const groups = nextLevel === "none" ? others : [...others, { group, level: nextLevel }];
  return withAccess(share, { access: share.access, groups, guest: groups.length ? null : share.guest });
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
 * Builds a `share-set` operation payload updating a single user's own entry
 * on `share` while preserving all other users, groups and share settings.
 * An empty level removes the entry; any other one makes a public share
 * restricted.
 */
export function buildUserShareUpdate(share: Share, userName: string, nextLevel: string): ChangeRequest {
  const others = share.access.filter((a) => a.user !== userName);
  const access = nextLevel ? [...others, { user: userName, level: nextLevel }] : others;
  return withAccess(share, { access, groups: share.groups, guest: nextLevel ? null : share.guest });
}
