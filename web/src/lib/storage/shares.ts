import type { AccessLevel } from "../api/generated/AccessLevel";
import type { Account } from "../api/generated/Account";
import type { Pool } from "../api/generated/Pool";
import type { Share } from "../api/generated/Share";
import type { ShareAccess } from "../api/generated/ShareAccess";
import type { ShareGroup } from "../api/generated/ShareGroup";
import type { SmartGrant } from "../api/generated/SmartGrant";
import type { StorageOverview } from "../api/generated/StorageOverview";
import { isPoolClosed, isPoolLocked } from "./pools.ts";
import { folderWritable, type Pool as SmartPool } from "./smart.ts";
import type { Had } from "../backups/bring";

export const SHARE_NAME = /^[a-z][a-z0-9_-]{0,31}$/;
export const NFS_CLIENT = /^([0-9.]+|[0-9a-fA-F:]+)(\/\d{1,3})?$/;

export type ShareFilter = "all" | "nfs" | "timeMachine" | "attention";

export type ShareDraft = {
  name: string;
  dataset: string;
  visibility: string;
  levels: Record<string, string>;
  accountIds: Record<string, string>;
  groupLevels: Record<string, string>;
  anyone: string;
  previousVersions: boolean;
  recycleDays: string;
  tmOn: boolean;
  tmLimit: string;
  nfsOn: boolean;
  nfsClients: string;
  nfsReadOnly: boolean;
};

export type AvatarEntry = {
  name: string;
  initials: string;
  color: string;
  avatarUrl: string | null;
  level: AccessLevel;
};

const AVATAR_PALETTE = [
  "#1565ef",
  "#0f766e",
  "#7c3aed",
  "#b45309",
  "#be185d",
  "#0369a1",
  "#4338ca",
  "#15803d",
];

export type SmartShare = {
  id: string;
  name: string;
  folder: string;
  pool: string;
  people: { user: string; level: "read" | "write" }[];
};

export function smartShares(pools: Pick<SmartPool, "inventory">[]): SmartShare[] {
  return pools
    .flatMap(({ inventory }) =>
      (inventory?.folders ?? []).flatMap((f) =>
        f.share && !f.retainedUntil && f.grants?.length
          ? [
              {
                id: f.id,
                name: f.share,
                folder: f.name,
                pool: inventory?.name ?? "",
                people: f.grants.map((g) => ({ user: g.nameAtGrant, level: g.edit ? ("write" as const) : ("read" as const) })),
              },
            ]
          : [],
      ),
    )
    .sort((a, b) => a.name.localeCompare(b.name));
}

/** Whether folders can still appear, as after a start. */
export const gettingReady = (pools: Pick<SmartPool, "inventory" | "recordState" | "settling">[]) =>
  pools.some((p) => p.recordState !== "destroyed" && (!p.inventory || p.settling || ["notAnswering", "opening"].includes(p.recordState)));

/** A Smart Pool folder that nobody can open yet. */
export type FreeFolder = {
  id: string;
  name: string;
  pool: string;
  poolName: string;
  canEdit: boolean;
  grants: SmartGrant[];
};

export function freeFolders(pools: SmartPool[]): FreeFolder[] {
  return pools.flatMap((p) =>
    (p.inventory?.folders ?? [])
      .filter((f) => !f.retainedUntil && !f.retired && !f.grants?.length && !f.changingAccess && folderWritable(p, "share", f.area))
      .map((f) => ({ id: f.id, name: f.name, pool: p.pool, poolName: p.inventory?.name ?? "", canEdit: f.canEdit === true, grants: f.grants ?? [] })),
  );
}

export function buildFolderShareRequest(draft: ShareDraft, folder: FreeFolder, accounts: Account[], replaceAccess = false) {
  const people = accounts.filter((a) => ["read", "write"].includes(draft.levels[a.name]));
  if (!people.length || people.some((a) => !a.sharePassword)) return null;
  const editors = folder.canEdit ? people.filter((a) => draft.levels[a.name] === "write").map((a) => a.name) : [];
  return {
    operation: "smart-folder-share",
    params: {
      pool: folder.pool,
      folder: folder.id,
      users: people.map((a) => a.name),
      expectedGrants: folder.grants,
      previousVersions: draft.previousVersions,
      ...(editors.length ? { editors } : {}),
      ...(replaceAccess ? { replaceAccess: true } : {}),
    },
  };
}

export function shareableDataset(name: string): boolean {
  const root = name.split("/")[1];
  return Boolean(root) && !root.startsWith("app-") && !["docker", "vms", "vm-library", "vm-backups"].includes(root);
}

export function accountInitials(name: string): string {
  const parts = name.split(/[-_.\s]+/).filter(Boolean);
  if (parts.length >= 2) return (parts[0][0] + parts[1][0]).toUpperCase();
  return name.slice(0, 2).toUpperCase();
}

/** Deterministic, calm accent color for an account's fallback avatar. */
export function accountColor(name: string): string {
  let hash = 0;
  for (let i = 0; i < name.length; i++) {
    hash = (hash * 31 + name.charCodeAt(i)) >>> 0;
  }
  return AVATAR_PALETTE[hash % AVATAR_PALETTE.length];
}

/**
 * Extracts a profile picture URL from an Account record when the server
 * supplies one, returning null so callers fall back to initials.
 */
export function accountAvatarUrl(account?: Account | null): string | null {
  if (!account) return null;
  const record = account as Account & { avatarUrl?: string | null; avatar?: string | null };
  const url = record.avatarUrl ?? record.avatar ?? null;
  return typeof url === "string" && url.trim().length > 0 ? url : null;
}

/**
 * Builds the stacked avatar list for a share's access list.
 * Shows up to `maxVisible` users and returns the overflow count for a "+N" chip.
 */
export function stackedAccessUsers(
  share: Share,
  accounts: Account[],
  maxVisible = 3,
): { visible: AvatarEntry[]; overflow: number; total: number; label: string } {
  const byName = new Map(accounts.map((a) => [a.name, a]));
  const people = share.effective.filter((e) => e.level !== "none" && e.reason.kind !== "public");
  const entries: AvatarEntry[] = people.map((grant) => {
    const acc = byName.get(grant.user);
    return {
      name: grant.user,
      initials: accountInitials(grant.user),
      color: accountColor(grant.user),
      avatarUrl: accountAvatarUrl(acc),
      level: grant.level,
    };
  });
  const limit = Math.max(1, maxVisible);
  const visible = entries.slice(0, limit);
  const overflow = Math.max(0, entries.length - visible.length);
  const label = entries.length
    ? entries.map((e) => `${e.name} (${e.level})`).join(", ")
    : "No user access";
  return { visible, overflow, total: entries.length, label };
}

export function sharePool(share: Share, storage: StorageOverview): Pool | undefined {
  const poolName = share.source.split("/")[0];
  return storage.pools.find((p) => p.name === poolName);
}

export function sharePoolDown(share: Share, storage: StorageOverview): boolean {
  const pool = sharePool(share, storage);
  if (!pool || isPoolLocked(pool)) return false;
  return (
    (!!pool.lockReason && pool.lockReason !== "read-only") ||
    isPoolClosed(pool) ||
    ["faulted", "unavailable", "suspended", "removed"].includes(pool.health.toLowerCase())
  );
}

export function shareUsedBytes(share: Share, storage: StorageOverview): number | null {
  for (const pool of storage.pools) {
    const ds = pool.datasets.find((d) => d.name === share.source);
    if (ds) return ds.usedBytes;
  }
  return null;
}

export function shareNeedsAttention(share: Share, storage: StorageOverview): boolean {
  const pool = sharePool(share, storage);
  if (pool?.locked || sharePoolDown(share, storage)) return true;
  if (pool && pool.health !== "online" && pool.health !== "ONLINE") return true;
  if (share.guest !== null) return true;
  return false;
}

export function filterShares(
  shares: Share[],
  storage: StorageOverview,
  query: string,
  filter: ShareFilter,
): Share[] {
  const q = query.trim().toLowerCase();
  return shares.filter((s) => {
    if (filter === "nfs" && !s.nfs) return false;
    if (filter === "timeMachine" && !s.timeMachine) return false;
    if (filter === "attention" && !shareNeedsAttention(s, storage)) return false;
    if (!q) return true;
    return (
      s.name.toLowerCase().includes(q) ||
      s.source.toLowerCase().includes(q) ||
      s.effective.some((a) => a.level !== "none" && a.user.toLowerCase().includes(q))
    );
  });
}

export function parseNfsClients(raw: string): string[] {
  return raw.split(/[\s,]+/).filter(Boolean);
}

export function nfsClientsValid(clients: string[]): boolean {
  return clients.length > 0 && clients.every((c) => NFS_CLIENT.test(c) && !/\/0$/.test(c));
}

export function timeMachineLimitValid(raw: string): boolean {
  const trimmed = raw.trim();
  return trimmed === "" || (/^\d+$/.test(trimmed) && Number(trimmed) >= 10);
}

/** A directory lookup must never decide which saved permissions to remove. */
export function unmatchedAccess<T>(entries: T[], accounts: Account[], matches: (entry: T, account: Account) => boolean): T[] {
  return entries.filter((entry) => !accounts.some((account) => matches(entry, account)));
}

/** Those who had a folder in a backup, by whether an account here has their name. */
export function suggested(people: Had[], accounts: Pick<Account, "name">[]) {
  const here = (p: Had) => accounts.some((a) => a.name === p.name);
  return { here: people.filter(here), absent: people.filter((p) => !here(p)).map((p) => p.name) };
}

export function draftFromShare(
  share: Share | null,
  accounts: Account[],
  defaultDataset: string,
  groups: ShareGroup[] = [],
  defaultOwner?: string,
): ShareDraft {
  return {
    name: share?.name ?? "",
    dataset: share?.source ?? defaultDataset,
    visibility: share?.guest ? "public" : "restricted",
    accountIds: Object.fromEntries(accounts.map(a => [a.name, a.uid128])),
    levels: Object.fromEntries(
      [...accounts.map((a) => [
        a.name,
        share ? ownLevel(share, a.name) : defaultOwner && a.name === defaultOwner ? "write" : "",
      ]), ...unmatchedAccess(share?.access ?? [], accounts, (e, a) => e.user === a.name).map(e => [e.user, e.level])],
    ),
    groupLevels: Object.fromEntries([...groups.map((g) => [g.id, groupLevel(share, g.id)]), ...(share?.groups ?? []).map(g => [g.group, g.level])]),
    anyone: share?.guest ?? "read",
    previousVersions: share?.previousVersions ?? true,
    recycleDays: String(share?.recycleDays ?? 0),
    tmOn: !!share?.timeMachine,
    tmLimit: share?.timeMachine?.maxBytes ? String(Math.round(Number(share.timeMachine.maxBytes) / 1e9)) : "",
    nfsOn: !!share?.nfs,
    nfsClients: share?.nfs?.clients.join(" ") ?? "",
    nfsReadOnly: share?.nfs?.readOnly ?? false,
  };
}

export function ownLevel(share: Share | null, user: string): string {
  return share?.access.find((a) => a.user === user)?.level ?? "";
}

export function groupLevel(share: Share | null, group: string): string {
  return share?.groups.find((g) => g.group === group)?.level ?? "none";
}

/** The people with their own entry on a public share, which the entry may let do more than everyone. */
export function keptAccess(share: Share | null): ShareAccess[] {
  return share?.guest ? share.access : [];
}

function draftEntries(draft: ShareDraft, editing: Share | null) {
  if (draft.visibility === "public") {
    return { access: keptAccess(editing).filter(e => draft.levels[e.user]), groups: [], guest: draft.anyone };
  }
  return {
    access: Object.entries(draft.levels)
      .filter(([, level]) => level !== "")
      .map(([user, level]) => ({ user, level })),
    groups: Object.entries(draft.groupLevels)
      .filter(([, level]) => level !== "none")
      .map(([group, level]) => ({ group, level })),
    guest: null,
  };
}

export function hasWriter(draft: ShareDraft, editing: Share | null, groups: ShareGroup[]): boolean {
  const entries = draftEntries(draft, editing);
  return (
    entries.access.some((a) => a.level === "write") ||
    entries.groups.some((e) => e.level === "write" && groups.some((g) => g.id === e.group && g.members.length > 0))
  );
}

export function nfsConflict(draft: ShareDraft): boolean {
  if (!draft.nfsOn || draft.visibility === "public") return false;
  return (
    Object.values(draft.levels).includes("none") || Object.values(draft.groupLevels).some((level) => level !== "none")
  );
}

export function isShareDirty(
  share: Share,
  draft: ShareDraft,
  accounts: Account[],
  groups: ShareGroup[] = [],
): boolean {
  const base = draftFromShare(share, accounts, share.source, groups);
  if (draft.visibility !== base.visibility) return true;
  if (draft.visibility === "public" && draft.anyone !== base.anyone) return true;
  if (draft.recycleDays !== base.recycleDays) return true;
  if (draft.previousVersions !== base.previousVersions) return true;
  if (draft.tmOn !== base.tmOn) return true;
  if (draft.tmOn && draft.tmLimit.trim() !== base.tmLimit.trim()) return true;
  if (draft.nfsOn !== base.nfsOn) return true;
  if (draft.nfsOn) {
    if (draft.nfsReadOnly !== base.nfsReadOnly) return true;
    if (parseNfsClients(draft.nfsClients).join(" ") !== parseNfsClients(base.nfsClients).join(" ")) return true;
  }
  if (Object.keys(base.levels).some(name => draft.levels[name] !== base.levels[name])) return true;
  if (draft.visibility === "public") return false;
  return groups.some((g) => (draft.groupLevels[g.id] ?? "none") !== base.groupLevels[g.id]);
}

export function buildShareRequest(
  draft: ShareDraft,
  editing: Share | null,
  knownGroups: ShareGroup[] = [],
): { operation: string; params: Record<string, unknown> } | null {
  if (!SHARE_NAME.test(draft.name)) return null;
  if (draft.visibility === "public" && editing && !editing.guest &&
    (editing.access.some(e => draft.levels[e.user]) || editing.groups.some(g => draft.groupLevels[g.group] !== "none"))) return null;
  const { access, groups, guest } = draftEntries(draft, editing);
  const expectedAccounts = Object.fromEntries(access
    .filter(entry => !editing?.access.some(old => old.user === entry.user && old.level === entry.level))
    .map(entry => [entry.user, draft.accountIds[entry.user]]));
  const expected = editing
    ? { expectedAccounts, expectedAccess: editing.access, expectedGroups: editing.groups, expectedGuest: editing.guest ?? null }
    : { expectedAccounts };
  if (editing?.readOnly) {
    return { operation: "share-set", params: { name: draft.name, ...expected, access, groups, guest } };
  }
  const clients = parseNfsClients(draft.nfsClients);
  if (!/^\d{1,3}$/.test(draft.recycleDays ?? "0") || Number(draft.recycleDays)>365) return null;
  if (draft.nfsOn && !nfsClientsValid(clients)) return null;
  if (nfsConflict(draft)) return null;
  if (draft.tmOn && (!timeMachineLimitValid(draft.tmLimit) || !hasWriter(draft, editing, knownGroups))) {
    return null;
  }
  const nfs = draft.nfsOn ? { clients, readOnly: draft.nfsReadOnly } : null;
  const timeMachine = draft.tmOn
    ? { maxBytes: draft.tmLimit.trim() ? Number(draft.tmLimit.trim()) * 1e9 : null }
    : null;
  return draft.dataset
    ? {
        operation: "share-set",
        params: {
          name: draft.name,
          dataset: draft.dataset,
          ...expected,
          ...(!editing ? { createOnly: true } : {}),
          access,
          groups,
          nfs,
          timeMachine,
          previousVersions: draft.previousVersions,
          ...(Number(draft.recycleDays) || editing?.recycleDays ? {recycleDays:Number(draft.recycleDays)} : {}),
          guest,
        },
      }
    : null;
}
