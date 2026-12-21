import type { Account } from "../api/generated/Account";
import type { Pool } from "../api/generated/Pool";
import type { Share } from "../api/generated/Share";
import type { ShareLevel } from "../api/generated/ShareLevel";
import type { StorageOverview } from "../api/generated/StorageOverview";

export const SHARE_NAME = /^[a-z][a-z0-9_-]{0,31}$/;
export const NFS_CLIENT = /^([0-9.]+|[0-9a-fA-F:]+)(\/\d{1,3})?$/;

export type ShareFilter = "all" | "nfs" | "timeMachine" | "attention";

export type ShareDraft = {
  name: string;
  dataset: string;
  levels: Record<string, string>;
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
  level: ShareLevel;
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

/** Two-letter initials for an account name: "mary-jane" -> "MJ", "anna" -> "AN". */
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
  const entries: AvatarEntry[] = share.access.map((grant) => {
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

export function shareUsedBytes(share: Share, storage: StorageOverview): number | null {
  for (const pool of storage.pools) {
    const ds = pool.datasets.find((d) => d.name === share.source);
    if (ds) return ds.usedBytes;
  }
  return null;
}

export function shareNeedsAttention(share: Share, storage: StorageOverview): boolean {
  const pool = sharePool(share, storage);
  if (pool?.locked) return true;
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
      s.access.some((a) => a.user.toLowerCase().includes(q))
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

export function draftFromShare(share: Share | null, accounts: Account[], defaultDataset: string): ShareDraft {
  return {
    name: share?.name ?? "",
    dataset: share?.source ?? defaultDataset,
    levels: Object.fromEntries(
      accounts.map((a) => [a.name, share?.access.find((x) => x.user === a.name)?.level ?? "none"]),
    ),
    anyone: share?.guest ?? "none",
    previousVersions: share?.previousVersions ?? true,
    recycleDays: String(share?.recycleDays ?? 0),
    tmOn: !!share?.timeMachine,
    tmLimit: share?.timeMachine?.maxBytes ? String(Math.round(Number(share.timeMachine.maxBytes) / 1e9)) : "",
    nfsOn: !!share?.nfs,
    nfsClients: share?.nfs?.clients.join(" ") ?? "",
    nfsReadOnly: share?.nfs?.readOnly ?? false,
  };
}

export function isShareDirty(share: Share, draft: ShareDraft, accounts: Account[]): boolean {
  const base = draftFromShare(share, accounts, share.source);
  if (draft.anyone !== base.anyone) return true;
  if (draft.recycleDays !== base.recycleDays) return true;
  if (draft.previousVersions !== base.previousVersions) return true;
  if (draft.tmOn !== base.tmOn) return true;
  if (draft.tmOn && draft.tmLimit.trim() !== base.tmLimit.trim()) return true;
  if (draft.nfsOn !== base.nfsOn) return true;
  if (draft.nfsOn) {
    if (draft.nfsReadOnly !== base.nfsReadOnly) return true;
    if (parseNfsClients(draft.nfsClients).join(" ") !== parseNfsClients(base.nfsClients).join(" ")) return true;
  }
  for (const acc of accounts) {
    if ((draft.levels[acc.name] ?? "none") !== (base.levels[acc.name] ?? "none")) return true;
  }
  return false;
}

export function buildShareRequest(
  draft: ShareDraft,
  editing: Share | null,
): { operation: string; params: Record<string, unknown> } | null {
  if (!SHARE_NAME.test(draft.name)) return null;
  const access = Object.entries(draft.levels)
    .filter(([, level]) => level !== "none")
    .map(([user, level]) => ({ user, level }));
  const guest = draft.anyone === "none" ? null : draft.anyone;
  if (editing?.readOnly) {
    return { operation: "share-set", params: { name: draft.name, access, guest } };
  }
  const clients = parseNfsClients(draft.nfsClients);
  if (!/^\d{1,3}$/.test(draft.recycleDays ?? "0") || Number(draft.recycleDays)>365) return null;
  if (draft.nfsOn && !nfsClientsValid(clients)) return null;
  if (draft.tmOn && (!timeMachineLimitValid(draft.tmLimit) || !Object.values(draft.levels).includes("write"))) {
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
          access,
          nfs,
          timeMachine,
          previousVersions: draft.previousVersions,
          ...(Number(draft.recycleDays) || editing?.recycleDays ? {recycleDays:Number(draft.recycleDays)} : {}),
          guest,
        },
      }
    : null;
}
