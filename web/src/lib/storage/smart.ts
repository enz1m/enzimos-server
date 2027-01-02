import type { Account } from "../api/generated/Account";
import type { SmartArea } from "../api/generated/SmartArea";
import type { SmartGrant } from "../api/generated/SmartGrant";
import type { SmartPreset } from "../api/generated/SmartPreset";
import type { StorageDisk } from "../api/generated/StorageDisk";
import type { Operation } from "../api/generated/Operation";
import type { Had } from "../backups/bring";

export type Text = (key: string, args?: Record<string, string | number>) => string;

export type Disk = { id: string; byId: string; model: string; serial: string; sizeBytes: number };
export type Member = { disk: Disk; records_guid: string };
export type Revision = { installation: string; pool: string; digest: string; txid: string; generation: number };
export type EditingHold =
  | "diskMissing"
  | "diskChanged"
  | "diskUnreliable"
  | "unreadable"
  | "cutOff"
  | "needsRepair"
  | "checkFailed"
  | "missingCopy"
  | "checking"
  | "moving"
  | "opening"
  | "reopening"
  | "openFailed"
  | "rereading";
/** A Fast mirror or double parity stays read-only until a new disk is in, even
 * once the pool goes on without the missing one. */
export const needsNewDisk = (i: Inventory | null | undefined, area: string) =>
  Boolean(i?.fastMirrors?.some((m) => m.fsUuid === area) || i?.paritySets?.some((p) => p.fs_uuid === area && p.policy?.recipe?.p === 2));
/** Whether enough disks of this storage are there to hold all its files. Null when the server can't tell. */
export function filesOnDisks(i: Inventory | null | undefined, area: string): boolean | null {
  if (!i) return null;
  const set = i.paritySets?.find((p) => p.fs_uuid === area);
  const mirror = i.fastMirrors?.find((m) => m.fsUuid === area);
  // The newest files may be only in the SSD cache.
  const cached = i.cacheAttachments?.some((c) => [area, set?.home_id].includes(c.homeId));
  const behind = i.folders?.some((f) => f.area === area && i.disksBehind?.folders.includes(f.name));
  const unsure = cached || behind;
  if (set) {
    const groups = parityGroups(i, set);
    if (groups.some((g) => g.spare < 0)) return false;
    return groups.every((g) => g.known) && !unsure ? true : null;
  }
  const retired = i.retired ?? [];
  const named = [...(i.members ?? []), ...retired].filter((m) => m.disk.serial);
  const lost = (i.disksMissing ?? []).map((d) => named.find((m) => d.endsWith(`(${m.disk.serial})`))?.records_guid);
  const gone = (guids: string[] = []) => guids.filter((g) => lost.includes(g) || retired.some((m) => m.records_guid === g)).length;
  if (mirror) return gone(mirror.ssdSide) && gone(mirror.hddSide) ? false : null;
  const level = i.bindings?.find((b) => b.fs_uuid === area);
  if (level?.striped) {
    if (unsure) return null;
    if (i.missingPairs?.[area]?.length) return false;
    const state = i.areas?.find((a) => a.id === area);
    return state?.salvage === "known" && state.readable ? true : null;
  }
  const away = gone(level?.legs);
  if (level && away > { fast: 0, safe: 1, superSafe: 2 }[level.preset]) return false;
  return away && lost.every(Boolean) && !unsure ? true : null;
}
const closedText = (known: boolean | null) => (known ? "" : known === false ? "-parts" : "-unknown");
export function waitingForReplacement(i: Inventory | null | undefined, area: string) {
  const set = i?.paritySets?.find((p) => p.fs_uuid === area);
  return !set || parityGroups(i, set).some((g) => g.missing > 0 && !g.filling);
}

/** Show only access that the inventory confirms after a disk was left out. */
export function reviewedLossAccess(i: Inventory | null | undefined) {
  let allWritable = Boolean(i);
  const readOnly: string[] = [];
  const awaitingParityReplacement: string[] = [];
  for (const folder of i?.folders ?? []) {
    if (folder.retainedUntil) continue;
    const set = i?.paritySets?.find((p) => p.fs_uuid === folder.area);
    const parity = set && i?.paritySetStatus?.find((p) => p.homeId === set.home_id);
    const mirror = i?.fastMirrorStatus?.find((m) => m.fsUuid === folder.area);
    const area = i?.areas.find((a) => a.id === folder.area);
    const writable = (set ? parity?.writable && !parity.unresolvedScrub : (mirror ?? area)?.writable) === true;
    const readable = folderLayout(i, folder.area).readable;
    if (writable && readable && !folder.editingHold && folder.canEdit !== false && !folder.full && !folder.changingAccess) continue;
    allWritable = false;
    if (!readable || folder.editingHold === "unreadable" || folder.editingHold === "opening") continue;
    if (parity?.mounted && !parity.writable && parity.unresolvedScrub && waitingForReplacement(i, folder.area))
      awaitingParityReplacement.push(folder.name);
    else readOnly.push(folder.name);
  }
  return { allWritable, readOnly, awaitingParityReplacement };
}

/** The page asks which copy of this mirror to keep. */
const asksForCopy = (i: Inventory | null | undefined, area: string) =>
  Boolean(i?.fastMirrorStatus?.some((m) => m.fsUuid === area && !m.mounted && m.nextAction === "choose-copy" && m.keepSides?.length));

/** The button on the pool's page that takes returned disks back. */
export const returnedButton = (pool: Pool) =>
  copiesNewest(pool)
    ? "smart-copy-newest"
    : pool.decision?.apart
      ? "smart-bring-together"
      : pool.decision?.usableAgain
        ? "smart-use-disk-again"
        : allMembersCurrent(pool)
          ? "smart-reconnected-review"
          : null;

export const holdMessage = (folder: Folder, i: Inventory | null | undefined, t: Text, pool?: Pool): string | null => {
  if (folder.survivor) return t("smart-survivor-" + folder.survivor, { folder: folder.name });
  if (folder.recovery) {
    if (folder.recovery.key) return t(folder.recovery.key === "old" ? "smart-return-old-key" : "smart-return-locked");
    if (!folder.recovery.connected && folder.recovery.encrypted) return t("smart-return-check", { disk: folder.recovery.disk });
    return folder.recovery.connected
      ? t("smart-return-connected")
      : t("smart-return-reconnect", { disk: folder.recovery.disk });
  }
  if (folder.retired) return t("smart-return-closed");
  if (pool && opening(pool)) return t("smart-opening-hold");
  const readable = !i || folderLayout(i, folder.area).readable;
  if (pool?.reopens && ["diskMissing", "diskChanged", "needsRepair", "unreadable", "cutOff"].includes(folder.editingHold ?? (readable ? "" : "unreadable")))
    return t(readable ? "smart-hold-review" : "smart-hold-closed-unknown");
  const copy = i && readable ? [t("smart-hold-copy")] : [];
  if (["diskMissing", "diskChanged", "needsRepair", "unreadable"].includes(folder.editingHold ?? "") && pool?.recovery?.action === "adjudicate" && !pool.job) {
    const button = returnedButton(pool);
    if (button) return t("smart-hold-returned", { button: t(button) });
  }
  if (!readable && asksForCopy(i, folder.area)) return t("smart-closed-title", { folders: folder.name });
  if (!readable && !["unreadable", "cutOff", "moving", "rereading"].includes(folder.editingHold ?? ""))
    return t("smart-hold-closed" + closedText(filesOnDisks(i, folder.area)));
  switch (folder.editingHold) {
    case "cutOff":
      return t("smart-hold-cut-off");
    case "diskMissing":
      return [
        ...(needsNewDisk(i, folder.area) ? [t("smart-hold-new-disk"), ...copy] : [t("smart-hold-missing")]),
        t("smart-newest-hidden", { count: i?.disksMissing?.length || 1 }),
      ].join(" ");
    case "diskChanged":
      return [t("smart-hold-old-disk"), ...(needsNewDisk(i, folder.area) ? copy : [])].join(" ");
    case "diskUnreliable":
      return t("smart-hold-unreliable");
    case "unreadable":
      return t("smart-hold-unreadable");
    case "needsRepair":
      return [t(waitingForReplacement(i, folder.area) ? "smart-hold-repair" : "smart-hold-review"), ...copy].join(" ");
    case "checkFailed":
      return t("smart-hold-check-failed");
    case "missingCopy":
      return t("smart-missing-copy", { folders: folder.name });
    case "checking":
      return t("smart-hold-checking");
    case "moving":
      return t("smart-move-hold");
    case "opening":
      return t("smart-opening-hold");
    case "openFailed":
      return t("smart-open-failed");
    case "reopening":
      return t("smart-reopening-hold");
    case "rereading":
      return t("smart-hold-rereading");
    default:
      return null;
  }
};
export type Folder = {
  retired?: boolean;
  unreplayed?: boolean;
  survivor?: "available" | "incomplete" | "copied";
  recovery?: { disk: string; connected: boolean; encrypted?: boolean; key?: "old" | "locked"; copy?: string | null } | null;
  changingAccess?: boolean;
  name: string;
  share?: string | null;
  id: string;
  area: string;
  retainedFrom: string | null;
  retainedUntil: number | null;
  snapshots: number;
  history?: {name:string; createdAt:number; automatic?:string[]}[];
  snapshotPolicy?: SnapshotPolicy;
  snapshotWaiting?: "busy" | "room" | "clock" | "limit" | null;
  snapshotWaitingFor?: "check" | "repair" | "copy" | "audit" | "prepare" | null;
  snapshotsTrimmedAt?: number | null;
  snapshotsClearing?: boolean;
  grants: SmartGrant[];
  previousVersions?: boolean;
  recordedGrants?: number;
  publication: string[] | null;
  editors?: string[] | null;
  canEdit?: boolean;
  editingHold?: EditingHold | null;
  full?: boolean;
};
import type { SnapshotPolicy } from "../api/generated/SnapshotPolicy";
import type { HostBudgetSummary, ParitySetStatus, RebuildSample } from "./layout";

type Binding = { striped?: { min_reader: number }; fs_uuid: string; legs: string[]; preset: SmartPreset; exclusive_folder?: string | null };
export type DeviceChange = {
  area: string;
  folder: string | null;
  undo: boolean;
  lost?: boolean;
  repairs?: boolean;
  open: boolean;
  percent: number | null;
  problem: "disk" | "space" | "failed" | null;
};
export type ParityTierRecord = {
  tier_index: number;
  kind: "raid5Ppl" | "raid1Mirror";
  md_uuid: string;
  devid: number;
  member_bytes: number;
  state: string;
  members: { member_guid: string }[];
};
export type ParitySetRecord = {
  home_id: string;
  fs_uuid: string;
  md_uuid: string;
  member_bytes: number;
  state: string;
  policy?: {
    recipe?: { kind?: string; p?: number };
    scope?: { mode?: string };
  };
  members: { member_guid: string }[];
  extra_tiers?: ParityTierRecord[];
  ready?: { bytes: number };
};
export type ActiveExpandJob = {
  homeId: string;
  tierIndex: number;
  kind: "raid5Ppl" | "raid1Mirror";
  phase: string;
  bytesProved: number;
  waitsFor?: string | null;
  foldersClosed?: boolean;
  missingMembers?: string[];
  totalBytes: number;
  percent: number;
};
/** The only connected copy of a folder, when the missing one can be newer. */
export type OlderCopy = { side: "ssd" | "hdd"; certain: boolean };
export type FastMirrorStatus = {
  homeId: string;
  fsUuid: string;
  mdUuid: string;
  mounted: boolean;
  writable: boolean;
  degraded: boolean;
  /** What was saved before a power cut is read before it opens by itself. */
  rereading?: boolean;
  rebuilding?: boolean;
  rebuildProgress?: string | null;
  rebuildBytesPerSecond?: number | null;
  rebuildEtaSeconds?: number | null;
  rebuildHistory?: RebuildSample[];
  firstPass?: number;
  fasterAfterRestart?: boolean;
  newDisk?: boolean;
  preparing?: number;
  failuresTolerated: number;
  missingSide?: string | null;
  rebuildInPlace?: boolean;
  /** The disk of the missing side, if it was left out for being slow. */
  slowDisk?: string;
  /** The disks of the missing side, if they are connected but stopped working. */
  stopped?: string[];
  /** Keeping the only copy that can be kept loses newer files. */
  losesNewer?: boolean;
  /** Making the missing copy again on its own disks failed. */
  rebuildFailed?: boolean;
  /** Disks that can't be read, while the owner is asked which copy to keep. */
  unreadable?: string[];
  keepSides?: ("ssd" | "hdd")[];
  olderCopy?: OlderCopy;
  newerCopy?: { disks: Member[]; folders: string[]; certain: boolean; opened: number; copied?: string };
  newerConnected?: boolean;
  /** The only side that takes saves, because somebody chose that. */
  savesOn?: "ssd" | "hdd";
  unchecked?: boolean;
  refusing?: string[];
  warning?: string | null;
  nextAction?: string | null;
};
export type CacheRuntimeStatus = {
  homeId: string;
  mode: "writeThrough" | "writeBack";
  ownership: string;
  mounted: boolean;
  writable: boolean;
  degraded: boolean;
  bypassed: boolean;
  fenced: boolean;
  failed?: boolean;
  readErrorSsds?: string;
  nrDirty?: number | null;
  warning?: string | null;
  nextAction?: string | null;
};
type Inventory = {
  spaceByArea?: Record<string, { totalBytes?: number; freeBytes: number }>;
  missingPairs?: Record<string, string[]>;
  name: string;
  health: string;
  members: Member[];
  retired: Member[];
  bindings: Binding[];
  areas: SmartArea[];
  folders: Folder[];
  usedBytes?: number | null;
  scrubVerified: boolean;
  degradedHomes?: string[];
  disksMissing?: string[];
  sparesMissing?: string[];
  disksBehind?: { disks: string[]; folders: string[]; cached: string[]; workloads: string[]; comparing?: string[]; comparedPercent?: number | null } | null;
  /** Folders that lose files if one more disk fails. */
  exposed?: string[];
  unguardedSaves?: string[];
  fastMirrors?: { fsUuid: string; homeId: string; ssdSide?: string[]; hddSide?: string[]; exportedSectors?: number }[];
  writersActive?: boolean;
  paritySets?: ParitySetRecord[];
  growthRequest?: "disconnected" | "retrying" | "unreadable" | "changed" | "waiting" | "space" | "prepare" | null;
  activeExpandJob?: ActiveExpandJob | null;
  creating?: { name: string | null; percent: number; canStop: boolean } | null;
  preparing?: { homeId: string; name: string | null; percent: number }[];
  deviceChange?: DeviceChange | null;
  /** For each disk of a Parity folder, why it can't be copied while it stays in use. Empty if it can. */
  protectedReplace?: Record<string, string>;
  parityHealth?: string;
  paritySetStatus?: ParitySetStatus[];
  fastMirrorHealth?: string;
  fastMirrorStatus?: FastMirrorStatus[];
  cacheHealth?: string;
  cacheStatus?: CacheRuntimeStatus[];
  cacheAttachments?: { homeId: string; originUuid: string; cacheMembers: string[] }[];
  quarantinedReason?: string | null;
  parityQuarantinedReason?: string | null;
  activeIntentJob?: { kind: string; progress: string } | null;
};

export function folderLayout(inventory: Inventory | null | undefined, id: string) {
  const mirror = inventory?.fastMirrorStatus?.find(m => m.fsUuid === id);
  if (mirror || inventory?.fastMirrors?.some(m => m.fsUuid === id)) {
    return { label: "ui-smart-pool-fast-mirror", readable: Boolean(mirror?.mounted) };
  }
  const parity = inventory?.paritySets?.find(p => p.fs_uuid === id);
  if (parity) {
    const job = inventory?.activeExpandJob;
    if (job?.homeId === parity.home_id && job.foldersClosed) {
      return { label: "ui-smart-pool-distributed-parity", readable: false, growing: true };
    }
    const status = inventory?.paritySetStatus?.find(p => p.homeId === parity.home_id);
    return { label: "ui-smart-pool-distributed-parity", readable: status?.mounted ?? (parity.state === "ready"), shortRecovery: status?.shortRecovery };
  }
  const area = inventory?.areas.find(a => a.id === id);
  const single = area?.preset === "fast" && inventory?.bindings.find(b => b.fs_uuid === id)?.legs.length === 1;
  return {
    label: single ? "ui-smart-pool-unsafe" : area ? "smart-" + area.preset : "ui-smart-pool-unknown",
    readable: Boolean(area?.readable),
  };
}

function parityGroups(inventory: Inventory | null | undefined, set: ParitySetRecord) {
  const parity = set.policy?.recipe?.p ?? 1;
  const status = inventory?.paritySetStatus?.find((s) => s.homeId === set.home_id);
  const retired = new Set(inventory?.retired?.map((m) => m.records_guid));
  return [set, ...(set.extra_tiers ?? [])].map((group, n) => {
    const lost = group.members.filter((m) => retired.has(m.member_guid)).length;
    const now = status?.groups?.[n];
    const missing = Math.max(lost, now?.missing ?? 0);
    return { known: typeof now?.missing === "number", missing, spare: (n ? 1 : parity) - missing, filling: now?.missing === 1 && now.filling };
  });
}
/** How many more disks the least protected group can lose. Negative when files are lost. */
export const paritySpare = (inventory: Inventory, set: ParitySetRecord) => Math.min(...parityGroups(inventory, set).map((g) => g.spare));
/** What the next failed disk means for a Parity folder, by the group that has lost the most. Null when the server can't tell. */
export function parityOutlook(inventory: Inventory | null | undefined, set: ParitySetRecord): string | null {
  const job = inventory?.activeExpandJob;
  if (job?.homeId === set.home_id && (job.foldersClosed || job.missingMembers?.length)) return null;
  const parity = set.policy?.recipe?.p ?? 1;
  const status = inventory?.paritySetStatus?.find((s) => s.homeId === set.home_id);
  const groups = parityGroups(inventory, set);
  const known = groups.every((g) => g.known);
  const spare = Math.min(...groups.map((g) => g.spare));
  if (spare < 0) return "smart-outlook-lost";
  const short = groups.filter((g) => g.missing);
  if (short.length) return short.every((g) => g.filling) ? "smart-outlook-filling" : "smart-outlook-missing";
  if (!known || status?.state !== "ready" || !status.mounted || status.unresolvedScrub) return null;
  if (parity > 1) {
    // New files may exist only on the two SSDs of a cache for a while.
    const cached = inventory?.cacheAttachments?.some((c) => c.homeId === set.home_id);
    if (cached && inventory?.cacheStatus?.find((c) => c.homeId === set.home_id)?.mode !== "writeThrough") return null;
    return "smart-outlook-two";
  }
  return groups.length > 1 ? "smart-outlook-groups" : "smart-outlook-one";
}

export const diskNames = (list: Member[]) => list.map((m) => `${m.disk.model} (${m.disk.serial})`).join(", ");

export function lostFast(inventory: Inventory, area: string | undefined) {
  const legs = inventory.bindings.find((b) => b.fs_uuid === area)?.legs ?? [];
  return {
    folder: inventory.folders.filter((f) => f.area === area).map((f) => f.name).join(", "),
    disks: diskNames((inventory.retired ?? []).filter((m) => legs.includes(m.records_guid))),
    /** It was on one disk, so nothing is left of it. */
    alone: legs.length === 1,
  };
}

export function olderFolder(inventory: Inventory | null | undefined, fm: FastMirrorStatus) {
  const mirror = inventory?.fastMirrors?.find((m) => m.homeId === fm.homeId);
  const other = (fm.olderCopy?.side === "ssd" ? mirror?.hddSide : mirror?.ssdSide) ?? [];
  return {
    folder: inventory?.folders.find((f) => f.area === fm.fsUuid)?.name ?? "",
    disks: diskNames([...(inventory?.members ?? []), ...(inventory?.retired ?? [])].filter((m) => other.includes(m.records_guid))),
  };
}

export function shutdownMayStall({ inventory, decision }: Pool) {
  if (decision?.waiting?.for === "onlyCopy" && decision.expected.some((m) => m.state === "missing")) return true;
  return Boolean(inventory?.folders.some((f) => !f.retired && !f.retainedUntil && filesOnDisks(inventory, f.area) === false));
}

export function parityDiskStates(pool: Pool, area: string) {
  const set = pool.inventory?.paritySets?.find(s => s.fs_uuid === area);
  if (!set) return [];
  const decision = pool.decision;
  const matches = decision && same(decision.revision, pool.revision);
  const members = [set, ...(set.extra_tiers ?? [])].flatMap(group => group.members.map(m => m.member_guid));
  return [...new Set(members)].map(guid => {
    const member = pool.inventory?.members.find(m => m.records_guid === guid);
    const entry = matches ? decision.expected.find(m => m.expected.records_guid === guid) : undefined;
    const state = entry?.state;
    // A disk can have the current pool record while its files still await comparison.
    const disk = member?.disk ?? entry?.expected.disk;
    const excluded = disk && pool.inventory?.disksMissing?.includes(`${disk.model.trim()} (${disk.serial})`);
    const status = state === "missing" ? "missing"
      : state === "corrupt" ? "unreadable"
      : (state === "returned" || state === "current") && pool.returned?.[guid] === "different" && pool.behindAreas?.[guid]?.includes(area) ? "behind"
      : state === "current" && !excluded && decision?.verified.includes(guid) && !pool.returned?.[guid] ? "current"
      : "unknown";
    return { guid, disk, status };
  });
}

export const closedFolders = (pool: Pool) =>
  pool.recordState === "enrolled" && !pool.job && pool.inventory && !pool.inventory.deviceChange
    ? pool.inventory.folders
        .filter((f) => !f.retainedUntil && f.editingHold !== "rereading" && !asksForCopy(pool.inventory, f.area) && !folderLayout(pool.inventory, f.area).growing && !folderLayout(pool.inventory, f.area).readable)
        .map((f) => f.name)
    : [];

/** Whether these folders are closed only because of a repair that is running well. */
export const closedByRepair = (pool: Pool, shut: string[]) => {
  const { rebuild, recovery, inventory, findings, decision } = pool;
  return Boolean(
    recovery?.action === "repairing" && rebuild?.closedForRepair && !rebuild.failed && !rebuild.review && !rebuild.broken &&
      !inventory?.disksBehind && !decision?.review && !findings?.damaged && !findings?.unlisted &&
      inventory?.folders.filter((f) => shut.includes(f.name)).every((f) => rebuild.folders?.includes(f.name) && filesOnDisks(inventory, f.area)),
  );
};

export const disksBehind = (pool: Pool) =>
  ["cutOff", "onlyCopy"].includes(pool.decision?.waiting?.for ?? "") &&
  pool.decision!.expected.some((m) => m.state === "returned") &&
  !pool.decision!.expected.some((m) => m.state === "missing");

export const copiesNewest = (pool: Pool) => pool.decision?.waiting?.for === "copy";

/** The open folders leave out their newest files until the owner decides about a disk that is back. */
export const newestWaiting = (pool: Pool) =>
  Boolean(pool.decision?.expected.some((m) => m.state === "returned")) &&
  !pool.decision!.expected.some((m) => m.state === "missing") &&
  pool.decision!.waiting?.for !== "older" &&
  !keepsReturned(pool);

export function recoveryFolders(pool: Pool) {
  const decision = pool.decision;
  if (!decision || !same(decision.revision, pool.revision) || !Array.isArray(decision.folders)) return null;
  return decision.folders;
}

export type Decision = {
  folders?: { id: string; name: string; affected: boolean; layout?: string | null; parityP?: number | null; moving?: { lost: string[]; survives: boolean } | null; olderCopy?: (Partial<OlderCopy> & { newer: string[] }) | null }[] | null;
  expected: { expected: Member; state: string }[];
  verified: string[];
  retired: Member[];
  /** Folders with their only copy on a disk that came back and can't be left out. */
  needed?: Record<string, string[]>;
  /** The disk that came back and only missed saves. */
  usableAgain?: string | null;
  /** The disks that were connected last can be brought together. */
  apart?: boolean;
  offlineReady: boolean;
  affected: string[] | null;
  poolName?: string | null;
  waiting?: { for: string; folders?: string[]; held?: boolean } | null;
  revision: Revision;
  review: null | { pool: string; kind: string; keep: string[]; confirm: string; requiresOffline: boolean };
};
export type DiskErrors = {
  model: string;
  serial: string;
  blocks: number;
  history: { at: number; damaged: number; failed: number }[] | null;
};
export type Pool = {
  pool: string;
  settling?: boolean;
  rebuild?: { stage?: string; unattended?: boolean; folders?: string[]; closedForRepair?: boolean; failed?: unknown; review?: boolean; broken?: boolean } | null;
  fileCheck?: { done: number; total: number };
  checkFindings?: {
    problem: string | null;
    mayBeDamaged?: boolean;
    interrupted?: boolean;
    areas: string[];
    repaired: DiskErrors[];
    /** Disks with failed reads or writes, although all files are complete. */
    failed: DiskErrors[];
    folders: string[];
    /** Files without checksums, whose copies may differ after a failed write. */
    unchecked: string[];
  };
  /** A connected disk that lost saves. The pool can go on without it unless
   *  folders need it. Going on without it cuts off these VMs and apps. */
  leaveDisk?: { member: string; name: string; seq: string | null; needed: { name: string; deleted: boolean }[]; cache: boolean; mirror: boolean; vms: string[]; apps: string[] };
  /** The disk that the pool is just going on without. */
  leaving?: { member: string; name: string };
  /** Folders with files that the last check could not read. */
  damagedFolders?: string[];
  findings?: {
    damaged: number;
    unchecked: number;
    unlisted: number;
    unsaved: boolean;
    savable?: boolean;
    unused?: boolean;
  };
  recordState: string;
  needsDiskKey?: boolean;
  /** A known name used when the verified layout is unavailable. */
  name?: string | null;
  /** Verified current members whose device paths are all absent. */
  disconnectedDisks?: Disk[];
  canCheckRemaining?: boolean;
  canAbortCacheReplacement?: boolean;
  unfinishedMirror?: { homeId: string; name: string };
  reshape?: {
    canCancel: boolean;
    stopped?: string[];
    behind?: string[];
    /** The old disk stays in use while it is copied, and all folders stay open. */
    beside?: boolean;
    /** Some parts have moved, so the replacement can only pause. */
    split?: boolean;
    stage?: string;
    percent?: number | null;
    problem?: string | null;
  };
  revision: Revision | null;
  space?: {
    /** All disks together, before copies and parity take their part. */
    sizeBytes: number | null;
    usedBytes: number | null;
    /** The protection with the least room left, with what its files can use. Null when unknown. */
    fullest?: { protection: string; usedBytes: number; sizeBytes: number } | null;
    protections?: { protection: string; usedBytes: number | null; freeBytes: number | null; usedPercent: number | null }[] | null;
  };
  inventory?: Inventory;
  decision?: Decision;
  keepDisks?: string[];
  returned?: Record<string, string>;
  behindAreas?: Record<string, string[]>;
  /** All disks are connected and nothing speaks against them. This is what opens the pool. */
  reopens?: "unlock" | "wait" | "restart";
  /** That has failed before, so going on without a disk is offered too. */
  reopenFailed?: boolean;
  oldDisk?: string | null;
  /** The old disk, if the server can use it again by itself. */
  useAgain?: Pick<Member["disk"], "id" | "model" | "serial" | "sizeBytes"> | null;
  planSha256?: string;
  job?: { id: string; kind: string; name: string; members?: Member[]; folders?: [string, string][]; planSha256?: string; goBack?: object };
  provision?: { action: string; confirm: string; revision?: Revision };
  repair?: { action: string; closed?: boolean; whole?: boolean; unreliable?: boolean; checkAfterMirror?: boolean; area?: string; empty?: boolean; unreadable?: boolean; member?: string; candidates?: string[]; targets?: string[]; mirrorDone?: string | null; single?: boolean; returned?: string | null; stopped?: string | null; mayBeDamaged?: boolean; offline?: string[]; mayClose?: string[]; needed?: [number, number] | null };
  recovery: {
    movePaused?: boolean;
    action: string;
    pool: string;
    job: string | null;
    revision: Revision | null;
    lifecycle: string;
    reason: string;
    prerequisite: string;
    effect: string;
  };
  /** Parity folders no repair brings back. `back` names their disks that are connected again. */
  lostFolders?: { copied: boolean; area: string; folders: string; disks: string; back: string }[];
  audit?: { folders: Record<string, { uncheckedFiles: number; owners: Record<string, number> }> };
  schedule?: { interrupted?: boolean; days: number; lastCompleted?: number; failedAt?: number; next?: number };
};
export type Status = {
  supported: boolean;
  version?: number;
  protected?: string[];
  pools: Pool[];
  hostBudget?: HostBudgetSummary;
  activity?: { id: string; kind: string; progress: string };
  busy?: boolean;
};
export type Params = Record<string, unknown>;
export type Draft = { kind: string; folderName?: string; pool?: Pool; folder?: Folder; area?: string; /** Who had the folder in the backup it came from. */ people?: Had[] };
export type Request = { operation: string; params: Params };
export const presets: SmartPreset[] = ["safe", "superSafe", "fast"];
export const minimum = { safe: 2, superSafe: 3, fast: 1 };

export function startingGiB(preset: SmartPreset | null, sizes: number[], blank: boolean): number {
  if (!preset || sizes.length < minimum[preset]) return 0;
  const smallest = Math.min(...sizes) / 2 ** 30;
  // A blank disk still needs the reserve, partition headers and space for encryption.
  const room = blank ? smallest - Math.max(8, smallest / 100) - 96 / 1024 : smallest;
  // Each leg takes whole 16 GiB steps, including 1 GiB for metadata.
  const leg = Math.floor(room / 16) * 16 - 1;
  return Math.max(0, Math.min(100, Math.floor(leg * sizes.length / minimum[preset])));
}

export const nameOf = (p: Pool, unnamed = "Storage pool") =>
  p.inventory?.name ?? p.decision?.review?.confirm ?? p.provision?.confirm ?? p.job?.name ?? p.decision?.poolName ??
  p.name ?? (p.disconnectedDisks?.length ? unnamed : p.pool);
export const writable = (p: Pool) =>
  p.recordState === "enrolled" &&
  p.recovery.action === "none" &&
  !p.job &&
  p.inventory?.health === "ok" &&
  p.inventory.areas.every((a) => a.readable === true && a.writable === true);
/** A disk is copied to its replacement while all folders stay open. */
export const swapping = (p: Pool) =>
  p.reshape?.beside === true && p.recordState === "enrolled" && !p.job && p.inventory?.health === "ok";
/** Whether this disk can stay in use until its replacement is ready. */
export const staysInUse = (i: Inventory | undefined, guid: string) => i?.protectedReplace?.[guid] === "";
export function networkFoldersOpening(p: Pool, accounts?: Account[]) {
  return writable(p) && p.inventory!.folders.some((f) =>
    !f.retainedUntil && !f.changingAccess &&
    (!f.editingHold || f.editingHold === "opening" || f.editingHold === "reopening") &&
    f.grants.some((g) =>
      g.installationId === p.revision?.installation &&
      (!accounts || accounts.some((a) => a.sharePassword && a.uid128 === g.accountUid && a.name === g.nameAtGrant)) &&
      (!f.publication?.includes(g.nameAtGrant) || (g.edit && !f.editors?.includes(g.nameAtGrant)))
    )
  );
}
/** Being read while the server opens its pools, as after a power cut. */
export const opening = (p: Pick<Pool, "recordState">) => p.recordState === "opening";
/** The server can take seconds to say the same once it accepted the key. Its next answer replaces this. */
export const startsNow = (status: Status, pool: string): Status => ({
  ...status,
  pools: status.pools.map((p) =>
    p.pool === pool && p.recordState === "locked"
      ? {
          ...p,
          recordState: "opening",
          recovery: {
            ...p.recovery,
            lifecycle: "opening",
            reason: "Unlocked. Starting the pool…",
            prerequisite: "This can take a few minutes after a power cut or a restart.",
          },
        }
      : p,
  ),
});
/** The pool, or a disk that came back, waits for the recovery key. */
export const locked = (p: Pool) => p.recordState === "locked" || Object.values(p.returned ?? {}).includes("locked");
/** A move that can't go on without a disk that may never come back. */
const stuck = (p: Pool) => p.recovery.action === "changing" && p.inventory?.deviceChange?.problem === "disk";
export const destroyable = (p: Pool) =>
  p.recordState === "enrolled" && !p.job && !p.decision && !!p.inventory && (["none", "destroy", "add", "replace", "rejoin", "discard-fast", "scrub", "inspect"].includes(p.recovery.action) || stuck(p));
export const paritySetsOn = (i: Inventory, guid: string) =>
  (i.paritySets ?? []).filter((p) => [p, ...(p.extra_tiers ?? [])].some((g) => g.members?.some((m) => m.member_guid === guid)));
const parityFolders = (i: Inventory, guid: string) =>
  paritySetsOn(i, guid)
    .map((p) => i.folders.find((f) => f.area === p.fs_uuid && !f.retainedUntil)?.name ?? "deleted folder");
export const holdsFiles = (i: Inventory, guid: string) =>
  i.bindings.some((b) => b.legs.includes(guid)) ||
  parityFolders(i, guid).length > 0 ||
  Boolean(i.fastMirrors?.some((m) => m.ssdSide?.includes(guid) || m.hddSide?.includes(guid))) ||
  Boolean(i.cacheAttachments?.some((c) => c.cacheMembers.includes(guid)));
/** Nothing is wrong besides folders that no repair brings back. The rest of the pool can be changed. */
export const besideLost = (p: Pool) =>
  awaitsRepair(p) &&
  p.recovery.action === "inspect" &&
  p.repair?.closed === true &&
  p.repair.whole === true &&
  !!p.inventory?.areas.every((a) => (a.readable && a.writable) || p.inventory?.degradedHomes?.includes(a.id));
const besideLostKinds = ["folder", "area", "grow", "expand", "scrub", "schedule"];
/** Whether this change needs nothing of the folders that are lost. */
export const changeable = (p: Pool, kind: string) => writable(p) || (swapping(p) && ["folder", "schedule"].includes(kind)) || (besideLost(p) && besideLostKinds.includes(kind) && (kind !== "scrub" || p.canCheckRemaining === true));
/** Folders with all their disks stay usable while another folder waits for a replacement. */
export const folderWritable = (p: Pool, kind: string, area: string) =>
  writable(p) ||
  (swapping(p) && ["share", "snapshot"].includes(kind)) ||
  (kind === "share" && mirrorWaits(p) && p.recovery.action === "inspect" && p.inventory?.areas.some((a) => a.id === area && a.readable) === true) ||
  (besideLost(p) && ["delete", "restore", "purge"].includes(kind) && !p.inventory?.degradedHomes?.includes(area)) ||
  (p.recordState === "enrolled" &&
    !p.job &&
    !p.decision &&
    (["add", "replace", "rejoin", "scrub"].includes(p.recovery.action) ||
      (p.recovery.action === "inspect" && (p.repair?.checkAfterMirror === true || p.repair?.closed === true))) &&
    (kind === "share" || (kind === "snapshot" && p.inventory?.degradedHomes?.includes(area) === false)));
const awaitsRepair = (p: Pool) => p.recordState === "enrolled" && !p.job && !p.decision && !p.rebuild;
/** A Fast mirror lost a disk. Only a disk that is in the pool can replace it. */
export const mirrorWaits = (p: Pool) =>
  awaitsRepair(p) && Boolean(p.inventory?.fastMirrorStatus?.some((m) => m.nextAction === "replace-side"));
/** A pool that needs a repair still takes a disk for its mirror, or its own old disk. One where only a lost folder is left takes any. */
export const takesDisk = (p: Pool) => mirrorWaits(p) || (awaitsRepair(p) && (!!oldDisk(p) || p.repair?.closed === true));
export const partlyAffected = (p: Pool) =>
  p.recordState === "enrolled" &&
  !p.job &&
  !!p.inventory?.degradedHomes?.length &&
  p.inventory.folders.some(
    (f) => !f.retainedUntil && (!p.inventory!.degradedHomes!.includes(f.area) || (!p.decision && !f.editingHold)),
  );
export const disksGivenUp = (p: Pool): string[] =>
  p.recordState === "enrolled" && !p.job && !p.decision ? (p.inventory?.disksMissing ?? []) : [];
/** The disks a problem box has to name as missing, and those only the server's own list names. That list also has disks that are back but not used, which are in `back`. */
export function missingDisks(p: Pool): { disks: Member["disk"][]; back: Member["disk"][]; rest: string[] } {
  const away = p.decision?.expected.filter((e) => e.state === "missing").map((e) => e.expected) ?? [];
  const listed = p.decision || disksGivenUp(p).length ? (p.inventory?.disksMissing ?? []) : [];
  const label = (m: Member) => `${m.disk.model.trim()} (${m.disk.serial})`;
  if (!p.decision)
    for (const m of [...(p.inventory?.members ?? []), ...(p.inventory?.retired ?? [])])
      if (listed.includes(label(m)) && !away.some((a) => a.disk.id === m.disk.id)) away.push(m);
  const known = [...away, ...(p.decision?.expected.map((e) => e.expected) ?? [])].map(label);
  const back = p.decision?.expected.filter((e) => e.state === "returned").map((e) => e.expected.disk) ?? [];
  const aside = p.decision ? -1 : away.findIndex((m) => m.disk.id === oldDisk(p));
  if (aside >= 0) back.push(...away.splice(aside, 1).map((m) => m.disk));
  return { disks: away.map((m) => m.disk), back, rest: listed.filter((name) => !known.includes(name)) };
}
/** The disks that are connected again while the pool still has to open. */
export function reconnectedDisks(p: Pool): Member["disk"][] {
  const expected = p.decision?.expected ?? [];
  const away = expected.filter((e) => e.state === "returned" || p.inventory?.disksMissing?.includes(`${e.expected.disk.model.trim()} (${e.expected.disk.serial})`));
  return (away.length ? away : expected).map((e) => e.expected.disk);
}
/** How many disks can still fail before files on this disk are lost, for the least protected of them. */
function sparesOn(i: Inventory, guid: string) {
  return Math.min(
    ...i.bindings.filter((a) => a.legs.includes(guid)).map((a) => minimum[a.preset] - 1),
    ...paritySetsOn(i, guid).flatMap((p) => parityGroups(i, p).map((g) => g.spare)),
    ...(i.fastMirrors ?? [])
      .filter((m) => m.ssdSide?.includes(guid) || m.hddSide?.includes(guid))
      .map((m) => i.fastMirrorStatus?.find((s) => s.homeId === m.homeId)?.failuresTolerated ?? 0),
    ...(i.cacheAttachments ?? [])
      .filter((c) => c.cacheMembers.includes(guid))
      .map((c) => (i.cacheStatus?.find((s) => s.homeId === c.homeId)?.degraded === false ? 1 : 0)),
  );
}
export function sourceRefusal(kind: string, pool: Pool, guid: string, t: Text) {
  const i = pool.inventory;
  if (!i) return t("ui-smart-pool-inventory-unavailable");
  if (i.members.length === 1) return t("ui-smart-pool-this-is-the-last-disk");
  const parity = parityFolders(i, guid);
  const lost = kind === "replace" && i.retired?.some((m) => m.records_guid === guid);
  const levels = i.bindings.filter((a) => a.legs.includes(guid));
  if (parity.length && !lost) {
    const why = kind === "replace" ? i.protectedReplace?.[guid] : undefined;
    if (why === "") return "";
    if (why === "busy" || why === "degraded" || why === "closed") return t(`smart-swap-no-${why}`);
    const folders = { folders: parity.join(", ") };
    const spares = sparesOn(i, guid);
    if (kind !== "replace" || spares < 1) return t("smart-refusal-parity", folders);
    return [...(why ? [t(`smart-swap-no-${why}`)] : []), t("smart-refusal-parity-replace", folders), ...(spares < 2 ? [t("smart-refusal-parity-one-spare")] : [])].join(" ");
  }
  if (!levels.length && !parity.length && holdsFiles(i, guid)) return t("smart-refusal-ssd");
  if (kind === "replace" && !levels.length && !parity.length) return t("smart-refusal-spare");
  if (kind === "remove" && levels.some((a) => a.legs.length <= minimum[a.preset]))
    return t("smart-refusal-needed");
  return "";
}
export const oldDisk = (p: Pool | undefined) => p?.repair?.returned ?? p?.oldDisk;
export const eligible = (d: StorageDisk) => d.role.kind === "empty" && !!d.byId && !d.identityShared;
/** The ID, unless it only repeats the serial number shown beside it. */
export const distinctId = (d: { id: string; serial: string }) =>
  d.id === d.serial || d.id === `serial-${d.serial}` ? "" : d.id;
export const stable = (d: StorageDisk) => [
  d.disk.id,
  d.byId,
  d.disk.serial,
  d.disk.model,
  d.disk.sizeBytes,
  d.identityShared,
  d.role,
];
function canonical(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(canonical);
  if (value && typeof value === "object")
    return Object.fromEntries(
      Object.entries(value)
        .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
        .map(([k, v]) => [k, canonical(v)]),
    );
  return value;
}
export const same = (a: unknown, b: unknown) => JSON.stringify(canonical(a)) === JSON.stringify(canonical(b));
/** What a reviewed change depends on. Used space and progress move by themselves. */
export const standing = (p: Pool | undefined) =>
  JSON.stringify(
    p && [
      p.revision,
      p.recordState,
      p.job?.id,
      p.recovery,
      p.repair,
      p.decision,
      p.inventory?.areas,
      p.inventory?.health,
      p.inventory?.parityHealth,
      p.inventory?.fastMirrorHealth,
      p.inventory?.cacheHealth,
    ],
  );
export function resolved(op: Operation, data: Status) {
  if (data.activity || data.busy) return false;
  return ["completed", "cancelled", "failed"].includes(op.state) || (op.state === "uncertain" && data.supported);
}
export function interruption(op: Operation, data: Status): "check" | "finish" | "unknown" {
  const plan = op.plan as { job?: { pool?: string }; params?: { pool?: string }; revision?: { pool?: string } } | null;
  const id = plan?.params?.pool ?? plan?.revision?.pool ?? plan?.job?.pool;
  const pool = data.pools.find(
    (p) => p.pool === id || (op.planSha256 && [p.planSha256, p.job?.planSha256].includes(op.planSha256)),
  );
  if (!pool || pool.recovery.action === "none") return "check";
  return pool.recovery.action === "inspect" ? "unknown" : "finish";
}
export function ensure(ok: unknown): asserts ok {
  if (!ok) throw Error("The server could not verify this change. Check the disks and review again.");
}
function count(n: unknown) {
  ensure(typeof n === "number" && Number.isSafeInteger(n) && n >= 0);
  return n;
}
function members(live: Member[], retired: Member[] = []) {
  const list = [...live, ...retired];
  ensure(
    Array.isArray(list) &&
      new Set(list.map((m) => m.records_guid)).size === list.length &&
      new Set(live.map((m) => m.disk.id)).size === live.length,
  );
  for (const m of list)
    ensure(m.records_guid && m.disk.id && m.disk.byId && typeof m.disk.serial === "string" && count(m.disk.sizeBytes) > 0);
}
export function ready(p: Pool) {
  const d = p.decision,
    choice = d?.review;
  if (
    !d ||
    !choice ||
    !d.offlineReady ||
    choice.kind !== "smart-pool-adjudicate" ||
    !choice.confirm ||
    choice.pool !== p.pool ||
    !same(p.revision, d.revision)
  )
    return false;
  const verified = d.expected.filter((x) => ["current", "prepared"].includes(x.state)).map((x) => x.expected.records_guid);
  return verified.length > 0 && same(verified, d.verified) && same(choice.keep, verified);
}
export function allMembersCurrent(p: Pool) {
  return ready(p) && p.decision!.expected.every(member => member.state === "current");
}
/** A disk that came back stays in, although other disks may have newer files. */
export function keepsReturned(p: Pool) {
  return Object.keys(p.decision?.needed ?? {}).length > 0 || Boolean(p.decision?.usableAgain || p.decision?.apart);
}
export function status(raw: unknown): Status {
  const s = raw as Status;
  ensure(Array.isArray(s.pools));
  if (s.supported === false && !s.pools.length) return s;
  ensure(s.version === 2 && s.supported === true && (s.activity?.id || Array.isArray(s.protected)));
  ensure(new Set(s.pools.map((p) => p.pool)).size === s.pools.length);
  for (const [index, p] of s.pools.entries()) {
    try {
      const r = p.recovery,
        i = p.inventory;
      ensure(
        p.pool &&
          r.pool === p.pool &&
          r.lifecycle === p.recordState &&
          r.job === (p.job?.id ?? null) &&
          same(p.revision ?? null, r.revision),
      );
      ensure(
        [
          "none",
          "inspect",
          "adjudicate",
          "add",
          "destroy",
          "rejoin",
          "replace",
          "scrub",
          "discard-fast",
          "import",
          "finish-import",
          "abandon-provision",
          "finish-provision",
          "discard-provision",
          "resume",
          "resume-cache-replace",
          "repairing",
          "continue-repair",
          "changing",
          "resume-reshape",
          "cancel",
        ].includes(r.action),
      );
      ensure(
        [r.reason, r.prerequisite, r.effect].every(
          (value) => typeof value === "string" && (r.action === "none" || value.length > 0),
        ),
      );
      if (["resume", "cancel"].includes(r.action)) ensure(p.job?.id && p.job.kind && p.job.planSha256);
      if (r.action === "none" && p.recordState !== "destroyed") ensure(writable(p));
      if (r.action === "adjudicate") ensure(p.decision?.review);
      if (p.job) ensure(["inspect", "resume", "cancel", "adjudicate"].includes(r.action));
      if (["replace", "rejoin", "add", "discard-fast"].includes(r.action)) ensure(i && p.repair?.action === r.action);
      if (r.action === "finish-import")
        ensure(p.recordState === "adopting" && p.provision?.action === r.action && p.provision.confirm);
      if (r.action === "destroy") ensure(i && !i.areas.length && !i.folders.length && i.members.length);
      if (r.action === "add") ensure(p.repair?.candidates?.length);
      if (r.action === "resume" && p.job?.kind === "smart-pool-destroy") {
        ensure(p.job.members?.length && p.job.name && Array.isArray(p.job.folders));
        members(p.job.members);
      }
      if (p.revision) ensure(p.revision.pool === p.pool && p.revision.txid && p.revision.digest && count(p.revision.generation));
      if (p.decision)
        members(
          p.decision.expected.map((x) => x.expected),
          p.decision.retired,
        );
      if (i) {
        ensure(
          new Set(i.areas.map((a) => a.id)).size === i.areas.length &&
            new Set(i.folders.map((f) => f.id)).size === i.folders.length,
        );
        ensure(
          p.revision && i.name && Array.isArray(i.areas) && Array.isArray(i.folders) && i.bindings.length === i.areas.length,
        );
        members(i.members, i.retired);
        for (const a of i.areas)
          ensure(
            presets.includes(a.preset) &&
              i.bindings.some((b) => b.fs_uuid === a.id && b.preset === a.preset && Array.isArray(b.legs)),
          );
        for (const f of i.folders)
          ensure(
            f.name &&
              f.id &&
              (i.areas.some((a) => a.id === f.area) || Boolean(i.fastMirrors?.some(m => m.fsUuid === f.area)) || Boolean(i.paritySets?.some((ps) => ps.fs_uuid === f.area))) &&
              (f.publication == null || Array.isArray(f.publication)),
          );
        if (p.repair?.action === "replace" || p.repair?.action === "rejoin")
          ensure(
            i.retired.some((m) => m.records_guid === p.repair?.member) &&
              p.repair.targets?.length &&
              p.repair.targets.every((t) =>
                i.members.some(
                  (m) =>
                    m.records_guid === t &&
                    ((p.repair?.action === "replace" && (!holdsFiles(i, t) || t === p.repair.mirrorDone)) ||
                      m.disk.id === i.retired.find((old) => old.records_guid === p.repair?.member)?.disk.id),
                ),
              ) &&
              typeof p.repair.single === "boolean",
          );
        if (p.repair?.action === "discard-fast")
          ensure(i.areas.some((a) => a.id === p.repair?.area && (a.preset === "fast" || p.repair?.empty) && !a.readable));
      }
    } catch {
      s.pools[index] = {
        pool: p.pool,
        recordState: "unknown",
        revision: null,
        recovery: {
          pool: p.pool,
          action: "inspect",
          job: null,
          lifecycle: "unknown",
          revision: null,
          reason: "Pool status could not be verified.",
          prerequisite: "Check this pool at the console.",
          effect: "Changes remain blocked.",
        },
      };
    }
  }
  return s;
}
export function protect(disks: StorageDisk[], s: Status | null, t: Text) {
  const owned = new Set(s?.protected);
  const unknown = !s || !!s.activity || (s.supported && !Array.isArray(s.protected));
  return disks.map((d) => {
    if (["system", "pool", "vm"].includes(d.role.kind)) return d;
    const owner = s?.pools.find(
      (p) =>
        p.inventory?.members.some((m) => m.disk.id === d.disk.id) || p.inventory?.retired.some((m) => m.disk.id === d.disk.id),
    );
    if (owner?.inventory) {
      const i = owner.inventory,
        m = i.members.find((m) => m.disk.id === d.disk.id);
      const reason = !m
        ? t("smart-disk-retired", { name: i.name })
        : holdsFiles(i, m.records_guid)
          ? `Smart Pool · ${i.name}`
          : t("smart-disk-unused", { name: i.name });
      return { ...d, role: { kind: "inUse" as const, reason } };
    }
    if (d.role.kind === "inUse") return d;
    if (unknown || owned.has(d.disk.id) || d.identityShared || !d.byId)
      return {
        ...d,
        role: {
          kind: "inUse" as const,
          reason: unknown
            ? t("smart-disk-checking")
            : owned.has(d.disk.id)
              ? t("smart-disk-recovery")
              : t("smart-disk-no-identity"),
        },
      };
    return d;
  });
}
export function affected(p: Pool, params: Params) {
  const i = p.inventory;
  const member = String(params.member);
  const parity = i && paritySetsOn(i, member);
  return (
    i?.folders.filter((f) =>
      params.folder
        ? f.id === params.folder
        : params.member
          ? i.bindings.some((a) => a.fs_uuid === f.area && a.legs.includes(member)) || parity?.some((set) => set.fs_uuid === f.area)
          : !params.area || f.area === params.area,
    ) ?? []
  );
}

type Contents = { signatures: unknown[]; partitions: unknown[] };
type Leg = { member: string; extents: number };
type Step = {
  Erase?: { member: string };
  Reassign?: { from: number; to: number; principal: string; name: string; folder: string };
  RetireMember?: { source: string };
  Extend?: { area: string; member: string; from: number; to: number };
  Reconfigure?: { source: string; target?: string };
};
type Plan = {
  area: Binding;
  erases: string;
  request: Params;
  params: Params;
  revision: Revision;
  members: Member[];
  legs: Leg[];
  contents: Record<string, Contents>;
  reservation: { erases: boolean; mayHoldCopies?: boolean; preset: SmartPreset; disk: Disk; contents: Record<string, Contents>; legs: Leg[] };
  eraseOnly: Member[];
  steps: Step[];
  job: { pool: string; id: string; operation: string; plan_digest: string; layout: Inventory; steps: Step[] };
  layout: Inventory;
  transfer: { bound: number; target: string };
  growth?: { homeId: string; members: string[]; usableGainBytes: number };
  replacement?: Replacement;
  apps?: string[];
  appStorage?: { active: boolean; apps: string[] }[];
  /** Apps and VMs that stop before the pool is deleted. */
  stops?: string[];
  vms?: string[];
  libraryVms?: string[];
  libraryUnknown?: boolean;
  vmsUnreadable?: boolean;
  principals?: Record<string, string>;
};
export type Replacement = { files: number; deletedAccounts: number; gains: string[]; loses: string[] };
export type Review = {
  apps?: string[];
  appStorage?: { active: boolean; apps: string[] }[];
  stops?: string[];
  /** VMs deleted with the pool, and those elsewhere that lose their images. */
  vms?: string[];
  libraryVms?: string[];
  libraryUnknown?: boolean;
  vmsUnreadable?: boolean;
  replacement?: Replacement;
  mayHoldCopies?: boolean;
  erase: { disk: Disk; contents?: Contents; spare: boolean }[];
  allocation: { disk: Disk; from: number; to: number; amount: number }[];
  total: number;
  transfer?: number;
  toUid?: number;
  growth?: { folders: string[]; disks: Disk[]; bytes: number };
};
export function review(
  op: Operation,
  req: Request,
  p: Pool | undefined,
  disks: StorageDisk[],
  accounts: { name: string; uid128: string; sharePassword: boolean }[] = [],
): Review {
  ensure(
    op.operation === req.operation &&
      op.state === "planned" &&
      /^[a-f0-9]{32}$/.test(op.id) &&
      /^[a-f0-9]{64}$/.test(op.planSha256),
  );
  const plan = op.plan as unknown as Plan,
    q = req.params,
    kind = req.operation;
  const result: Review = { erase: [], allocation: [], total: 0, apps: plan.apps, appStorage: plan.appStorage, stops: plan.stops, vms: plan.vms, libraryVms: plan.libraryVms, libraryUnknown: plan.libraryUnknown, vmsUnreadable: plan.vmsUnreadable };
  const create = kind === "smart-pool-create",
    add = kind === "smart-pool-disk-add";
  const echo = create ? plan.request : plan.params;
  const { principals, ...fields } = echo;
  ensure(same(fields, q));
  if (!["smart-folder-share", "smart-pool-reassign-owners"].includes(kind)) ensure(principals === undefined);
  if (p?.revision && kind !== "smart-pool-import") ensure(same(plan.revision, p.revision));
  if (p?.job && kind === "smart-pool-job-control")
    ensure(
      plan.job.id === p.job.id &&
        plan.job.pool === p.pool &&
        plan.job.operation === p.job.kind &&
        plan.job.plan_digest === p.job.planSha256 &&
        q.action === p.recovery.action,
    );
  if (kind === "smart-pool-import") ensure(plan.layout.name === q.confirm);
  if (kind === "smart-pool-adjudicate" && p) {
    ensure(ready(p) && same(q.keep, p.decision?.verified));
    ensure(
      same(
        plan.layout.members.map((m) => m.records_guid),
        q.keep,
      ),
    );
    for (const { expected: m } of p.decision!.expected)
      ensure([...plan.layout.members, ...plan.layout.retired].some((d) => same(d, m)));
  }
  if (add) {
    ensure(plan.reservation.erases === true);
    result.mayHoldCopies = plan.reservation.mayHoldCopies;
  }
  if (kind === "smart-pool-area-create") ensure(plan.reservation.preset === q.preset);
  if (create)
    ensure(
      plan.area.preset === q.preset &&
        same(
          plan.area.legs,
          plan.legs.map((l) => l.member),
        ) &&
        plan.erases,
    );
  if (create || add) {
    const ids = create ? (q.disks as string[]) : [q.disk];
    const planned = create ? plan.members.map((m) => m.disk) : [plan.reservation.disk];
    const contents = create ? plan.contents : plan.reservation.contents;
    ensure(
      planned.length &&
        same(
          ids,
          planned.map((d) => d.id),
        ) &&
        new Set(ids).size === ids.length &&
        Object.keys(contents).length === ids.length,
    );
    for (const disk of planned) {
      const live = disks.find((d) => d.disk.id === disk.id),
        c = contents[disk.byId];
      ensure(
        live &&
          (eligible(live) || (add && disk.id === oldDisk(p))) &&
          live.disk.model === disk.model &&
          live.disk.serial === disk.serial &&
          live.disk.sizeBytes === disk.sizeBytes &&
          live.byId === disk.byId &&
          c &&
          Array.isArray(c.signatures) &&
          Array.isArray(c.partitions),
      );
      result.erase.push({ disk, contents: c, spare: true });
    }
  }
  if (create || kind === "smart-pool-area-create" || kind === "smart-pool-grow") {
    const list = create ? plan.members : p!.inventory!.members;
    members(list);
    const growth = kind === "smart-pool-grow";
    const seen = new Set<string>();
    const sizes = growth
      ? plan.steps.flatMap((x) => (x.Extend ? [x.Extend] : []))
      : (create ? plan.legs : plan.reservation.legs).map((l) => ({
          member: l.member,
          area: q.area,
          from: 0,
          to: count(l.extents) * 4194304,
        }));
    for (const x of sizes) {
      const disk = list.find((m) => m.records_guid === x.member)?.disk;
      ensure(disk && !seen.has(x.member) && x.area === q.area && count(x.to) > count(x.from) && x.to <= disk.sizeBytes);
      seen.add(x.member);
      const entry = result.erase.find((e) => e.disk.id === disk.id);
      if (entry) entry.spare = false;
      result.allocation.push({ disk, from: x.from, to: x.to, amount: x.to - x.from });
      result.total = count(result.total + x.to - x.from);
    }
    if (kind === "smart-pool-area-create" && Array.isArray(q.members))
      ensure(q.members.length === seen.size && q.members.every((id) => seen.has(id)));
    if (growth) {
      const legs = p!.inventory!.bindings.find((a) => a.fs_uuid === q.area)!.legs;
      ensure(legs.length === seen.size && legs.every((m) => seen.has(m)));
    } else ensure(seen.size >= minimum[q.preset as SmartPreset]);
  }
  if (
    kind === "smart-pool-destroy" ||
    q.action === "discard-provision" ||
    (p?.job?.kind === "smart-pool-destroy" && q.action !== "cancel")
  ) {
    const list = q.action === "discard-provision" ? plan.eraseOnly : (plan.job?.layout ?? plan.layout).members;
    members(list);
    ensure(list.length);
    if (kind === "smart-pool-destroy") ensure(same(p?.inventory?.members, list));
    if (p?.job?.kind === "smart-pool-destroy") {
      ensure(
        kind === "smart-pool-job-control" &&
          q.action === "resume" &&
          q.job === p.job.id &&
          q.confirm === p.job.name &&
          plan.job.layout.name === q.confirm &&
          same(list, p.job.members) &&
          same(
            plan.job.layout.folders.map((f) => [f.id, f.name]),
            p.job.folders,
          ) &&
          same(
            plan.job.steps.flatMap((x) => (x.Erase ? [x.Erase.member] : [])),
            list.map((m) => m.records_guid),
          ),
      );
    }
    result.erase = list.map((m) => ({ disk: m.disk, spare: false }));
  }
  if (kind === "smart-parity-expand") {
    const i = p?.inventory,
      growth = plan.growth,
      home = i?.paritySets?.find((s) => s.home_id === growth?.homeId);
    ensure(i && growth && home);
    const disks = i.members.filter((m) => growth.members.includes(m.records_guid)).map((m) => m.disk);
    ensure(disks.length >= 2 && disks.length === growth.members.length);
    result.growth = {
      folders: i.folders.filter((f) => f.area === home.fs_uuid && !f.retainedUntil).map((f) => f.name),
      disks,
      bytes: count(growth.usableGainBytes),
    };
  }
  if (kind === "smart-folder-preset-set") {
    ensure(plan.transfer.target === q.target);
    result.transfer = count(plan.transfer.bound);
  }
  if (kind === "smart-folder-share" || kind === "smart-pool-reassign-owners") {
    const users = q.users as string[];
    const chosen = accounts.filter((a) => a.sharePassword && users.includes(a.name));
    if (kind === "smart-pool-reassign-owners") {
      const steps = plan.steps.flatMap((step) => (step.Reassign ? [step.Reassign] : []));
      const [x] = steps;
      ensure(
        steps.length === 1 &&
          x.folder === q.folder &&
          x.from === q.fromUid &&
          x.name === chosen[0].name &&
          x.principal === chosen[0].uid128,
      );
      result.toUid = count(x.to);
    }
    if (q.replaceAccess && plan.replacement) {
      const change = plan.replacement;
      count(change.files);
      count(change.deletedAccounts);
      ensure(change.gains.every((n) => users.includes(n)) && !change.loses.some((n) => users.includes(n)));
      result.replacement = change;
    }
    ensure(chosen.length === users.length && same(echo.principals, Object.fromEntries(chosen.map((a) => [a.uid128, a.name]))));
  }
  if (kind === "smart-pool-disk-remove" || kind === "smart-pool-disk-replace" || kind === "smart-pool-disk-rejoin") {
    ensure(
      plan.steps.at(-1)?.RetireMember?.source === q.member &&
        plan.steps.every(
          (x) => !x.Reconfigure || (x.Reconfigure.source === q.member && (x.Reconfigure.target ?? undefined) === q.target),
        ),
    );
  }
  return result;
}

/** Text keys of the actions. */
export const labels: Record<string, string> = Object.fromEntries(
  [
    "create",
    "add",
    "area",
    "folder",
    "grow",
    "remove",
    "replace",
    "rejoin",
    "destroy",
    "adjudicate",
    "resume",
    "cancel",
    "discard-provision",
    "finish-provision",
    "abandon-provision",
    "finish-import",
    "import",
    "discard-fast",
    "snapshot",
    "share",
    "move",
    "delete",
    "restore",
    "retained",
    "accept",
    "purge",
    "owners",
    "scrub",
    "audit",
    "schedule",
    "inspect",
  ].map((kind) => [kind, `smart-action-${kind}`]),
);
export function actionLabel(kind: string, p: Pool | undefined, t: Text) {
  if (kind === "cancel" && p?.job?.kind === "smart-pool-disk-remove") return t("smart-action-stop-remove");
  if (kind === "cancel" && p?.job?.kind === "smart-folder-preset-set") return t("smart-action-cancel-move");
  if (kind === "destroy" && p?.recovery.action === "destroy") return t("smart-action-destroy-release");
  if (kind === "cancel" && p?.job?.kind === "smart-pool-destroy") return t("smart-action-keep-pool");
  if (kind === "resume" && p?.recovery.movePaused) return t("smart-action-resume-move");
  if (kind === "resume" && p?.job?.kind === "smart-pool-destroy") return t("smart-action-resume-destroy");
  if (kind === "adjudicate" && !ready(p!)) return t(labels.inspect);
  if (kind === "adjudicate" && copiesNewest(p!)) return t("smart-copy-newest");
  if (kind === "adjudicate" && p?.decision?.apart) return t("smart-bring-together");
  if (kind === "adjudicate" && p?.decision?.usableAgain) return t("smart-use-disk-again");
  if (kind === "adjudicate" && p?.decision) {
    const count = p.decision.verified.length,
      left = p.decision.expected.length - count;
    return left ? t("smart-action-use-and-leave", { count, left }) : t("smart-action-use", { count });
  }
  if (kind === "discard-fast" && p?.repair?.empty) return t("smart-action-remove-empty");
  return t(labels[kind] ?? labels.inspect);
}

// Raw layout ceilings before reserves and filesystem overhead. Folder creation
// uses the common whole-GiB depth for a new set after checking live space.
// Match MAX_PARITY_MEMBER_BYTES and the whole-GiB size picker in LayoutBuilder.
const GiB = 2 ** 30;
const parityMemberLimit = 16384 * GiB;
export function protectedSlices(sizes: number[]) {
  const sorted = [...sizes].sort((a, b) => a - b);
  let paired = 0, parity = 0, unmatched = 0, unusedByParity = 0;
  const tiers = [];
  for (let i = 0; i < sorted.length; i++) {
    const depth = sorted[i] - (sorted[i - 1] ?? 0);
    if (!depth) continue;
    const width = sorted.length - i;
    if (width === 1) unmatched = depth;
    else {
      paired += depth * width / 2;
      if (width === 2) {
        parity += depth; // A mirrored pair has no parity member limit.
      } else {
        const member = Math.min(Math.floor(depth / GiB) * GiB, parityMemberLimit);
        parity += member * (width - 1);
        unusedByParity += (depth - member) * width;
      }
      tiers.push({ width, depth });
    }
  }
  return { paired, parity, unmatched, unusedByParity, tiers };
}
