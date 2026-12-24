// Pure layout policy model, presets, local fallback estimator, and plain-language recovery banners (M-B2).
// Mirrors crates/enzimos-server-system/src/storage/smart_pools/{policy.rs, preview.rs}.

export const WRITEBACK_CACHE_ENABLED_DEFAULT = true;

export type PresetKey = "unsafe" | "safe" | "superSafe" | "fast" | "superFast" | "custom";
export type MediaKind = "hdd" | "ssd" | "unknown";
export type DiskRole = "data" | "cache" | "fastMirror" | "excluded";

export interface PresetMeta {
  key: PresetKey;
  label: string;
  tagline: string;
}

/**
 * Six owner-directed presets. "Space saver" is never a level name;
 * distributed parity is an option inside Safe or Custom.
 */
export const LAYOUT_PRESETS: readonly PresetMeta[] = [
  { key: "unsafe", label: "Unsafe", tagline: "One disk. If it fails, you lose this folder." },
  { key: "safe", label: "Safe", tagline: "Survives 1 disk failure (2 copies, or distributed parity)." },
  { key: "superSafe", label: "Super safe", tagline: "Survives 2 disk failures (3 copies across disks)." },
  { key: "fast", label: "Fast", tagline: "Splits files across disks for speed. One failed disk can lose the whole folder." },
  { key: "superFast", label: "Super fast", tagline: "Keeps an SSD copy for faster reads. Survives one disk failure." },
  { key: "custom", label: "Custom", tagline: "Choose exact disks, distributed parity, and per-disk roles." },
] as const;

export type DiskScopeSpec =
  | { mode: "auto" }
  | { mode: "exact"; members: string[] };

export type RecipeSpec =
  | { kind: "single" }
  | { kind: "stripe" }
  | { kind: "copies"; n: number }
  | { kind: "parity"; p: number }
  | { kind: "fastMirror"; ssd_side: string[]; hdd_side: string[] };

export interface CachePolicySpec {
  members: string[];
  mode: "writeThrough" | "writeBack";
  sizeBytes?: number | null;
  blockSizeBytes?: number | null;
}

export interface LayoutPolicySpec {
  recipe: RecipeSpec;
  scope: DiskScopeSpec;
  media: "any" | "hddOnly" | "ssdOnly";
  cache: CachePolicySpec | null;
}

export interface DiskInfo {
  memberGuid: string;
  model: string;
  serial: string;
  sizeBytes: number;
  allocatableBytes: number | null;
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
  sampleAgeSeconds?: number | null;
  bufferedReadEstimate?: boolean;
}

export interface ChangePreview {
  mode: "online" | "shortPause" | "offline";
  bytesToMove: number | null;
  estimatedSeconds: number | null;
  protectionDuringChange: string;
  smbEditingSupported?: boolean;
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
  activeCachesUsed?: number;
  activeCachesMax?: number;
}

export interface LayoutPreviewResult {
  valid: boolean;
  freshnessAt: number;
  generation: number;
  refusals: { code: string; message: string }[];
  warnings: string[];
  participatingMembers: string[];
  allocationPerTb: DiskAllocation[];
  usableBytes: number | null;
  automaticMemberBytes?: number | null;
  capacityApproximate: boolean;
  freeExtentWitness: FreeExtentWitness[];
  failuresTolerated: number;
  failureSummary: string;
  speedEstimate: SpeedEstimate;
  hostBudget: HostBudgetSummary | null;
  change: ChangePreview | null;
}

export interface RebuildSample {
  timestamp: number;
  bytesPerSecond: number;
}

export interface ParitySetStatus {
  homeId: string;
  state: "initialising" | "ready" | "dirtyDegraded" | "frozen";
  mounted: boolean;
  writable: boolean;
  unresolvedScrub?: boolean;
  /** Why saving waits for a full check. */
  paused?: "uncleanStop" | "checkInterrupted" | "fault" | "checking" | null;
  /** Whether a program on the server keeps the check from starting. */
  heldOpen?: boolean;
  /** Seconds until a running check has compared the disks. */
  checkEtaSeconds?: number | null;
  checkTimeLeft?: string | null;
  /** Disks each group runs without, the one being filled included. Null when unknown. */
  groups?: { missing: number | null; filling: boolean }[];
  rebuilding?: boolean;
  rebuildProgress?: string | null;
  rebuildBytesPerSecond?: number | null;
  rebuildEtaSeconds?: number | null;
  rebuildHistory?: RebuildSample[];
  nextAction: string | null;
  folders?: string[];
}

export interface RecoveryBanner {
  tone: "warning" | "danger" | "info";
  title: string;
  body: string;
  detail?: string;
  affectedFolders?: string[];
  actionLabel?: string;
  actionKind?: "parity-check" | "maintenance" | "inspect";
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

export function roleDescription(role: DiskRole): string {
  switch (role) {
    case "data":
      return "Stores folder files";
    case "cache":
      return "Speeds up reads without adding a protected copy (Stage D)";
    case "fastMirror":
      return "Keeps a copy on SSD for faster reads (Stage C)";
    case "excluded":
      return "Not used by this folder";
  }
}

export function formatParityShare(p: number, diskCount: number): string {
  const unit = p === 1 ? "1 disk's worth" : `${p} disks' worth`;
  return `${unit} of distributed parity spread across ${diskCount} disks`;
}

export function formatMappingCap(budget: HostBudgetSummary): string {
  return `Up to ${budget.sellableSlices} protected slices on this server (${budget.slicesInUse + budget.slicesPreparing} in use, ${budget.slicesAvailable} available; ${budget.reservedForRecovery} reserved for recovery).`;
}

export function formatSampleAge(seconds: number | null | undefined): string {
  if (seconds == null) return "";
  if (seconds < 60) return "measured just now";
  const mins = Math.floor(seconds / 60);
  if (mins < 60) return `measured ${mins} min ago`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `measured ${hrs} hr ago`;
  const days = Math.floor(hrs / 24);
  return `measured ${days} d ago`;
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

export function formatJobKind(kind: string): string {
  switch (kind) {
    case "smart-folder-device-change":
      return "Moving folder files";
    case "smart-parity-set-create":
      return "Setting up distributed parity";
    case "smart-parity-set-scrub":
      return "Checking parity integrity";
    case "smart-parity-set-maintenance":
      return "Running guided parity maintenance";
    case "smart-pool-calibrate-disks":
      return "Calibrating pool disks";
    case "smart-pool-grow":
      return "Expanding folder space";
    default:
      return "Storage job in progress";
  }
}

/** Infer initial UI state from an existing folder's policy. */
export function presetFromPolicy(policy: LayoutPolicySpec): { preset: PresetKey; useParity: boolean } {
  switch (policy.recipe.kind) {
    case "single":
      return { preset: "unsafe", useParity: false };
    case "stripe":
      return { preset: "fast", useParity: false };
    case "copies":
      return { preset: policy.recipe.n >= 3 ? "superSafe" : "safe", useParity: false };
    case "parity":
      return { preset: "safe", useParity: true };
    case "fastMirror":
      return { preset: "superFast", useParity: false };
  }
}

export function policiesEqual(a: LayoutPolicySpec, b: LayoutPolicySpec): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

/** Build a LayoutPolicySpec compatible with policy.rs JSON wire format. */
export function buildLayoutPolicy(opts: {
  preset: PresetKey;
  useParity: boolean;
  scopeMode: "auto" | "exact";
  selectedMembers: string[];
  diskRoles: Record<string, DiskRole>;
  disks: DiskInfo[];
  cacheMode?: "writeThrough" | "writeBack";
}): LayoutPolicySpec {
  const { preset, useParity, scopeMode, selectedMembers, diskRoles, disks, cacheMode = "writeThrough" } = opts;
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
    // Fast mirror and distributed parity cannot be combined.
    const recipe: RecipeSpec =
      fastMirrorSsds.length > 0
        ? { kind: "fastMirror", ssd_side: fastMirrorSsds, hdd_side: dataMembers }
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
      cache: cacheMembers.length > 0 ? { members: cacheMembers, mode: cacheMode } : null,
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
    case "superFast": {
      if (scopeMode === "exact") {
        const byId = new Map(disks.map((d) => [d.memberGuid, d]));
        const ssds = selectedMembers.filter((g) => byId.get(g)?.media === "ssd");
        const hdds = selectedMembers.filter((g) => byId.get(g)?.media === "hdd");
        return {
          recipe: { kind: "fastMirror", ssd_side: ssds, hdd_side: hdds },
          scope,
          media: "any",
          cache: null,
        };
      }
      return {
        recipe: { kind: "fastMirror", ssd_side: [], hdd_side: [] },
        scope,
        media: "any",
        cache: null,
      };
    }
  }
}

/** Exact Btrfs water-filling mirrored capacity bound (handles [1, 9, 9] with n=3 -> 1 TB). */
function mirroredUsableBytes(sizes: number[], copies: number): number {
  if (sizes.length < copies || copies <= 0) return 0;
  const rem = [...sizes].sort((a, b) => b - a);
  let n = copies;
  while (rem.length >= n && n > 1) {
    const total = rem.reduce((a, b) => a + b, 0);
    if (rem[0] * n > total) {
      rem.shift();
      n -= 1;
    } else {
      return Math.floor(total / n);
    }
  }
  return rem.length >= n ? rem.reduce((a, b) => a + b, 0) : 0;
}

/** Pure client-side preview estimator (clearly labeled as estimate until server validates). */
export function computeLocalPreview(input: {
  disks: DiskInfo[];
  policy: LayoutPolicySpec;
  budget: HostBudgetSummary | null;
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

  // Single-disk Unsafe uses 1 disk even in Auto mode (Design #8).
  const chosen =
    policy.scope.mode === "exact"
      ? disks.filter((d) => policy.scope.mode === "exact" && policy.scope.members.includes(d.memberGuid))
      : policy.recipe.kind === "single"
        ? disks.slice(0, 1)
        : disks;

  const k = chosen.length;
  const recipe = policy.recipe;

  if (recipe.kind === "single" && k < 1) {
    refusals.push({ code: "insufficient-disks", message: "Choose at least 1 disk." });
  } else if (recipe.kind === "single" && k > 1) {
    refusals.push({ code: "single-disk-only", message: "Unsafe uses a single disk. Select 1 disk or choose Fast to stripe across multiple disks." });
  } else if (recipe.kind === "stripe" && k < 2) {
    refusals.push({ code: "insufficient-disks", message: "Fast (striped) needs at least 2 disks." });
  } else if (recipe.kind === "copies" && k < recipe.n) {
    const need = recipe.n - k;
    const survive = recipe.n - 1;
    refusals.push({
      code: "insufficient-disks",
      message: `Choose ${need} more disk${need === 1 ? "" : "s"} to survive ${survive} disk failure${survive === 1 ? "" : "s"}.`,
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
    } else if (budget && k > budget.slicesAvailable) {
      refusals.push({
        code: "mapping-cap",
        message: `Needs ${k} protected slices, but only ${budget.slicesAvailable} of ${budget.sellableSlices} are available on this server.`,
      });
    }
  } else if (recipe.kind === "fastMirror") {
    const ssds = chosen.filter((d) => d.media === "ssd").length;
    const hdds = chosen.filter((d) => d.media === "hdd").length;
    if (ssds < 1 || hdds < 1) {
      refusals.push({
        code: "super-fast-requires-mixed-media",
        message: "Super fast (Fast mirror) requires at least 1 SSD and 1 HDD. On an all-SSD pool, choose Safe for 2 SSD copies or Fast for unprotected SSD striping.",
      });
    } else if (budget && 2 > budget.slicesAvailable) {
      refusals.push({
        code: "mapping-cap",
        message: `Fast mirror needs 2 protected slices, but only ${budget.slicesAvailable} of ${budget.sellableSlices} are available on this server.`,
      });
    }
  }

  if (policy.cache && policy.cache.members.length > 0) {
    const c = policy.cache;
    if (recipe.kind !== "parity" && recipe.kind !== "single") {
      refusals.push({
        code: "cache-requires-single-origin",
        message: "SSD cache applies only to Parity or single-disk folders. For 2-copy folders with an SSD, use Fast mirror (Super fast).",
      });
    }
    if (c.mode === "writeBack") {
      if (!WRITEBACK_CACHE_ENABLED_DEFAULT) {
        refusals.push({
          code: "writeback-gated",
          message: "Write-back SSD cache is disabled until power-loss qualification passes. Choose Write-through instead.",
        });
      }
      if (c.members.length < 2) {
        refusals.push({
          code: "writeback-requires-mirrored-ssd",
          message: "Write-back cache requires 2 independent SSDs (mirrored) so a single SSD failure cannot lose unsaved writes.",
        });
      }
    } else if (c.members.length > 2) {
      refusals.push({
        code: "too-many-cache-disks",
        message: `Write-through SSD cache supports at most 2 SSDs (${c.members.length} selected).`,
      });
    }
    const cacheIntSlices = c.members.length >= 2 ? 2 : 0;
    const baseSlices = recipe.kind === "parity" ? k : 0;
    if (budget && baseSlices + cacheIntSlices > budget.slicesAvailable) {
      refusals.push({
        code: "mapping-cap",
        message: `Needs ${baseSlices + cacheIntSlices} protected slices, but only ${budget.slicesAvailable} of ${budget.sellableSlices} are available on this server.`,
      });
    }
    if (budget && (budget.activeCachesUsed ?? 0) >= (budget.activeCachesMax ?? 1)) {
      refusals.push({
        code: "active-cache-cap",
        message: `Active SSD cache limit reached (${budget.activeCachesMax ?? 1}).`,
      });
    }
    warnings.push(
      "Cache acceleration depends on workload hotness (SMQ may bypass writes and destage competes with foreground I/O); cache size is not a guaranteed burst length.",
    );
  }

  if (policy.scope.mode === "exact") {
    warnings.push("Explicit disk selection limits future growth to these disks.");
  }
  if (recipe.kind === "single" && k === 1) {
    warnings.push("Only one data disk selected — protection is lost if this disk fails.");
  }

  const allFreeKnown = k > 0 && chosen.every((d) => d.allocatableBytes != null);
  let perTbEach = 0;
  let usableBytes: number | null = null;
  if (k > 0) {
    if (recipe.kind === "single") {
      perTbEach = DECIMAL_TB;
      usableBytes = allFreeKnown ? chosen[0].allocatableBytes! : null;
    } else if (recipe.kind === "stripe") {
      perTbEach = Math.round(DECIMAL_TB / k);
      if (allFreeKnown) {
        const minAlloc = Math.min(...chosen.map((d) => d.allocatableBytes!));
        usableBytes = minAlloc * k;
      }
    } else if (recipe.kind === "copies") {
      perTbEach = Math.round((DECIMAL_TB * recipe.n) / k);
      if (allFreeKnown) {
        usableBytes = mirroredUsableBytes(
          chosen.map((d) => d.allocatableBytes!),
          recipe.n,
        );
      }
    } else if (recipe.kind === "parity") {
      const dataDisks = Math.max(1, k - recipe.p);
      perTbEach = Math.round(DECIMAL_TB / dataDisks);
      if (allFreeKnown) {
        const minAlloc = Math.min(...chosen.map((d) => d.allocatableBytes!));
        usableBytes = Math.floor(minAlloc * 0.96) * dataDisks;
      }
    } else if (recipe.kind === "fastMirror") {
      perTbEach = Math.round((DECIMAL_TB * 2) / k);
      if (allFreeKnown) {
        usableBytes = Math.min(...chosen.map((d) => d.allocatableBytes!));
      }
    }
  }

  const allocationPerTb: DiskAllocation[] = chosen.map((d) => ({
    memberGuid: d.memberGuid,
    model: d.model,
    modeledBytesPerTb: perTbEach,
    incrementalLvBytes: 0,
    allocatableBytes: d.allocatableBytes ?? 0,
    fitsOneTb: d.allocatableBytes == null ? true : d.allocatableBytes >= perTbEach,
  }));

  const freeExtentWitness: FreeExtentWitness[] = chosen.map((d) => ({
    memberGuid: d.memberGuid,
    model: d.model,
    freeExtents: d.freeExtents ?? null,
    extentBytes: EXTENT_BYTES,
    freeBytes: d.freeExtents != null ? d.freeExtents * EXTENT_BYTES : (d.allocatableBytes ?? 0),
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
      label: "Estimated from cached sequential read calibration — actual speed depends on file size and network",
      singleStreamReadMbS: singleR,
      concurrentReadMbS: concR,
      sustainedWriteMbS: write,
    };
  }

  // Never promise impossible failure tolerance when the plan has refusals (Design #2 / Code Blocker 5).
  const valid = refusals.length === 0;
  const failuresTolerated = !valid
    ? 0
    : recipe.kind === "single" || recipe.kind === "stripe"
      ? 0
      : recipe.kind === "copies"
        ? Math.max(0, recipe.n - 1)
        : recipe.kind === "parity"
          ? recipe.p
          : 1;

  const failureSummary = !valid
    ? refusals[0].message
    : recipe.kind === "single"
      ? "0 disk failures tolerated — if this disk fails, you lose this folder."
      : recipe.kind === "stripe"
        ? "0 disk failures tolerated — any failed disk can lose the whole folder."
        : recipe.kind === "copies"
          ? `${failuresTolerated} disk failure${failuresTolerated === 1 ? "" : "s"} tolerated (${recipe.n} copies across ${k} disks).`
          : recipe.kind === "parity"
            ? `1 disk failure tolerated per group (${formatParityShare(recipe.p, k)}).`
            : "1 disk failure tolerated (SSD mirror with HDD backing copy).";

  let change: ChangePreview | null = null;
  if (currentFolder) {
    const curSet = new Set(currentFolder.participatingMembers);
    const tgtSet = new Set(chosen.map((d) => d.memberGuid));
    const sameMembers = curSet.size === tgtSet.size && [...curSet].every((g) => tgtSet.has(g));
    const sameRecipe = JSON.stringify(currentFolder.policy.recipe) === JSON.stringify(recipe);
    if (!sameMembers || !sameRecipe) {
      const curFailures =
        currentFolder.policy.recipe.kind === "copies"
          ? Math.max(0, currentFolder.policy.recipe.n - 1)
          : currentFolder.policy.recipe.kind === "parity"
            ? currentFolder.policy.recipe.p
            : currentFolder.policy.recipe.kind === "fastMirror"
              ? 1
              : 0;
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
      const noCache = !policy.cache || policy.cache.members.length === 0;
      const supportsSmbEdit =
        (noCache &&
          ((recipe.kind === "copies" && recipe.n === 2 && k >= 2) ||
            (recipe.kind === "copies" && recipe.n === 3 && k >= 3) ||
            ((recipe.kind === "fastMirror" || recipe.kind === "stripe") && k >= 2))) ||
        (recipe.kind === "single" && k === 1) ||
        (recipe.kind === "parity" && k >= recipe.p + 2);
      const smbEditingBecomesReadonly = currentFolder.smbEditingActive && !supportsSmbEdit;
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
          allocatableBytes: d.allocatableBytes ?? 0,
          fitsOneTb: d.allocatableBytes == null ? true : d.allocatableBytes >= beforePerTb,
        }));
      const duringFailures = Math.min(curFailures, failuresTolerated);
      const plural = (n: number) => `${n} disk failure${n === 1 ? "" : "s"}`;
      change = {
        mode,
        bytesToMove,
        estimatedSeconds,
        protectionDuringChange:
          mode === "online"
            ? `Current: ${plural(curFailures)}. During move: ${plural(duringFailures)} while files rebalance. After verification: ${plural(failuresTolerated)}.`
            : mode === "shortPause"
              ? `Current: ${plural(curFailures)}. After verification: ${plural(failuresTolerated)}.`
              : `Original copy stays intact for 14 days while files transfer.`,
        smbEditingSupported: supportsSmbEdit,
        smbEditingBecomesReadonly,
        retainedDays: mode === "online" ? 0 : 14,
        vgExtentsReleasedImmediately: false,
        releaseNote:
          mode === "online" && removing
            ? "Space on removed disks returns after post-move cleanup completes (and retries automatically if deferred)."
            : mode === "online"
              ? "No disks are being removed; existing allocations stay in place."
              : "Old copy is kept for 14 days before its space is returned to the pool.",
        beforePerDiskBytes,
      };
    }
  }

  return {
    valid,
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

/** Plain-language recovery banners leading with file access & next steps (Design #9 & Row 9 / 14). */
export function buildRecoveryBanners(opts: {
  t: (key: string, args?: Record<string, string>) => string;
  quarantinedReason?: string | null;
  parityQuarantinedReason?: string | null;
  paritySets?: ParitySetStatus[];
}): RecoveryBanner[] {
  const banners: RecoveryBanner[] = [];
  if (opts.quarantinedReason) {
    banners.push({
      tone: "danger",
      title: "Pool paused to protect your files",
      body: "The server paused this pool to protect your files. Other healthy pools are available.",
      detail: opts.quarantinedReason,
      actionLabel: "Check recovery",
      actionKind: "inspect",
    });
  }
  if (opts.parityQuarantinedReason) {
    banners.push({
      tone: "warning",
      title: "Some folders are closed",
      body: `${opts.parityQuarantinedReason} Folders without parity, a Fast mirror or an SSD cache stay available.`,
      actionLabel: "Check recovery",
      actionKind: "inspect",
    });
  }
  const t = opts.t;
  // A check can't start while the folders are closed for this reason.
  const sets = opts.parityQuarantinedReason ? [] : (opts.paritySets ?? []);
  for (const ps of sets) {
    if (ps.state === "ready" && ps.heldOpen) {
      banners.push({
        tone: "warning",
        title: t("smart-parity-paused"),
        body: t("smart-parity-paused-held", { folders: (ps.folders ?? []).join(", ") }),
        homeId: ps.homeId,
      });
      continue;
    }
    // The page names closed folders on its own. A check needs an open one.
    if (ps.state === "ready" && !ps.mounted) continue;
    const folders = ps.folders ?? [];
    if (ps.state === "frozen") {
      banners.push({
        tone: "danger",
        title: t("smart-parity-stopped"),
        body: t("smart-parity-stopped-body"),
        affectedFolders: folders,
        actionLabel: "Guided maintenance",
        actionKind: "maintenance",
        homeId: ps.homeId,
      });
    } else if (ps.state === "dirtyDegraded") {
      banners.push({
        tone: "danger",
        title: "Parity set offline pending recovery",
        body: "Files in this parity set cannot be opened until recovery finishes. Capture diagnostic evidence and replace the failed disk or recreate offline.",
        affectedFolders: folders,
        actionLabel: "Guided maintenance",
        actionKind: "maintenance",
        homeId: ps.homeId,
      });
    } else if (ps.unresolvedScrub && ps.paused === "checking") {
      banners.push({
        tone: "info",
        title: t("smart-parity-checking"),
        body: `${t("smart-parity-checking-body")} ${ps.checkTimeLeft ? t("smart-parity-checking-left", { time: ps.checkTimeLeft }) : t("smart-parity-checking-long")}`,
        affectedFolders: folders,
        homeId: ps.homeId,
      });
    } else if (ps.unresolvedScrub) {
      banners.push({
        tone: "warning",
        title: t("smart-parity-paused"),
        body: `${t(`smart-parity-paused-${ps.paused ?? "unknown"}`)} ${t("smart-parity-paused-next")}`,
        affectedFolders: folders,
        actionLabel: t("smart-parity-check-start"),
        actionKind: "parity-check",
        homeId: ps.homeId,
      });
    }
  }
  return banners;
}

// Reuse an existing set when no whole GiB remains or the user chose to share it.
export function parityFolderAllocation(existing: boolean, automatic: boolean, available: number, size?: number | null) {
  if (automatic && available > 0) return { useAvailable: true };
  if (existing) return {};
  return size ? { memberBytes: size } : null;
}

/** Formats the initial allocation summary for the folder creation review step. */
function formatGib(value: number): string {
  if (Number.isInteger(value)) return String(value);
  return Number(value.toFixed(1)).toString();
}

export function formatInitialAllocation(
  recipe: RecipeSpec,
  sizeGib: number,
  diskCount: number,
): string {
  const count = Math.max(1, diskCount);
  const gib = formatGib(sizeGib);
  if (recipe.kind === "parity") {
    const total = formatGib(sizeGib * Math.max(1, count - 1));
    return `${gib} GiB per disk · ${total} GiB before filesystem and integrity overhead`;
  }
  if (recipe.kind === "single") {
    return `${gib} GiB on 1 disk`;
  }
  if (recipe.kind === "stripe") {
    return `${gib} GiB across ${count} disk${count === 1 ? "" : "s"}`;
  }
  return `${gib} GiB on ${count} disk${count === 1 ? "" : "s"}`;
}

const LOW_SPACE_FREE_SHARE = 0.15;

/** Whether a disk has little free space left, or less than a change needs. */
export function isDiskLowSpace(sizeBytes: number, freeBytes: number, neededBytes = 0): boolean {
  return freeBytes < neededBytes || freeBytes < sizeBytes * LOW_SPACE_FREE_SHARE;
}
