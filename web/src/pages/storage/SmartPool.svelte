<script lang="ts">
  import { tick, untrack } from "svelte";
  import { api, keepAsking, runPlanned } from "../../lib/api/client";
  import type { StorageDisk } from "../../lib/api/generated/StorageDisk";
  import { describeOperationError, sentence } from "../../lib/errors";
  import { Badge, Button, Dialog, Meter, ProblemBox, Question, Row, Icon, Select, Sparkline, TextField } from "../../lib/ui";
  import { bytes } from "../../lib/format";
  import { dateLocale, t } from "../../lib/i18n";
  import SmartFolder from "./SmartFolder.svelte";
  import SmartSnapshots from "../../lib/storage/SmartSnapshots.svelte";
  import AttachCache from "../../lib/storage/AttachCache.svelte";
  import LayoutBuilder from "../../lib/storage/LayoutBuilder.svelte";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import UnlockDialog from "../../lib/storage/UnlockDialog.svelte";
  import ParityMaintenanceDialog from "../../lib/storage/ParityMaintenanceDialog.svelte";
  import DriveIcon from "../../lib/storage/DriveIcon.svelte";
  import PoolProtection from "../../lib/storage/PoolProtection.svelte";
  import { protectionTypes, type SpaceForecast } from "../../lib/storage/protection";
  import MemberDisks from "../../lib/storage/MemberDisks.svelte";
  import { standingOf, type DiskEntry } from "../../lib/storage/standing";
  import { driveLabel, driveName, driveTag } from "../../lib/storage/drives";
  import { formatDurationSeconds, formatDiskSlot, newDiskTitle, reopeningFolders, smartNeedsAttention, smartRebuildInfo } from "../../lib/storage/pools";
  import { diskState, transportName } from "../../lib/storage/roles";
  import {
    buildRecoveryBanners,
    jobKindKey,
    parityDisks,
    parityFolderAllocation,
    type DiskInfo,
    type HostBudgetSummary,
    type LayoutPolicySpec,
    type LayoutPreviewResult,
    type ParitySetStatus,
  } from "../../lib/storage/layout";
  import type { Had } from "../../lib/backups/bring";
  import {
    folderLayout,
    holdsFiles,
    lostFast,
    filesOnDisks,
    olderFolder,
    paritySetsOn,
    parityDiskStates,
    sourceRefusal,
    actionLabel,
    allMembersCurrent,
    copiesNewest,
    keepsReturned,
    ensure,
    labels,
    nameOf,
    closedByRepair,
    closedFolders,
    disksBehind,
    recoveryFolders,
    ready,
    holdMessage,
    reconnectedDisks,
    returnedButton,
    waitingForReplacement,
    mirrorWaits,
    newestWaiting,
    oldDisk,
    folderWritable,
    besideLost,
    swapping,
    changeable,
    partlyAffected,
    disksGivenUp,
    reviewedLossAccess,
    missingDisks,
    review,
    same,
    takesDisk,
    writable,
    destroyable,
    distinctId,
    locked,
    opening,
    type Disk,
    type Draft,
    type CacheRuntimeStatus,
    type FastMirrorStatus,
    type ParitySetRecord,
    type Pool,
    type Revision,
  } from "../../lib/storage/smart";
  let {
    pool,
    pools,
    recipient,
    openingShares = false,
    storageDisks = [],
    hostBudget = null,
    enabled,
    unsure = "",
    offReason = "",
    change,
    refresh,
    onunlocked,
    onInspectDisk,
    openInstalled,
    openVms,
    openFolder,
    onfolderopened,
    previewRebuildPopup = false,
  }: {
    pool: Pool;
    pools: Pool[];
    recipient: string;
    openingShares?: boolean;
    storageDisks?: StorageDisk[];
    hostBudget?: HostBudgetSummary | null;
    enabled: boolean;
    unsure?: string;
    offReason?: string;
    change: (d: Draft) => void;
    refresh: (check: boolean) => Promise<boolean>;
    /** The server accepted the recovery key. */
    onunlocked: () => void;
    onInspectDisk?: (diskId: string) => void;
    openInstalled?: () => void;
    openVms?: () => void;
    openFolder?: { folder: string; people?: Had[] };
    onfolderopened?: () => void;
    previewRebuildPopup?: boolean;
  } = $props();
  let activeTab = $state<"overview" | "disks" | "folders" | "details">("overview");
  let rebuildOpen = $state(false);
  $effect(() => {
    if (previewRebuildPopup) rebuildOpen = true;
  });
  const rebuildInfo = $derived(smartRebuildInfo(pool, t));
  const totalRawBytes = $derived(pool.space?.sizeBytes ?? 0);
  const memberStorageDisk = (diskId: string, byId: string) =>
    storageDisks.find((d) => d.disk.id === diskId || d.byId === byId) ?? null;
  const id = $props.id();
  const i = $derived(pool.inventory),
    name = $derived(nameOf(pool, t("smart-unnamed-pool"))),
    disconnectedDisks = $derived(pool.disconnectedDisks ?? []),
    r = $derived(pool.recovery);
  const everyDisk = $derived([...(i?.members ?? []), ...(i?.retired ?? []), ...(pool.decision?.expected.map((e) => e.expected) ?? [])]);
  // A connected disk is listed with its bay, which the records of the pool don't have.
  const shown = (d: Pick<Disk, "id" | "byId" | "model" | "serial" | "sizeBytes">) => memberStorageDisk(d.id, d.byId)?.disk ?? d;
  const label = (d: Disk) => driveLabel(shown(d), everyDisk.map((m) => shown(m.disk)), t);
  /** Puts the name used on this page where the server writes a model and serial number. */
  const plain = (text: string) =>
    everyDisk.reduce((s, m) => (m.disk.serial ? s.replaceAll(`${m.disk.model.trim()} (${m.disk.serial})`, label(m.disk)) : s), text);
  const namesOf = (list: { disk: Disk }[]) => list.map((m) => label(m.disk)).join(", ");
  const can = $derived(enabled && writable(pool));
  const blocked = $derived(!writable(pool));
  const lostOnly = $derived(besideLost(pool));
  const changes = $derived(can || (enabled && lostOnly));
  const recorded = $derived(recoveryFolders(pool));
  const needsRestart = $derived(r.action === "adjudicate" && pool.decision?.review && !pool.decision.offlineReady);
  const action = $derived(r.action === "adjudicate" && !ready(pool) ? "inspect" : r.action);
  const folders = $derived(i?.folders.filter((f) => !f.retainedUntil) ?? []);
  const retained = $derived(i?.folders.filter((f) => f.retainedUntil) ?? []);
  const closed = $derived(folders.filter((f) => f.editingHold === "unreadable").map((f) => f.name));
  const shut = $derived(closedFolders(pool));
  let checkingDisks = $state(false);
  async function checkDisks() {
    checkingDisks = true;
    try {
      await refresh(true);
    } finally {
      checkingDisks = false;
    }
  }
  const shutFiles = $derived(folders.filter((f) => shut.includes(f.name)).map((f) => ({ name: f.name, there: filesOnDisks(i, f.area) })));
  /** Closed folders that need the box about them. The protection types tell the rest, unless recent changes may be missing. */
  const shutBox = $derived(!blocked || i?.disksBehind ? shutFiles : shutFiles.filter((f) => f.there === true || !told.closed.includes(f.name)));
  const partly = $derived(shutBox.filter((f) => f.there === false).map((f) => f.name));
  const held = $derived(folders.filter((f) => f.editingHold === "needsRepair" && waitingForReplacement(i, f.area)).map((f) => f.name));
  const lostDuringGrowth = $derived(i?.activeExpandJob?.missingMembers ?? []);
  const growthHint = $derived.by(() => {
    const job = i?.activeExpandJob;
    if (!job) return "";
    if (lostDuringGrowth.length) return [t("smart-expand-disconnected"), job.foldersClosed && t("smart-expand-closed")].filter(Boolean).join(" ");
    if (job.waitsFor) return t(job.foldersClosed ? "smart-expand-waits-closed" : "smart-expand-waits", { names: job.waitsFor });
    return t(job.foldersClosed ? "smart-expand-closed" : "smart-expanding-help");
  });
  const missingCopy = $derived(folders.filter((f) => f.editingHold === "missingCopy").map((f) => f.name));
  const checked = $derived(folders.filter((f) => f.editingHold === "checking").map((f) => f.name));
  const givenUp = $derived(disksGivenUp(pool));
  const lossAccess = $derived(reviewedLossAccess(i));
  const live = $derived(pool.decision?.review?.requiresOffline === false);
  const readable = $derived(folders.filter((f) => i?.areas.find((a) => a.id === f.area)?.readable || i?.fastMirrorStatus?.some(m => m.fsUuid === f.area && m.mounted) || i?.paritySetStatus?.some((s) => s.mounted && s.folders?.includes(f.name))).map((f) => f.name));
  function cacheWarning(ca: CacheRuntimeStatus) {
    return ca.readErrorSsds
      ? t("smart-cache-read-errors", { folders: cacheTarget(ca.homeId), disks: ca.readErrorSsds })
      : ca.warning;
  }
  function cacheTarget(homeId: string) {
    const area = i?.cacheAttachments?.find((a) => a.homeId === homeId)?.originUuid;
    return (area && folders.filter((f) => f.area === area).map((f) => f.name).join(", ")) || homeId;
  }
  const cacheDisks = $derived(new Set(i?.cacheAttachments?.flatMap((a) => a.cacheMembers)));
  const returnedFolders = $derived(new Set(i?.bindings
    .filter((a) => folders.some((f) => f.area === a.fs_uuid && !f.survivor && f.recovery?.connected))
    .flatMap((a) => a.legs)));
  const missing = $derived(i?.retired.filter((m) => holdsFiles(i, m.records_guid)) ?? []);
  const lostSaves = (m: { records_guid: string }) => [pool.leaveDisk?.member, pool.leaving?.member].includes(m.records_guid);
  const memberDisks = $derived<DiskEntry[]>(
    i
      ? [...i.members, ...missing.filter((m) => !i.members.includes(m))].map((m) => {
          const back = returnedFolders.has(m.records_guid);
          const gone = (missing.includes(m) && !back) || lostDuringGrowth.includes(m.records_guid);
          // Left out, erased and added back: the disk itself is the new member, this is only its old record.
          const again = missing.includes(m) && i.members.some((o) => o !== m && (o.disk.id === m.disk.id || o.disk.byId === m.disk.byId));
          const phys = again || lostDuringGrowth.includes(m.records_guid) ? null : memberStorageDisk(m.disk.id, m.disk.byId);
          const flash = cacheDisks.has(m.records_guid) || !!i.fastMirrors?.some((fm) => fm.ssdSide?.includes(m.records_guid));
          const found = gone ? "missing" : standingOf(phys?.disk, phys?.silent);
          const unsaved = !gone && lostSaves(m);
          const aside = gone && !again && !pool.decision && !!phys && m.disk.id === oldDisk(pool);
          const standing = aside ? "attention" : (unsaved || back) && ["good", "unknown"].includes(found) ? "attention" : found;
          return {
            key: m.records_guid,
            diskId: phys?.disk.id,
            standing,
            name: driveName(m.disk, t),
            tag: formatDiskSlot(phys?.disk, t) || driveTag(m.disk, everyDisk.map((other) => other.disk), t) || (standing === "good" ? "" : m.disk.serial),
            sizeBytes: m.disk.sizeBytes,
            look: phys?.disk ?? { rotational: !flash, transport: "" },
            notes: back ? [t("smart-return-retired")] : again ? [t("smart-disk-added-back")] : gone && phys ? [t("ui-smart-pool-retired-data-may-remain")] : [...(unsaved ? [t("smart-disk-lost-saves")] : []), ...(phys?.disk.healthNotes ?? [])],
            temperatureCelsius: gone ? undefined : phys?.disk.temperatureCelsius,
            powerOnHours: phys?.disk.powerOnHours,
            asleep: phys?.disk.asleep,
            role: back ? t("smart-retired") : cacheDisks.has(m.records_guid) ? t("pool-role-cache") : flash ? t("disk-role-fast") : holdsFiles(i, m.records_guid) ? t("disk-role-data") : t("role-empty"),
          };
        })
      : [],
  );
  let unlockOpen = $state(false);
  let panel = $state(""),
    open = $state(false),
    selected = $state("");
  let message = $state("");
  let heading = $state<HTMLElement>();
  let region = $state<HTMLElement>();
  let retainedHeading = $state<HTMLElement>();
  const folder = $derived(i?.folders.find((f) => f.id === selected));
  const newer = $derived(folder && i?.fastMirrorStatus?.find((fm) => fm.fsUuid === folder.area)?.newerCopy);
  const titles: Record<string, string> = {
    folder: t("ui-smart-pool-folder"),
    newFolder: t("ui-smart-pool-new-folder"),
    changeLayout: t("ui-smart-pool-change-layout"),
    change: t("ui-smart-pool-change-pool"),
    rescue: t("ui-smart-pool-check-recovery"),
    disks: t("ui-smart-pool-pool-disks"),
  };
  // Derived, so that the dialog stays open when only its content changes. A new folder has its own.
  const panelOpen = $derived(open && panel !== "newFolder");
  let newFolderName = $state("");
  let panelSession = $state(0);
  let maintOpen = $state(false);
  let maintSet = $state<ParitySetStatus | null>(null);
  const beingChanged = $derived(["repairing", "continue-repair", "changing", "resume-reshape"].includes(r?.action ?? ""));
  const firstOf = (names: string[]) => names.slice(0, 5).join(", ") + (names.length > 5 ? ` (+${names.length - 5})` : "");
  const diskErrors = $derived.by(() => {
    const { repaired = [], failed = [], unchecked = [] } = pool.checkFindings ?? {};
    const worn = repaired.filter((d) => (d.history ?? []).filter((e) => e.damaged > 0).length > 1);
    if (unchecked.length && !failed.length) return { key: "smart-check-unproven", disks: [] };
    if (unchecked.length) return { key: "smart-check-unchecked", disks: failed };
    if (worn.length) return { key: "smart-check-worn", disks: worn };
    if (repaired.length) return { key: "smart-check-repaired", disks: repaired };
    return failed.length ? { key: "smart-check-failed-disk", disks: failed } : null;
  });
  const disksOut = $derived(
    new Set((i?.paritySets ?? []).filter((p) => i?.degradedHomes?.includes(p.fs_uuid)).map((p) => p.home_id)),
  );
  const recoveryBanners = $derived(
    buildRecoveryBanners({
      t,
      quarantinedReason: i?.quarantinedReason ?? null,
      parityQuarantinedReason: i?.parityQuarantinedReason ?? null,
      paritySets: (i?.paritySetStatus ?? [])
        .filter((s) => s.state !== "ready" || s.heldOpen || !(beingChanged || disksOut.has(s.homeId)))
        .map((s) => ({ ...s, checkTimeLeft: formatDurationSeconds(s.checkEtaSeconds, t) })),
    }),
  );
  const diskInfos = $derived<DiskInfo[]>(
    (i?.members ?? []).map((m) => {
      const phys = storageDisks.find((d) => d.disk.id === m.disk.id || d.byId === m.disk.byId);
      const media = phys ? (phys.disk.rotational === false ? "ssd" : "hdd") : "unknown";
      return {
        memberGuid: m.records_guid,
        model: m.disk.model,
        serial: m.disk.serial,
        sizeBytes: m.disk.sizeBytes,
        allocatableBytes: null,
        media,
        seqReadMbS: null,
        seqWriteMbS: null,
        freeExtents: null,
      };
    }),
  );
  let poolNotice = $state("");
  let poolProblem = $state("");
  let working = $state(false);
  class StillRunning extends Error {}
  function trouble(e: unknown) {
    poolNotice = "";
    poolProblem = e instanceof StillRunning ? "" : sentence(e);
  }
  let layoutSubmitting = $state(false);
  const canCalibrate = $derived(
    can &&
      !i?.activeIntentJob &&
      (i?.paritySetStatus ?? []).every((ps) => ps.state === "ready" && ps.writable && !ps.unresolvedScrub),
  );
  async function runReviewedOp(
    operation: string,
    params: Record<string, unknown>,
    onProgress?: (msg: string) => void,
    limit = 180_000,
    password?: string,
  ): Promise<Record<string, unknown> | null> {
    poolNotice = poolProblem = "";
    working = true;
    try {
      return await follow(operation, params, onProgress, limit, password);
    } finally {
      working = false;
    }
  }
  async function follow(
    operation: string,
    params: Record<string, unknown>,
    onProgress: ((msg: string) => void) | undefined,
    limit: number,
    password: string | undefined,
  ): Promise<Record<string, unknown> | null> {
    const planned = await api.plan(operation, params);
    if (!planned?.id || !planned?.planSha256) {
      throw new Error(t("ui-smart-pool-server-did-not-return-a-valid-operation"));
    }
    if (operation === "smart-folder-create" && pool.inventory?.areas.some((a) => a.id === params.area)) {
      review(planned, { operation, params }, pool, storageDisks);
    }
    const opId = planned.id;
    if (params.action === "copy-retired-folder") copyId = opId;
    onProgress?.(t("ui-smart-pool-queued"));
    let op = await runPlanned(planned, { password, until: () => true });
    const deadline = Date.now() + limit;
    while (
      (op.state === "planned" || op.state === "queued" || op.state === "running") &&
      Date.now() < deadline
    ) {
      const stepKey = op.progress ? `step-${op.progress}` : "";
      const stepLabel = stepKey && t(stepKey) !== stepKey ? t(stepKey) : t("ui-smart-pool-working");
      onProgress?.(
        op.state === "queued"
          ? t("ui-smart-pool-queued")
          : stepLabel,
      );
      const wait = ["smart-folder-share", "smart-folder-create", "smart-folder-delete", "smart-pool-create"].includes(operation);
      if (!wait) await new Promise((res) => setTimeout(res, 450));
      op = await keepAsking(() => api.operation(opId, wait));
      if (operation === "smart-parity-folder-create" && op.state === "running") {
        await refresh(true);
        if (pool.inventory?.creating) return null;
      }
    }
    await refresh(true);
    if (op.state === "queued" || op.state === "running" || op.state === "planned") {
      throw new StillRunning(t("smart-still-running"));
    }
    if (op.state !== "completed") {
      if (operation === "smart-pool-area-create" && op.state === "failed") {
        throw new Error(t("smart-folder-create-failed"));
      }
      throw new Error(describeOperationError(op.error, op.result));
    }
    return op.result && typeof op.result === "object" ? (op.result as Record<string, unknown>) : null;
  }
  async function calibratePoolDisks() {
    const report = (status: string) => {
      poolNotice = status;
      if (open) message = status;
    };
    if (!canCalibrate) {
      trouble(new Error(t("ui-smart-pool-disk-calibration-is-unavailable-while-the-pool")));
      if (open) message = poolProblem;
      return;
    }
    poolProblem = "";
    report(t("ui-smart-pool-calibrating-pool-disks"));
    try {
      const res = await runReviewedOp("smart-pool-calibrate-disks", { pool: pool.pool }, report);
      if (!res || res.pool !== pool.pool || typeof res.calibrated !== "number") {
        throw new Error(t("ui-smart-pool-disk-calibration-did-not-return-a-valid"));
      }
      report(t("ui-smart-pool-disk-calibration-complete-arg1-disks-measured", {arg1: String(res.calibrated)}));
    } catch (e) {
      trouble(e);
      if (open) message = sentence(e);
    }
  }
  async function captureParityEvidence(
    homeId: string,
    onProgress?: (msg: string) => void,
  ): Promise<Record<string, unknown> | null> {
    const res = await runReviewedOp(
      "smart-parity-set-maintenance",
      { pool: pool.pool, homeId, action: "evidence" },
      onProgress,
    );
    if (!res || res.pool !== pool.pool || res.homeId !== homeId) {
      throw new Error(t("ui-smart-pool-server-did-not-return-a-matching-diagnostic"));
    }
    return res;
  }
  async function rebuildAndVerifyParity(
    homeId: string,
    confirm: string,
    onProgress?: (msg: string) => void,
  ): Promise<void> {
    const res = await runReviewedOp(
      "smart-parity-set-maintenance",
      { pool: pool.pool, homeId, action: "rebuild-and-verify", confirm },
      onProgress,
    );
    if (!res || res.pool !== pool.pool || res.homeId !== homeId || res.state !== "ready" || res.writable !== true) {
      throw new Error(t("ui-smart-pool-verification-did-not-confirm-writable-return-to"));
    }
    poolNotice = t("ui-smart-pool-parity-set-arg1-verified-and-returned-to", {arg1: String(homeId.slice(0, 8))});
    message = poolNotice;
  }
  async function checkParitySet(homeId: string) {
    layoutSubmitting = true;
    poolNotice = "";
    try {
      const res = (await runReviewedOp("smart-parity-set-scrub", { pool: pool.pool, homeId }, undefined, Infinity)) as
        | { scrubClean?: boolean }
        | undefined;
      if (res?.scrubClean === false) poolProblem = t("smart-parity-check-done-damaged");
      else poolNotice = t("smart-parity-check-done");
    } catch (e) {
      trouble(e);
    } finally {
      layoutSubmitting = false;
    }
  }
  async function handleBannerAction(b: { actionKind?: string; homeId?: string }) {
    if (b.actionKind === "maintenance" && b.homeId) {
      maintSet = (i?.paritySetStatus ?? []).find((ps) => ps.homeId === b.homeId) ?? null;
      maintOpen = Boolean(maintSet);
    } else if (b.actionKind === "parity-check" && b.homeId) {
      await checkParitySet(b.homeId);
    } else {
      show("rescue");
    }
  }
  function matchingAreaId(policy: LayoutPolicySpec, participatingMembers: string[]): string | null {
    if (!i) return null;
    const wantPreset =
      policy.recipe.kind === "copies"
        ? policy.recipe.n >= 3
          ? "superSafe"
          : "safe"
        : policy.recipe.kind === "stripe"
          ? "fast"
          : null;
    if (!wantPreset) return null;
    const wantSet = new Set(participatingMembers);
    for (const a of i.areas) {
      if (a.preset !== wantPreset) continue;
      const b = i.bindings.find((x) => x.fs_uuid === a.id);
      if (b?.exclusive_folder) continue;
      const legs = new Set(b?.legs ?? []);
      if (wantSet.size > 0 && (legs.size !== wantSet.size || ![...wantSet].every((m) => legs.has(m)))) {
        continue;
      }
      return a.id;
    }
    return null;
  }
  function matchingReadyParitySet(participatingMembers: string[]) {
    if (!i?.paritySets?.length) return null;
    const wantSet = new Set(participatingMembers);
    if (wantSet.size < 3) return null;
    for (const ps of [...i.paritySets].reverse()) {
      if (ps.state !== "ready") continue;
      const status = i.paritySetStatus?.find((s) => s.homeId === ps.home_id);
      if (status && (!status.writable || status.unresolvedScrub)) continue;
      const members = new Set(ps.members.map((m) => m.member_guid));
      if (members.size === wantSet.size && [...wantSet].every((g) => members.has(g))) {
        return ps;
      }
    }
    return null;
  }
  function createPrereqError(policy: LayoutPolicySpec, participatingMembers: string[], preview: LayoutPreviewResult): string | null {
    if (policy.recipe.kind === "copies" && (preview.initialAreaBytes || preview.existingArea)) return null;
    if (policy.recipe.kind === "single" || policy.recipe.kind === "fastMirror") {
      return null;
    }
    if (policy.recipe.kind === "parity") {
      if (i?.parityQuarantinedReason) {
        return t("ui-smart-pool-distributed-parity-sets-on-this-pool-are");
      }
      const wantSet = new Set(participatingMembers);
      const blockedExisting = i?.paritySets?.find((ps) => {
        if (lostOnly && i.degradedHomes?.includes(ps.fs_uuid)) return false;
        const members = new Set(ps.members.map((m) => m.member_guid));
        if (members.size !== wantSet.size || ![...wantSet].every((g) => members.has(g))) return false;
        const st = i.paritySetStatus?.find((s) => s.homeId === ps.home_id);
        return ps.state !== "ready" || Boolean(st && (!st.writable || st.unresolvedScrub));
      });
      if (blockedExisting) {
        return t("ui-smart-pool-an-existing-parity-set-on-these-exact");
      }
      return null;
    }
    if (
      (policy.recipe.kind === "copies" ||
        (policy.recipe.kind === "stripe" && participatingMembers.length >= 2)) &&
      policy.scope.mode === "auto"
    )
      return null;
    if (!matchingAreaId(policy, participatingMembers)) {
      return t("ui-smart-pool-no-existing-protection-area-matches-this-exact");
    }
    return null;
  }
  function changesOnline(policy: LayoutPolicySpec, preview: LayoutPreviewResult) {
    return (policy.recipe.kind === "copies" || policy.recipe.kind === "stripe") && preview.change?.mode === "online";
  }
  function changePrereqError(policy: LayoutPolicySpec, members: string[], preview: LayoutPreviewResult): string | null {
    if (changesOnline(policy, preview)) return null;
    const target = matchingAreaId(policy, members);
    return target && target !== folder?.area ? null : t("ui-smart-pool-this-layout-transition-requires-a-matching-target");
  }
  async function submitLayout(
    policy: LayoutPolicySpec,
    folderLabel: string,
    previewRes: LayoutPreviewResult,
    initialSizeBytes?: number | null,
    automaticParity = false,
  ) {
    if (layoutSubmitting) return;
    layoutSubmitting = true;
    message = "";
    try {
      if (panel === "newFolder") {
        const prereq = createPrereqError(policy, previewRes.participatingMembers, previewRes);
        if (prereq) {
          message = prereq;
          return;
        }
        const wantCache = policy.cache && policy.cache.members.length > 0 ? policy.cache : null;
        if (wantCache && policy.recipe.kind !== "single" && policy.recipe.kind !== "parity") {
          message = t("ui-smart-pool-ssd-cache-is-only-supported-on-single");
          return;
        }
        if (policy.recipe.kind === "single") {
          const member = previewRes.participatingMembers[0];
          if (!member || !initialSizeBytes) {
            message = t("ui-smart-pool-select-one-disk-and-an-initial-size");
            return;
          }
          const res = await runReviewedOp(
            "smart-unsafe-folder-create",
            {
              pool: pool.pool,
              name: folderLabel,
              member,
              bytes: initialSizeBytes,
              ackSingleDiskLoss: true,
            },
            (msg) => (message = msg),
          );
          if (!res || !res.folder || res.name !== folderLabel || !res.area) {
            poolNotice = "";
            throw new Error(t("ui-smart-pool-server-did-not-confirm-the-new-unsafe"));
          }
          if (wantCache) {
            const homeId = String(res.area).replace(/-/g, "");
            try {
              const cres = await runReviewedOp(
                "smart-cache-attach",
                {
                  pool: pool.pool,
                  homeId,
                  mode: wantCache.mode,
                  cacheMembers: wantCache.members,
                  ...(wantCache.sizeBytes ? { cacheBytes: wantCache.sizeBytes } : {}),
                },
                (msg) => (message = msg),
              );
              if (!cres || cres.homeId !== homeId) {
                throw new Error(t("ui-smart-pool-server-did-not-confirm-ssd-cache-attachment"));
              }
              poolNotice = t("ui-smart-pool-created-unsafe-folder-arg1-with-arg2-ssd", {arg1: String(folderLabel), arg2: String(wantCache.mode === "writeBack" ? t("ui-smart-pool-write-back") : t("ui-smart-pool-write-through"))});
            } catch (e) {
              trouble(e);
              if (poolProblem) poolProblem = message = t("ui-smart-pool-created-unsafe-folder-arg1-but-ssd-cache", {arg1: String(folderLabel), arg2: poolProblem});
              open = false;
              return;
            }
          } else {
            poolNotice = t("ui-smart-pool-created-unsafe-folder-arg1-on-1-disk", {arg1: String(folderLabel)});
          }
          open = false;
          return;
        }
        if (policy.recipe.kind === "parity") {
          const existing = matchingReadyParitySet(previewRes.participatingMembers);
          const allocation = parityFolderAllocation(!!existing, automaticParity, previewRes.automaticMemberBytes ?? 0, initialSizeBytes);
          if (!allocation) {
            message = t("ui-smart-pool-enter-an-initial-per-disk-size-to");
            return;
          }
          const res = await runReviewedOp(
            "smart-parity-folder-create",
            {
              pool: pool.pool,
              name: folderLabel,
              members: previewRes.participatingMembers,
              ...allocation,
            },
            (msg) => (message = msg),
          );
          if (!res && i?.creating) {
            if (wantCache) poolNotice = t("smart-creating-cache-later");
            open = false;
            return;
          }
          if (!res || !res.folder || res.name !== folderLabel || !res.area) {
            poolNotice = "";
            throw new Error(t("ui-smart-pool-server-did-not-confirm-the-new-distributed"));
          }
          if (wantCache) {
            const homeId = String(res.homeId ?? res.area).replace(/-/g, "");
            try {
              const cres = await runReviewedOp(
                "smart-cache-attach",
                {
                  pool: pool.pool,
                  homeId,
                  mode: wantCache.mode,
                  cacheMembers: wantCache.members,
                  ...(wantCache.sizeBytes ? { cacheBytes: wantCache.sizeBytes } : {}),
                },
                (msg) => (message = msg),
              );
              if (!cres || cres.homeId !== homeId) {
                throw new Error(t("ui-smart-pool-server-did-not-confirm-ssd-cache-attachment"));
              }
              poolNotice = t("ui-smart-pool-created-distributed-parity-folder-arg1-with-arg2", {arg1: String(folderLabel), arg2: String(wantCache.mode === "writeBack" ? t("ui-smart-pool-write-back") : t("ui-smart-pool-write-through"))});
            } catch (e) {
              trouble(e);
              if (poolProblem) poolProblem = message = t("ui-smart-pool-created-distributed-parity-folder-arg1-but-ssd", {arg1: String(folderLabel), arg2: poolProblem});
              open = false;
              return;
            }
          } else {
            poolNotice = res.createdNewSet
              ? t("ui-smart-pool-created-distributed-parity-folder-arg1-across-arg2", {arg1: String(folderLabel), arg2: String(previewRes.participatingMembers.length)})
              : t("ui-smart-pool-created-folder-arg1-on-the-existing-distributed", {arg1: String(folderLabel)});
          }
          open = false;
          return;
        }
        if (policy.recipe.kind === "fastMirror") {
          const byId = new Map(diskInfos.map((d) => [d.memberGuid, d]));
          const ssdSide = previewRes.participatingMembers.filter((g) => byId.get(g)?.media === "ssd");
          const hddSide = previewRes.participatingMembers.filter((g) => byId.get(g)?.media === "hdd");
          const res = await runReviewedOp(
            "smart-fast-mirror-folder-create",
            {
              pool: pool.pool,
              name: folderLabel,
              ssdSide,
              hddSide,
              ...(!automaticParity && initialSizeBytes ? { sideBytes: initialSizeBytes } : {}),
            },
            (msg) => (message = msg),
          );
          if (!res || !res.folder || res.name !== folderLabel || !res.area) {
            poolNotice = "";
            throw new Error(t("ui-smart-pool-server-did-not-confirm-the-new-fast"));
          }
          poolNotice = t("ui-smart-pool-created-super-fast-fast-mirror-folder-arg1", {arg1: String(folderLabel), arg2: String(ssdSide.length), arg3: String(hddSide.length)});
          open = false;
          return;
        }
        // The server can reserve a new striped area alongside an older
        // mirror on the same members. Respect the reviewed area identity.
        const areaId = previewRes.initialAreaBytes
          ? null
          : previewRes.existingArea ?? matchingAreaId(policy, previewRes.participatingMembers);
        if (
          !areaId &&
          (policy.recipe.kind === "copies" ||
            (policy.recipe.kind === "stripe" && previewRes.participatingMembers.length >= 2)) &&
          (policy.scope.mode === "auto" || Boolean(previewRes.initialAreaBytes))
        ) {
          // Reuse the reviewed area intent. A retry after interruption finds
          // this same area and never spends the remaining extents twice.
          if (i?.folders.some(f => f.name === folderLabel && !f.retainedUntil)) {
            throw new Error(t("smart-folder-name-taken"));
          }
          const preset =
            policy.recipe.kind === "stripe"
              ? "fast"
              : policy.recipe.n === 3
                ? "superSafe"
                : "safe";
          const created = await runReviewedOp("smart-pool-area-create", {
            pool: pool.pool, preset,
            members: previewRes.participatingMembers, bytes: previewRes.initialAreaBytes ?? 2 ** 30,
          }, (msg) => (message = msg));
          if (!created?.area || created.pool !== pool.pool) throw new Error(t("smart-area-check"));
          await runReviewedOp("smart-folder-create", {
            pool: pool.pool, area: created.area, name: folderLabel,
          }, (msg) => (message = msg));
          open = false;
          return;
        }
        if (!areaId) throw new Error(t("ui-smart-pool-no-existing-protection-area-matches-this-exact"));
        await runReviewedOp("smart-folder-create", {
          pool: pool.pool, area: areaId, name: folderLabel,
        }, (msg) => (message = msg));
        open = false;
        return;
      }
      if (folder) {
        if (changesOnline(policy, previewRes)) {
          const res = await runReviewedOp(
            "smart-folder-device-change",
            {
              pool: pool.pool,
              folder: folder.id,
              members: previewRes.participatingMembers,
              ...(policy.recipe.kind === "copies" ? { targetCopies: policy.recipe.n } : {}),
            },
            (msg) => (message = msg),
          );
          const wantLegs = new Set(previewRes.participatingMembers);
          if (
            !res ||
            res.area !== folder.area ||
            !Array.isArray(res.legs) ||
            res.legs.length !== wantLegs.size ||
            !res.legs.every((g) => typeof g === "string" && wantLegs.has(g))
          ) {
            poolNotice = "";
            throw new Error(t("ui-smart-pool-layout-change-did-not-confirm-the-requested"));
          }
          poolNotice = t("ui-smart-pool-updated-layout-for-arg1-across-arg2-disks", {arg1: String(folder.name), arg2: String(res.legs.length)});
          open = false;
          return;
        }
        const targetArea = matchingAreaId(policy, previewRes.participatingMembers);
        if (!targetArea || targetArea === folder.area) {
          message =
            t("ui-smart-pool-this-layout-transition-requires-a-matching-target");
          return;
        }
        open = false;
        await tick();
        change({ kind: "move", pool, folder, area: targetArea });
      }
    } catch (e) {
      message = sentence(e);
    } finally {
      layoutSubmitting = false;
    }
  }
  let request = 0;
  const hints: Record<string, string> = {
    add: t("smart-add-hint"),
    expand: t("smart-expand-hint"),
    grow: t("ui-smart-pool-increase-space-on-an-existing-protection-level"),
    replace: t("ui-smart-pool-move-data-from-a-member-to-an"),
  };
  function reason(kind: string) {
    if (!i) return t("ui-smart-pool-inventory-unavailable");
    if (kind === "add" && i.members.length >= 32) return t("ui-smart-pool-this-pool-already-has-32-disks");
    if (["replace", "remove"].includes(kind) && i.members.length === 1) return t("ui-smart-pool-this-is-the-last-disk");
    const used = (guid: string) => holdsFiles(i!, guid);
    if (kind === "remove") {
      const reasons = new Set(i.members.filter((m) => m.disk.serial).map((m) => sourceRefusal(kind, pool, m.records_guid, t)));
      if (!reasons.has(""))
        return reasons.size === 1 ? [...reasons][0] : t("ui-smart-pool-no-disk-can-be-removed-while-maintaining");
    }
    if (kind === "replace") {
      const refused = i.members.filter((m) => m.disk.serial && used(m.records_guid));
      const refusal = (m: (typeof refused)[number]) => sourceRefusal(kind, pool, m.records_guid, t);
      if (refused.length && refused.every(refusal)) return refusal(refused.find((m) => paritySetsOn(i!, m.records_guid).length) ?? refused[0]);
    }
    if (kind === "replace" && !i.members.some((m) => !used(m.records_guid))) return t("ui-smart-pool-add-a-spare-disk-first");
    if (
      ["replace", "remove"].includes(kind) &&
      !i.members.some((m) => m.disk.serial && (kind === "remove" || !sourceRefusal(kind, pool, m.records_guid, t)))
    )
      return t("ui-smart-pool-a-source-disk-with-a-serial-number");
    if (kind === "snapshot" && (folder?.snapshots ?? 0) >= 256) return t("ui-smart-pool-the-limit-is-256-snapshots");
    if (kind === "move" && i.areas.length < 2) return t("ui-smart-pool-set-up-another-protection-level-first");
    return "";
  }
  function invalidatePreview() {
    request++;
    message = "";
  }
  $effect(() => {
    if (!open) invalidatePreview();
  });
  function show(which: string, target = "") {
    invalidatePreview();
    selected = target;
    panel = which;
    panelSession += 1;
    if (which === "newFolder") newFolderName = "";
    open = true;
    message = "";
  }
  $effect(() => {
    const to = openFolder;
    const found = i?.folders.find((f) => f.id === to?.folder);
    if (!to || !found) return;
    untrack(() => {
      show("folder", found.id);
      if (to.people && enabled && folderWritable(pool, "share", found.area)) void begin("share", to.people);
      onfolderopened?.();
    });
  });
  async function begin(kind: string, people?: Had[], area?: string) {
    if (kind === "inspect") {
      show("rescue");
      return;
    }
    const draft = { kind, pool, folder: ["adjudicate", "scrub", "audit", "schedule"].includes(kind) ? undefined : folder, area, people };
    open = false;
    await tick();
    change(draft);
  }
  async function showFolders(deleted = false) {
    activeTab = "folders";
    await tick();
    if (deleted) retainedHeading?.focus();
  }
  let unusable = $state(0);
  const growthLimit = $derived(
    i?.paritySets?.length && !i.activeExpandJob && hostBudget && hostBudget.slicesAvailable < 2 ? `${pool.pool} ${pool.revision?.generation}` : "",
  );
  $effect(() => {
    unusable = 0;
    if (!growthLimit) return;
    let active = true;
    void api
      .smartForecast("space", { pool: growthLimit.split(" ")[0] })
      .then((r) => active && (unusable = (r as { unusableBytes: number }).unusableBytes))
      .catch(() => {});
    return () => {
      active = false;
    };
  });
  /** Undefined while the server reads the disks, null when it can't tell. */
  let forecast = $state<SpaceForecast | null>();
  const forecastFor = $derived(
    activeTab === "overview" && i?.folders.some((f) => !f.retainedUntil) ? `${pool.pool} ${pool.revision?.digest} ${blocked}` : "",
  );
  let forecastPool = "";
  $effect(() => {
    // The last numbers stay while the same pool is read again.
    if (!forecastFor || forecastPool !== pool.pool) forecast = undefined;
    forecastPool = pool.pool;
    if (!forecastFor) return;
    let active = true;
    let again: ReturnType<typeof setTimeout>;
    const [target, rev] = untrack(() => [pool.pool, pool.revision]);
    const retries = untrack(() => !blocked);
    const load = async () => {
      try {
        const data = (await api.smartForecast("space", { pool: target })) as SpaceForecast;
        if (!active) return;
        ensure(rev && same(data.revision, rev) && Array.isArray(data.presets));
        forecast = data;
      } catch {
        if (!active) return;
        forecast = null;
        if (retries) again = setTimeout(load, 30_000);
      }
    };
    void load();
    return () => {
      active = false;
      clearTimeout(again);
    };
  });
  async function downloadKit() {
    const seq = ++request,
      rev = pool.revision;
    message = t("ui-smart-pool-checking");
    try {
      const data = (await api.smartForecast("recovery-kit", { pool: pool.pool })) as { revision: Revision; readOnly: boolean; schema: number };
      if (!open || seq !== request || !same(pool.revision, rev)) return;
      ensure(rev && same(data.revision, rev) && data.readOnly && data.schema === 1);
      const a = document.createElement("a");
      a.href = URL.createObjectURL(new Blob([JSON.stringify(data, null, 2)], { type: "application/json" }));
      a.download = name + "-recovery.json";
      a.click();
      setTimeout(() => URL.revokeObjectURL(a.href), 5000);
      message = "";
    } catch {
      if (seq === request) message = t("ui-smart-pool-the-current-pool-could-not-be-verified");
    }
  }
  type MirrorSide = "ssd" | "hdd";
  type Mirror = { homeId: string; rebuildInPlace?: boolean; savesOn?: MirrorSide; slowDisk?: string; rebuildFailed?: boolean; losesNewer?: boolean; unreadable?: string[]; stopped?: string[] };
  let mirrorRebuild = $state<{ fm: Mirror; side: MirrorSide }>();
  let mirrorOpen = $state(false);
  /** The side's own disks, or others of the pool. */
  let mirrorTarget = $state<string[]>([]);
  const mirrorDisks = $derived.by(() => {
    const mirror = i?.fastMirrors?.find((m) => m.homeId === mirrorRebuild?.fm.homeId);
    const side = mirrorRebuild?.side;
    const own = (side === "ssd" ? mirror?.ssdSide : mirror?.hddSide) ?? [];
    const used = [...(mirror?.ssdSide ?? []), ...(mirror?.hddSide ?? [])];
    // The disk added last comes first: an older one may be too small or failing.
    const spares = diskInfos.filter((d) => d.media === side && !used.includes(d.memberGuid)).reverse();
    return { own: mirrorRebuild?.fm.rebuildInPlace ? own : [], spares: spares.map((d) => [d.memberGuid]) };
  });
  /** Whether anything says that the disk isn't fine, and not only that it was away. */
  const hadTrouble = (guid: string) => {
    const info = diskInfos.find((d) => d.memberGuid === guid);
    const known = storageDisks.find((d) => d.disk.serial === info?.serial && d.disk.model === info?.model);
    const { repaired = [], failed = [] } = pool.checkFindings ?? {};
    return (
      known?.disk.health === "failing" || known?.disk.health === "attention" ||
      [...repaired, ...failed].some((d) => d.serial === info?.serial && d.model === info?.model) ||
      Boolean(pool.repair?.unreliable && pool.repair.member === guid)
    );
  };
  const mirrorDiskFailed = $derived(
    Boolean(mirrorRebuild?.fm.slowDisk || mirrorRebuild?.fm.rebuildFailed || mirrorRebuild?.fm.unreadable?.length || mirrorRebuild?.fm.stopped?.length) || mirrorDisks.own.some(hadTrouble),
  );
  const soundSpare = $derived(mirrorDisks.spares.find((d) => !d.some(hadTrouble)));
  const needsDisk = $derived(!mirrorDisks.own.length && !mirrorDisks.spares.length);
  const mirrorChoice = $derived(
    mirrorDisks.own.length ? mirrorDisks.spares.length > 0 || mirrorDiskFailed : mirrorDisks.spares.length > 0 && !soundSpare,
  );
  const diskList = (guids: string[]) =>
    namesOf((i?.members ?? []).filter((m) => guids.includes(m.records_guid)));
  function startMirrorRebuild(fm: Mirror, side: MirrorSide) {
    mirrorRebuild = { fm, side };
    mirrorTarget = mirrorDisks.own.length && !mirrorDiskFailed ? mirrorDisks.own : (soundSpare ?? []);
    mirrorOpen = true;
  }
  async function replaceFastMirrorSide(fm: Mirror, side: MirrorSide, members: string[]) {
    if (!members.length) {
      poolNotice = "";
      poolProblem = t("ui-smart-pool-no-replacement-arg1-disk-is-available-in", {arg1: side.toUpperCase(), arg2: String(name)});
      return;
    }
    layoutSubmitting = true;
    try {
      await runReviewedOp("smart-fast-mirror-replace", {
        pool: pool.pool,
        homeId: fm.homeId,
        side,
        replacementMembers: members,
        ...(fm.losesNewer ? { loseNewer: true } : {}),
      });
            poolNotice = t("ui-smart-pool-rebuilt-fast-mirror-arg1-side-on-arg2", {arg1: side.toUpperCase(), arg2: diskList(members)});
    } catch (e) {
      trouble(e);
    } finally {
      layoutSubmitting = false;
    }
  }
  const mirrorsOut = $derived((i?.fastMirrorStatus ?? []).filter((fm) => (fm.degraded || (!fm.mounted && !fm.rereading)) && !fm.rebuilding && !fm.newDisk));
  const spareFor = (fm: FastMirrorStatus) => {
    const mirror = i?.fastMirrors?.find((m) => m.homeId === fm.homeId);
    const used = [...(mirror?.ssdSide ?? []), ...(mirror?.hddSide ?? [])];
    return diskInfos.some((d) => d.media === fm.missingSide && !used.includes(d.memberGuid));
  };
  const losesSide = (fm: FastMirrorStatus) =>
    !fm.refusing?.length && fm.nextAction === "replace-side" && (fm.missingSide === "ssd" || fm.missingSide === "hdd");
  const joined = $derived(
    blocked && !(i?.deviceChange && action !== "adjudicate")
      ? mirrorsOut.filter((fm) => fm.mounted && losesSide(fm) && (!fm.rebuildInPlace || fm.stopped?.length) && !fm.olderCopy)
      : [],
  );
  const mirrorLeads = $derived(joined.length > 0 && mirrorWaits(pool) && ["none", "inspect"].includes(action));
  const oldDiskWaits = $derived(action !== "add" && !mirrorLeads && (!!oldDisk(pool) || !!pool.repair?.closed) && takesDisk(pool));
  const mirrorReady = $derived(mirrorLeads ? joined.find(spareFor) : undefined);
  const again = $derived(mirrorReady || locked(pool) || pool.reopens ? undefined : (pool.useAgain ?? undefined));
  let againOpen = $state(false);
  let againDisk = $state<Pool["useAgain"]>();
  let againKey = $state("");
  let againError = $state("");
  function askAgain() {
    againDisk = again;
    againKey = againError = "";
    againOpen = true;
  }
  async function takeAgain() {
    if (!againDisk) return;
    if (pool.needsDiskKey && !againKey.trim()) {
      againError = t("pool-unlock-encrypted-body");
      return;
    }
    layoutSubmitting = true;
    try {
      if (pool.needsDiskKey) await api.unlockSmartPool(pool.pool, againKey.trim());
    } catch (e) {
      againError = sentence(e);
      layoutSubmitting = false;
      return;
    }
    againKey = "";
    againOpen = false;
    try {
      await runReviewedOp("smart-pool-disk-reuse", { pool: pool.pool, disk: againDisk.id });
      poolNotice = t("smart-repair-started");
    } catch (e) {
      trouble(e);
    } finally {
      layoutSubmitting = false;
    }
  }
  const diskAway = $derived(joined.length > 0 || Boolean(pool.decision?.expected.some((e) => e.state === "missing")));
  const unsaved = $derived(
    diskAway
      ? folders
          .filter((f) =>
            i?.areas.some((a) => a.id === f.area && !a.writable) ||
            i?.fastMirrorStatus?.some((fm) => fm.fsUuid === f.area && !fm.writable) ||
            i?.paritySetStatus?.some((p) => !p.writable && p.folders?.includes(f.name)))
          .map((f) => f.name)
          .filter((n) => !held.includes(n) && !closed.includes(n))
      : [],
  );
  const gone = $derived(missingDisks(pool));
  const goneCount = $derived(gone.disks.length + gone.rest.length);
  const setAside = $derived(givenUp.length > 0 && !goneCount && gone.back.length > 0);
  const reconnectFirst = $derived(pool.decision && !ready(pool) && goneCount > 0 && !["oneSsd", "unclear", "copy"].includes(pool.decision.waiting?.for ?? ""));
  const addBlock = $derived(
    !enabled ? offReason || t("ui-pools-busy") :
    locked(pool) ? t("pool-unlock") :
    pool.reopens ? t(`smart-reopens-${pool.reopens}`) :
    needsRestart ? t("smart-restart-review") :
    reconnectFirst ? t("ui-smart-pool-reconnect-missing-disks-and-check-the") :
    pool.decision ? t("smart-mirror-review-first") :
    blocked && !takesDisk(pool) ? t("smart-mirror-recovery-first") :
    reason("add"),
  );
  const goneNames = $derived([...gone.disks.map(label), ...gone.rest.map(plain)].join(", "));
  const MISSING = "A disk of this pool is missing.";
  const plainlyMissing = $derived(gone.disks.length > 0 && r.reason === MISSING);
  /** The title of the box about a blocked pool. `names` says that it names every missing disk or counts them. */
  const blockTitle = $derived.by((): { text: string; names?: boolean; reason?: boolean; general?: boolean } => {
    const disks = { count: goneCount, disks: firstOf([...gone.disks.map(label), ...gone.rest.map(plain)]) };
    const names = goneCount > 0;
    if (disconnectedDisks.length) return { text: t("smart-no-disks-connected", { count: disconnectedDisks.length }), reason: true };
    if (pool.reopens) {
      const back = reconnectedDisks(pool);
      return { text: t("smart-disk-back-title", { count: back.length, disks: firstOf(back.map(label)) }) };
    }
    if (r.movePaused || copiesNewest(pool) || pool.repair?.closed) return { text: plain(r.reason), reason: true };
    if (action === "scrub") return { text: t("smart-partly-read-only") };
    if (i?.fastMirrorStatus?.some((fm) => fm.newDisk) && r.reason) return { text: plain(r.reason), reason: true };
    if (missingCopy.length && !closed.length && !held.length) return { text: t("smart-missing-copy", { folders: missingCopy.join(", ") }), reason: true };
    if (setAside) return { text: t("smart-set-aside", { disks: firstOf(gone.back.map(label)) }) };
    if (givenUp.length) return { text: t(lossAccess.allWritable ? "smart-goes-on-title" : "smart-missing-title", disks), names };
    if (disksBehind(pool)) return { text: t("smart-disk-behind-title") };
    if (action === "changing" && checked.length) return { text: t("smart-parity-checking") };
    if (gone.back.length && !goneCount) {
      const back = { count: gone.back.length, disks: firstOf(gone.back.map(label)) };
      return { text: t(partlyAffected(pool) ? "smart-disk-back-partly" : "smart-disk-back-title", back) };
    }
    if (partlyAffected(pool)) return { text: t("smart-disk-missing-title", disks), names };
    if (gone.disks.length && r.reason.startsWith(MISSING)) return { text: t("smart-missing-title", disks), names };
    if (diskAway && r.reason) return { text: plain(r.reason), reason: true };
    return { text: `${t("ui-smart-pool-changes-are-blocked-for")} ${name}.`, general: true };
  });
  const folderBlock = $derived(
    changes ? "" :
    !enabled ? offReason || t("ui-pools-busy") :
    goneCount && !pool.job && !["repairing", "changing"].includes(action) ? t("smart-folder-disk-first", { count: goneCount }) :
    (blockTitle.general || action === "scrub") && r.reason ? plain(r.reason) :
    blockTitle.text,
  );
  const blockReason = $derived(
    blockTitle.reason || (blockTitle.names && plainlyMissing)
      ? ""
      : blockTitle.names && goneCount === 1 && r.reason.startsWith(MISSING)
        ? r.reason.slice(MISSING.length).trim()
        : plain(r.reason),
  );
  const othersWork = $derived(partlyAffected(pool) && Boolean(pool.decision || held.length));
  const reconnect = $derived(pool.decision?.waiting?.held ? "held" : pool.decision?.waiting?.for === "pause" ? "pause" : "now");
  const exposed = $derived([...new Set([...(i?.exposed ?? []), ...joined.filter((fm) => !fm.savesOn).map((fm) => onlyCopy(fm).folder)])].filter(Boolean));
  /** What the texts about the only copy of a folder need to name. */
  function onlyCopy(fm: FastMirrorStatus) {
    const mirror = i?.fastMirrors?.find((m) => m.homeId === fm.homeId);
    const guids = (fm.missingSide === "ssd" ? mirror?.hddSide : mirror?.ssdSide) ?? [];
    return {
      kind: guids.length > 1 ? "copy" : "disk",
      folder: i?.folders.find((f) => f.area === fm.fsUuid)?.name ?? "",
      disks: namesOf((i?.members ?? []).filter((m) => guids.includes(m.records_guid))),
      hours: Math.max(1, Math.round(((mirror?.exportedSectors ?? 0) * 512) / 130e6 / 3600)),
    };
  }
  let oneSide = $state<FastMirrorStatus>();
  let oneSideOpen = $state(false);
  let oneSideName = $state("");
  let oneSidePassword = $state("");
  let oneSideError = $state("");
  function askOneSide(fm: FastMirrorStatus) {
    oneSide = fm;
    oneSideName = oneSidePassword = oneSideError = "";
    oneSideOpen = true;
  }
  async function saveOnOneSide(fm: FastMirrorStatus, on: boolean) {
    layoutSubmitting = true;
    oneSideError = "";
    try {
      await runReviewedOp(
        "smart-fast-mirror-one-side",
        { pool: pool.pool, homeId: fm.homeId, on, ...(on && { confirm: oneSideName }) },
        undefined,
        undefined,
        on ? oneSidePassword : undefined,
      );
      oneSideOpen = false;
    } catch (e) {
      if (on) oneSideError = sentence(e);
      else trouble(e);
    } finally {
      oneSidePassword = "";
      layoutSubmitting = false;
    }
  }
  let spares = $state<Record<string, string>>({});
  let findings = $state<{ damaged: string[]; unchecked: string[]; unlisted: number }>();
  let findingsOpen = $state(false);
  const namedFiles = $derived(pool.findings ? pool.findings.damaged + pool.findings.unchecked + pool.findings.unlisted : 0);
  async function showFindings() {
    try {
      findings = (await api.smartForecast("repair-findings", { pool: pool.pool })) as typeof findings;
      findingsOpen = Boolean(findings);
    } catch (e) {
      trouble(e);
    }
  }
  let forget = $state<"forget-findings" | "forget-unchecked">("forget-findings");
  let forgetOpen = $state(false);
  function askForget(action: typeof forget) {
    findingsOpen = false;
    forget = action;
    forgetOpen = true;
  }
  async function forgetFindings(action: typeof forget = "forget-findings") {
    try {
      await runReviewedOp("smart-pool-job-control", { pool: pool.pool, action });
    } catch (e) {
      trouble(e);
    }
  }
  let olderMirror = $state<FastMirrorStatus>();
  let olderOpen = $state(false);
  let stopGrowOpen = $state(false);
  async function openOlderCopy(fm: FastMirrorStatus) {
    if (!enabled || layoutSubmitting) return;
    layoutSubmitting = true;
    try {
      await runReviewedOp("smart-pool-job-control", {
        pool: pool.pool,
        action: "open-older-copy",
        homeId: fm.homeId,
        acceptOlder: true,
      });
    } catch (e) {
      trouble(e);
    } finally {
      layoutSubmitting = false;
    }
  }
  const returned = $derived((i?.fastMirrorStatus ?? []).filter((fm) => fm.newerConnected && fm.newerCopy));
  const newerText = (fm: FastMirrorStatus) => ({
    folder: fm.newerCopy?.folders.join(", ") ?? "",
    disks: namesOf(fm.newerCopy?.disks ?? []),
    target: fm.newerCopy?.copied ?? "",
  });
  let leaveOpen = $state(false);
  async function leaveDisk() {
    const leaving = pool.leaveDisk;
    if (!enabled || layoutSubmitting || !leaving) return;
    layoutSubmitting = true;
    try {
      await runReviewedOp(
        "smart-pool-job-control",
        { pool: pool.pool, action: "leave-disk", member: leaving.member, seq: leaving.seq },
        (msg) => (poolNotice = msg),
        600_000,
      );
      poolNotice = "";
    } catch (e) {
      trouble(e);
    } finally {
      layoutSubmitting = false;
    }
  }
  const destinations = $derived(pools.flatMap((p) => {
    const inv = p.inventory;
    if (!inv) return [];
    return inv.folders
      .filter((f) => !f.retainedUntil && f.editors?.includes(recipient) && !f.full && !f.changingAccess && !inv.degradedHomes?.includes(f.area))
      .map((f) => ({
        id: f.id, pool: p.pool, name: inv.name + " / " + f.name,
        free: inv.spaceByArea?.[f.area]?.freeBytes ?? 0,
      }));
  }).sort((a, b) => Number(b.pool === pool.pool) - Number(a.pool === pool.pool) || b.free - a.free));
  let destination = $state("");
  const chosen = $derived(destinations.find((f) => f.id === destination) ?? destinations[0]);
  let copyingFolder = $state("");
  let copyId = $state("");
  async function copyFromDisk(id: string) {
    if (!enabled || copyingFolder || !destinations.length) return;
    copyingFolder = id;
    const target = chosen;
    message = "";
    try {
      const result = await runReviewedOp(
        "smart-pool-job-control",
        { pool: pool.pool, action: "copy-retired-folder", folder: id, destination: target.id, destinationPool: target.pool },
        (status) => (poolNotice = status),
        24 * 3_600_000,
      );
      poolNotice = t(result?.survivor ? "smart-survivor-done" : "smart-return-done", { target: String(result?.folder) });
      if (result?.unreplayed) poolNotice += " " + t("smart-survivor-log");
    } catch (e) {
      trouble(e);
    } finally {
      copyingFolder = copyId = "";
      if (folder?.id === id) message = poolProblem || poolNotice;
    }
  }
  async function cancelFolderCopy(copy: string) {
    try {
      await follow("smart-pool-job-control", { pool: pool.pool, action: "cancel-folder-copy", copy }, undefined, 60_000, undefined);
    } catch (e) {
      message = sentence(e);
    }
  }

  let newerMirror = $state<FastMirrorStatus>();
  let newerOpen = $state(false);
  async function handleNewerFiles(fm: FastMirrorStatus, action: "copy-newer-files" | "release-newer-files") {
    if (!enabled || layoutSubmitting) return;
    layoutSubmitting = true;
    try {
      const result = await runReviewedOp(
        "smart-pool-job-control",
        { pool: pool.pool, action, homeId: fm.homeId, ...(action === "release-newer-files" && { acceptLoss: true }) },
        (msg) => (poolNotice = msg),
        24 * 3_600_000,
      );
      poolNotice =
        action === "release-newer-files"
          ? ""
          : result?.folder
            ? t("smart-newer-copied", { ...newerText(fm), target: String(result.folder) })
            : t("smart-newer-nothing", newerText(fm));
    } catch (e) {
      trouble(e);
    } finally {
      layoutSubmitting = false;
    }
  }
  const reshapeWaitsForRemoval = $derived(
    r.action === "resume-reshape" && (
      ((pool.reshape?.stopped?.length ?? 0) === 1 && (pool.reshape?.behind?.length ?? 0) !== 1) ||
      ((pool.reshape?.behind?.length ?? 0) === 1 && (pool.reshape?.stopped?.length ?? 0) !== 1)
    )
  );
  async function controlJob(action: "continue-repair" | "resume-reshape" | "cancel-reshape" | "stop-growing" | "cancel-fast-mirror") {
    if (!enabled || layoutSubmitting || (reshapeWaitsForRemoval && (action === "resume-reshape" || action === "cancel-reshape"))) return;
    layoutSubmitting = true;
    try {
      const homeId = action === "cancel-fast-mirror" ? pool.unfinishedMirror?.homeId : undefined;
      await runReviewedOp("smart-pool-job-control", { pool: pool.pool, action, homeId });
    } catch (e) {
      trouble(e);
    } finally {
      layoutSubmitting = false;
    }
  }
  async function replaceCache(homeId?: string, member?: string, abort = false) {
    if (!enabled || layoutSubmitting) return;
    layoutSubmitting = true;
    try {
      const job = member && homeId
        ? runReviewedOp("smart-cache-replace", { pool: pool.pool, homeId, member, target: spares[member] })
        : runReviewedOp("smart-pool-job-control", { pool: pool.pool, action: abort ? "abort-cache-replace" : "resume-cache-replace" });
      await job;
      spares = {};
      poolNotice = abort ? t("ui-smart-pool-replacement-cancelled-the-original-cache-was-retained") : t("ui-smart-pool-cache-maintenance-completed-the-old-ssd-is");
    } catch (e) {
      trouble(e);
    } finally {
      layoutSubmitting = false;
    }
  }
  let lostCache = $state("");
  let discardingCache = $state(false);
  let removing = $state({ copied: false, area: "", folders: "", disks: "" });
  const removedWithFolder = $derived(retained.filter((f) => f.area === removing.area).map((f) => `“${f.name}”`).join(", "));
  let removingLost = $state(false);
  const lostFolders = $derived(pool.lostFolders ?? []);
  const remaining = $derived(folders.filter((f) => !f.retired && !i?.degradedHomes?.includes(f.area)));
  const finishRepair = $derived(!!pool.repair && !!i && pool.recordState === "enrolled" &&
    !pool.decision && !pool.job && !pool.rebuild && !i.deviceChange && !oldDisk(pool) && !joined.length &&
    !locked(pool) && !pool.keepDisks?.length && !i.unguardedSaves?.length && !i.exposed?.length &&
    !pool.repair.mayBeDamaged && !disconnectedDisks.length && !i.disksBehind && !pool.leaveDisk);
  const repairSteps = $derived(finishRepair && lostOnly && remaining.length > 0 && lostFolders.length > 0 &&
    folders.every((f) => !i?.degradedHomes?.includes(f.area) || lostFolders.some((lost) => lost.area === f.area)));
  const pausedRepair = $derived(finishRepair && !repairSteps && !lostFolders.length && !oldDiskWaits &&
    (action === "inspect" || action === "discard-fast"));
  const checkAllowed = $derived(!pool.fileCheck && enabled && !layoutSubmitting && !pool.job && !pool.rebuild &&
    !i?.activeIntentJob && !i?.deviceChange && changeable(pool, "scrub"));
  const fileStatus = $derived(pool.fileCheck ? t("pool-state-scrubbing") : !i ? t("ui-smart-pool-unknown") : t(i.scrubVerified ? "check-verified" : "check-unverified"));
  const scheduleStatus = $derived(!pool.schedule ? t("check-unknown") : pool.schedule.days
    ? t("check-days", { days: pool.schedule.days }) : t("check-off"));
  const availableFolders = $derived(remaining.filter((f) => folderLayout(i, f.area).readable && !f.editingHold && !f.changingAccess && f.canEdit === true && !f.full));
  function discardCache(ca: { homeId: string }) {
    lostCache = ca.homeId;
    discardingCache = true;
  }
  async function enableCache(homeId: string, mode: string, cacheMembers: string[]) {
    try {
      const result = await runReviewedOp("smart-cache-attach", { pool: pool.pool, homeId, mode, cacheMembers });
      if (result?.homeId !== homeId) {
        throw new Error(t("ui-smart-pool-server-did-not-confirm-ssd-cache-attachment"));
      }
    } catch (e) {
      trouble(e);
    }
  }
  async function detachSsdCache(ca: { homeId: string }) {
    try {
      await runReviewedOp("smart-cache-detach", {
        pool: pool.pool,
        homeId: ca.homeId,
      });
      poolNotice = t(missing.length ? "smart-cache-off" : "ui-smart-pool-drained-and-detached-ssd-cache-cleanly");
    } catch (e) {
      trouble(e);
    }
  }
  const revision = $derived(pool.revision?.txid);
  $effect(() => {
    revision;
    request++;
    message = "";
  });
  $effect.pre(() => {
    r.action;
    const focus = document.activeElement;
    if (focus && region?.contains(focus))
      void tick().then(() => {
        if ((!focus.isConnected || focus.matches(":disabled")) && !document.querySelector("dialog[open]")) heading?.focus();
      });
  });
  const away = $derived([
    ...memberDisks.filter((d) => d.standing === "missing").map((d) => d.key),
    ...everyDisk.filter((m) => [...gone.disks, ...(pool.decision ? [] : gone.back)].some((d) => d.id === m.disk.id)).map((m) => m.records_guid),
  ]);
  const types = $derived(i ? protectionTypes(i, away, forecast) : []);
  /** Folders whose state the protection types on this page already explain. */
  const told = $derived({
    closed: types.flatMap((k) => (k.missing.length && !k.growing ? k.closed : [])),
    paused: types.flatMap((k) => (k.missing.length && !k.growing && k.readable && !k.saves ? k.folders : [])),
    exposed: types.flatMap((k) => (k.readable && k.spare === 0 ? k.folders : [])),
  });
  const paused = $derived(givenUp.length ? lossAccess.readOnly.filter((name) => !held.includes(name)) : unsaved);
  function memberOf(guid: string) {
    const m = everyDisk.find((d) => d.records_guid === guid);
    return { name: m ? label(m.disk) : t("smart-disk-missing"), look: memberDisks.find((d) => d.key === guid)?.look ?? { rotational: true, transport: "" } };
  }
  const growable = (area: string) => Boolean(i?.areas.some((a) => a.id === area)) && (can || (changes && !i?.degradedHomes?.includes(area)));
</script>

{#snippet checkButton()}
  <Button size="md" variant="primary" disabled={!checkAllowed} onclick={() => begin("scrub")}>{t("smart-action-scrub")}</Button>
{/snippet}
{#snippet statusRows(showDisks = true)}
  {#if i}
    {@const connected = !i.disksMissing?.length && !i.sparesMissing?.length && !missing.length && !lostDuringGrowth.length && !disconnectedDisks.length && !pool.decision && i.health === "ok"}
    {#if showDisks}
      <div class:done={connected}><Row icon={connected ? "circle-check" : "info"} title={t("smart-fact-connected")}
        subtitle={connected ? String(i.members.length) : t("ui-smart-pool-unknown")} /></div>
    {/if}
    {#if remaining.length}
      {@const ready = availableFolders.length === remaining.length}
      <div class:done={ready}>
        <Row icon={ready ? "circle-check" : "info"} title={t(ready ? "folders-available" : "plan-schedule-folders")}
          subtitle={remaining.map((f) => f.name).join(", ")} />
      </div>
    {/if}
    <div class:done={i.scrubVerified}>
      <Row icon={i.scrubVerified ? "circle-check" : "clock"} title={fileStatus}
        subtitle={!i.scrubVerified && checkAllowed ? t("check-time") : undefined}
        trailing={!i.scrubVerified && checkAllowed ? checkButton : undefined} />
    </div>
  {:else}
    <p>{t("ui-smart-pool-no-verified-history-is-available-here")}</p>
  {/if}
{/snippet}
{#snippet recoveryCheck()}
  <Button size="md" variant="primary" disabled={!enabled || layoutSubmitting} onclick={() => begin("scrub")}>{t("smart-action-scrub")}</Button>
{/snippet}

{#snippet pendingGrowth()}
  {#if i?.growthRequest && !i.activeExpandJob && !i.creating}
    {@const waiting = ["waiting", "disconnected", "retrying"].includes(i.growthRequest)}
    <div class="callout" class:warning={!waiting} class:info={waiting}>
      <Icon name="hard-drive" size={16} />
      <div class="callout-body">
        {t(i.growthRequest === "disconnected" ? "smart-expand-disconnected" : i.growthRequest === "retrying" ? "smart-expand-retrying" : waiting ? "smart-expand-pending" : i.growthRequest === "unreadable" ? "smart-expand-unreadable" : i.growthRequest === "changed" ? "smart-expand-changed" : i.growthRequest === "space" ? "smart-expand-space" : "smart-expand-failed")}
      </div>
      {#if waiting || i.growthRequest === "unreadable" || i.growthRequest === "changed"}
        <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => (stopGrowOpen = true)}>{t("smart-expand-stop")}</Button>
      {:else}
        <Button size="md" disabled={!can || !!reason("expand")} onclick={() => begin("expand")}>{t("smart-expand")}</Button>
      {/if}
    </div>
  {/if}
{/snippet}

{#snippet attachCache(area: string)}
  {@const parity = i?.paritySets?.find((p) => p.fs_uuid === area)}
  {@const binding = i?.bindings.find((b) => b.fs_uuid === area)}
  {@const origin = parity?.members.map((m) => m.member_guid) ?? binding?.legs ?? []}
  {@const homeId = parity?.home_id ?? area.replaceAll("-", "")}
  {#if can && (parity ? parity.state === "ready" && !parity.extra_tiers?.length : origin.length === 1)
      && !i?.cacheAttachments?.some((a) => a.originUuid === area || a.homeId === homeId)}
    {#key homeId}
      <AttachCache
        choices={diskInfos.filter((d) => d.media === "ssd" && !cacheDisks.has(d.memberGuid) && !origin.includes(d.memberGuid))}
        target={folders.filter((f) => f.area === area).map((f) => f.name).join(", ") || homeId}
        busy={working || layoutSubmitting}
        attach={(mode, members) => enableCache(homeId, mode, members)}
      />
    {/key}
  {/if}
{/snippet}

{#snippet parityGroups(ps: ParitySetRecord)}
  {@const double = ps.policy?.recipe?.p === 2}
  {@const cached = (i?.cacheAttachments ?? []).some((c) => c.homeId === ps.home_id)}
  {@const tiers = ps.extra_tiers ?? []}
  <p class="muted">
    {t(double ? "smart-parity-fixed" : cached ? "smart-parity-fixed-cache" : (ps.policy?.scope?.mode ?? "auto") === "auto" ? "smart-parity-grows" : "smart-parity-fixed")}
    {#if i?.paritySetStatus?.find((s) => s.homeId === ps.home_id)?.fasterAfterRestart}{t("smart-parity-faster")}{/if}
  </p>
  {#if ps.state !== "ready" && !folderLayout(i, ps.fs_uuid).growing}<p class="muted">{t(`smart-parity-state-${ps.state}`)}</p>{/if}
  {#if tiers.length}
    <div class="parity-tier-item">
      <span>{t(double ? "smart-parity-group-double" : "smart-parity-group", { number: 1, count: ps.members.length })}</span>
      <strong>{bytes((ps.ready?.bytes ?? ps.member_bytes) * Math.max(1, ps.members.length - (double ? 2 : 1)))}</strong>
    </div>
    {#each tiers as tier (tier.tier_index)}
      <div class="parity-tier-item">
        <span>{t(tier.kind === "raid1Mirror" ? "smart-parity-group-mirror" : "smart-parity-group", { number: tier.tier_index + 1, count: tier.members.length })}{tier.state === "ready" ? "" : ` · ${t(`smart-parity-state-${tier.state}`)}`}</span>
        <strong>{bytes(tier.member_bytes * (tier.kind === "raid1Mirror" ? 1 : Math.max(1, tier.members.length - 1)))}</strong>
      </div>
    {/each}
  {/if}
{/snippet}

{#snippet cacheControls(homeId: string)}
  {@const attachment = i?.cacheAttachments?.find((a) => a.homeId === homeId)}
  {#if attachment}
    <details class="cache-controls">
      <summary>{t("ui-smart-pool-replace-cache-ssd")} {cacheTarget(homeId)}</summary>
      <p>{t("ui-smart-pool-access-pauses-while-the-cache-is")}</p>
      {#each attachment.cacheMembers as member (member)}
        {@const current = diskInfos.find((d) => d.memberGuid === member)}
        {@const candidates = diskInfos.filter((d) => d.media === "ssd" && !cacheDisks.has(d.memberGuid)
          && !i?.bindings.some((b) => b.fs_uuid === attachment.originUuid && b.legs.includes(d.memberGuid)))}
        <div class="cache-swap">
          <label>
            {t("ui-smart-pool-replace")} {current ? diskList([member]) : member}
            <select bind:value={spares[member]} disabled={!can || layoutSubmitting}>
              <option value="">{candidates.length ? t("ui-smart-pool-choose-an-ssd") : t("ui-smart-pool-add-another-ssd-to-the-pool")}</option>
              {#each candidates as d (d.memberGuid)}
                <option value={d.memberGuid}>{diskList([d.memberGuid])}</option>
              {/each}
            </select>
          </label>
          <button class="recovery" aria-label={t("ui-smart-pool-replace-ssd") + " " + (current?.serial || member)} disabled={!can || layoutSubmitting || !candidates.some((d) => d.memberGuid === spares[member])}
            onclick={() => replaceCache(homeId, member)}>{t("ui-smart-pool-replace-ssd")}</button>
        </div>
      {/each}
    </details>
  {/if}
{/snippet}

{#snippet newDisks()}
  {#each (i?.fastMirrorStatus ?? []).filter((fm) => fm.newDisk) as fm (fm.homeId)}
    <div class="callout info">
      <Icon name="hard-drive" size={16} />
      <div class="callout-body">
        <strong>{newDiskTitle(fm, t)}</strong>
        <span>{t(fm.preparing != null ? "smart-new-disk-prepare-help" : "smart-new-disk-copy-help", { folder: onlyCopy(fm).folder })}</span>
      </div>
    </div>
  {/each}
{/snippet}

{#snippet firstPasses()}
  {#each (i?.fastMirrorStatus ?? []).filter((fm) => fm.fasterAfterRestart) as fm (fm.homeId)}
    <div class="callout info">
      <Icon name="hard-drive" size={16} />
      <div class="callout-body">
        <strong>{onlyCopy(fm).folder}</strong>
        <span>{t("smart-parity-faster")}</span>
      </div>
    </div>
  {/each}
  {#each (i?.fastMirrorStatus ?? []).filter((fm) => fm.writable && !fm.unchecked && fm.firstPass != null) as fm (fm.homeId)}
    <div class="callout info">
      <Icon name="hard-drive" size={16} />
      <div class="callout-body">
        <strong>{t("smart-first-pass", onlyCopy(fm))}</strong>
        <span>{t("smart-first-pass-help", { percent: fm.firstPass ?? 0 })}</span>
      </div>
    </div>
  {/each}
  {#each i?.preparing ?? [] as set (set.homeId)}
    <div class="callout info">
      <Icon name="hard-drive" size={16} />
      <div class="callout-body">
        <strong>{t("smart-preparing", { folder: set.name ?? pool.name ?? "" })}</strong>
        <span>{t("smart-preparing-help", { percent: set.percent })}</span>
      </div>
    </div>
  {/each}
{/snippet}

<div class="smart" bind:this={region}>
  <div class="insp-head">
    <div class="insp-title-row">
      <h2 data-smart-pool={pool.pool} tabindex="-1" bind:this={heading}>{name}</h2>
      {#if pool.fileCheck}
        <Badge tone="neutral">{t("pool-state-scrubbing")}</Badge>
      {:else if pool.rebuild?.unattended && pool.rebuild.stage === "check"}
        <Badge tone="neutral">{t("smart-parity-checking")}</Badge>
      {:else if rebuildInfo}
        <button
          type="button"
          class="status-pill-btn {rebuildInfo.tone}"
          onclick={() => (rebuildOpen = true)}
          title={t("pool-view-progress")}
        >
          <span class="pill-dot"></span>
          <span>
            {blocked && !swapping(pool) ? `${t("health-pool-degraded")} · ` : ""}{t(rebuildInfo.kind === "rebuild" ? "pool-state-rebuilding" : "pool-state-working")}{rebuildInfo.percent != null ? ` ${rebuildInfo.percent}%` : "…"}
          </span>
          <Icon name="chevron-right" size={12} />
        </button>
      {:else if i?.deviceChange || (action === "discard-fast" && pool.repair?.empty && !pool.repair.unreadable && !shut.length && !held.length)}
        <Badge tone="warning">{t("health-attention")}</Badge>
      {:else if opening(pool)}
        <Badge tone="neutral">{t("backups-preparing")}</Badge>
      {:else if blocked}
        <Badge tone="warning">{repairSteps || setAside ? t("health-attention") : r.movePaused ? t("smart-move-paused") : givenUp.length && !held.length && !closed.length ? t("smart-disk-missing") : partlyAffected(pool) ? t("smart-partly-read-only") : i?.areas.some((a) => a.readable) ? t("ui-smart-pool-read-only") : t("ui-smart-pool-access-paused")}</Badge>
      {:else if smartNeedsAttention(pool)}
        <Badge tone="warning">{t("health-attention")}</Badge>
      {:else if unsure}
        <Badge tone="neutral">{unsure}</Badge>
      {:else if openingShares}
        <Badge tone="neutral">{t("smart-network-folders-opening")}</Badge>
      {:else if reopeningFolders(pool)}
        <Badge tone="neutral">{t("smart-reopening")}</Badge>
      {:else}
        <Badge tone="success">{t("health-pool-online")}</Badge>
      {/if}
    </div>
    {#if !blocked || repairSteps}
      <div class="insp-actions">
        {#if !pool.fileCheck && !repairSteps}<Button size="md" icon="refresh-cw" disabled={!checkAllowed} onclick={() => begin("scrub")}>{t("smart-action-scrub")}</Button>{/if}
        <Button variant="primary" size="md" icon="plus" disabled={!changes || !!reason("add")} onclick={() => begin("add")}>{t("pool-add-disk")}</Button>
        <Button variant="ghost" size="md" icon="sliders-horizontal" disabled={!changes} onclick={() => show("change")}>{t("ui-smart-pool-change-pool")}</Button>
      </div>
    {/if}
  </div>

  <div class="tabs" role="tablist" aria-label={name}>
    <button type="button" role="tab" aria-selected={activeTab === "overview"} class:active={activeTab === "overview"} onclick={() => (activeTab = "overview")}>
      {t("nav-overview")}
    </button>
    <button type="button" role="tab" aria-selected={activeTab === "disks"} class:active={activeTab === "disks"} onclick={() => (activeTab = "disks")}>
      {t("pool-tab-disks")} {#if i}<span class="tab-count">{i.members.length + missing.length}</span>{/if}
    </button>
    <button type="button" role="tab" aria-selected={activeTab === "folders"} class:active={activeTab === "folders"} onclick={() => (activeTab = "folders")}>
      {t("pool-datasets")} <span class="tab-count">{i ? folders.length : recorded?.length ?? "—"}</span>
    </button>
    <button type="button" role="tab" aria-selected={activeTab === "details"} class:active={activeTab === "details"} onclick={() => (activeTab = "details")}>
      {t("pool-tab-details")}
    </button>
  </div>

  {#if poolProblem}
    <div class="callout warning" role="alert">
      <Icon name="triangle-alert" size={16} />
      <span>{poolProblem}</span>
    </div>
  {/if}
  {#if poolNotice}
    <div class="callout info" role="status">
      <Icon name={working ? "clock" : "check"} size={16} />
      <span>{poolNotice}</span>
    </div>
  {/if}

  {#if activeTab === "overview" || activeTab === "details"}
    {#if repairSteps}
      {@const ready = remaining.length > 0 && remaining.length === availableFolders.length}
      <div class="card steps">
        <div class="card-head-row">
          <h3>{t("repair-title")}</h3>
          <span class="muted">{t("repair-count", { done: 1 + Number(ready) + Number(!!i?.scrubVerified), total: 2 + Number(!!remaining.length) + lostFolders.length })}</span>
        </div>
        <div class="rows-flush">
          <div class="done"><Row icon="circle-check" title={t("repair-disks")} /></div>
          {@render statusRows(false)}
          {#each lostFolders as lost (lost.area)}
            {@const names = lost.folders || t("smart-lost-remove-part")}
            <Row icon="clock" title={t("smart-lost-remove-named", { folders: names })}
              subtitle={lost.back ? t("smart-lost-remove-back", { folders: names, disks: plain(lost.back) }) : t(lost.copied ? "smart-lost-copied" : "smart-lost-not-copied", { folders: names })}>
              {#snippet trailing()}
                {#if !lost.back}
                  <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => { removing = { ...lost, folders: names }; removingLost = true; }}>{t("smart-lost-remove-named", { folders: names })}…</Button>
                {/if}
              {/snippet}
            </Row>
          {/each}
        </div>
      </div>
    {:else if pausedRepair && i}
      <div class="card steps">
        <h3>{t("repair-title")}</h3>
        <div class="rows-flush">
          {@render statusRows()}
          {#if action === "discard-fast"}
            {@const lost = lostFast(i, pool.repair?.area)}
            <Row icon="clock" title={lost.folder || r.reason}
              subtitle={t(pool.repair?.unreadable ? "smart-part-unreadable" : pool.repair?.empty ? "smart-fast-empty" : lost.folder ? "smart-fast-lost" : "smart-fast-unchecked", lost)}>
              {#snippet trailing()}
                <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => begin("discard-fast")}>{actionLabel(action, pool, t)}…</Button>
              {/snippet}
            </Row>
          {:else}
            <Row icon="info" title={plain(r.reason)} subtitle={plain(r.prerequisite)} />
          {/if}
        </div>
        {#if destroyable(pool)}
          <details>
            <summary>{t("other-options")}</summary>
            <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => begin("destroy")}>{t(labels.destroy)}</Button>
          </details>
        {/if}
      </div>
    {:else if activeTab === "details" && blocked && pool.repair}
      <div class="card steps">
        <h3>{t("repair-title")}</h3>
        <Row icon="info" title={r.reason} subtitle={[r.prerequisite, r.effect].filter(Boolean).join(" ")} />
        {#if !pool.fileCheck && action === "scrub"}{@render recoveryCheck()}{/if}
      </div>
    {/if}
  {/if}
  {#if activeTab === "overview"}
    {#if i?.creating}
      <div class="callout info">
        <Icon name="hard-drive" size={16} />
        <div class="callout-body">
          <strong>
            {t("smart-creating", { folder: i.creating.name ?? pool.name ?? "", percent: i.creating.percent })}
          </strong>
          <span>{t("smart-creating-help")}</span>
        </div>
        {#if i.creating.canStop}
          <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => (stopGrowOpen = true)}>{t("smart-create-stop")}</Button>
        {/if}
      </div>
    {/if}
    {@render newDisks()}
    {@render firstPasses()}
    {@render pendingGrowth()}
    {#if i?.activeExpandJob}
      <div class="callout" class:warning={!!lostDuringGrowth.length} class:info={!lostDuringGrowth.length}>
        <Icon name="hard-drive" size={16} />
        <div class="callout-body">
          <strong>
            {lostDuringGrowth.length ? t("smart-disk-missing") : t("smart-expanding", { percent: i.activeExpandJob.percent })}
          </strong>
          <span>
            {growthHint}
          </span>
        </div>
        {#if ["provisioning", "arrayCreating"].includes(i.activeExpandJob.phase)}
          <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => (stopGrowOpen = true)}>{t("smart-expand-stop")}</Button>
        {/if}
      </div>
    {/if}
    {#if unusable && hostBudget}
      <div class="callout info">
        <Icon name="info" size={16} />
        <div class="callout-body">
          <strong>{t("smart-growth-full", { size: bytes(unusable) })}</strong>
          <span>{t("smart-parity-disks", { ...parityDisks(hostBudget), needed: 2 })}</span>
        </div>
      </div>
    {/if}
    {#each recoveryBanners as b}
      <div class="callout" class:danger={b.tone === "danger"} class:warning={b.tone === "warning"} class:info={b.tone === "info"}>
        <Icon name={b.tone === "info" ? "info" : "triangle-alert"} size={16} />
        <div class="callout-body">
          <strong>{b.title}</strong>
          <span>{b.body}</span>
          {#if b.affectedFolders?.length}
            <span class="banner-meta">{t("ui-smart-pool-affected-folders")} {b.affectedFolders.join(", ")}</span>
          {/if}
        </div>
        {#if b.actionLabel}
          <Button target={b.title} size="md" disabled={layoutSubmitting} onclick={() => handleBannerAction(b)}>{b.actionLabel}</Button>
        {/if}
      </div>
    {/each}
    {#each returned as fm (fm.homeId)}
      <div class="callout">
        <Icon name="hard-drive" size={16} />
        <div class="callout-body">{@render returnedDisk(fm)}</div>
        {@render returnedActions(fm)}
      </div>
    {/each}
    {#each mirrorsOut.filter((fm) => !joined.includes(fm)) as fm (fm.homeId)}
      {@const adds = blocked && mirrorWaits(pool)}
      {@const mirror = i?.fastMirrors?.find((m) => m.homeId === fm.homeId)}
      {@const side = fm.missingSide === "ssd" ? mirror?.ssdSide : mirror?.hddSide}
      {@const reuse = !blocked && again && losesSide(fm) && i?.retired?.some((m) => m.disk.id === again.id && side?.includes(m.records_guid))}
      {#snippet others()}
        {#if reuse}{@render replaceSide(fm)}{/if}
        {#if adds}<Button target={onlyCopy(fm).folder || fm.homeId} size="md" disabled={!enabled || !!reason("add")} onclick={() => begin("add")}>{t("pool-add-disk")}</Button>{/if}
        {@render oneSideAction(fm)}
      {/snippet}
      {#snippet action()}
        {#if reuse}
          {@render useAgain()}
        {:else if losesSide(fm)}
          {@render replaceSide(fm)}
        {:else if fm.nextAction === "open-older"}
          <Button target={onlyCopy(fm).folder || fm.homeId} size="md" disabled={!enabled || layoutSubmitting} onclick={() => { olderMirror = fm; olderOpen = true; }}>
            {t("smart-older-open")}
          </Button>
        {:else if fm.nextAction === "choose-copy"}
          {#each fm.keepSides ?? [] as keep (keep)}
            <Button target={(onlyCopy(fm).folder || fm.homeId) + (fm.losesNewer ? " " + keep.toUpperCase() : "")} size="md" disabled={!enabled || layoutSubmitting} onclick={() => startMirrorRebuild({ ...fm, rebuildInPlace: true }, keep === "ssd" ? "hdd" : "ssd")}>
              {fm.losesNewer ? t("smart-older-open") : t("smart-mirror-keep", { side: keep.toUpperCase() })}
            </Button>
          {/each}
        {/if}
      {/snippet}
      <ProblemBox
        {action}
        others={losesSide(fm) && (reuse || adds || fm.savesOn || (fm.mounted && !fm.olderCopy)) ? others : undefined}
      >
        {@render mirrorText(fm)}
      </ProblemBox>
    {/each}
    {#each (i?.fastMirrorStatus ?? []).filter((fm) => fm.unchecked && !fm.degraded && !fm.rebuilding && !pool.repair?.checkAfterMirror) as fm (fm.homeId)}
      <div class="callout warning">
        <Icon name="triangle-alert" size={16} />
        <div class="callout-body">
          <strong>{t("smart-unchecked-title", onlyCopy(fm))}</strong>
          <div>{t("smart-unchecked-body")}</div>
        </div>
        {#if !pool.fileCheck}<Button target={onlyCopy(fm).folder || fm.homeId} size="md" disabled={!enabled || !!reason("scrub")} onclick={() => begin("scrub")}>{t("smart-unchecked-check")}</Button>{/if}
      </div>
    {/each}
    {#each (i?.cacheStatus ?? []).filter((ca) => ca.degraded || ca.bypassed || ca.fenced || ca.readErrorSsds) as ca (ca.homeId)}
      <div class="callout warning">
        <Icon name="triangle-alert" size={16} />
        <div class="callout-body">
          <strong>{t("ui-smart-pool-ssd-cache")} {ca.fenced ? t("ui-smart-pool-fenced-offline") : ca.bypassed ? t("ui-smart-pool-bypassed-write-through") : t("smart-cache-degraded")}.</strong>
          {#if cacheWarning(ca)}<span>{cacheWarning(ca)}</span>{/if}
          {#if ca.failed}<span>{t("smart-cache-restart")}</span>{/if}
        </div>
        {#if !ca.fenced}
          <Button target={cacheTarget(ca.homeId)} size="md" disabled={layoutSubmitting} onclick={() => detachSsdCache(ca)}>{t("ui-smart-pool-detach-ssd-cache")}</Button>
        {:else if ca.nextAction === "discard-cache"}
          <Button target={cacheTarget(ca.homeId)} size="md" disabled={!enabled || layoutSubmitting} onclick={() => discardCache(ca)}>{t("smart-cache-discard")}</Button>
        {/if}
      </div>
    {/each}
    {#each folders.filter((f) => f.full) as f (f.id)}
      <div class="callout warning">
        <Icon name="triangle-alert" size={16} />
        <div class="callout-body">
          <strong>{t("smart-full-title", { folder: f.name })}</strong>
          <span>{t("smart-full-body")}</span>
          {#if f.snapshots}<span>{t("smart-full-snapshots")}</span>{/if}
        </div>
        {#if can && f.history?.length}
          <Button target={f.name} size="md" onclick={() => show("folder", f.id)}>{t("smart-space-snapshots")}</Button>
        {/if}
      </div>
    {/each}
    {#if !pool.fileCheck && pool.schedule?.interrupted && !pool.checkFindings?.interrupted}
      <div class="callout info" role="status">
        <Icon name="clock" size={16} />
        <span>{t("smart-manual-interrupted")}</span>
        <Button size="md" disabled={!can || !!reason("scrub")} onclick={() => begin("scrub")}>{t("ui-smart-pool-check-again")}</Button>
      </div>
    {/if}
    {#if pool.checkFindings?.problem || pool.checkFindings?.mayBeDamaged}
      <div class="callout warning">
        <Icon name="triangle-alert" size={16} />
        <div class="callout-body">
          <strong>{t("smart-check-problem")}</strong>
          {#if pool.checkFindings.problem}<span>{pool.checkFindings.interrupted ? t("smart-check-interrupted") : pool.checkFindings.problem}</span>{/if}
          {#if pool.checkFindings.mayBeDamaged}<span>{t("smart-may-be-damaged")}</span>{/if}
        </div>
      </div>
    {/if}
    {#if pool.leaveDisk}
      {@const { name, needed, cache } = pool.leaveDisk}
      <div class="callout warning">
        <Icon name="triangle-alert" size={16} />
        <div class="callout-body">
          <strong>{t("smart-leave-title", { disk: plain(name) })}</strong>
          <span>{t(needed.length ? "smart-leave-needed" : cache ? "smart-leave-cache" : "smart-leave-body", { folders: needed.map((f) => (f.deleted ? `${f.name} (${t("ui-smart-pool-recently-deleted-and-old-copies")})` : f.name)).join(", ") })}</span>
        </div>
        {#if !needed.length && !cache && pool.leaveDisk.seq}
          <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => (leaveOpen = true)}>{t("smart-leave")}</Button>
        {/if}
      </div>
    {/if}
    {#if diskErrors}
      <div class="callout warning">
        <Icon name="triangle-alert" size={16} />
        <div class="callout-body">
          <strong>{t(diskErrors.key)}</strong>
          <span>{t(`${diskErrors.key}-body`, { disks: plain(diskErrors.disks.map((d) => `${d.model.trim()} (${d.serial})`).join(", ")), files: firstOf(pool.checkFindings?.unchecked ?? []) })}</span>
        </div>
        {#if pool.checkFindings?.unchecked.length}
          <Button size="md" disabled={!enabled} onclick={() => askForget("forget-unchecked")}>{t("smart-findings-forget")}</Button>
        {/if}
      </div>
    {/if}
    {#if pool.checkFindings?.folders?.length}
      <div class="callout warning">
        <Icon name="triangle-alert" size={16} />
        <div class="callout-body">
          <strong>{t("smart-check-folders")}</strong>
          <span>{t("smart-check-folders-body", { folders: pool.checkFindings.folders.join(", ") })}</span>
        </div>
      </div>
    {/if}
    {#if pool.findings?.unsaved && !pool.rebuild}
      <div class="callout warning">
        <Icon name="triangle-alert" size={16} />
        <div class="callout-body">
          <strong>{t("smart-unsaved-title")}</strong>
          <span>{t("smart-unsaved-body")}</span>
        </div>
        {#if !(pool.findings.damaged + pool.findings.unchecked + pool.findings.unlisted)}
          <Button size="md" disabled={!enabled} onclick={() => forgetFindings()}>{t("notifications-dismiss-short")}</Button>
        {/if}
      </div>
    {/if}
    {#if pool.findings?.unused && !pool.findings.damaged && !pool.rebuild}
      <div class="callout">
        <Icon name="info" size={16} />
        <div class="callout-body"><span>{t("smart-findings-unused")}</span></div>
      </div>
    {/if}
    {#if pool.findings && namedFiles}
      <div class="callout warning">
        <Icon name="triangle-alert" size={16} />
        <div class="callout-body">
          <strong>{t("smart-findings-title")}</strong>
          <span>{t(pool.findings.damaged + pool.findings.unlisted ? "smart-findings-body" : "smart-findings-body-unchecked", {
            damaged: pool.findings.damaged + pool.findings.unlisted,
            unchecked: pool.findings.unchecked,
          })}</span>
          {#if pool.findings.savable}<span>{t("smart-findings-savable")}</span>{/if}
          {#if pool.keepDisks}<span>{t("smart-keep-disks", { disks: plain(pool.keepDisks.join(", ")) })}</span>{/if}
        </div>
        <Button size="md" onclick={showFindings}>{t("smart-findings-show")}</Button>
      </div>
    {/if}
    {#if shut.length && closedByRepair(pool, shut)}
      <div class="callout info">
        <Icon name="info" size={16} />
        <div class="callout-body">
          <strong>{t("smart-closed-repair-title", { folders: shut.join(", ") })}</strong>
          <span>{t("smart-closed-repair")}</span>
        </div>
      </div>
    {:else if shutBox.length && !repairSteps}
      <div class="callout danger">
        <Icon name="triangle-alert" size={16} />
        <div class="callout-body">
          <strong>{t("smart-closed-title", { folders: shutBox.map((f) => f.name).join(", ") })}</strong>
          <span>{partly.length && !pool.reopens ? t("smart-closed-parts", { folders: partly.join(", ") }) : t(shutBox.every((f) => f.there) ? "smart-closed-files" : "smart-closed-unknown")}</span>
          {#if i?.disksBehind}
            <span>{t("smart-closed-needed", { disks: plain(i.disksBehind.disks.join(", ")), folders: i.disksBehind.folders.join(", ") })}</span>
            {#if i.disksBehind.comparing?.length}<span>{t("smart-closed-comparing", { folders: i.disksBehind.comparing.join(", ") })}</span>{/if}
            {#if i.disksBehind.comparedPercent != null}<span>{t("smart-closed-compared", { percent: i.disksBehind.comparedPercent })}</span>{/if}
            {#if i.disksBehind.cached.length}<span>{t("smart-closed-cache", { folders: i.disksBehind.cached.join(", ") })}</span>{/if}
            {#if i.disksBehind.workloads.length}<span>{t("smart-closed-apps", { folders: i.disksBehind.workloads.join(", ") })}</span>{/if}
          {:else if !blocked}<span>{t("smart-closed-check")}</span>{/if}
        </div>
      </div>
    {/if}
    {#if enabled && !offReason && pool.unfinishedMirror}
      <div class="callout warning" role="status">
        <Icon name="triangle-alert" size={16} />
        <div class="callout-body">
          <strong>{t("smart-create-missing", { folder: pool.unfinishedMirror.name })}</strong>
          <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => controlJob("cancel-fast-mirror")}>{t("cancel")}</Button>
        </div>
      </div>
    {/if}
    {#if i?.deviceChange && action !== "adjudicate"}
      {@const move = i.deviceChange}
      {@const folder = move.folder ?? t("smart-move-folder")}
      <div class="callout" class:warning={move.problem} class:info={!move.problem} role="status">
        <Icon name={move.problem ? "triangle-alert" : "hard-drive"} size={16} />
        <div class="callout-body" id={id + "-warning"}>
          {#if move.problem}
            <strong>{t("smart-move-stopped", { folder })}</strong>
            <span>{t(`smart-move-stopped-${move.problem}`)}</span>
          {:else}
            <strong>{move.lost ? t("smart-move-lost", { folder }) : move.undo ? t("smart-move-undo", { folder }) : move.percent == null ? t("smart-move", { folder }) : t("smart-move-percent", { folder, percent: move.percent })}</strong>
            <span>{t(!move.open ? (move.lost ? "smart-move-lost-closed" : "smart-move-closed") : move.lost ? "smart-move-lost-body" : move.undo ? "smart-move-undo-body" : "smart-move-body")}</span>
          {/if}
          {#if move.repairs}<span>{t("smart-move-then-repair")}</span>{/if}
        </div>
      </div>
    {:else if opening(pool)}
      <div class="callout info" role="status">
        <Icon name="clock" size={16} />
        <div class="callout-body" id={id + "-warning"}>
          <strong>{plain(r.reason)}</strong>
          <span>{plain(r.prerequisite)} {t("storage-updates-itself")}</span>
        </div>
      </div>
    {:else if pool.reshape?.beside && !repairSteps}
      {@const swap = pool.reshape}
      {@const paused = swap.problem === "paused"}
      {@const known = ["newDisk", "stalled"].includes(swap.problem ?? "")}
      <div class="callout" class:warning={swap.problem && !paused} class:info={!swap.problem || paused} role="status">
        <Icon name={swap.problem && !paused ? "triangle-alert" : "hard-drive"} size={16} />
        <div class="callout-body" id={id + "-warning"}>
          {#if swap.problem}
            <strong>{t(paused ? "smart-swap-paused" : "smart-swap-stopped")}</strong>
            {#if !known && !paused}<span>{plain(swap.problem)}</span>{:else if known && !swap.split}<span>{t(`smart-swap-stopped-${swap.problem}`)}</span>{/if}
          {:else}
            <strong>{t("smart-swap-title")}</strong>
            <span>{t(`smart-swap-${swap.stage}`)}{swap.percent != null ? ` ${swap.percent}%` : ""}</span>
          {/if}
          {#if swap.split}<span>{t("smart-swap-both")}</span>{:else if swap.stage !== "cancel"}<span>{t("smart-swap-stays")}</span>{/if}
          {#if swap.problem}<Button size="md" variant="primary" disabled={!enabled || layoutSubmitting} onclick={() => controlJob("resume-reshape")}>{t("smart-change-continue")}</Button>{/if}
          {#if swap.canCancel}<Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => controlJob("cancel-reshape")}>{t(swap.split ? "vm-action-pause" : "smart-change-cancel")}</Button>{/if}
        </div>
      </div>
    {:else if blocked && !repairSteps && !pausedRepair}
      {@const usual = action !== "repairing" && action !== "changing"}
      {@const leaves = pool.reopenFailed && action === "adjudicate"}
      {@const cancels = action === "resume-reshape" && pool.reshape?.canCancel}
      {@const destroys = destroyable(pool) && action !== "destroy" && !cancels}
      {@const aborts = action === "resume-cache-replace" && pool.canAbortCacheReplacement}
      {@const removableNow = usual ? lostFolders.filter((lost) => !lost.back) : []}
      {#snippet usualAction(primary: boolean)}
        <Button size="md" variant={primary ? "primary" : undefined} disabled={!enabled || layoutSubmitting || reshapeWaitsForRemoval} onclick={() => action === "resume-cache-replace" ? replaceCache() : action === "continue-repair" || action === "resume-reshape" ? controlJob(action) : begin(action)}>
          {action === "continue-repair" ? t("smart-repair-continue") : action === "resume-reshape" ? t("smart-change-continue") : action === "resume-cache-replace" ? t("ui-smart-pool-resume-cache-replacement") : action === "adjudicate" ? t(pool.job?.goBack ? "smart-go-back" : returnedButton(pool) ?? (pool.decision?.waiting?.for === "return" ? "smart-action-replace" : live ? "smart-continue-without" : "ui-smart-pool-review-surviving-disks"), { count: goneCount || 1 }) : actionLabel(action, pool, t)}
        </Button>
      {/snippet}
      {#snippet giveUp()}
        <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => begin("destroy")}>{t(labels.destroy)}</Button>
      {/snippet}
      {#snippet nextStep()}
        {#if disconnectedDisks.length}
          <Button size="md" variant="primary" onclick={() => refresh(true)}>{t("ui-smart-pool-check-again")}</Button>
        {:else if pool.reopens === "wait"}
          <Button size="md" variant="primary" onclick={() => refresh(true)}>{t("ui-smart-pool-check-again")}</Button>
        {:else if locked(pool) || pool.reopens === "restart"}
          <Button size="md" variant="primary" disabled={!enabled} onclick={() => (unlockOpen = true)}>{t("pool-unlock")}</Button>
        {:else if mirrorReady}
          {@render replaceSide(mirrorReady, true)}
        {:else if again}
          {@render useAgain()}
        {:else if mirrorLeads}
          <Button size="md" variant="primary" disabled={!enabled || !!reason("add")} onclick={() => begin("add")}>{t("pool-add-disk")}</Button>
        {:else}
          {@render usualAction(action !== "discard-fast" || !!pool.repair?.empty)}
        {/if}
      {/snippet}
      {#snippet otherOptions()}
        {#if leaves || (usual && !pool.reopens && !again && (locked(pool) || mirrorLeads) && action !== "none")}{@render usualAction(false)}{/if}
        {#if mirrorReady || (locked(pool) && mirrorLeads) || oldDiskWaits || (again && action === "add")}
          <Button size="md" disabled={!enabled || !!reason("add")} onclick={() => begin("add")}>{t("pool-add-disk")}</Button>
        {/if}
        {#each joined as fm (fm.homeId)}
          {@render oneSideAction(fm)}
          {#if locked(pool) || fm !== mirrorReady}{@render replaceSide(fm)}{/if}
        {/each}
        {#if cancels}
          <Button size="md" disabled={!enabled || layoutSubmitting || reshapeWaitsForRemoval} onclick={() => controlJob("cancel-reshape")}>{t("smart-change-cancel")}</Button>
        {:else if destroys && usual}
          {@render giveUp()}
        {/if}
        {#each removableNow as lost (lost.area)}
          <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => { removing = { ...lost, folders: lost.folders || t("smart-lost-remove-part") }; removingLost = true; }}>
            {lostFolders.length === 1 && lost.folders ? t("smart-lost-remove") : t("smart-lost-remove-named", { folders: lost.folders || t("smart-lost-remove-part") })}
          </Button>
        {/each}
        {#if aborts}
          <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => replaceCache(undefined, undefined, true)}>{t("ui-smart-pool-cancel-replacement-and-restore-original-cache")}</Button>
        {/if}
      {/snippet}
      {@const toldBelow = paused.some((n) => told.paused.includes(n)) || closed.some((n) => told.closed.includes(n)) || exposed.some((n) => told.exposed.includes(n))}
      {#snippet folderStates(below: boolean)}
        {@const pick = (names: string[], known: string[]) => names.filter((n) => known.includes(n) === below).join(", ")}
        {@const states = { paused: pick(paused, told.paused), closed: pick(closed, told.closed), exposed: pick(exposed, told.exposed) }}
        {#if states.paused}<span class="banner-meta">{t("smart-nothing-saved", { folders: states.paused })}</span>{/if}
        {#if states.closed}<span class="banner-meta">{pool.reopens ? t("smart-closed-title", { folders: states.closed }) : t("smart-folders-closed", { count: goneCount || 1, folders: states.closed })}</span>{/if}
        {#if states.exposed}<span class="banner-meta">{t("smart-exposed-folders", { folders: states.exposed })}</span>{/if}
      {/snippet}
      {#snippet missingDetails()}
        {#if disconnectedDisks.length}
          <span>{t("ui-smart-pool-pool-id")} {pool.pool.slice(0, 8)}</span>
        {:else if blockTitle.names}
          <span>{t("smart-missing-disks", { disks: goneNames })}</span>
          {#if plainlyMissing && reconnect !== "pause"}<span>{t(`smart-reconnect-${reconnect}-more`)}</span>{/if}
          {#if othersWork}<span>{t("smart-other-folders-work")}</span>{/if}
        {/if}
        {@render folderStates(true)}
      {/snippet}
      <ProblemBox
        textId={id + "-warning"}
        details={blockTitle.names || disconnectedDisks.length || toldBelow ? missingDetails : undefined}
        action={usual ? nextStep : destroys ? giveUp : undefined}
        others={leaves || (usual && locked(pool) && !pool.reopens) || joined.length || cancels || (usual && destroys) || aborts || oldDiskWaits || (again && action === "add") || removableNow.length ? otherOptions : undefined}
      >
          <strong>{blockTitle.text}</strong>
          <span>
            {#if disconnectedDisks.length}
              {t("smart-no-disks-reconnect")}
            {:else if pool.reopens}
              {t(`smart-reopens-${pool.reopens}`)}
            {:else if goneCount && pool.decision?.waiting?.for === "cutOff" && pool.decision.waiting.folders?.length && !pool.job?.goBack && !r.movePaused}
              {t("smart-saving-decision", { folders: pool.decision.waiting.folders.join(", ") })}
            {:else if action === "adjudicate" && live && !pool.job?.goBack && disksBehind(pool) && pool.decision?.waiting?.for === "cutOff" && gone.back.length === 1 && !keepsReturned(pool)}
              {blockReason} {t("smart-reuse-after-check")}
            {:else if action === "adjudicate" && allMembersCurrent(pool) && !keepsReturned(pool) && !copiesNewest(pool)}
              {t("smart-reconnected-hint")}
            {:else if again}
              {t("smart-again-hint")}
            {:else if action === "discard-fast" && i}
              {@const lost = lostFast(i, pool.repair?.area)}
              {lost.folder && !pool.repair?.unreadable && lost.alone ? `${r.reason} ${r.prerequisite} ${r.effect}` : t(pool.repair?.unreadable ? "smart-part-unreadable" : pool.repair?.empty ? "smart-fast-empty" : lost.folder ? "smart-fast-lost" : "smart-fast-unchecked", lost)}
            {:else}
              {blockReason} {plainlyMissing ? t(`smart-reconnect-${reconnect}`, { count: goneCount }) : plain(r.prerequisite)}
            {/if}
          </span>
          {#if disconnectedDisks.length}
            <span class="banner-meta">{t("smart-missing-disks", { disks: disconnectedDisks.map((disk) => driveLabel(disk, disconnectedDisks, t)).join(", ") })}</span>
          {/if}
          {#if pool.repair?.mayBeDamaged && !pool.checkFindings?.mayBeDamaged}<span class="banner-meta">{t("smart-may-be-damaged")}</span>{/if}
          {#if !blockTitle.names && !keepsReturned(pool) && !disksBehind(pool) && goneCount}<span class="banner-meta">{t("smart-missing-disks", { disks: goneNames })}</span>{/if}
          {#if i?.deviceChange}<span class="banner-meta">{t("smart-move-waits", { folder: i.deviceChange.folder ?? t("smart-move-folder") })}</span>{/if}
          {@render folderStates(false)}
          {#if givenUp.length && lossAccess.awaitingParityReplacement.length}
            <span class="banner-meta">{t("smart-read-only-until-parity-replaced", { folders: lossAccess.awaitingParityReplacement.join(", ") })}</span>
          {/if}
          {@const heldNotice = givenUp.length ? held.filter((name) => !lossAccess.awaitingParityReplacement.includes(name)) : held}
          {#if heldNotice.length}<span class="banner-meta">{t("smart-held-folders", { count: goneCount || 1, folders: heldNotice.join(", ") })}</span>{/if}
          {#each joined.filter((fm) => fm.savesOn) as fm (fm.homeId)}<span class="banner-meta">{t(`smart-one-${onlyCopy(fm).kind}-title`, onlyCopy(fm))}. {t(`smart-one-${onlyCopy(fm).kind}-body`, onlyCopy(fm))}</span>{/each}
          {#each lostFolders.filter((lost) => lost.back) as lost (lost.area)}<span class="banner-meta">{t("smart-lost-remove-back", { folders: lost.folders || t("smart-lost-remove-part"), disks: plain(lost.back) })}</span>{/each}
          {#if i?.unguardedSaves?.length}<span class="banner-meta">{t("smart-unguarded-saves", { folders: i.unguardedSaves.join(", ") })}</span>{/if}
          {#if pool.keepDisks && !namedFiles}<span class="banner-meta">{t("smart-keep-disks", { disks: plain(pool.keepDisks.join(", ")) })}</span>{/if}
          {#if newestWaiting(pool)}{#if readable.length}<span class="banner-meta">{t("smart-newest-waiting")}</span>{/if}{:else if pool.decision && !pool.reopens && !allMembersCurrent(pool) && !disksBehind(pool) && !copiesNewest(pool)}<span class="banner-meta">{t("smart-newest-hidden", { count: goneCount || 1 })}</span>{/if}
          {#if !blockTitle.names && othersWork}<span class="banner-meta">{t("smart-other-folders-work")}</span>{/if}
          {#if needsRestart}
            <span class="banner-meta">{t("smart-restart-review")}</span>
          {:else if reconnectFirst}<span class="banner-meta">{t("ui-smart-pool-reconnect-missing-disks-and-check-the")}</span>{/if}
      </ProblemBox>
    {/if}

    {#if i}
      <div class="card">
        <div class="card-head-row">
          <span class="card-kicker">{t("smart-capacity")}</span>
          <div class="kicker-badges">
            {#if (i.cacheStatus ?? []).some((c) => !c.degraded && !c.bypassed && !c.fenced && !c.readErrorSsds)}
              <Badge tone="accent">{t("smart-cache-active")}</Badge>
            {/if}
            <span class="kicker-meta">{[t("overview-bays-count", { count: i.members.length }), bytes(totalRawBytes || i.members.reduce((sum, m) => sum + m.disk.sizeBytes, 0)), i.usedBytes == null ? "" : t("protection-used", { size: bytes(i.usedBytes) })].filter(Boolean).join(" · ")}</span>
          </div>
        </div>
        {#if pool.space?.fullest && pool.space.fullest.usedBytes >= pool.space.fullest.sizeBytes * 0.85}
          <p class="muted">{t("smart-space-held")}</p>
          <div class="held-actions">
            <Button size="md" onclick={() => showFolders()}>{t("smart-space-snapshots")}</Button>
            {#if retained.length}
              <Button size="md" onclick={() => showFolders(true)}>{t("smart-space-deleted")}</Button>
            {/if}
          </div>
        {/if}
        {#if types.length}
          <PoolProtection {types} reopens={!!pool.reopens} aside={(guid) => !pool.decision && everyDisk.some((m) => m.records_guid === guid && gone.back.some((d) => d.id === m.disk.id))} again={(guid) => everyDisk.some((m) => m.records_guid === guid && m.disk.id === again?.id)} loading={forecast === undefined} opening={opening(pool)} filling={pool.rebuild?.stage === "copy"} disk={memberOf} grows={(k) => k.areas.some(growable)} ongrow={(k) => begin("grow", undefined, k.areas.find(growable))}>
            {#snippet more(k)}
              {#each i.paritySets?.filter((ps) => !k.missing.length && k.areas.includes(ps.fs_uuid)) ?? [] as ps (ps.home_id)}{@render parityGroups(ps)}{/each}
            {/snippet}
          </PoolProtection>
        {/if}
      </div>

      {#if memberDisks.length}
        <div class="card">
          <div class="card-head-row">
            <span class="card-kicker">{t("pool-member-disks")}</span>
            <span class="kicker-meta">{t("overview-bays-count", { count: memberDisks.length })} · {bytes(memberDisks.reduce((sum, d) => sum + (d.sizeBytes ?? 0), 0))}</span>
          </div>
          <MemberDisks disks={memberDisks} onshow={onInspectDisk ? (d) => d.diskId && onInspectDisk(d.diskId) : undefined} />
        </div>
      {/if}

      <div class="card">
        <div class="card-head-row">
          <span class="card-kicker">{t("pool-folders-count", { count: folders.length })}</span>
          <div class="btn-group">
            {#if folders.length > 4}
              <Button variant="ghost" size="md" onclick={() => (activeTab = "folders")}>{t("pool-view-all")}</Button>
            {/if}
            <Button variant="ghost" size="md" icon="plus" disabled={!changes} onclick={() => show("newFolder")}>{t("ui-smart-pool-new-folder")}</Button>
          </div>
        </div>
        {#if folderBlock}<p class="muted">{folderBlock}</p>{/if}
        {#if folders.length === 0}
          <p class="muted">{t("smart-no-folders")}</p>
        {:else}
          <div class="rows-flush">
            {#each folders.slice(0, 4) as f (f.id)}
              <SmartFolder {pool} folder={f} select={() => show("folder", f.id)} />
            {/each}
          </div>
        {/if}
      </div>
    {/if}
  {:else if activeTab === "disks" && !i && pool.decision}
    <div class="card">
      {#each pool.decision.expected as row}
        <Row title={label(row.expected.disk)} subtitle={t(`smart-disk-state-${row.state}`)} />
      {/each}
    </div>
  {:else if activeTab === "folders" && !i}
    <div class="card">
      <h3>{t("smart-recorded-folders")}</h3>
      <p>{t("ui-smart-pool-access-paused")}</p>
      {#each recorded ?? [] as entry}
        <Row title={entry.name} subtitle={entry.affected ? t("health-attention") : undefined} />
      {/each}
    </div>
  {:else if activeTab === "disks" && i}
    <div class="card">
      <div class="card-head-row">
        <h3>{t("pool-member-disks")}</h3>
        <div class="btn-group">
          {#if canCalibrate}
            <Button size="md" onclick={calibratePoolDisks}>{t("smart-calibrate")}</Button>
          {/if}
          {#if !blocked}
            <Button variant="primary" size="md" icon="plus" disabled={!can || !!reason("add")} onclick={() => begin("add")}>{t("pool-add-disk")}</Button>
          {/if}
        </div>
      </div>
      <div class="rows-flush">
        {#each [...i.members, ...i.retired] as m (m.records_guid)}
          {@const phys = lostDuringGrowth.includes(m.records_guid) ? null : memberStorageDisk(m.disk.id, m.disk.byId)}
          {@const roleText = lostDuringGrowth.includes(m.records_guid) ? t("import-missing") : i.retired.includes(m)
            ? missing.includes(m) && !returnedFolders.has(m.records_guid)
              ? t("ui-smart-pool-missing-2")
              : t("ui-smart-pool-retired-data-may-remain")
            : i.bindings
                .filter((a) => a.legs.includes(m.records_guid))
                .map((a) => t("smart-" + a.preset))
                .join(", ") || (holdsFiles(i, m.records_guid) ? t("ui-smart-pool-in-use") : t("ui-smart-pool-unused-in") + " " + name)}
          <Row
            title={driveName(m.disk, t)}
            subtitle={[bytes(m.disk.sizeBytes), phys ? transportName(phys.disk.transport) : "", m.disk.serial, roleText].filter(Boolean).join(" · ")}
            onclick={phys && onInspectDisk ? () => onInspectDisk(phys.disk.id) : undefined}
          >
            {#snippet leading()}{#if phys}<DriveIcon disk={phys.disk} size={28} named />{:else}<Icon name="hard-drive" size={18} />{/if}{/snippet}
            {#snippet trailing()}
              {#if phys?.disk.temperatureCelsius != null}<span class="muted">{phys.disk.temperatureCelsius} °C</span>{/if}
              {#if lostDuringGrowth.includes(m.records_guid)}
                <Badge tone="warning">{t("import-missing")}</Badge>
              {:else if i.retired.includes(m)}
                <Badge tone="warning">{t(missing.includes(m) && !returnedFolders.has(m.records_guid) ? "import-missing" : "smart-retired")}</Badge>
              {:else if lostSaves(m)}
                <Badge tone="warning">{t("smart-disk-lost-saves")}</Badge>
              {:else if phys}
                <Badge tone={diskState(phys).tone}>{diskState(phys).label}</Badge>
              {/if}
            {/snippet}
          </Row>
        {/each}
      </div>
    </div>
  {:else if activeTab === "folders" && i}
    <div class="card">
      <div class="card-head-row">
        <h3>{t("pool-datasets")}</h3>
        <Button variant="primary" size="md" icon="plus" disabled={!changes} onclick={() => show("newFolder")}>{t("ui-smart-pool-new-folder")}</Button>
      </div>
      {#if folderBlock}<p class="muted">{folderBlock}</p>{/if}
      {#if folders.length === 0}
        <p class="muted">{t("smart-no-folders")}</p>
      {:else}
        <div class="rows-flush">
          {#each folders as f (f.id)}<SmartFolder {pool} folder={f} select={() => show("folder", f.id)} />{/each}
        </div>
      {/if}
      {#if retained.length}
        <h4 class="sub-head" tabindex="-1" bind:this={retainedHeading}>{t("ui-smart-pool-recently-deleted-and-old-copies")}</h4>
        <div class="rows-flush">
          {#each retained as f (f.id)}<SmartFolder {pool} folder={f} select={() => show("folder", f.id)} />{/each}
        </div>
      {/if}
    </div>
  {:else if activeTab === "details"}
    <div class="card">
      <h3>{t("ui-smart-pool-technical-details")}</h3>
      <div class="kv-grid">
        <div class="kv"><span>{t("smart-fact-type")}</span><strong>Smart Pool</strong></div>
        <div class="kv"><span>{t("smart-fact-id")}</span><strong class="mono">{pool.pool.slice(0, 12)}…</strong></div>
        {#if pool.decision}
          <div class="kv"><span>Generation</span><strong class="mono" title={pool.decision.revision.digest}>{pool.decision.revision.generation} · {pool.decision.revision.digest.slice(0, 12)}</strong></div>
        {/if}
        {#if i}
          <div class="kv"><span>{t("smart-fact-connected")}</span><strong>{missing.length + lostDuringGrowth.length ? t("smart-fact-connected-missing", { count: i.members.length - lostDuringGrowth.length, missing: missing.length + lostDuringGrowth.length }) : i.members.length}</strong></div>
          <div class="kv"><span>{t("smart-fact-protection")}</span><strong>{[...new Set(folders.map((f) => t(folderLayout(i, f.area).label)))].join(", ") || t("smart-fact-none")}</strong></div>
          <div class="kv"><span>{t("smart-fact-scrub")}</span><strong>{t(i.scrubVerified ? "smart-fact-scrub-yes" : "smart-fact-scrub-pending")}</strong></div>
        {/if}
      </div>
    </div>

    {#if i?.cacheStatus?.length}
      <div class="card">
        <h3>{t("ui-smart-pool-ssd-cache")}</h3>
        {#each i.cacheStatus as ca (ca.homeId)}
          <div class="cache-item">
            <div class="cache-item-top">
              {#if ca.bypassed}
                <strong>{t("ui-smart-pool-ssd-cache")} {t("ui-smart-pool-bypassed-write-through")}</strong>
              {:else}
                <strong>{t("ui-smart-pool-ssd-cache-active")}{ca.mode === "writeBack" ? t("ui-smart-pool-write-back") : t("ui-smart-pool-write-through")})</strong>
              {/if}
              {#if !ca.fenced}
                <Button target={cacheTarget(ca.homeId)} size="md" disabled={layoutSubmitting} onclick={() => detachSsdCache(ca)}>{t("ui-smart-pool-detach-ssd-cache")}</Button>
              {/if}
            </div>
            <p class="muted">{cacheWarning(ca) || `${t("ui-smart-pool-mounted-and-healthy")}${ca.nrDirty != null ? ` · ${t("smart-dirty-blocks", { count: ca.nrDirty })}` : ""}.`}</p>
            {@render cacheControls(ca.homeId)}
          </div>
        {/each}
      </div>
    {/if}

    <div class="card">
      <div class="card-head-row">
        <h3>{t("smart-checks-recovery")}</h3>
        {#if changes}
          <div class="btn-group">
            {#if checkAllowed && !repairSteps}<Button size="md" onclick={() => begin("scrub")}>{t("smart-action-scrub")}</Button>{/if}
            <Button size="md" onclick={() => begin("schedule")}>{t("smart-schedule-open")}</Button>
          </div>
        {/if}
      </div>
      <p class="muted">
        {fileStatus}. {scheduleStatus}
        {#if pool.schedule?.lastCompleted} · {t("ui-smart-pool-last-completed")} {new Date(pool.schedule.lastCompleted * 1000).toLocaleString(dateLocale())}{/if}
        {#if pool.schedule?.next} · {t("ui-smart-pool-next-due")} {new Date(pool.schedule.next * 1000).toLocaleString(dateLocale())}{/if}
      </p>
      <div class="rows-flush">
        {#if action !== "inspect" || pausedRepair || repairSteps}
          <Row
            icon="shield"
            title={t("ui-smart-pool-check-recovery-for") + " " + name}
            subtitle={t("recovery-help")}
            onclick={() => show("rescue")}
          />
        {/if}
        {#if changes}
          <Row
            icon="sliders-horizontal"
            title={t("ui-smart-pool-change-pool")}
            subtitle={t("smart-change-hint")}
            onclick={() => show("change")}
          />
        {/if}
      </div>
    </div>
  {/if}
</div>

{#if rebuildInfo}
  <Dialog bind:open={rebuildOpen} title={rebuildInfo.title}>
    <div class="rebuild-dialog">
      <p class="muted">{rebuildInfo.reassurance}</p>
      {#if rebuildInfo.percent != null}
        <div class="rebuild-meter">
          <div class="rebuild-meter-head">
            <strong>{t("pool-progress-complete", { percent: rebuildInfo.percent })}</strong>
            {#if rebuildInfo.eta || rebuildInfo.speed}
              <span class="muted">{[rebuildInfo.eta ? t("pool-progress-left", { time: rebuildInfo.eta }) : "", rebuildInfo.speed ?? ""].filter(Boolean).join(" · ")}</span>
            {/if}
          </div>
          <Meter label={rebuildInfo.title} value={rebuildInfo.percent} max={100} />
        </div>
      {/if}
      {#if rebuildInfo.history && rebuildInfo.history.length > 1}
        <div class="rebuild-spark-box">
          <div class="rebuild-meter-head">
            <span class="metric-label">{t("pool-progress-speed")}</span>
            {#if rebuildInfo.speed}<strong>{rebuildInfo.speed}</strong>{/if}
          </div>
          <Sparkline values={rebuildInfo.history} max={Math.max(...rebuildInfo.history, 1)} label={t("pool-progress-speed")} />
        </div>
      {/if}
      {#if rebuildInfo.detail}
        <div class="rebuild-detail-box">
          <span class="metric-label">{t("pool-progress-status")}</span>
          <p>{rebuildInfo.detail}</p>
        </div>
      {/if}
    </div>
    {#snippet actions()}
      <Button autofocus onclick={() => (rebuildOpen = false)}>{t("close")}</Button>
    {/snippet}
  </Dialog>
{/if}

<Dialog bind:open={findingsOpen} wide title={t("smart-findings-title")}>
  {#if findings?.damaged.length}
    <strong>{t("smart-findings-damaged")}</strong>
    <pre class="findings">{findings.damaged.join("\n")}</pre>
  {/if}
  {#if findings?.unchecked.length}
    <strong>{t("smart-findings-unchecked")}</strong>
    <pre class="findings">{findings.unchecked.join("\n")}</pre>
  {/if}
  {#if findings?.unlisted}<p>{t("smart-findings-more", { count: findings.unlisted })}</p>{/if}
  {#snippet actions()}
    {#if !pool.rebuild}<Button onclick={() => askForget("forget-findings")}>{t("smart-findings-forget")}</Button>{/if}
    <Button autofocus onclick={() => (findingsOpen = false)}>{t("close")}</Button>
  {/snippet}
</Dialog>
<Dialog bind:open={forgetOpen} title={t("smart-findings-forget-title")}>
  <p>{t("smart-findings-forget-body")}</p>
  {#if forget === "forget-findings" && pool.findings?.savable}<p>{t("smart-findings-forget-savable")}</p>{/if}
  {#snippet actions()}
    <Button autofocus onclick={() => (forgetOpen = false)}>{t("cancel")}</Button>
    <Button
      variant="destructive"
      onclick={() => {
        forgetOpen = false;
        void forgetFindings(forget);
      }}
    >{t("smart-findings-forget")}</Button>
  {/snippet}
</Dialog>
<Dialog
  bind:open={mirrorOpen}
  title={t("smart-mirror-confirm", { side: (mirrorRebuild?.side ?? "").toUpperCase() })}
>
  {#if needsDisk}
    <p>{t("ui-smart-pool-no-replacement-arg1-disk-is-available-in", { arg1: mirrorRebuild?.side.toUpperCase() ?? "", arg2: String(name) })}</p>
    {#if addBlock}<p>{addBlock}</p>{/if}
  {:else}
    {#if mirrorRebuild?.fm.rebuildInPlace}
      <p>{t("smart-mirror-confirm-body", {
        side: (mirrorRebuild?.side ?? "").toUpperCase(),
        keep: mirrorRebuild?.side === "ssd" ? "HDD" : "SSD",
      })}</p>
    {/if}
    {#if mirrorRebuild?.fm.losesNewer}
      <p><strong>{t("smart-older-confirm-body", { disks: mirrorRebuild.fm.unreadable?.join(", ") ?? "" })}</strong></p>
    {/if}
    {#if mirrorChoice}
      <fieldset class="mirror-disks">
        <legend>{t("smart-mirror-target")}</legend>
        {#if !mirrorDiskFailed}{@render sameDisk()}{/if}
        {#each mirrorDisks.spares as spare (spare[0])}
          <label>
            <input type="radio" name="mirror-disk" checked={mirrorTarget[0] === spare[0]} onchange={() => (mirrorTarget = spare)} />
            <span>{diskList(spare)}</span>
          </label>
        {:else}
          <p>{t("smart-mirror-no-spare", { side: (mirrorRebuild?.side ?? "").toUpperCase() })}</p>
        {/each}
        {#if mirrorDiskFailed}{@render sameDisk()}{/if}
      </fieldset>
    {/if}
    {#if !mirrorRebuild?.fm.savesOn}<p>{t("smart-mirror-confirm-wait")}</p>{/if}
    {#each i?.fastMirrorStatus?.filter((fm) => fm.savesOn && fm.homeId === mirrorRebuild?.fm.homeId) ?? [] as fm (fm.homeId)}
      <p>{t("smart-one-rebuild-body", onlyCopy(fm))}</p>
    {/each}
    {#if openInstalled}
      <Button onclick={() => { mirrorOpen = false; openInstalled(); }}>{t("nav-apps")}</Button>
    {/if}
    {#if openVms}
      <Button onclick={() => { mirrorOpen = false; openVms(); }}>{t("nav-vms")}</Button>
    {/if}
  {/if}
  {#snippet actions()}
    <Button autofocus onclick={() => (mirrorOpen = false)}>{t("cancel")}</Button>
    {#if needsDisk}
      {#if !addBlock}
        <Button variant="primary" onclick={() => { mirrorOpen = false; void begin("add"); }}>{t("pool-add-disk")}</Button>
      {:else if enabled && !locked(pool) && action === "adjudicate"}
        <Button variant="primary" onclick={() => { mirrorOpen = false; void begin("adjudicate"); }}>{t("ui-smart-pool-check-recovery")}</Button>
      {/if}
    {:else}
      <Button
        variant={mirrorRebuild?.fm.rebuildInPlace ? "destructive" : "primary"}
        disabled={!mirrorTarget.length}
        onclick={() => {
          mirrorOpen = false;
          if (mirrorRebuild) void replaceFastMirrorSide(mirrorRebuild.fm, mirrorRebuild.side, mirrorTarget);
        }}
      >{t(mirrorRebuild?.fm.rebuildInPlace ? "smart-mirror-confirm-action" : "smart-mirror-rebuild")}</Button>
    {/if}
  {/snippet}
</Dialog>
{#snippet sameDisk()}
  {#if mirrorDisks.own.length}
    <label>
      <input type="radio" name="mirror-disk" checked={mirrorTarget[0] === mirrorDisks.own[0]} onchange={() => (mirrorTarget = mirrorDisks.own)} />
      <span>{t("smart-mirror-same-disk", { disks: diskList(mirrorDisks.own) })}{mirrorDiskFailed ? ` ${t("smart-mirror-same-risk")}` : ""}</span>
    </label>
  {/if}
{/snippet}
{#snippet mirrorText(fm: FastMirrorStatus)}
  {#if fm.olderCopy}
    <strong>{t(fm.olderCopy.certain ? "smart-older-title" : "smart-older-title-maybe", olderFolder(i, fm))}</strong>
    <div>{t(fm.olderCopy.certain ? "smart-older-body" : "smart-older-body-maybe", olderFolder(i, fm))}</div>
  {:else if fm.refusing?.length}
    {@const disks = namesOf((i?.members ?? []).filter((m) => fm.refusing?.includes(m.records_guid)))}
    <strong>{t("smart-refuses-title", { folder: onlyCopy(fm).folder })}</strong>
    <div>{t("smart-refuses-body", { disks })}</div>
  {:else if fm.savesOn}
    <strong>{t(`smart-one-${onlyCopy(fm).kind}-title`, onlyCopy(fm))}</strong>
    <div>{t(`smart-one-${onlyCopy(fm).kind}-body`, onlyCopy(fm))}</div>
  {:else}
    <strong>{t("ui-smart-pool-fast-mirror")} {t(fm.mounted ? "smart-mirror-degraded" : "smart-mirror-offline")} {t("ui-smart-pool-0-failures-tolerated")}</strong>
  {/if}
  {#if fm.warning && !fm.olderCopy && !fm.newerConnected && !fm.savesOn && !fm.refusing?.length}<div>{fm.warning}</div>{/if}
{/snippet}
{#snippet useAgain()}
  <Button size="md" variant="primary" disabled={!enabled || layoutSubmitting} onclick={askAgain}>{t("smart-use-disk-again")}</Button>
{/snippet}
{#snippet replaceSide(fm: FastMirrorStatus, primary = false)}
  {@const side = fm.missingSide as MirrorSide}
  <Button size="md" variant={primary ? "primary" : undefined} disabled={!enabled || layoutSubmitting} onclick={() => startMirrorRebuild(fm, side)}>
    {t(fm.rebuildInPlace && !fm.slowDisk && !fm.stopped?.length ? "smart-mirror-rebuild" : "ui-smart-pool-replace")} {side.toUpperCase()} {t("ui-smart-pool-side")}{joined.length > 1 ? ` · ${onlyCopy(fm).folder}` : ""}
  </Button>
{/snippet}
{#snippet oneSideAction(fm: FastMirrorStatus)}
  {#if fm.savesOn}
    <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => void saveOnOneSide(fm, false)}>{t("smart-one-stop")}{joined.length > 1 ? ` · ${onlyCopy(fm).folder}` : ""}</Button>
  {:else if fm.mounted && !fm.olderCopy}
    <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => askOneSide(fm)}>{t(`smart-one-${onlyCopy(fm).kind}`)}{joined.length > 1 ? ` · ${onlyCopy(fm).folder}` : ""}</Button>
  {/if}
{/snippet}
{#if oneSide}
  {@const fm = oneSide}
  {@const copy = onlyCopy(fm)}
  <Dialog bind:open={oneSideOpen} title={t(`smart-one-${copy.kind}-confirm`, copy)}>
    <p>{t(`smart-one-${copy.kind}-confirm-body`, copy)}</p>
    <p>{t("smart-one-confirm-rebuild", copy)}</p>
    <p>{t("smart-one-confirm-older")}</p>
    <div class="confirm-fields">
      <TextField label={t("smart-one-type", { name: String(name) })} bind:value={oneSideName} autocomplete="off" />
      <TextField label={t("server-password")} type="password" bind:value={oneSidePassword} autocomplete="current-password" error={oneSideError} />
    </div>
    {#snippet actions()}
      <Button autofocus onclick={() => (oneSideOpen = false)}>{t("cancel")}</Button>
      <Button
        variant="destructive"
        disabled={layoutSubmitting || oneSideName !== String(name) || !oneSidePassword}
        onclick={() => void saveOnOneSide(fm, true)}
      >{t(`smart-one-${copy.kind}`)}</Button>
    {/snippet}
  </Dialog>
{/if}
{#snippet returnedDisk(fm: FastMirrorStatus)}
  <strong>{t(fm.newerCopy?.certain ? "smart-newer-back" : "smart-newer-back-maybe", newerText(fm))}</strong>
  <div>{t(fm.newerCopy?.copied ? "smart-newer-copied" : "smart-newer-back-body", newerText(fm))}</div>
  {#each retained.filter((f) => f.area === fm.fsUuid) as f (f.id)}
    <div>{t("smart-newer-deleted", { folder: f.name })}</div>
  {/each}
{/snippet}
{#snippet returnedActions(fm: FastMirrorStatus)}
  {#if !fm.newerCopy?.copied}
    <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => void handleNewerFiles(fm, "copy-newer-files")}>{t("smart-newer-copy")}</Button>
  {/if}
  <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => { newerMirror = fm; newerOpen = true; }}>{t("smart-newer-release")}</Button>
{/snippet}
{#if pool.leaveDisk}
  {@const { name, mirror, vms, apps } = pool.leaveDisk}
  <Dialog bind:open={leaveOpen} title={t("smart-leave-confirm", { disk: name })}>
    <p>{t(mirror ? "smart-leave-effect-mirror" : "smart-leave-effect")}</p>
    <p>{t("smart-leave-risk")}</p>
    {#if vms.length + apps.length}<p>{t("smart-leave-stops", { names: [...vms, ...apps].join(", ") })}</p>{/if}
    {#snippet actions()}
      <Button autofocus onclick={() => (leaveOpen = false)}>{t("cancel")}</Button>
      <Button
        variant="destructive"
        onclick={() => {
          leaveOpen = false;
          void leaveDisk();
        }}
      >{t("smart-leave")}</Button>
    {/snippet}
  </Dialog>
{/if}
{#if newerMirror}
  {@const mirror = newerMirror}
  <Dialog bind:open={newerOpen} title={t("smart-newer-release-confirm", newerText(mirror))}>
    <p>{t(mirror.newerCopy?.copied ? "smart-newer-release-copied" : mirror.newerCopy?.certain ? "smart-newer-release-body" : "smart-newer-release-body-maybe", newerText(mirror))}</p>
    <p>{t("smart-newer-release-effect")}</p>
    {#snippet actions()}
      <Button autofocus onclick={() => (newerOpen = false)}>{t("cancel")}</Button>
      <Button
        variant="destructive"
        onclick={() => {
          newerOpen = false;
          void handleNewerFiles(mirror, "release-newer-files");
        }}
      >{t("smart-newer-release")}</Button>
    {/snippet}
  </Dialog>
{/if}
<Question
  bind:open={stopGrowOpen}
  icon="hard-drive"
  title={t(i?.creating ? "smart-create-stop-title" : "smart-expand-stop-title")}
  text={t(i?.creating ? "smart-create-stop-text" : "smart-expand-stop-text")}
  confirm={t(i?.creating ? "smart-create-stop" : "smart-expand-stop")}
  onconfirm={() => {
    stopGrowOpen = false;
    void controlJob("stop-growing");
  }}
/>
<Question
  bind:open={againOpen}
  icon="hard-drive"
  title={t("smart-use-disk-again")}
  text={t("smart-again-text", { disk: everyDisk.filter((m) => m.disk.id === againDisk?.id).map((m) => label(m.disk))[0] ?? "", size: bytes(againDisk?.sizeBytes ?? 0) })}
  confirm={t("smart-again-confirm")}
  destructive
  busy={layoutSubmitting}
  error={againError}
  onconfirm={() => void takeAgain()}
>
  {#if pool.repair?.offline?.length}<p>{t("smart-repair-offline", { folders: pool.repair.offline.join(", ") })}</p>{/if}
  {#if pool.repair?.mayClose?.length}<p>{t("smart-repair-may-close", { folders: pool.repair.mayClose.join(", ") })}</p>{/if}
  {#if pool.needsDiskKey}<TextField label={t("pool-key-or-passphrase")} type="password" autocomplete="off" bind:value={againKey} />{/if}
</Question>
{#if olderMirror}
  {@const mirror = olderMirror}
  <Dialog bind:open={olderOpen} title={t("smart-older-confirm", olderFolder(i, mirror))}>
    <p>{t(mirror.olderCopy?.certain ? "smart-older-confirm-body" : "smart-older-confirm-body-maybe", olderFolder(i, mirror))}</p>
    <p>{t("smart-older-confirm-effect")}</p>
    {#snippet actions()}
      <Button autofocus onclick={() => (olderOpen = false)}>{t("cancel")}</Button>
      <Button
        variant="destructive"
        onclick={() => {
          olderOpen = false;
          void openOlderCopy(mirror);
        }}
      >{t("smart-older-open")}</Button>
    {/snippet}
  </Dialog>
{/if}
<ChangeDialog
  bind:open={discardingCache}
  title={t("smart-cache-discard-title")}
  confirm={t("smart-cache-discard")}
  destructive
  done={t("smart-cache-discard-done")}
  request={() => ({
    operation: "smart-fast-discard",
    params: { pool: pool.pool, homeId: lostCache, discard: "Discard cached files" },
  })}
  ondone={() => void refresh(true)}
/>
<ChangeDialog
  bind:open={removingLost}
  title={t("smart-lost-remove-title", { folders: removing.folders })}
  confirm={t("smart-lost-remove")}
  destructive
  warning={t(removing.copied ? "smart-lost-copied" : "smart-lost-not-copied", { folders: removing.folders }) + " " + t("smart-lost-remove-warning", { folders: removing.folders, disks: removing.disks }) + (removedWithFolder ? " " + t("smart-lost-retained", { folders: removedWithFolder }) : "")}
  done={t("smart-lost-remove-done")}
  request={() => ({
    operation: "smart-fast-discard",
    params: { pool: pool.pool, area: removing.area, discard: "Remove lost folder" },
  })}
  ondone={() => void refresh(true)}
/>
{#snippet poolNotices()}
    {#if i?.activeIntentJob}
      <div class="intent-progress" role="status">
        <Icon name="info" size={16} />
        <div>
          <strong>{t(jobKindKey(i.activeIntentJob.kind))}</strong>
          <span>{i.activeIntentJob.progress}</span>
        </div>
      </div>
    {/if}
    {#if i?.creating}
      <div class="callout info">
        <Icon name="hard-drive" size={16} />
        <div class="callout-body">
          <strong>
            {t("smart-creating", { folder: i.creating.name ?? pool.name ?? "", percent: i.creating.percent })}
          </strong>
          <span>{t("smart-creating-help")}</span>
        </div>
        {#if i.creating.canStop}
          <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => (stopGrowOpen = true)}>{t("smart-create-stop")}</Button>
        {/if}
      </div>
    {/if}
    {@render newDisks()}
    {@render firstPasses()}
    {@render pendingGrowth()}
    {#if i?.activeExpandJob}
      <div class="callout" class:warning={!!lostDuringGrowth.length} class:info={!lostDuringGrowth.length}>
        <Icon name="hard-drive" size={16} />
        <div class="callout-body">
          <strong>
            {lostDuringGrowth.length ? t("smart-disk-missing") : t("smart-expanding", { percent: i.activeExpandJob.percent })}
          </strong>
          <span>
            {growthHint}
          </span>
        </div>
        {#if ["provisioning", "arrayCreating"].includes(i.activeExpandJob.phase)}
          <Button size="md" disabled={!enabled || layoutSubmitting} onclick={() => (stopGrowOpen = true)}>{t("smart-expand-stop")}</Button>
        {/if}
      </div>
    {/if}
    {#each recoveryBanners as b}
      <div class="warning" class:danger-banner={b.tone === "danger"}>
        <Icon name="triangle-alert" size={18} />
        <div>
          <strong>{b.title}</strong>
          <span>{b.body}</span>
          {#if b.affectedFolders?.length}
            <div class="banner-meta">{t("ui-smart-pool-affected-folders")} {b.affectedFolders.join(", ")}</div>
          {/if}
          {#if b.detail}
            <details class="banner-detail">
              <summary>{t("ui-smart-pool-technical-details")}</summary>
              <span>{b.detail}</span>
            </details>
          {/if}
        </div>
        {#if b.actionLabel}
          <button class="recovery" aria-label={b.actionLabel + " " + b.title} disabled={layoutSubmitting} onclick={() => handleBannerAction(b)}>
            {b.actionLabel}
          </button>
        {/if}
      </div>
    {/each}
    {#each returned as fm (fm.homeId)}
      <div class="warning">
        <Icon name="hard-drive" size={18} />
        <div>{@render returnedDisk(fm)}</div>
        {@render returnedActions(fm)}
      </div>
    {/each}
    {#each (i?.fastMirrorStatus ?? []).filter((fm) => (fm.degraded || (!fm.mounted && !fm.rereading)) && !fm.newDisk) as fm (fm.homeId)}
      <div class="warning">
        <Icon name="triangle-alert" size={18} />
        <div>
          {@render mirrorText(fm)}
        </div>
        {#if !fm.refusing?.length && fm.nextAction === "replace-side" && (fm.missingSide === "ssd" || fm.missingSide === "hdd")}
          {@const side = fm.missingSide}
          {@render oneSideAction(fm)}
          {@const replaceLabel = t(fm.rebuildInPlace && !fm.slowDisk && !fm.stopped?.length ? "smart-mirror-rebuild" : "ui-smart-pool-replace") + " " + side.toUpperCase() + " " + t("ui-smart-pool-side")}
          <button class="recovery" aria-label={replaceLabel + " " + (onlyCopy(fm).folder || fm.homeId)} disabled={!enabled || layoutSubmitting} onclick={() => startMirrorRebuild(fm, side)}>
            {replaceLabel}
          </button>
        {:else if fm.nextAction === "open-older"}
          <button class="recovery" aria-label={t("smart-older-open") + " " + (onlyCopy(fm).folder || fm.homeId)} disabled={!enabled || layoutSubmitting} onclick={() => { olderMirror = fm; olderOpen = true; }}>
            {t("smart-older-open")}
          </button>
        {:else if fm.nextAction === "choose-copy"}
          {#each fm.keepSides ?? [] as keep (keep)}
            {@const keepLabel = fm.losesNewer ? t("smart-older-open") : t("smart-mirror-keep", { side: keep.toUpperCase() })}
            <button class="recovery" aria-label={keepLabel + " " + (onlyCopy(fm).folder || fm.homeId) + (fm.losesNewer ? " " + keep.toUpperCase() : "")} disabled={!enabled || layoutSubmitting} onclick={() => startMirrorRebuild({ ...fm, rebuildInPlace: true }, keep === "ssd" ? "hdd" : "ssd")}>
              {keepLabel}
            </button>
          {/each}
        {/if}
      </div>
    {/each}
    {#each i?.cacheStatus?.filter((c) => panel !== "folder" || i?.cacheAttachments?.some((a) => a.homeId === c.homeId && a.originUuid === folder?.area)) ?? [] as ca (ca.homeId)}
      {#if ca.degraded || ca.bypassed || ca.fenced || ca.readErrorSsds}
        <div class="warning">
          <Icon name="triangle-alert" size={18} />
          <div>
            <strong>
              {t("ui-smart-pool-ssd-cache")} {ca.fenced ? t("ui-smart-pool-fenced-offline") : ca.bypassed ? t("ui-smart-pool-bypassed-write-through") : t("smart-cache-degraded")}.
            </strong>
            {#if cacheWarning(ca)}<div>{cacheWarning(ca)}</div>{/if}
            {#if ca.failed}<div>{t("smart-cache-restart")}</div>{/if}
          </div>
          {#if !ca.fenced}
            <button class="recovery" aria-label={t("ui-smart-pool-detach-ssd-cache") + " " + cacheTarget(ca.homeId)} disabled={layoutSubmitting} onclick={() => detachSsdCache(ca)}>
              {t("ui-smart-pool-detach-ssd-cache")}
            </button>
          {:else if ca.nextAction === "discard-cache"}
            <button class="recovery" aria-label={t("smart-cache-discard") + " " + cacheTarget(ca.homeId)} disabled={!enabled || layoutSubmitting} onclick={() => discardCache(ca)}>
              {t("smart-cache-discard")}
            </button>
          {/if}
        </div>
      {:else if panel !== "newFolder" && panel !== "changeLayout"}
        <div class="info">
          <Icon name="zap" size={18} />
          <div>
            <strong>
              {t("ui-smart-pool-ssd-cache-active")}{ca.mode === "writeBack" ? t("ui-smart-pool-write-back") : t("ui-smart-pool-write-through")}).
            </strong>
            {@render cacheControls(ca.homeId)}
            <div>{t("ui-smart-pool-mounted-and-healthy")}{ca.nrDirty != null ? ` · ${t("smart-dirty-blocks", { count: ca.nrDirty })}` : ""}.</div>
          </div>
          <button class="recovery" aria-label={t("ui-smart-pool-detach-ssd-cache") + " " + cacheTarget(ca.homeId)} disabled={layoutSubmitting} onclick={() => detachSsdCache(ca)}>
            {t("ui-smart-pool-detach-ssd-cache")}
          </button>
        </div>
      {/if}
    {/each}
    {#if blocked && !lostOnly && !(swapping(pool) && panel === "folder") && !(panel === "folder" && folder?.recovery)}<p class="notice">{t("ui-smart-pool-changes-are-blocked-for")} {name}. {setAside ? blockTitle.text : r.reason}</p>{/if}
{/snippet}
{#if open && panel === "newFolder" && i}
  {#key panelSession}
    <LayoutBuilder
      mode="create"
      bind:open={() => true, (to) => to || panel !== "newFolder" || (open = false)}
      poolId={pool.pool}
      bind:folderName={newFolderName}
      takenNames={folders.map((f) => f.name)}
      disks={diskInfos}
      budget={hostBudget}
      prereqError={createPrereqError}
      needsNewAllocation={(p, members) =>
        p.recipe.kind === "single" ||
        p.recipe.kind === "fastMirror" ||
        (p.recipe.kind === "parity" && !matchingReadyParitySet(members))}
      hasFastMirror={!!i.fastMirrors?.length}
      hasParity={i.paritySets?.some((s) => s.state === "ready")}
      submitting={layoutSubmitting}
      {message}
      {canCalibrate}
      onSubmit={submitLayout}
      onCancel={() => (open = false)}
      onCalibrate={calibratePoolDisks}
    >
      {#snippet notices()}<div class="stack">{@render poolNotices()}</div>{/snippet}
    </LayoutBuilder>
  {/key}
{/if}
<Dialog
  bind:open={() => panelOpen, (to) => panel === "newFolder" || (open = to)}
  wide
  actions={panel === "changeLayout" ? undefined : closeAction}
  title={(panel === "folder" ? folder?.name : panel === "changeLayout" && folder ? t("ui-smart-pool-change-layout-arg1", {arg1: String(folder.name)}) : titles[panel] ?? "") + (panel ? " · " : "") + name}
>
  <div class="stack">
    {#if panel !== "rescue"}{@render poolNotices()}{/if}
    {#if open && panel === "changeLayout" && i && folder}
      {#key panelSession}
      {@const curArea = i.areas.find((a) => a.id === folder.area)}
      {@const curBinding = i.bindings.find((b) => b.fs_uuid === folder.area)}
      <LayoutBuilder
        mode="change"
        poolId={pool.pool}
        folderId={folder.id}
        folderName={folder.name}
        disks={diskInfos}
        budget={hostBudget}
        prereqError={changePrereqError}
        submitting={layoutSubmitting}
        {message}
        {canCalibrate}
        currentFolder={{
          policy: {
            recipe:
              curArea?.preset === "superSafe"
                ? { kind: "copies", n: 3 }
                : curArea?.preset === "fast"
                  ? { kind: "stripe" }
                  : { kind: "copies", n: 2 },
            scope: { mode: "exact", members: curBinding?.legs ?? [] },
            media: "any",
            cache: null,
          },
          participatingMembers: curBinding?.legs ?? [],
          sharedWithSiblings: i.folders.filter((other) => other.area === folder.area && other.id !== folder.id).length > 0,
          usedBytes: null,
          smbEditingActive: Boolean(folder.editors?.length),
        }}
        onSubmit={submitLayout}
        onCancel={() => (open = false)}
        onCalibrate={calibratePoolDisks}
      />
      {/key}
    {:else if panel === "change" && changes}
      {#each ["add", ...(i?.paritySets?.some((s) => (s.policy?.recipe?.p ?? 1) === 1) ? ["expand"] : []), "area", "grow", "replace", "remove", ...(pool.fileCheck ? [] : ["scrub"]), "schedule", "audit", "destroy"] as kind}
        {#if i && (can || kind === "add" || kind === "destroy" || changeable(pool, kind))}
          {@const why = reason(kind)}<Row
            title={kind === "expand" ? t("smart-expand") : t(labels[kind])}
            subtitle={why || hints[kind]}
            icon={kind === "destroy" ? "trash-2" : "chevron-right"}
            onclick={why ? undefined : () => begin(kind)}
          />
        {/if}
      {/each}
      <p>
        {scheduleStatus}
        {#if pool.schedule?.lastCompleted}· {t("ui-smart-pool-last-completed")} {new Date(pool.schedule.lastCompleted * 1000).toLocaleString(dateLocale())}{/if}
        {#if pool.schedule?.failedAt}
          {t("ui-smart-pool-failed")} {new Date(pool.schedule.failedAt * 1000).toLocaleString(dateLocale())}{/if}
        {#if pool.schedule?.next}
          · {t("ui-smart-pool-next-due")} {new Date(pool.schedule.next * 1000).toLocaleString(dateLocale())}{/if}
      </p>
    {:else if panel === "folder" && folder}
      {@const layout = folderLayout(i, folder.area)}
      {@const folderLayoutLabel = t(layout.label)}
      {@const comparison = shut.includes(folder.name) && !pool.rebuild && !locked(pool) ? parityDiskStates(pool, folder.area) : []}
      {@const striped = i?.bindings?.find((b) => b.fs_uuid === folder.area)?.striped}
      {@const status = i?.areas.find((a) => a.id === folder.area)}
      {#if striped}
        {#each i?.missingPairs?.[folder.area] ?? [] as pair}
          <p>{t("smart-disk-missing")} · {plain(pair)}</p>
        {/each}
        {#if status?.readable && !status.writable && folder.publication?.length}
          <p>{t("ui-smart-pool-read-only")} · {t("smart-hold-copy")}</p>
        {/if}
      {/if}
      {#if folder.changingAccess}
        <p role="status">{t("smart-changing-access")}</p>
        {#if enabled && (can || folderWritable(pool,"share",folder.area))}<Row title={t(labels.share)} onclick={() => begin("share")} />{/if}
      {:else if layout.growing}
        <p>{folderLayoutLabel} · {t("smart-expand-closed")}</p>
      {:else}
      {#if layout.readable}{@render attachCache(folder.area)}{/if}
      <p>{folderLayoutLabel} · {folder.snapshots} {t("ui-smart-pool-snapshots")} {layout.readable ? t("ui-smart-pool-readable") : t("ui-smart-pool-unavailable")}</p>
      <p>
        {pool.audit?.folders?.[folder.id]
          ? pool.audit.folders[folder.id].uncheckedFiles + " "+t("ui-smart-pool-files-outside-protection-checks")
          : i?.scrubVerified && !folder.retired ? fileStatus : t("ui-smart-pool-file-coverage-not-checked")}
      </p>

      <p>
        {folder.publication?.length
          ? folder.editors?.length
            ? t("ui-smart-pool-shared-with")+" " + folder.publication.join(", ") + " "+t("ui-smart-pool-can-edit")+" " + folder.editors.join(", ")
            : t("ui-smart-pool-published-read-only-for")+" " + folder.publication.join(", ")
          : folder.publication
            ? t("ui-smart-pool-not-shared")
            : t("ui-smart-pool-sharing-unknown")}
      </p>
      {#if comparison.length}
        {@const missing = comparison.filter(m => m.status === "missing" && m.disk).map(m => label(m.disk!))}
        <div class="stack">
          {#if offReason}<p role="status">{t("ui-pools-busy-hint")}</p>{/if}
          {#each comparison as member (member.guid)}
            <div class="kv">
              <strong>{member.disk ? label(member.disk) : t("ui-smart-pool-unknown")}</strong>
              <span>{t("smart-parity-disk-" + member.status)}</span>
            </div>
          {/each}
          {#if missing.length}<p>{t("smart-parity-reconnect", { disks: missing.join(", ") })}</p>{/if}
          {#if pool.decision?.apart && action === "adjudicate"}
            <Button disabled={!enabled || layoutSubmitting} onclick={() => begin("adjudicate")}>{t("smart-bring-together")}</Button>
          {:else if !pool.reopens && !opening(pool) && pool.decision && comparison.some(m => m.status !== "current")}
            <p>{t("smart-parity-keep")}</p>
          {/if}
          <Button disabled={checkingDisks} onclick={checkDisks}>{t("ui-smart-pool-check-again")}</Button>
        </div>
      {:else if !folder.editors?.length && folder.editingHold}
        <p>{holdMessage(folder, i, t, pool)}</p>
      {/if}
      {#if folder.survivor && !folder.editingHold}<p>{holdMessage(folder, i, t, pool)}</p>{/if}
      {#if folder.unreplayed}<p>{t("smart-survivor-log")}</p>{/if}
      {#if folder.recovery?.key === "locked"}
        <Button variant="primary" size="md" disabled={!enabled} onclick={() => { open = false; unlockOpen = true; }}>{t("pool-unlock")}</Button>
      {:else if folder.recovery?.connected && !folder.recovery.key}
        {#if folder.recovery.copy || copyingFolder === folder.id}
          {@const copy = folder.recovery.copy || copyId}
          <p role="status">{t("step-copying-folder")}</p>
          {#if copy}<Button size="md" onclick={() => void cancelFolderCopy(copy)}>{t("smart-return-cancel")}</Button>{/if}
        {:else if destinations.length}
          <div class="copy-destination">
            <span>{t("smart-return-to")}</span>
            <Select
              label={t("smart-return-to")}
              value={chosen.id}
              options={destinations.map((dest) => ({
                value: dest.id,
                label: dest.name + " · " + t("smart-return-free", { space: bytes(dest.free) }),
              }))}
              onchange={(id) => (destination = id)}
            />
          </div>
          <p>{t("smart-return-private")}</p>
          <Button variant="primary" size="md" disabled={!enabled || !!copyingFolder} onclick={() => folder && void copyFromDisk(folder.id)}>{t("smart-return-copy")}</Button>
        {:else}
          <p>{t("smart-return-empty")}</p>
        {/if}
      {/if}
      {#if folder.full && !folder.retainedUntil}
        <p>{t("error-folder-full")}</p>
      {/if}
      {#if newer}
        <p>{t(newer.certain ? "smart-newer-kept" : "smart-newer-kept-maybe", { date: new Date(newer.opened * 1000).toLocaleDateString(dateLocale()), disks: namesOf(newer.disks) })}</p>
      {/if}
      {#if (can || (changes && !i?.degradedHomes?.includes(folder.area))) && !folder.retainedUntil && folder.history?.length}
        <SmartSnapshots pool={pool.pool} {folder} onchanged={() => void refresh(true)} />
      {/if}
      {#if can}
        {#if !folder.retainedUntil}
          <Row
            title={t("ui-smart-pool-change-layout")}
            subtitle={t("ui-smart-pool-add-or-remove-disks-or-switch")}
            icon="sliders-horizontal"
            onclick={() => show("changeLayout", folder.id)}
          />
        {/if}
      {/if}
      {#if enabled}
        {#each folder.retainedUntil ? (folder.retainedFrom ? ["retained", "accept"] : ["restore", "purge"]) : ["snapshot", "share", "move", "owners", "delete"] as kind}
          {#if (can || folderWritable(pool, kind, folder.area)) && (!["owners", "share"].includes(kind) || Array.isArray(folder.grants))}
            {@const why = reason(kind)}<Row
              title={t(labels[kind])}
              subtitle={why || hints[kind]}
              onclick={why ? undefined : () => begin(kind)}
            />
          {/if}
        {/each}
      {:else if !enabled}
        <p role="status">{offReason || `${t("ui-pools-busy")}. ${t("ui-pools-busy-hint")}`}</p>
      {/if}
      {/if}
    {:else if panel === "disks" && i}
      {#each [...i.members, ...i.retired] as m (m.records_guid)}
        <Row
          icon="hard-drive"
          title={label(m.disk) + " · " + bytes(m.disk.sizeBytes)}
          subtitle={[m.disk.serial, distinctId(m.disk)].filter(Boolean).join(" · ")}
          detail={i.retired.includes(m)
            ? missing.includes(m) && !returnedFolders.has(m.records_guid)
              ? t("ui-smart-pool-missing-2")
              : t("ui-smart-pool-retired-data-may-remain")
            : i.bindings
                .filter((a) => a.legs.includes(m.records_guid))
                .map((a) => t("smart-" + a.preset))
                .join(", ") || (holdsFiles(i, m.records_guid) ? t("ui-smart-pool-in-use") : t("ui-smart-pool-unused-in") + " " + name)}
        />
      {/each}
    {:else if panel === "rescue"}
      <div class="steps">
        {@render statusRows()}
        {#if blocked}<Row icon="info" title={plain(r.reason)} subtitle={plain(r.prerequisite)} />{/if}
        {#if !pool.fileCheck && action === "scrub"}{@render recoveryCheck()}{/if}
      </div>
      <details>
        <summary>{t("recovery-offline")}</summary>
        <p>{t("ui-smart-pool-take-the-pool-offline-use-the")}</p>
        {#if i}
          <Button onclick={() => downloadKit()}>{t("ui-smart-pool-download-recovery-kit")}</Button>
          <p>{t("smart-kit-hint")}</p>
        {/if}
      </details>
    {/if}
    {#if message && !(i && (panel === "newFolder" || (panel === "changeLayout" && folder)))}<p role="status">{message}</p>{/if}
  </div>
</Dialog>
{#snippet closeAction()}
  <Button autofocus onclick={() => (open = false)}>{t("ui-smart-pool-close")}</Button>
{/snippet}

<UnlockDialog
  bind:open={unlockOpen}
  title={t("pool-unlock-title", { name })}
  body={t("pool-unlock-encrypted-body")}
  confirm={t("pool-unlock-confirm")}
  label={t("boot-recovery-key")}
  hint=""
  unlock={(secret) => api.unlockSmartPool(pool.pool, secret.trim())}
  ondone={onunlocked}
/>
<ParityMaintenanceDialog
  bind:open={maintOpen}
  poolName={name}
  paritySet={maintSet}
  onCaptureEvidence={captureParityEvidence}
  onRebuildAndVerify={rebuildAndVerifyParity}
/>

<style>
  .steps :global(.icon) { color: var(--enz-text-muted); }
  .steps .done :global(.icon) { color: var(--enz-tone-success-fg); }
  .smart {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-7);
    min-width: 0;
  }
  .insp-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-5);
    flex-wrap: wrap;
  }
  .insp-title-row {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
    min-width: 0;
  }
  .insp-title-row h2 {
    margin: 0;
    font-size: var(--enz-text-large-title);
    font-weight: var(--enz-weight-extrabold);
    letter-spacing: -0.02em;
  }
  .insp-actions {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
  }

  .status-pill-btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 24px;
    padding: 0 10px;
    border-radius: var(--enz-radius-full);
    border: 1px solid transparent;
    font: inherit;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-semibold);
    cursor: pointer;
    white-space: nowrap;
    transition: filter var(--enz-motion-fast) ease, border-color var(--enz-motion-fast) ease;
  }
  .status-pill-btn.warning {
    background: var(--enz-warning-soft);
    color: var(--enz-tone-warning-fg);
    border-color: color-mix(in srgb, var(--enz-warning) 30%, transparent);
  }
  .status-pill-btn.accent {
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
    border-color: color-mix(in srgb, var(--enz-accent) 28%, transparent);
  }
  .status-pill-btn:hover { filter: brightness(0.96); }
  .pill-dot {
    width: 6px;
    height: 6px;
    border-radius: var(--enz-radius-full);
    background: currentColor;
    flex: none;
  }

  .tabs {
    flex: none;
    display: flex;
    align-items: center;
    gap: var(--enz-space-7);
    border-bottom: 1px solid var(--enz-border);
    overflow-x: auto;
    scrollbar-width: none;
  }
  .tabs::-webkit-scrollbar { display: none; }
  .tabs button {
    position: relative;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 8px 2px 10px;
    border: 0;
    background: transparent;
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-medium);
    white-space: nowrap;
    cursor: pointer;
  }
  .tabs button:hover { color: var(--enz-text); }
  .tabs button.active {
    color: var(--enz-accent);
    font-weight: var(--enz-weight-semibold);
  }
  .tabs button.active::after {
    content: "";
    position: absolute;
    left: 0;
    right: 0;
    bottom: -1px;
    height: 2px;
    background: var(--enz-accent);
    border-radius: 2px 2px 0 0;
  }
  .tab-count {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 18px;
    height: 18px;
    padding: 0 5px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-surface-alt);
    color: var(--enz-text-muted);
    font-size: 11px;
    font-weight: var(--enz-weight-semibold);
  }

  .card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: 14px;
    padding: var(--enz-space-7) var(--enz-space-8);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
  }
  .card h3 { margin: 0; font-size: 14px; font-weight: var(--enz-weight-bold); }
  .card-head-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    flex-wrap: wrap;
  }
  .card-kicker {
    text-transform: uppercase;
    font-size: 11px;
    font-weight: var(--enz-weight-bold);
    letter-spacing: 0.04em;
    color: var(--enz-text-muted);
  }
  .kicker-badges { display: flex; align-items: center; gap: var(--enz-space-3); }
  .kicker-meta { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .btn-group { display: flex; align-items: center; gap: var(--enz-space-3); flex-wrap: wrap; }
  .sub-head { margin: var(--enz-space-4) 0 0; font-size: var(--enz-text-label); color: var(--enz-text-muted); font-weight: var(--enz-weight-semibold); }

  .metric-label { font-size: 11px; color: var(--enz-text-muted); }

  .rows-flush { display: flex; flex-direction: column; }
  .rows-flush :global(.row) { padding-inline: 0; }

  .kv-grid { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: var(--enz-space-4); }
  .kv {
    display: flex; flex-direction: column; gap: 3px;
    padding: var(--enz-space-4) var(--enz-space-5);
    border-radius: var(--enz-radius-lg);
    background: var(--enz-background);
    border: 1px solid color-mix(in srgb, var(--enz-border) 70%, transparent);
    min-width: 0;
  }
  .kv span { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .kv strong { font-size: var(--enz-text-body); font-weight: var(--enz-weight-semibold); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .mono { font-family: var(--enz-font-mono); font-size: 12px; }
  .muted { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); line-height: 1.45; }

  .callout {
    display: flex;
    align-items: flex-start;
    gap: var(--enz-space-4);
    padding: var(--enz-space-5) var(--enz-space-6);
    border-radius: var(--enz-radius-lg);
    font-size: var(--enz-text-footnote);
    line-height: 1.45;
  }
  .callout.info { background: var(--enz-accent-soft); color: var(--enz-accent-ink-on-soft); }
  .callout.warning { background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  .callout.danger { background: var(--enz-danger-soft); color: var(--enz-tone-error-fg); }
  .callout-body { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
  .held-actions { display: flex; gap: var(--enz-space-3); flex-wrap: wrap; }
  .callout-actions { display: flex; gap: var(--enz-space-3); flex-wrap: wrap; align-self: center; }

  .cache-item { display: flex; flex-direction: column; gap: var(--enz-space-3); padding-top: var(--enz-space-4); border-top: 1px solid var(--enz-border); }
  .cache-item:first-of-type { padding-top: 0; border-top: 0; }
  .cache-item-top { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-4); flex-wrap: wrap; }
  .cache-controls { margin-block: 0.25rem; }
  .cache-controls summary { cursor: pointer; font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .cache-swap { display: flex; flex-wrap: wrap; align-items: end; gap: 0.75rem; margin-block: 0.5rem; }
  .cache-swap label { display: grid; min-width: 0; gap: 0.35rem; font-size: var(--enz-text-label); }
  .cache-swap select { max-width: 100%; padding: 0.4rem; }

  .rebuild-dialog { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .rebuild-meter { display: flex; flex-direction: column; gap: var(--enz-space-3); }
  .rebuild-meter-head { display: flex; align-items: baseline; justify-content: space-between; gap: var(--enz-space-4); flex-wrap: wrap; font-variant-numeric: tabular-nums; }
  .rebuild-detail-box, .rebuild-spark-box {
    padding: var(--enz-space-4) var(--enz-space-5);
    border-radius: var(--enz-radius-lg);
    background: var(--enz-background);
    border: 1px solid var(--enz-border);
    display: flex; flex-direction: column; gap: 6px;
  }
  .rebuild-detail-box p { margin: 0; font-size: var(--enz-text-footnote); line-height: 1.45; }

  .intent-progress {
    display: flex; align-items: center; gap: 10px;
    padding: 12px 14px; border-radius: 10px;
    background: var(--enz-accent-soft); color: var(--enz-text);
    font-size: var(--enz-text-footnote);
  }
  .intent-progress strong { display: block; }
  .copy-destination { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-3); flex-wrap: wrap; }
  .copy-destination :global(.select), .copy-destination :global(select) { max-width: 100%; min-width: 0; }
  .stack, fieldset { display: flex; flex-direction: column; gap: 12px; min-width: 0; overflow-wrap: anywhere; }
  .confirm-fields { display: flex; flex-direction: column; gap: var(--enz-space-6); }
  .stack p { margin: 0; color: var(--enz-text-muted); line-height: 1.55; }
  .stack .warning, .stack .notice { padding: 14px; margin: 4px 0; border-radius: 10px; background: var(--enz-warning-soft); color: var(--enz-text); line-height: 1.55; display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .stack .warning.danger-banner { background: var(--enz-danger-soft); border-left: 3px solid var(--enz-danger); }
  .banner-meta { font-size: var(--enz-text-footnote); font-weight: 500; }
  .banner-detail { margin-top: 4px; font-size: var(--enz-text-footnote); }
  .banner-detail summary { cursor: pointer; color: var(--enz-text-muted); }
  .stack .warning div { flex: 1 1 240px; }
  .stack .warning strong { display: block; }
  .recovery {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border-strong);
    color: var(--enz-text);
    font: inherit;
    font-weight: 600;
    padding: 6px 12px;
    border-radius: 24px;
    cursor: pointer;
  }
  fieldset { border: 1px solid var(--enz-border); border-radius: 10px; padding: 12px; }
  .mirror-disks label { display: flex; gap: var(--enz-space-3); align-items: baseline; }
  .mirror-disks p { margin: 0; }
  label { display: flex; gap: 8px; align-items: center; }

  .parity-tier-item { display: flex; justify-content: space-between; gap: 12px; align-items: center; }

  @media (max-width: 640px) {
    .kv-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); }
    .card { padding: var(--enz-space-6); }
  }
  .findings {
    max-height: 40vh;
    overflow: auto;
    user-select: text;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
</style>
