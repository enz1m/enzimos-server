<script lang="ts">
  import { tick } from "svelte";
  import { api } from "../../lib/api/client";
  import type { PresetCapacity } from "../../lib/api/generated/PresetCapacity";
  import type { SmartArea } from "../../lib/api/generated/SmartArea";
  import type { StorageDisk } from "../../lib/api/generated/StorageDisk";
  import { Badge, Button, Dialog, Row, Section, Icon } from "../../lib/ui";
  import { bytes } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import SmartFolder from "./SmartFolder.svelte";
  import LayoutBuilder from "../../lib/storage/LayoutBuilder.svelte";
  import ParityMaintenanceDialog from "../../lib/storage/ParityMaintenanceDialog.svelte";
  import {
    buildRecoveryBanners,
    formatJobKind,
    type DiskInfo,
    type HostBudgetSummary,
    type LayoutPolicySpec,
    type LayoutPreviewResult,
    type ParitySetStatus,
  } from "../../lib/storage/layout";
  import {
    sourceRefusal,
    actionLabel,
    ensure,
    labels,
    nameOf,
    ready,
    renewalMessage,
    same,
    writable,
    type Draft,
    type Pool,
    type Revision,
  } from "../../lib/storage/smart";
  let {
    pool,
    storageDisks = [],
    hostBudget = null,
    enabled,
    change,
    refresh,
  }: {
    pool: Pool;
    storageDisks?: StorageDisk[];
    hostBudget?: HostBudgetSummary | null;
    enabled: boolean;
    change: (d: Draft) => void;
    refresh: (check: boolean) => Promise<boolean>;
  } = $props();
  const id = $props.id();
  const i = $derived(pool.inventory),
    name = $derived(nameOf(pool)),
    r = $derived(pool.recovery);
  const can = $derived(enabled && writable(pool));
  const blocked = $derived(!writable(pool));
  const action = $derived(r.action === "adjudicate" && !ready(pool) ? "inspect" : r.action);
  const folders = $derived(i?.folders.filter((f) => !f.retainedUntil) ?? []);
  const readable = $derived(folders.filter((f) => i?.areas.find((a) => a.id === f.area)?.readable || i?.fastMirrorStatus?.some(m => m.fsUuid === f.area && m.mounted)).map((f) => f.name));
  const missing = $derived(i?.retired.filter((m) => i?.bindings.some((a) => a.legs.includes(m.records_guid))) ?? []);
  let panel = $state(""),
    open = $state(false),
    selected = $state(""),
    lost = $state<string[]>([]);
  let message = $state(""),
    forecast = $state<{ profileAfterLoss: SmartArea; folders: string[] }[]>([]);
  let capacity = $state<
    { capacity: PresetCapacity; writableEstimateKnown: boolean; witness?: { member: string; extents: number }[] }[]
  >([]);
  let heading = $state<HTMLElement>();
  let region = $state<HTMLElement>();
  const folder = $derived(i?.folders.find((f) => f.id === selected));
  const level = $derived(i?.areas.find((a) => a.id === selected));
  const titles: Record<string, string> = {
    folder: t("ui-smart-pool-folder"),
    newFolder: t("ui-smart-pool-new-folder"),
    changeLayout: t("ui-smart-pool-change-layout"),
    space: t("ui-smart-pool-space-and-protection"),
    change: t("ui-smart-pool-change-pool"),
    rescue: t("ui-smart-pool-check-recovery"),
    disks: t("ui-smart-pool-pool-disks"),
  };
  let newFolderName = $state("");
  let maintOpen = $state(false);
  let maintSet = $state<ParitySetStatus | null>(null);
  const recoveryBanners = $derived(
    buildRecoveryBanners({
      quarantinedReason: i?.quarantinedReason ?? null,
      parityQuarantinedReason: i?.parityQuarantinedReason ?? null,
      paritySets: i?.paritySetStatus ?? [],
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
  ): Promise<Record<string, unknown> | null> {
    const planned = await api.plan(operation, params);
    if (!planned?.id || !planned?.planSha256) {
      throw new Error(t("ui-smart-pool-server-did-not-return-a-valid-operation"));
    }
    const opId = planned.id;
    onProgress?.(t("ui-smart-pool-queued-operation-arg1", {arg1: String(opId.slice(0, 8))}));
    let op = await api.submit(opId, planned.planSha256);
    const deadline = Date.now() + 180_000;
    while (
      op &&
      (op.state === "planned" || op.state === "queued" || op.state === "running") &&
      Date.now() < deadline
    ) {
      onProgress?.(
        op.state === "queued"
          ? t("ui-smart-pool-queued-operation-arg1", {arg1: String(opId.slice(0, 8))})
          : t("ui-smart-pool-still-running-arg1", {arg1: String(op.progress || opId.slice(0, 8))}),
      );
      await new Promise((res) => setTimeout(res, 450));
      op = await api.operation(opId);
    }
    await refresh(true);
    if (!op) {
      throw new Error(t("ui-smart-pool-operation-arg1-status-is-unavailable-refresh-before", {arg1: String(opId.slice(0, 8))}));
    }
    if (op.state === "queued" || op.state === "running" || op.state === "planned") {
      throw new Error(
        t("ui-smart-pool-still-running-operation-arg1-wait-for-completion", {arg1: String(opId)}),
      );
    }
    if (op.state !== "completed") {
      if (operation === "smart-cache-replace" || params.action === "resume-cache-replace" || params.action === "abort-cache-replace") {
        const detail = (op.result as { detail?: unknown } | null)?.detail;
        if (typeof detail === "string" && detail) throw new Error(detail);
      }
      throw new Error(op.error || `${operation} ended in state '${op.state}' (operation ${opId}).`);
    }
    return op.result && typeof op.result === "object" ? (op.result as Record<string, unknown>) : null;
  }
  async function calibratePoolDisks() {
    if (!canCalibrate) {
      message = t("ui-smart-pool-disk-calibration-is-unavailable-while-the-pool");
      return;
    }
    message = t("ui-smart-pool-calibrating-pool-disks");
    try {
      const res = await runReviewedOp("smart-pool-calibrate-disks", { pool: pool.pool }, (msg) => (message = msg));
      if (!res || res.pool !== pool.pool || typeof res.calibrated !== "number") {
        throw new Error(t("ui-smart-pool-disk-calibration-did-not-return-a-valid"));
      }
      message = t("ui-smart-pool-disk-calibration-complete-arg1-disks-measured", {arg1: String(res.calibrated)});
      poolNotice = message;
    } catch (e) {
      message = e instanceof Error ? e.message : t("ui-smart-pool-disk-calibration-failed");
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
  async function handleBannerAction(b: { actionKind?: string; homeId?: string }) {
    if (b.actionKind === "maintenance" && b.homeId) {
      maintSet = (i?.paritySetStatus ?? []).find((ps) => ps.homeId === b.homeId) ?? null;
      maintOpen = Boolean(maintSet);
    } else if (b.actionKind === "scrub") {
      await begin("scrub");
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
    for (const ps of i.paritySets) {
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
  function createPrereqError(policy: LayoutPolicySpec, participatingMembers: string[]): string | null {
    if (policy.recipe.kind === "single" || policy.recipe.kind === "fastMirror") {
      return null;
    }
    if (policy.recipe.kind === "parity") {
      if (i?.parityQuarantinedReason) {
        return t("ui-smart-pool-distributed-parity-sets-on-this-pool-are");
      }
      const wantSet = new Set(participatingMembers);
      const blockedExisting = i?.paritySets?.find((ps) => {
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
    if (!matchingAreaId(policy, participatingMembers)) {
      return t("ui-smart-pool-no-existing-protection-area-matches-this-exact");
    }
    return null;
  }
  async function submitLayout(
    policy: LayoutPolicySpec,
    folderLabel: string,
    previewRes: LayoutPreviewResult,
    initialSizeBytes?: number | null,
  ) {
    if (layoutSubmitting) return;
    layoutSubmitting = true;
    message = "";
    try {
      if (panel === "newFolder") {
        const prereq = createPrereqError(policy, previewRes.participatingMembers);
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
              const err = e instanceof Error ? e.message : String(e);
              poolNotice = t("ui-smart-pool-created-unsafe-folder-arg1-but-ssd-cache", {arg1: String(folderLabel), arg2: String(err)});
              message = poolNotice;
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
          if (!existing && !initialSizeBytes) {
            message = t("ui-smart-pool-enter-an-initial-per-disk-size-to");
            return;
          }
          const res = await runReviewedOp(
            "smart-parity-folder-create",
            {
              pool: pool.pool,
              name: folderLabel,
              members: previewRes.participatingMembers,
              ...(existing ? {} : { memberBytes: initialSizeBytes }),
            },
            (msg) => (message = msg),
          );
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
              const err = e instanceof Error ? e.message : String(e);
              poolNotice = t("ui-smart-pool-created-distributed-parity-folder-arg1-but-ssd", {arg1: String(folderLabel), arg2: String(err)});
              message = poolNotice;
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
              ...(initialSizeBytes ? { sideBytes: initialSizeBytes } : {}),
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
        const areaId = matchingAreaId(policy, previewRes.participatingMembers)!;
        open = false;
        await tick();
        change({ kind: "folder", pool, folderName: folderLabel, area: areaId });
        return;
      }
      if (folder) {
        if (policy.recipe.kind === "copies" && previewRes.change?.mode === "online") {
          const res = await runReviewedOp(
            "smart-folder-device-change",
            {
              pool: pool.pool,
              folder: folder.id,
              members: previewRes.participatingMembers,
              targetCopies: policy.recipe.n,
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
      message = e instanceof Error ? e.message : t("ui-smart-pool-could-not-complete-layout-change");
    } finally {
      layoutSubmitting = false;
    }
  }
  let request = 0;
  const hints: Record<string, string> = {
    add: t("ui-smart-pool-enroll-a-spare-disk-without-increasing-usable"),
    grow: t("ui-smart-pool-increase-space-on-an-existing-protection-level"),
    replace: t("ui-smart-pool-move-data-from-a-member-to-an"),
  };
  function reason(kind: string) {
    if (!i) return t("ui-smart-pool-inventory-unavailable");
    if (kind === "add" && i.members.length >= 32) return t("ui-smart-pool-this-pool-already-has-32-disks");
    if (["replace", "remove"].includes(kind) && i.members.length === 1) return t("ui-smart-pool-this-is-the-last-disk");
    const used = (guid: string) => i!.bindings.some((a) => a.legs.includes(guid));
    if (kind === "remove" && i.members.every((m) => !m.disk.serial || sourceRefusal(kind, pool, m.records_guid)))
      return t("ui-smart-pool-no-disk-can-be-removed-while-maintaining");
    if (kind === "replace" && !i.members.some((m) => !used(m.records_guid))) return t("ui-smart-pool-add-a-spare-disk-first");
    if (
      ["replace", "remove"].includes(kind) &&
      !i.members.some((m) => m.disk.serial && (kind === "remove" || used(m.records_guid)))
    )
      return t("ui-smart-pool-a-source-disk-with-a-serial-number");
    if (kind === "snapshot" && (folder?.snapshots ?? 0) >= 256) return t("ui-smart-pool-the-limit-is-256-snapshots");
    if (kind === "move" && i.areas.length < 2) return t("ui-smart-pool-set-up-another-protection-level-first");
    return "";
  }
  function invalidatePreview() {
    request++;
    forecast = [];
    message = "";
  }
  $effect(() => {
    if (!open) invalidatePreview();
  });
  function show(which: string, target = "") {
    invalidatePreview();
    selected = target;
    panel = which;
    open = true;
    message = "";
    forecast = [];
    lost = [];
  }
  async function begin(kind: string) {
    if (kind === "inspect") {
      show("rescue");
      return;
    }
    const draft = { kind, pool, folder, area: level?.id };
    open = false;
    await tick();
    change(draft);
  }
  async function inspect(kind: "space" | "failure-preview" | "recovery-kit") {
    const seq = ++request,
      selection = [...lost],
      rev = pool.revision;
    message = t("ui-smart-pool-checking");
    try {
      const data = (await api.smartForecast(kind, {
        pool: pool.pool,
        ...(kind === "failure-preview" ? { lost: selection } : {}),
      })) as {
        revision: Revision;
        lost: string[];
        presets: typeof capacity;
        areas: typeof forecast;
        readOnly: boolean;
        schema: number;
      };
      if (!open || seq !== request || !same(pool.revision, rev)) return;
      ensure(rev && same(data.revision, rev));
      if (kind === "space") {
        ensure(Array.isArray(data.presets));
        capacity = data.presets;
      } else if (kind === "failure-preview") {
        ensure(same(selection, lost) && same(data.lost, selection) && Array.isArray(data.areas));
        forecast = data.areas;
      } else {
        ensure(data.readOnly && data.schema === 1);
        const a = document.createElement("a");
        a.href = URL.createObjectURL(new Blob([JSON.stringify(data, null, 2)], { type: "application/json" }));
        a.download = name + "-recovery.json";
        a.click();
        setTimeout(() => URL.revokeObjectURL(a.href), 5000);
      }
      message = "";
    } catch {
      if (seq === request) message = t("ui-smart-pool-the-current-pool-could-not-be-verified");
    }
  }
  async function replaceFastMirrorSide(fm: { homeId: string; missingSide?: string | null }) {
    if (!fm.missingSide || (fm.missingSide !== "ssd" && fm.missingSide !== "hdd")) return;
    const wantMedia = fm.missingSide;
    const candidate = diskInfos.find((d) => d.media === wantMedia);
    if (!candidate) {
      poolNotice = t("ui-smart-pool-no-replacement-arg1-disk-is-available-in", {arg1: String(wantMedia.toUpperCase()), arg2: String(name)});
      return;
    }
    try {
      await runReviewedOp("smart-fast-mirror-replace", {
        pool: pool.pool,
        homeId: fm.homeId,
        side: fm.missingSide,
        replacementMembers: [candidate.memberGuid],
      });
      poolNotice = t("ui-smart-pool-rebuilt-fast-mirror-arg1-side-on-arg2", {arg1: String(fm.missingSide.toUpperCase()), arg2: String(candidate.model)});
    } catch (e) {
      poolNotice = e instanceof Error ? e.message : String(e);
    }
  }
  const cacheDisks = $derived(new Set(i?.cacheAttachments?.flatMap((a) => a.cacheMembers)));
  let spares = $state<Record<string, string>>({});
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
      poolNotice = e instanceof Error ? e.message : String(e);
    } finally {
      layoutSubmitting = false;
    }
  }
  async function detachSsdCache(ca: { homeId: string }) {
    try {
      await runReviewedOp("smart-cache-detach", {
        pool: pool.pool,
        homeId: ca.homeId,
      });
      poolNotice = t("ui-smart-pool-drained-and-detached-ssd-cache-cleanly");
    } catch (e) {
      poolNotice = e instanceof Error ? e.message : String(e);
    }
  }
  const revision = $derived(pool.revision?.txid);
  $effect(() => {
    revision;
    request++;
    capacity = [];
    forecast = [];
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
  const tolerance = (a: SmartArea) =>
    a.preset === "fast"
      ? t("ui-smart-pool-no-protection")
      : !i?.scrubVerified || a.salvage === "unknown"
        ? t("ui-smart-pool-protection-hasn-t-been-checked")
        : a.redundancy + " more disk failure" + (a.redundancy === 1 ? "" : "s") + " tolerated";
  const estimate = (a: SmartArea) => {
    const entry = capacity.find((x) => x.capacity.preset === a.preset);
    return can && entry?.writableEstimateKnown
      ? bytes(entry.capacity.aggregateFreeBytes)
      : blocked
        ? t("ui-smart-pool-writes-blocked")
        : t("ui-smart-pool-unknown");
  };
</script>

{#snippet cacheControls(homeId: string)}
  {@const attachment = i?.cacheAttachments?.find((a) => a.homeId === homeId)}
  {#if attachment}
    {@const owners = folders.filter((f) => f.area === attachment.originUuid).map((f) => f.name)}
    <details class="cache-controls">
      <summary>{t("ui-smart-pool-replace-cache-ssd")} {owners.join(", ") || homeId}</summary>
      <p>{t("ui-smart-pool-access-pauses-while-the-cache-is")}</p>
      {#each attachment.cacheMembers as member (member)}
        {@const current = diskInfos.find((d) => d.memberGuid === member)}
        {@const candidates = diskInfos.filter((d) => d.media === "ssd" && !cacheDisks.has(d.memberGuid)
          && !i?.bindings.some((b) => b.fs_uuid === attachment.originUuid && b.legs.includes(d.memberGuid)))}
        <div class="cache-swap">
          <label>
            {t("ui-smart-pool-replace")} {current?.model} · {current?.serial || member}
            <select bind:value={spares[member]} disabled={!can || layoutSubmitting}>
              <option value="">{candidates.length ? t("ui-smart-pool-choose-an-ssd") : t("ui-smart-pool-add-another-ssd-to-the-pool")}</option>
              {#each candidates as d (d.memberGuid)}
                <option value={d.memberGuid}>{d.model} · {d.serial || d.memberGuid}</option>
              {/each}
            </select>
          </label>
          <button class="recovery" disabled={!can || layoutSubmitting || !candidates.some((d) => d.memberGuid === spares[member])}
            onclick={() => replaceCache(homeId, member)}>{t("ui-smart-pool-replace-ssd")}</button>
        </div>
      {/each}
    </details>
  {/if}
{/snippet}

<div class="smart" bind:this={region}>
  <header>
    <div>
      <h2 data-smart-pool={pool.pool} tabindex="-1" bind:this={heading}>{name}</h2>
      <span>
        {t("ui-smart-pool-smart-pool")}{#if i}
          · {i.members.length} {t("ui-smart-pool-connected")}{#if missing.length}
            · {missing.length} {t("ui-smart-pool-missing")}{/if}{/if}
      </span>
    </div>
    {#if !blocked}
      <div class="buttons">
        <Button disabled={!can} onclick={() => show("newFolder")} icon="plus">
          {t("ui-smart-pool-new-folder")}<span class="sr"> {t("ui-smart-pool-in")} {name}</span>
        </Button><Button disabled={!can} onclick={() => show("change")}>{t("ui-smart-pool-change-pool")}<span class="sr"> {name}</span></Button>
      </div>
    {:else}<Badge tone="warning">{i?.areas.some((a) => a.readable) ? t("ui-smart-pool-read-only") : t("ui-smart-pool-access-paused")}</Badge>{/if}
  </header>
  <Section>
    {#if poolNotice}
      <div class="intent-progress" role="status">
        <Icon name="check" size={16} />
        <div>
          <strong>{poolNotice}</strong>
        </div>
      </div>
    {/if}
    {#if i?.activeIntentJob}
      <div class="intent-progress" role="status">
        <Icon name="info" size={16} />
        <div>
          <strong>{formatJobKind(i.activeIntentJob.kind)}</strong>
          <span>{i.activeIntentJob.progress}</span>
        </div>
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
          <button class="recovery" onclick={() => handleBannerAction(b)}>
            {b.actionLabel}
          </button>
        {/if}
      </div>
    {/each}
    {#each (i?.fastMirrorStatus ?? []).filter((fm) => fm.degraded || !fm.mounted) as fm (fm.homeId)}
      <div class="warning">
        <Icon name="triangle-alert" size={18} />
        <div>
          <strong>{t("ui-smart-pool-fast-mirror")} {fm.mounted ? "degraded" : "offline"} {t("ui-smart-pool-0-failures-tolerated")}</strong>
          {#if fm.warning}<div>{fm.warning}</div>{/if}
        </div>
        {#if fm.nextAction === "replace-side" && (fm.missingSide === "ssd" || fm.missingSide === "hdd")}
          <button class="recovery" disabled={layoutSubmitting} onclick={() => replaceFastMirrorSide(fm)}>
            {t("ui-smart-pool-replace")} {fm.missingSide.toUpperCase()} {t("ui-smart-pool-side")}
          </button>
        {/if}
      </div>
    {/each}
    {#each i?.cacheStatus ?? [] as ca (ca.homeId)}
      {#if ca.degraded || ca.bypassed || ca.fenced}
        <div class="warning">
          <Icon name="triangle-alert" size={18} />
          <div>
            <strong>
              {t("ui-smart-pool-ssd-cache")} {ca.fenced ? t("ui-smart-pool-fenced-offline") : ca.bypassed ? t("ui-smart-pool-bypassed-write-through") : "degraded"}.
            </strong>
            {#if ca.warning}<div>{ca.warning}</div>{/if}
          </div>
          {#if !ca.fenced}
            <button class="recovery" disabled={layoutSubmitting} onclick={() => detachSsdCache(ca)}>
              {t("ui-smart-pool-detach-ssd-cache")}
            </button>
          {/if}
        </div>
      {:else}
        <div class="info">
          <Icon name="zap" size={18} />
          <div>
            <strong>
              {t("ui-smart-pool-ssd-cache-active")}{ca.mode === "writeBack" ? t("ui-smart-pool-write-back") : t("ui-smart-pool-write-through")}).
            </strong>
            {@render cacheControls(ca.homeId)}
            <div>{t("ui-smart-pool-mounted-and-healthy")}{ca.nrDirty != null ? ` · ${ca.nrDirty} dirty blocks` : ""}.</div>
          </div>
          <button class="recovery" disabled={layoutSubmitting} onclick={() => detachSsdCache(ca)}>
            {t("ui-smart-pool-detach-ssd-cache")}
          </button>
        </div>
      {/if}
    {/each}
    {#if blocked}
      <div class="warning">
        <Icon name="triangle-alert" size={18} />
        <div id={id + "-warning"}>
          <strong>{t("ui-smart-pool-changes-are-blocked-for")} {name}.</strong>
          {#if (action === "add" || action === "replace") && missing.length === 1 && i?.areas.some((a) => a.preset === "superSafe")}{t("ui-smart-pool-still-read-only-one-more-disk")}{/if}
          {r.reason}
          {r.prerequisite}
          {#if readable.length}<div>{t("ui-smart-pool-can-open-locally")} {readable.join(", ")}</div>{/if}
          {#if pool.decision && !ready(pool)}<div>{t("ui-smart-pool-reconnect-missing-disks-and-check-the")}</div>{/if}
        </div>
        <button class="recovery" aria-describedby={id + "-warning"} disabled={!enabled || layoutSubmitting} onclick={() => action === "resume-cache-replace" ? replaceCache() : begin(action)}>
          {action === "resume-cache-replace" ? t("ui-smart-pool-resume-cache-replacement") : action === "adjudicate" ? t("ui-smart-pool-review-surviving-disks") : actionLabel(action, pool)}<span class="sr"> {t("ui-smart-pool-for")} {name}</span>
        </button>
        {#if action === "resume-cache-replace" && pool.canAbortCacheReplacement}
          <button class="recovery" disabled={!enabled || layoutSubmitting} onclick={() => replaceCache(undefined, undefined, true)}>{t("ui-smart-pool-cancel-replacement-and-restore-original-cache")}</button>
        {/if}
      </div>
    {/if}
    {#each i?.areas ?? [] as a (a.id)}
      <Row
        icon={a.preset === "fast" ? "zap" : "shield"}
        title={t("smart-" + a.preset) + " · " + name}
        subtitle={(a.readable ? t("ui-smart-pool-readable") : t("ui-smart-pool-unavailable")) +
          " · " +
          (blocked ? t("ui-smart-pool-writes-blocked") : can ? t("ui-smart-pool-writable") : t("ui-smart-pool-changes-paused")) +
          " · " +
          tolerance(a)}
        onclick={() => {
          show("space", a.id);
          void inspect("space");
        }}
      >
        {#snippet trailing()}<Badge tone={a.preset === "fast" || blocked ? "warning" : "neutral"}>
            {folders.filter((f) => f.area === a.id).length}
            {folders.filter((f) => f.area === a.id).length === 1 ? "folder" : "folders"}
          </Badge>{/snippet}
      </Row>
    {/each}
    {#each folders as f (f.id)}<SmartFolder {pool} folder={f} select={() => show("folder", f.id)} />{/each}
    {#if i?.folders.some((f) => f.retainedUntil)}
      <h3>{t("ui-smart-pool-recently-deleted-and-old-copies")}</h3>
      {#each i.folders.filter((f) => f.retainedUntil) as f (f.id)}<SmartFolder
          {pool}
          folder={f}
          select={() => show("folder", f.id)}
        />{/each}
    {/if}
    {#if i}<Row
        icon="hard-drive"
        title={t("ui-smart-pool-disks-in")+" " + name}
        subtitle={[...i.members, ...missing].map((m) => m.disk.model + " · " + m.disk.serial).join("  /  ")}
        onclick={() => show("disks")}
      />{/if}
    {#if action !== "inspect"}<Row
        icon="info"
        title={t("ui-smart-pool-check-recovery-for")+" " + name}
        subtitle={t("ui-smart-pool-inspect-disk-loss-export-a-kit")}
        onclick={() => show("rescue")}
      />{/if}
  </Section>
</div>

<Dialog
  bind:open
  wide
  title={(panel === "folder" ? folder?.name : panel === "changeLayout" && folder ? t("ui-smart-pool-change-layout-arg1", {arg1: String(folder.name)}) : titles[panel]) + " · " + name}
>
  <div class="stack">
    {#if i?.activeIntentJob}
      <div class="intent-progress" role="status">
        <Icon name="info" size={16} />
        <div>
          <strong>{formatJobKind(i.activeIntentJob.kind)}</strong>
          <span>{i.activeIntentJob.progress}</span>
        </div>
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
          <button class="recovery" onclick={() => handleBannerAction(b)}>
            {b.actionLabel}
          </button>
        {/if}
      </div>
    {/each}
    {#each (i?.fastMirrorStatus ?? []).filter((fm) => fm.degraded || !fm.mounted) as fm (fm.homeId)}
      <div class="warning">
        <Icon name="triangle-alert" size={18} />
        <div>
          <strong>{t("ui-smart-pool-fast-mirror")} {fm.mounted ? "degraded" : "offline"} {t("ui-smart-pool-0-failures-tolerated")}</strong>
          {#if fm.warning}<div>{fm.warning}</div>{/if}
        </div>
        {#if fm.nextAction === "replace-side" && (fm.missingSide === "ssd" || fm.missingSide === "hdd")}
          <button class="recovery" disabled={layoutSubmitting} onclick={() => replaceFastMirrorSide(fm)}>
            {t("ui-smart-pool-replace")} {fm.missingSide.toUpperCase()} {t("ui-smart-pool-side")}
          </button>
        {/if}
      </div>
    {/each}
    {#each i?.cacheStatus ?? [] as ca (ca.homeId)}
      {#if ca.degraded || ca.bypassed || ca.fenced}
        <div class="warning">
          <Icon name="triangle-alert" size={18} />
          <div>
            <strong>
              {t("ui-smart-pool-ssd-cache")} {ca.fenced ? t("ui-smart-pool-fenced-offline") : ca.bypassed ? t("ui-smart-pool-bypassed-write-through") : "degraded"}.
            </strong>
            {#if ca.warning}<div>{ca.warning}</div>{/if}
          </div>
          {#if !ca.fenced}
            <button class="recovery" disabled={layoutSubmitting} onclick={() => detachSsdCache(ca)}>
              {t("ui-smart-pool-detach-ssd-cache")}
            </button>
          {/if}
        </div>
      {:else}
        <div class="info">
          <Icon name="zap" size={18} />
          <div>
            <strong>
              {t("ui-smart-pool-ssd-cache-active")}{ca.mode === "writeBack" ? t("ui-smart-pool-write-back") : t("ui-smart-pool-write-through")}).
            </strong>
            {@render cacheControls(ca.homeId)}
            <div>{t("ui-smart-pool-mounted-and-healthy")}{ca.nrDirty != null ? ` · ${ca.nrDirty} dirty blocks` : ""}.</div>
          </div>
          <button class="recovery" disabled={layoutSubmitting} onclick={() => detachSsdCache(ca)}>
            {t("ui-smart-pool-detach-ssd-cache")}
          </button>
        </div>
      {/if}
    {/each}
    {#if blocked}<p class="notice">{t("ui-smart-pool-changes-are-blocked-for")} {name}. {r.reason}</p>{/if}
    {#if panel === "newFolder" && i}
      <LayoutBuilder
        mode="create"
        poolId={pool.pool}
        bind:folderName={newFolderName}
        disks={diskInfos}
        budget={hostBudget}
        prereqError={createPrereqError}
        needsNewAllocation={(p, members) =>
          p.recipe.kind === "single" ||
          p.recipe.kind === "fastMirror" ||
          (p.recipe.kind === "parity" && !matchingReadyParitySet(members))}
        submitting={layoutSubmitting}
        {canCalibrate}
        onSubmit={submitLayout}
        onCancel={() => (open = false)}
        onCalibrate={calibratePoolDisks}
      />
    {:else if panel === "changeLayout" && i && folder}
      {@const curArea = i.areas.find((a) => a.id === folder.area)}
      {@const curBinding = i.bindings.find((b) => b.fs_uuid === folder.area)}
      <LayoutBuilder
        mode="change"
        poolId={pool.pool}
        folderId={folder.id}
        folderName={folder.name}
        disks={diskInfos}
        budget={hostBudget}
        submitting={layoutSubmitting}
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
    {:else if panel === "change" && can}
      {#each ["add", "area", "grow", "replace", "remove", "scrub", "schedule", "audit", "destroy"] as kind}
        {#if kind !== "area" || i?.areas.length !== 3}
          {@const why = reason(kind)}<Row
            title={labels[kind]}
            subtitle={why || hints[kind]}
            icon={kind === "destroy" ? "trash-2" : "chevron-right"}
            onclick={why ? undefined : () => begin(kind)}
          />
        {/if}
      {/each}
      <p>
        {t("ui-smart-pool-checks")} {pool.schedule?.days ? t("ui-smart-pool-every")+" " + pool.schedule.days + " "+t("ui-smart-pool-days") : t("ui-smart-pool-off")} {t("ui-smart-pool-last-completed")} {pool.schedule
          ?.lastCompleted
          ? new Date(pool.schedule.lastCompleted * 1000).toLocaleString()
          : t("ui-smart-pool-unknown")}
        {#if pool.schedule?.failedAt}
          {t("ui-smart-pool-failed")} {new Date(pool.schedule.failedAt * 1000).toLocaleString()}{/if}
        {#if pool.schedule?.next}
          {t("ui-smart-pool-next-due")} {new Date(pool.schedule.next * 1000).toLocaleString()}{/if}
      </p>
    {:else if panel === "space" && level}
      <strong>{t("smart-" + level.preset)}</strong>
      <p>{t("smart-" + level.preset + "-help")}</p>
      <p>{t("ui-smart-pool-estimated-available")} {estimate(level)}</p>
      {#each capacity.filter((x) => x.capacity.preset === level?.preset) as entry}
        <p>{t("ui-smart-pool-physical-disks")} {bytes(i?.members.reduce((n, m) => n + m.disk.sizeBytes, 0) ?? 0)}</p>
        <p>
          {t("ui-smart-pool-before-reserves")} {bytes(entry.capacity.rawBytes)}<br />{t("ui-smart-pool-additional-allocation")} {bytes(
            entry.capacity.allocatableBytes,
          )}<br />{t("ui-smart-pool-recovery-reserve")} {bytes(entry.capacity.reservedBytes)}
        </p>
        {#each entry.witness ?? [] as leg}
          {@const disk = i?.members.find((m) => m.records_guid === leg.member)?.disk}
          {#if disk}<p>{disk.serial} · {disk.id} · {bytes(leg.extents * 4194304)} {t("ui-smart-pool-available-for-allocation")}</p>{/if}
        {/each}
        <p>{t("ui-smart-pool-levels-share-the-same-disks-their")}</p>
      {/each}
      {#if can}<Row title={labels.grow} onclick={() => begin("grow")} />{/if}
    {:else if panel === "folder" && folder}
      {@const area = i?.areas.find((a) => a.id === folder?.area)}
      {@const binding = i?.bindings.find((b) => b.fs_uuid === folder?.area)}
      {@const paritySet = i?.paritySets?.find((ps) => ps.fs_uuid === folder?.area)}
      {@const parityStatus = paritySet ? i?.paritySetStatus?.find((s) => s.homeId === paritySet.home_id) : undefined}
      {@const mirror = i?.fastMirrorStatus?.find(m => m.fsUuid === folder?.area)}
      {@const folderLayoutLabel = mirror ? "FastMirror" : paritySet
        ? t("ui-smart-pool-distributed-parity")
        : area?.preset === "fast" && binding?.legs.length === 1
          ? t("ui-smart-pool-unsafe")
          : t("smart-" + area?.preset)}
      {@const folderReadable = mirror ? mirror.mounted : paritySet
        ? Boolean(parityStatus ? parityStatus.mounted : paritySet.state === "ready")
        : Boolean(area?.readable)}
      <p>{folderLayoutLabel} · {folder.snapshots} {t("ui-smart-pool-snapshots")} {folderReadable ? t("ui-smart-pool-readable") : t("ui-smart-pool-unavailable")}</p>
      <p>
        {pool.audit?.folders?.[folder.id]
          ? pool.audit.folders[folder.id].uncheckedFiles + " "+t("ui-smart-pool-files-outside-protection-checks")
          : t("ui-smart-pool-file-coverage-not-checked")}
      </p>
      {#if paritySet}
        <p>{t("ui-smart-pool-distributed-parity-folders-are-read-only")}</p>
      {:else if area?.preset === "superSafe" || area?.preset === "fast"}
        <p>{folderLayoutLabel} {t("ui-smart-pool-folders-are-read-only-over-smb")}</p>
      {/if}
      <p>
        {folder.publication?.length
          ? folder.editors?.length
            ? t("ui-smart-pool-shared-with")+" " + folder.publication.join(", ") + " "+t("ui-smart-pool-can-edit")+" " + folder.editors.join(", ")
            : t("ui-smart-pool-published-read-only-for")+" " + folder.publication.join(", ")
          : folder.publication
            ? t("ui-smart-pool-not-shared")
            : t("ui-smart-pool-sharing-unknown")}
      </p>
      {#if !folder.editors?.length && folder.renewalReason}
        <p>{renewalMessage(folder.renewalReason)}</p>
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
        {#each folder.retainedUntil ? (folder.retainedFrom ? ["retained", "accept"] : ["restore", "purge"]) : ["snapshot", "share", "move", "owners", "delete"] as kind}
          {#if !["owners", "share"].includes(kind) || Array.isArray(folder.grants)}
            {@const why = reason(kind)}<Row
              title={labels[kind]}
              subtitle={why || hints[kind]}
              onclick={why ? undefined : () => begin(kind)}
            />
          {/if}
        {/each}
      {/if}
    {:else if panel === "disks" && i}
      {#each [...i.members, ...i.retired] as m (m.records_guid)}
        <Row
          icon="hard-drive"
          title={m.disk.model + " · " + bytes(m.disk.sizeBytes)}
          subtitle={m.disk.serial + " · " + m.disk.id}
          detail={i.retired.includes(m)
            ? missing.includes(m)
              ? t("ui-smart-pool-missing-2")
              : t("ui-smart-pool-retired-data-may-remain")
            : i.bindings
                .filter((a) => a.legs.includes(m.records_guid))
                .map((a) => t("smart-" + a.preset))
                .join(", ") || t("ui-smart-pool-unused-in")+" " + name}
        />
      {/each}
    {:else if panel === "rescue"}
      <p>{t("ui-smart-pool-pool-id")} {pool.pool}</p>
      {#if !pool.decision && !i}<p>
          {t("ui-smart-pool-no-verified-history-is-available-here")}
        </p>{/if}
      {#if pool.decision}
        {#each pool.decision.expected as d}<Row
            title={d.expected.disk.model + " · " + d.state}
            subtitle={d.expected.disk.serial + " · " + d.expected.disk.id}
          />{/each}
        <p>
          {pool.decision.review
            ? t("ui-smart-pool-take-the-pool-offline-and-deactivate")
            : t("ui-smart-pool-no-verified-history-is-available-do")}
        </p>
      {/if}
      <strong>{t("ui-smart-pool-read-only-rescue-at-the-server")}</strong>
      <p>
        {t("ui-smart-pool-take-the-pool-offline-use-the")}
      </p>
      {#if i}
        <Button onclick={() => inspect("recovery-kit")}>{t("ui-smart-pool-download-recovery-kit")}</Button>
        <p>{t("ui-smart-pool-keep-this-sensitive-file-elsewhere-it")}</p>
        <fieldset>
          <legend>{t("ui-smart-pool-simulate-losing-disks")}</legend>
          {#each i.members as m}<label>
              <input type="checkbox" value={m.records_guid} bind:group={lost} onchange={invalidatePreview} />{m.disk.model} · {m
                .disk.serial} · {m.disk.id}
            </label>{/each}
        </fieldset>
        <Button disabled={!lost.length} onclick={() => inspect("failure-preview")}>{t("ui-smart-pool-simulate-disk-loss")}</Button>
        {#each forecast as item}<p>
            {t("ui-smart-pool-simulation")} {t("smart-" + item.profileAfterLoss.preset)} · {item.profileAfterLoss.readable
              ? t("ui-smart-pool-readable")
              : t("ui-smart-pool-unavailable")} · {i.folders
              .filter((f) => item.folders.includes(f.id))
              .map((f) => f.name)
              .join(", ")}
          </p>{/each}
      {/if}
      <Button
        onclick={() => {
          open = false;
          void refresh(true);
        }}
      >
        {t("ui-smart-pool-check-again")}
      </Button>
    {/if}
    {#if message}<p role="status">{message}</p>{/if}
  </div>
  {#snippet actions()}
    {#if panel !== "newFolder" && panel !== "changeLayout"}
      <Button autofocus onclick={() => (open = false)}>{t("ui-smart-pool-close")}</Button>
    {/if}
  {/snippet}
</Dialog>

<ParityMaintenanceDialog
  bind:open={maintOpen}
  poolName={name}
  paritySet={maintSet}
  onCaptureEvidence={captureParityEvidence}
  onRebuildAndVerify={rebuildAndVerifyParity}
/>

<style>
  .cache-controls { margin-block: 0.5rem; }
  .cache-controls summary { cursor: pointer; }
  .cache-swap { display: flex; flex-wrap: wrap; align-items: end; gap: 0.75rem; margin-block: 0.75rem; }
  .cache-swap label { display: grid; min-width: 0; gap: 0.4rem; }
  .cache-swap select { max-width: 100%; padding: 0.45rem; }
  .intent-progress {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 12px 14px;
    border-radius: 10px;
    background: var(--enz-accent-soft);
    color: var(--enz-text);
    font-size: var(--enz-text-footnote);
  }
  .intent-progress strong {
    display: block;
  }
  .smart,
  .stack,
  fieldset {
    display: flex;
    flex-direction: column;
    gap: 12px;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  header,
  .buttons,
  .warning {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  header {
    justify-content: space-between;
  }
  h2,
  h3,
  p {
    margin: 0;
  }
  h2 {
    font-size: var(--enz-text-title);
    font-weight: 600;
  }
  h3 {
    font-size: 14px;
    padding: 12px;
  }
  header span,
  .stack p {
    color: var(--enz-text-muted);
  }
  .stack p {
    line-height: 1.55;
  }
  .warning,
  .notice {
    padding: 14px;
    margin: 4px 0;
    border-radius: 10px;
    background: var(--enz-warning-soft);
    color: var(--enz-text);
    line-height: 1.55;
  }
  .warning.danger-banner {
    background: var(--enz-danger-soft);
    border-left: 3px solid var(--enz-danger);
    color: var(--enz-text);
  }
  .banner-meta {
    margin-top: 4px;
    font-size: var(--enz-text-footnote);
    font-weight: 500;
  }
  .banner-detail {
    margin-top: 4px;
    font-size: var(--enz-text-footnote);
  }
  .banner-detail summary {
    cursor: pointer;
    color: var(--enz-text-muted);
  }
  .warning div {
    flex: 1 1 270px;
  }
  .warning strong {
    display: block;
  }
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
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
  fieldset {
    border: 1px solid var(--enz-border);
    border-radius: 10px;
    padding: 12px;
  }
  label {
    display: flex;
    gap: 8px;
    align-items: center;
  }
</style>
