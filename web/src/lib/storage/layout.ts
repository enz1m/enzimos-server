/**
 * Pure LayoutSpec model, preset templates, recovery-state plain-language banners,
 * and side-effect-free preview mirror for Smart pools M-B2.
 *
 * Owner rules (SMART-POOLS-LAYOUT-MODEL.md rev 3):
 * - Presets are named templates over LayoutSpec: Unsafe / Safe / Super safe / Fast / Super fast / Custom.
 * - "Space saver" is NEVER a level name; distributed parity is an option inside Safe / Custom.
 * - Distributed parity only: parity is shown as "N disks' worth", never a dedicated parity disk.
 * - Custom per-disk roles: HDD = Data | Excluded; SSD = Data | Cache | Fast mirror | Excluded.
 */

export type PresetKey = "unsafe" | "safe" | "superSafe" | "fast" | "superFast" | "custom";
export type MediaKind = "hdd" | "ssd";
export type DiskRole = "data" | "cache" | "fastMirror" | "excluded";

export interface PresetMeta {
  key: PresetKey;
  label: string;
  tagline: string;
}

export const LAYOUT_PRESETS: PresetMeta[] = [
  { key: "unsafe", label: "Unsafe", tagline: "Single disk, maximum space, no failure protection" },
  { key: "safe", label: "Safe", tagline: "Survives 1 disk failure (2 copies, or distributed parity)" },
  { key: "superSafe", label: "Super safe", tagline: "Survives 2 disk failures (3 copies across disks)" },
  { key: "fast", label: "Fast", tagline: "Striped across disks for speed, no failure protection" },
  { key: "superFast", label: "Super fast", tagline: "SSD-accelerated mirror for top speed with protection" },
  { key: "custom", label: "Custom", tagline: "Choose exact disks, distributed parity, and per-disk roles" },
];

export type RecipeSpec =
  | { kind: "single" }
  | { kind: "stripe" }
  | { kind: "copies"; n: number }
  | { kind: "parity"; p: number }
  | { kind: "fastMirror"; ssdSide: number; hddSide: number };

export type DiskScopeSpec = { mode: "auto" } | { mode: "exact"; members: string[] };

export interface LayoutPolicySpec {
  recipe: RecipeSpec;
  scope: DiskScopeSpec;
  media: "any" | "hddOnly" | "ssdOnly";
  cache?: { members: string[]; mode: "readCache" } | null;
}

export interface DiskInfo {
  memberGuid: string;
  model: string;
  serial: string;
  sizeBytes: number;
  allocatableBytes: number;
  media: MediaKind;
  seqReadMbS?: number | null;
  seqWriteMbS?: number | null;
  freeExtents?: number | null;
}

export interface DiskAllocation {
  memberGuid: string;
  model: string;
  modeledBytesPerTb: number;
  incrementalLvBytes: number;
  allocatableBytes: number;
  fitsOneTb: boolean;
}

export interface FreeExtentWitness {
  memberGuid: string;
  model: string;
  freeExtents: number | null;
  extentBytes: number;
  freeBytes: number;
  verified: boolean;
}

export interface SpeedEstimate {
  calibrated: boolean;
  label: string;
  singleStreamReadMbS: number | null;
  concurrentReadMbS: number | null;
  sustainedWriteMbS: number | null;
}

export interface ChangePreview {
  mode: "online" | "shortPause" | "offline";
  bytesToMove: number | null;
  estimatedSeconds: number | null;
  protectionDuringChange: string;
  smbEditingBecomesReadonly: boolean;
  retainedDays: number;
  vgExtentsReleasedImmediately: boolean;
  releaseNote: string;
  beforePerDiskBytes: DiskAllocation[];
}

export interface HostBudgetSummary {
  defaultJournalMib: number;
  maxTotalSlices: number;
  reservedForRecovery: number;
  sellableSlices: number;
  slicesInUse: number;
  slicesPreparing: number;
  slicesAvailable: number;
  dedicatedHomesUsed: number;
  dedicatedHomesMax: number;
  estimatedRamMib: number;
  ramBudgetMib: number;
}

export interface LayoutPreviewResult {
  valid: boolean;
  freshnessAt: number;
  generation: number;
  refusals: { code: string; message: string }[];
  warnings: string[];
  participatingMembers: string[];
  allocationPerTb: DiskAllocation[];
  usableBytes: number;
  capacityApproximate: boolean;
  freeExtentWitness: FreeExtentWitness[];
  failuresTolerated: number;
  failureSummary: string;
  speedEstimate: SpeedEstimate;
  hostBudget: HostBudgetSummary;
  change: ChangePreview | null;
}

export interface ParitySetStatus {
  homeId: string;
  state: "initialising" | "ready" | "dirtyDegraded" | "frozen";
  mounted: boolean;
  writable: boolean;
  unresolvedScrub?: boolean;
  nextAction: string | null;
}

export interface RecoveryBanner {
  tone: "warning" | "danger" | "info";
  title: string;
  body: string;
  actionLabel?: string;
  actionKind?: "scrub" | "maintenance" | "inspect";
  homeId?: string;
}

const DECIMAL_TB = 1_000_000_000_000;
const EXTENT_BYTES = 4 * 1024 * 1024;

/** Allowed per-disk roles in Custom mode (distributed parity only: never a parity disk). */
export function availableRolesForMedia(media: MediaKind): DiskRole[] {
  return media === "ssd" ? ["data", "cache", "fastMirror", "excluded"] : ["data", "excluded"];
}

export function roleLabel(role: DiskRole): string {
  switch (role) {
    case "data":
      return "Data";
    case "cache":
      return "Cache";
    case "fastMirror":
      return "Fast mirror";
    case "excluded":
      return "Not used";
  }
}

export function formatParityShare(p: number, diskCount: number): string {
  const unit = p === 1 ? "1 disk's worth" : `${p} disks' worth`;
  return `${unit} of distributed parity across ${diskCount} disks`;
}

export function formatMappingCap(budget: HostBudgetSummary): string {
  return `Up to ${budget.sellableSlices} protected slices on this server (${budget.slicesInUse + budget.slicesPreparing} in use, ${budget.slicesAvailable} available; ${budget.reservedForRecovery} reserved for recovery).`;
}

export function formatEta(seconds: number | null): string {
  if (seconds == null) return "Unknown until disks are calibrated";
  if (seconds < 60) return `~${Math.max(1, seconds)} sec`;
  const mins = Math.ceil(seconds / 60);
  if (mins < 60) return `~${mins} min`;
  const hrs = Math.floor(mins / 60);
  const rem = mins % 60;
  return rem ? `~${hrs} hr ${rem} min` : `~${hrs} hr`;
}

/** Build a LayoutPolicySpec from a preset template and user options. */
export function buildLayoutPolicy(opts: {
  preset: PresetKey;
  useParity: boolean;
  scopeMode: "auto" | "exact";
  selectedMembers: string[];
  diskRoles: Record<string, DiskRole>;
  disks: DiskInfo[];
}): LayoutPolicySpec {
  const { preset, useParity, scopeMode, selectedMembers, diskRoles, disks } = opts;
  if (preset === "custom") {
    const dataMembers = disks
      .filter((d) => (diskRoles[d.memberGuid] ?? "data") === "data")
      .map((d) => d.memberGuid);
    const cacheMembers = disks
      .filter((d) => d.media === "ssd" && diskRoles[d.memberGuid] === "cache")
      .map((d) => d.memberGuid);
    const fastMirrorSsds = disks
      .filter((d) => d.media === "ssd" && diskRoles[d.memberGuid] === "fastMirror")
      .map((d) => d.memberGuid);
    const recipe: RecipeSpec = fastMirrorSsds.length > 0
      ? { kind: "fastMirror", ssdSide: fastMirrorSsds.length, hddSide: Math.max(1, dataMembers.length) }
      : useParity
        ? { kind: "parity", p: 1 }
        : dataMembers.length <= 1
          ? { kind: "single" }
          : { kind: "copies", n: 2 };
    const members = fastMirrorSsds.length > 0 ? [...fastMirrorSsds, ...dataMembers] : dataMembers;
    return {
      recipe,
      scope: { mode: "exact", members },
      media: "any",
      cache: cacheMembers.length > 0 ? { members: cacheMembers, mode: "readCache" } : null,
    };
  }

  const scope: DiskScopeSpec =
    scopeMode === "exact" ? { mode: "exact", members: selectedMembers } : { mode: "auto" };

  switch (preset) {
    case "unsafe":
      return { recipe: { kind: "single" }, scope, media: "any", cache: null };
    case "safe":
      return {
        recipe: useParity ? { kind: "parity", p: 1 } : { kind: "copies", n: 2 },
        scope,
        media: "any",
        cache: null,
      };
    case "superSafe":
      return { recipe: { kind: "copies", n: 3 }, scope, media: "any", cache: null };
    case "fast":
      return { recipe: { kind: "stripe" }, scope, media: "any", cache: null };
    case "superFast":
      return { recipe: { kind: "fastMirror", ssdSide: 1, hddSide: 1 }, scope, media: "any", cache: null };
  }
}

/** Pure client-side preview mirror (matches preview.rs) for instant feedback & demo/test use. */
export function computeLocalPreview(input: {
  disks: DiskInfo[];
  policy: LayoutPolicySpec;
  budget: HostBudgetSummary;
  hasPendingAllocations?: boolean;
  currentFolder?: {
    policy: LayoutPolicySpec;
    participatingMembers: string[];
    sharedWithSiblings: boolean;
    usedBytes: number | null;
    smbEditingActive: boolean;
  } | null;
}): LayoutPreviewResult {
  const { disks, policy, budget, hasPendingAllocations = false, currentFolder = null } = input;
  const refusals: { code: string; message: string }[] = [];
  const warnings: string[] = [];

  const chosen =
    policy.scope.mode === "exact"
      ? disks.filter((d) => policy.scope.mode === "exact" && policy.scope.members.includes(d.memberGuid))
      : disks;

  const k = chosen.length;
  const recipe = policy.recipe;

  if (recipe.kind === "single" && k < 1) {
    refusals.push({ code: "insufficient-disks", message: "Choose at least 1 disk." });
  } else if (recipe.kind === "stripe" && k < 2) {
    refusals.push({ code: "insufficient-disks", message: "Fast (striped) needs at least 2 disks." });
  } else if (recipe.kind === "copies" && k < recipe.n) {
    refusals.push({
      code: "insufficient-disks",
      message: `${recipe.n} copies need at least ${recipe.n} disks (currently ${k}).`,
    });
  } else if (recipe.kind === "parity") {
    if (k < 3) {
      refusals.push({
        code: "insufficient-disks",
        message: "Distributed parity needs at least 3 disks.",
      });
    } else if (k > 6) {
      refusals.push({
        code: "parity-width-cap",
        message: "Distributed parity supports at most 6 disks per group.",
      });
    } else if (k > budget.slicesAvailable) {
      refusals.push({
        code: "mapping-cap",
        message: `Needs ${k} protected slices, but only ${budget.slicesAvailable} of ${budget.sellableSlices} are available on this server.`,
      });
    }
  } else if (recipe.kind === "fastMirror") {
    const ssds = chosen.filter((d) => d.media === "ssd").length;
    if (ssds < 1 || k < 2) {
      refusals.push({
        code: "insufficient-ssd",
        message: "Super fast mirror needs at least 1 SSD and 1 companion disk.",
      });
    }
  }

  if (policy.scope.mode === "exact") {
    warnings.push("Explicit disk selection limits future growth to these disks.");
  }

  let perTbEach = 0;
  let usableBytes = 0;
  if (k > 0) {
    const totalAlloc = chosen.reduce((n, d) => n + d.allocatableBytes, 0);
    const minAlloc = Math.min(...chosen.map((d) => d.allocatableBytes));
    if (recipe.kind === "single" || recipe.kind === "stripe") {
      perTbEach = Math.round(DECIMAL_TB / k);
      usableBytes = totalAlloc;
    } else if (recipe.kind === "copies") {
      perTbEach = Math.round((DECIMAL_TB * recipe.n) / k);
      usableBytes = Math.floor(totalAlloc / recipe.n);
    } else if (recipe.kind === "parity") {
      const dataDisks = Math.max(1, k - recipe.p);
      perTbEach = Math.round(DECIMAL_TB / dataDisks);
      usableBytes = Math.floor(minAlloc * 0.96) * dataDisks;
    } else if (recipe.kind === "fastMirror") {
      perTbEach = Math.round((DECIMAL_TB * 2) / k);
      usableBytes = minAlloc;
    }
  }

  const allocationPerTb: DiskAllocation[] = chosen.map((d) => ({
    memberGuid: d.memberGuid,
    model: d.model,
    modeledBytesPerTb: perTbEach,
    incrementalLvBytes: 0,
    allocatableBytes: d.allocatableBytes,
    fitsOneTb: d.allocatableBytes >= perTbEach,
  }));

  const freeExtentWitness: FreeExtentWitness[] = chosen.map((d) => ({
    memberGuid: d.memberGuid,
    model: d.model,
    freeExtents: d.freeExtents ?? null,
    extentBytes: EXTENT_BYTES,
    freeBytes: d.freeExtents != null ? d.freeExtents * EXTENT_BYTES : d.allocatableBytes,
    verified: d.freeExtents != null && !hasPendingAllocations,
  }));

  const capacityApproximate =
    hasPendingAllocations || chosen.length === 0 || freeExtentWitness.some((w) => !w.verified);

  if (hasPendingAllocations) {
    warnings.push("An allocation is currently in flight; free capacity is approximate until it finishes.");
  }

  const allCalibrated =
    k > 0 && chosen.every((d) => d.seqReadMbS != null && d.seqWriteMbS != null && d.seqReadMbS > 0);
  let speedEstimate: SpeedEstimate;
  if (!allCalibrated) {
    speedEstimate = {
      calibrated: false,
      label: "Estimated speed unknown until disks are calibrated",
      singleStreamReadMbS: null,
      concurrentReadMbS: null,
      sustainedWriteMbS: null,
    };
  } else {
    const minRead = Math.min(...chosen.map((d) => d.seqReadMbS!));
    const minWrite = Math.min(...chosen.map((d) => d.seqWriteMbS!));
    let singleR = minRead;
    let concR = minRead;
    let write = minWrite;
    if (recipe.kind === "stripe") {
      singleR = minRead * k;
      concR = minRead * k;
      write = minWrite * k;
    } else if (recipe.kind === "copies") {
      singleR = minRead;
      concR = minRead * Math.min(k, recipe.n);
      write = minWrite;
    } else if (recipe.kind === "parity") {
      const dataDisks = Math.max(1, k - recipe.p);
      singleR = minRead * dataDisks;
      concR = minRead * dataDisks;
      write = Math.min(minWrite * dataDisks, 200 * dataDisks);
    } else if (recipe.kind === "fastMirror") {
      const ssdRead = Math.max(...chosen.filter((d) => d.media === "ssd").map((d) => d.seqReadMbS!), minRead);
      singleR = ssdRead;
      concR = ssdRead;
      write = minWrite;
    }
    speedEstimate = {
      calibrated: true,
      label: "Estimated max sequential speed — actual speed depends on file size and network",
      singleStreamReadMbS: singleR,
      concurrentReadMbS: concR,
      sustainedWriteMbS: write,
    };
  }

  const failuresTolerated =
    recipe.kind === "single" || recipe.kind === "stripe"
      ? 0
      : recipe.kind === "copies"
        ? Math.max(0, recipe.n - 1)
        : recipe.kind === "parity"
          ? recipe.p
          : 1;

  const failureSummary =
    recipe.kind === "single" || recipe.kind === "stripe"
      ? "0 disk failures tolerated — any participating disk failure loses data."
      : recipe.kind === "copies"
        ? `${failuresTolerated} disk failure${failuresTolerated === 1 ? "" : "s"} tolerated (${recipe.n} copies across ${k} disks).`
        : recipe.kind === "parity"
          ? `1 disk failure tolerated per group (${formatParityShare(recipe.p, k)}).`
          : "1 disk failure tolerated (SSD mirror with HDD backing copy).";

  let change: ChangePreview | null = null;
  if (currentFolder) {
    const crossStack =
      (currentFolder.policy.recipe.kind === "parity") !== (recipe.kind === "parity") ||
      recipe.kind === "parity";
    const mode: ChangePreview["mode"] = crossStack
      ? "offline"
      : !currentFolder.sharedWithSiblings
        ? "online"
        : "shortPause";
    const bytesToMove = currentFolder.usedBytes;
    const estimatedSeconds =
      bytesToMove != null && speedEstimate.sustainedWriteMbS
        ? Math.ceil(bytesToMove / 1_000_000 / speedEstimate.sustainedWriteMbS)
        : null;
    const supportsSmbEdit = recipe.kind === "copies" && recipe.n === 2 && k === 2;
    const smbEditingBecomesReadonly =
      (currentFolder.smbEditingActive && !supportsSmbEdit) || mode === "offline";
    const curSet = new Set(currentFolder.participatingMembers);
    const tgtSet = new Set(chosen.map((d) => d.memberGuid));
    const removing = [...curSet].some((g) => !tgtSet.has(g));
    const beforeK = Math.max(1, currentFolder.participatingMembers.length);
    const beforePerTb =
      currentFolder.policy.recipe.kind === "copies"
        ? Math.round((DECIMAL_TB * currentFolder.policy.recipe.n) / beforeK)
        : currentFolder.policy.recipe.kind === "parity"
          ? Math.round(DECIMAL_TB / Math.max(1, beforeK - currentFolder.policy.recipe.p))
          : Math.round(DECIMAL_TB / beforeK);
    const beforePerDiskBytes: DiskAllocation[] = currentFolder.participatingMembers
      .map((g) => disks.find((d) => d.memberGuid === g))
      .filter((d): d is DiskInfo => Boolean(d))
      .map((d) => ({
        memberGuid: d.memberGuid,
        model: d.model,
        modeledBytesPerTb: beforePerTb,
        incrementalLvBytes: 0,
        allocatableBytes: d.allocatableBytes,
        fitsOneTb: d.allocatableBytes >= beforePerTb,
      }));
    change = {
      mode,
      bytesToMove,
      estimatedSeconds,
      protectionDuringChange:
        mode === "online"
          ? `Stays online; protection stays at ${failuresTolerated} failure(s) until conversion is verified complete.`
          : mode === "shortPause"
            ? "Live copy while old home serves reads/writes, followed by a brief fenced cutover."
            : "Folder pauses offline during transfer; old copy stays intact for 14 days.",
      smbEditingBecomesReadonly,
      retainedDays: mode === "online" ? 0 : 14,
      vgExtentsReleasedImmediately: mode === "online" && removing,
      releaseNote:
        mode === "online" && removing
          ? "Removed disk's extents are freed immediately after membership commit."
          : mode === "online"
            ? "No disks are being removed; existing allocations stay in place."
            : "Old copy is kept for 14 days before its space is returned to the pool.",
      beforePerDiskBytes,
    };
  }

  return {
    valid: refusals.length === 0,
    freshnessAt: Math.floor(Date.now() / 1000),
    generation: 1,
    refusals,
    warnings,
    participatingMembers: chosen.map((d) => d.memberGuid),
    allocationPerTb,
    usableBytes,
    capacityApproximate,
    freeExtentWitness,
    failuresTolerated,
    failureSummary,
    speedEstimate,
    hostBudget: budget,
    change,
  };
}

/** Plain-language recovery banners for parity & admission states (M-B2 §2 & Row 9 / 14). */
export function buildRecoveryBanners(opts: {
  quarantinedReason?: string | null;
  parityQuarantinedReason?: string | null;
  paritySets?: ParitySetStatus[];
}): RecoveryBanner[] {
  const banners: RecoveryBanner[] = [];
  if (opts.quarantinedReason) {
    banners.push({
      tone: "danger",
      title: "Pool quarantined for safety",
      body: `This pool was paused by the server's safety fence (${opts.quarantinedReason}). Other healthy pools stay online.`,
      actionLabel: "Check recovery",
      actionKind: "inspect",
    });
  }
  if (opts.parityQuarantinedReason) {
    banners.push({
      tone: "warning",
      title: "Parity sets paused — Safe folders remain available",
      body: `Parity sets on this pool could not be admitted (${opts.parityQuarantinedReason}). Independent Safe folders continue working normally.`,
      actionLabel: "Check recovery",
      actionKind: "inspect",
    });
  }
  for (const ps of opts.paritySets ?? []) {
    if (ps.state === "frozen") {
      banners.push({
        tone: "danger",
        title: "Parity set frozen read-only",
        body: "An integrity check found damaged parity data and froze this set read-only to protect your files. Capture diagnostic evidence before starting guided recovery.",
        actionLabel: "Guided maintenance",
        actionKind: "maintenance",
        homeId: ps.homeId,
      });
    } else if (ps.state === "dirtyDegraded") {
      banners.push({
        tone: "danger",
        title: "Parity set offline pending recovery",
        body: "This parity set experienced an unclean degraded shutdown and stays offline to avoid silent corruption. Run guided maintenance to capture evidence, rebuild, and verify before restoring write access.",
        actionLabel: "Guided maintenance",
        actionKind: "maintenance",
        homeId: ps.homeId,
      });
    } else if (ps.unresolvedScrub) {
      banners.push({
        tone: "warning",
        title: "Full integrity check required",
        body: "A previous integrity check did not finish cleanly, so writes are paused read-only. Run a fresh full check to restore write access.",
        actionLabel: "Run full check",
        actionKind: "scrub",
        homeId: ps.homeId,
      });
    } else if (!ps.mounted && ps.state === "ready") {
      banners.push({
        tone: "warning",
        title: "Parity set offline",
        body: "This parity set is not currently mounted. Inspect connected disks or run guided maintenance.",
        actionLabel: "Guided maintenance",
        actionKind: "maintenance",
        homeId: ps.homeId,
      });
    }
  }
  return banners;
}
