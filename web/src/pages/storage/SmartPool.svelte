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
    folder: "Folder",
    newFolder: "New folder",
    changeLayout: "Change layout",
    space: "Space and protection",
    change: "Change pool",
    rescue: "Check recovery",
    disks: "Pool disks",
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
      throw new Error("Server did not return a valid operation plan.");
    }
    const opId = planned.id;
    onProgress?.(`Queued (operation ${opId.slice(0, 8)})…`);
    let op = await api.submit(opId, planned.planSha256);
    const deadline = Date.now() + 180_000;
    while (
      op &&
      (op.state === "planned" || op.state === "queued" || op.state === "running") &&
      Date.now() < deadline
    ) {
      onProgress?.(
        op.state === "queued"
          ? `Queued (operation ${opId.slice(0, 8)})…`
          : `Still running (${op.progress || `operation ${opId.slice(0, 8)}`})…`,
      );
      await new Promise((res) => setTimeout(res, 450));
      op = await api.operation(opId);
    }
    await refresh(true);
    if (!op) {
      throw new Error(`Operation ${opId.slice(0, 8)} status is unavailable; refresh before retrying.`);
    }
    if (op.state === "queued" || op.state === "running" || op.state === "planned") {
      throw new Error(
        `Still running (operation ${opId}). Wait for completion on the Pools page before retrying.`,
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
      message = "Disk calibration is unavailable while the pool has an active job or unhealthy parity set.";
      return;
    }
    message = "Calibrating pool disks…";
    try {
      const res = await runReviewedOp("smart-pool-calibrate-disks", { pool: pool.pool }, (msg) => (message = msg));
      if (!res || res.pool !== pool.pool || typeof res.calibrated !== "number") {
        throw new Error("Disk calibration did not return a valid result.");
      }
      message = `Disk calibration complete (${res.calibrated} disks measured).`;
      poolNotice = message;
    } catch (e) {
      message = e instanceof Error ? e.message : "Disk calibration failed.";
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
      throw new Error("Server did not return a matching diagnostic evidence bundle.");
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
      throw new Error("Verification did not confirm writable return to service; parity set remains read-only.");
    }
    poolNotice = `Parity set ${homeId.slice(0, 8)} verified and returned to writable service — local server writes are available again (SMB remains read-only).`;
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
        return "Distributed parity sets on this pool are quarantined. Resolve the recovery banner first.";
      }
      const wantSet = new Set(participatingMembers);
      const blockedExisting = i?.paritySets?.find((ps) => {
        const members = new Set(ps.members.map((m) => m.member_guid));
        if (members.size !== wantSet.size || ![...wantSet].every((g) => members.has(g))) return false;
        const st = i.paritySetStatus?.find((s) => s.homeId === ps.home_id);
        return ps.state !== "ready" || Boolean(st && (!st.writable || st.unresolvedScrub));
      });
      if (blockedExisting) {
        return "An existing parity set on these exact disks is not writable right now. Resolve its recovery banner before adding a folder.";
      }
      return null;
    }
    if (!matchingAreaId(policy, participatingMembers)) {
      return "No existing protection area matches this exact layout and disk set yet. Set up Safe, Super safe, or Fast under Change pool first.";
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
          message = "SSD cache is only supported on single-disk (Unsafe) or distributed parity folders.";
          return;
        }
        if (policy.recipe.kind === "single") {
          const member = previewRes.participatingMembers[0];
          if (!member || !initialSizeBytes) {
            message = "Select one disk and an initial size to create an Unsafe folder.";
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
            throw new Error("Server did not confirm the new Unsafe folder.");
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
                throw new Error("Server did not confirm SSD cache attachment.");
              }
              poolNotice = `Created Unsafe folder ${folderLabel} with ${wantCache.mode === "writeBack" ? "Write-back" : "Write-through"} SSD cache.`;
            } catch (e) {
              const err = e instanceof Error ? e.message : String(e);
              poolNotice = `Created Unsafe folder ${folderLabel}, but SSD cache attach did not confirm (${err}). Refresh pool status to check whether the cache attached and whether the folder is online.`;
              message = poolNotice;
              open = false;
              return;
            }
          } else {
            poolNotice = `Created Unsafe folder ${folderLabel} on 1 disk.`;
          }
          open = false;
          return;
        }
        if (policy.recipe.kind === "parity") {
          const existing = matchingReadyParitySet(previewRes.participatingMembers);
          if (!existing && !initialSizeBytes) {
            message = "Enter an initial per-disk size to create a new distributed parity set.";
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
            throw new Error("Server did not confirm the new distributed parity folder.");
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
                throw new Error("Server did not confirm SSD cache attachment.");
              }
              poolNotice = `Created distributed parity folder ${folderLabel} with ${wantCache.mode === "writeBack" ? "Write-back" : "Write-through"} SSD cache.`;
            } catch (e) {
              const err = e instanceof Error ? e.message : String(e);
              poolNotice = `Created distributed parity folder ${folderLabel}, but SSD cache attach did not confirm (${err}). Refresh pool status to check whether the cache attached and whether the folder is online.`;
              message = poolNotice;
              open = false;
              return;
            }
          } else {
            poolNotice = res.createdNewSet
              ? `Created distributed parity folder ${folderLabel} across ${previewRes.participatingMembers.length} disks.`
              : `Created folder ${folderLabel} on the existing distributed parity set.`;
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
            throw new Error("Server did not confirm the new Fast mirror folder.");
          }
          poolNotice = `Created Super fast (Fast mirror) folder ${folderLabel} across ${ssdSide.length} SSD(s) and ${hddSide.length} HDD(s).`;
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
            throw new Error("Layout change did not confirm the requested area and disk set.");
          }
          poolNotice = `Updated layout for ${folder.name} across ${res.legs.length} disks.`;
          open = false;
          return;
        }
        const targetArea = matchingAreaId(policy, previewRes.participatingMembers);
        if (!targetArea || targetArea === folder.area) {
          message =
            "This layout transition requires a matching target area on the pool. Set up that area under Change pool first.";
          return;
        }
        open = false;
        await tick();
        change({ kind: "move", pool, folder, area: targetArea });
      }
    } catch (e) {
      message = e instanceof Error ? e.message : "Could not complete layout change.";
    } finally {
      layoutSubmitting = false;
    }
  }
  let request = 0;
  const hints: Record<string, string> = {
    add: "Enroll a spare disk without increasing usable space.",
    grow: "Increase space on an existing protection level.",
    replace: "Move data from a member to an enrolled spare.",
  };
  function reason(kind: string) {
    if (!i) return "Inventory unavailable.";
    if (kind === "add" && i.members.length >= 32) return "This pool already has 32 disks.";
    if (["replace", "remove"].includes(kind) && i.members.length === 1) return "This is the last disk.";
    const used = (guid: string) => i!.bindings.some((a) => a.legs.includes(guid));
    if (kind === "remove" && i.members.every((m) => !m.disk.serial || sourceRefusal(kind, pool, m.records_guid)))
      return "No disk can be removed while maintaining protection.";
    if (kind === "replace" && !i.members.some((m) => !used(m.records_guid))) return "Add a spare disk first.";
    if (
      ["replace", "remove"].includes(kind) &&
      !i.members.some((m) => m.disk.serial && (kind === "remove" || used(m.records_guid)))
    )
      return "A source disk with a serial number is required.";
    if (kind === "snapshot" && (folder?.snapshots ?? 0) >= 256) return "The limit is 256 snapshots.";
    if (kind === "move" && i.areas.length < 2) return "Set up another protection level first.";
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
    message = "Checking…";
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
      if (seq === request) message = "The current pool could not be verified. Check recovery at the console.";
    }
  }
  async function replaceFastMirrorSide(fm: { homeId: string; missingSide?: string | null }) {
    if (!fm.missingSide || (fm.missingSide !== "ssd" && fm.missingSide !== "hdd")) return;
    const wantMedia = fm.missingSide;
    const candidate = diskInfos.find((d) => d.media === wantMedia);
    if (!candidate) {
      poolNotice = `No replacement ${wantMedia.toUpperCase()} disk is available in ${name}.`;
      return;
    }
    try {
      await runReviewedOp("smart-fast-mirror-replace", {
        pool: pool.pool,
        homeId: fm.homeId,
        side: fm.missingSide,
        replacementMembers: [candidate.memberGuid],
      });
      poolNotice = `Rebuilt Fast mirror ${fm.missingSide.toUpperCase()} side on ${candidate.model}.`;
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
      poolNotice = abort ? "Replacement cancelled. The original cache was retained." : "Cache maintenance completed. The old SSD is still a pool member.";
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
      poolNotice = "Drained and detached SSD cache cleanly.";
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
      ? "No protection"
      : !i?.scrubVerified || a.salvage === "unknown"
        ? "Protection hasn’t been checked"
        : a.redundancy + " more disk failure" + (a.redundancy === 1 ? "" : "s") + " tolerated";
  const estimate = (a: SmartArea) => {
    const entry = capacity.find((x) => x.capacity.preset === a.preset);
    return can && entry?.writableEstimateKnown
      ? bytes(entry.capacity.aggregateFreeBytes)
      : blocked
        ? "Writes blocked"
        : "Unknown";
  };
</script>

{#snippet cacheControls(homeId: string)}
  {@const attachment = i?.cacheAttachments?.find((a) => a.homeId === homeId)}
  {#if attachment}
    {@const owners = folders.filter((f) => f.area === attachment.originUuid).map((f) => f.name)}
    <details class="cache-controls">
      <summary>Replace cache SSD · {owners.join(", ") || homeId}</summary>
      <p>Access pauses while the cache is copied and verified. Keep both disks connected. The old disk stays in the pool.</p>
      {#each attachment.cacheMembers as member (member)}
        {@const current = diskInfos.find((d) => d.memberGuid === member)}
        {@const candidates = diskInfos.filter((d) => d.media === "ssd" && !cacheDisks.has(d.memberGuid)
          && !i?.bindings.some((b) => b.fs_uuid === attachment.originUuid && b.legs.includes(d.memberGuid)))}
        <div class="cache-swap">
          <label>
            Replace {current?.model} · {current?.serial || member}
            <select bind:value={spares[member]} disabled={!can || layoutSubmitting}>
              <option value="">{candidates.length ? "Choose an SSD" : "Add another SSD to the pool first"}</option>
              {#each candidates as d (d.memberGuid)}
                <option value={d.memberGuid}>{d.model} · {d.serial || d.memberGuid}</option>
              {/each}
            </select>
          </label>
          <button class="recovery" disabled={!can || layoutSubmitting || !candidates.some((d) => d.memberGuid === spares[member])}
            onclick={() => replaceCache(homeId, member)}>Replace SSD</button>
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
        Smart pool{#if i}
          · {i.members.length} connected{#if missing.length}
            · {missing.length} missing{/if}{/if}
      </span>
    </div>
    {#if !blocked}
      <div class="buttons">
        <Button disabled={!can} onclick={() => show("newFolder")} icon="plus">
          New folder<span class="sr"> in {name}</span>
        </Button><Button disabled={!can} onclick={() => show("change")}>Change pool<span class="sr"> {name}</span></Button>
      </div>
    {:else}<Badge tone="warning">{i?.areas.some((a) => a.readable) ? "Read-only" : "Access paused"}</Badge>{/if}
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
            <div class="banner-meta">Affected folders: {b.affectedFolders.join(", ")}</div>
          {/if}
          {#if b.detail}
            <details class="banner-detail">
              <summary>Technical details</summary>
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
          <strong>Fast mirror {fm.mounted ? "degraded" : "offline"} · 0 failures tolerated.</strong>
          {#if fm.warning}<div>{fm.warning}</div>{/if}
        </div>
        {#if fm.nextAction === "replace-side" && (fm.missingSide === "ssd" || fm.missingSide === "hdd")}
          <button class="recovery" disabled={layoutSubmitting} onclick={() => replaceFastMirrorSide(fm)}>
            Replace {fm.missingSide.toUpperCase()} side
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
              SSD cache {ca.fenced ? "fenced offline" : ca.bypassed ? "bypassed (write-through)" : "degraded"}.
            </strong>
            {#if ca.warning}<div>{ca.warning}</div>{/if}
          </div>
          {#if !ca.fenced}
            <button class="recovery" disabled={layoutSubmitting} onclick={() => detachSsdCache(ca)}>
              Detach SSD cache
            </button>
          {/if}
        </div>
      {:else}
        <div class="info">
          <Icon name="zap" size={18} />
          <div>
            <strong>
              SSD cache active ({ca.mode === "writeBack" ? "Write-back" : "Write-through"}).
            </strong>
            {@render cacheControls(ca.homeId)}
            <div>Mounted and healthy{ca.nrDirty != null ? ` · ${ca.nrDirty} dirty blocks` : ""}.</div>
          </div>
          <button class="recovery" disabled={layoutSubmitting} onclick={() => detachSsdCache(ca)}>
            Detach SSD cache
          </button>
        </div>
      {/if}
    {/each}
    {#if blocked}
      <div class="warning">
        <Icon name="triangle-alert" size={18} />
        <div id={id + "-warning"}>
          <strong>Changes are blocked for {name}.</strong>
          {#if (action === "add" || action === "replace") && missing.length === 1 && i?.areas.some((a) => a.preset === "superSafe")}Still
            read-only. One more disk needs replacing.{/if}
          {r.reason}
          {r.prerequisite}
          {#if readable.length}<div>Can open locally · {readable.join(", ")}</div>{/if}
          {#if pool.decision && !ready(pool)}<div>Reconnect missing disks and check the pool at the console.</div>{/if}
        </div>
        <button class="recovery" aria-describedby={id + "-warning"} disabled={!enabled || layoutSubmitting} onclick={() => action === "resume-cache-replace" ? replaceCache() : begin(action)}>
          {action === "resume-cache-replace" ? "Resume cache replacement" : action === "adjudicate" ? "Review surviving disks" : actionLabel(action, pool)}<span class="sr"> for {name}</span>
        </button>
        {#if action === "resume-cache-replace" && pool.canAbortCacheReplacement}
          <button class="recovery" disabled={!enabled || layoutSubmitting} onclick={() => replaceCache(undefined, undefined, true)}>Cancel replacement and restore original cache</button>
        {/if}
      </div>
    {/if}
    {#each i?.areas ?? [] as a (a.id)}
      <Row
        icon={a.preset === "fast" ? "zap" : "shield"}
        title={t("smart-" + a.preset) + " · " + name}
        subtitle={(a.readable ? "Readable" : "Unavailable") +
          " · " +
          (blocked ? "Writes blocked" : can ? "Writable" : "Changes paused") +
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
      <h3>Recently deleted and old copies</h3>
      {#each i.folders.filter((f) => f.retainedUntil) as f (f.id)}<SmartFolder
          {pool}
          folder={f}
          select={() => show("folder", f.id)}
        />{/each}
    {/if}
    {#if i}<Row
        icon="hard-drive"
        title={"Disks in " + name}
        subtitle={[...i.members, ...missing].map((m) => m.disk.model + " · " + m.disk.serial).join("  /  ")}
        onclick={() => show("disks")}
      />{/if}
    {#if action !== "inspect"}<Row
        icon="info"
        title={"Check recovery for " + name}
        subtitle="Inspect disk loss, export a kit or find rescue instructions"
        onclick={() => show("rescue")}
      />{/if}
  </Section>
</div>

<Dialog
  bind:open
  wide
  title={(panel === "folder" ? folder?.name : panel === "changeLayout" && folder ? `Change layout · ${folder.name}` : titles[panel]) + " · " + name}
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
            <div class="banner-meta">Affected folders: {b.affectedFolders.join(", ")}</div>
          {/if}
          {#if b.detail}
            <details class="banner-detail">
              <summary>Technical details</summary>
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
          <strong>Fast mirror {fm.mounted ? "degraded" : "offline"} · 0 failures tolerated.</strong>
          {#if fm.warning}<div>{fm.warning}</div>{/if}
        </div>
        {#if fm.nextAction === "replace-side" && (fm.missingSide === "ssd" || fm.missingSide === "hdd")}
          <button class="recovery" disabled={layoutSubmitting} onclick={() => replaceFastMirrorSide(fm)}>
            Replace {fm.missingSide.toUpperCase()} side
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
              SSD cache {ca.fenced ? "fenced offline" : ca.bypassed ? "bypassed (write-through)" : "degraded"}.
            </strong>
            {#if ca.warning}<div>{ca.warning}</div>{/if}
          </div>
          {#if !ca.fenced}
            <button class="recovery" disabled={layoutSubmitting} onclick={() => detachSsdCache(ca)}>
              Detach SSD cache
            </button>
          {/if}
        </div>
      {:else}
        <div class="info">
          <Icon name="zap" size={18} />
          <div>
            <strong>
              SSD cache active ({ca.mode === "writeBack" ? "Write-back" : "Write-through"}).
            </strong>
            {@render cacheControls(ca.homeId)}
            <div>Mounted and healthy{ca.nrDirty != null ? ` · ${ca.nrDirty} dirty blocks` : ""}.</div>
          </div>
          <button class="recovery" disabled={layoutSubmitting} onclick={() => detachSsdCache(ca)}>
            Detach SSD cache
          </button>
        </div>
      {/if}
    {/each}
    {#if blocked}<p class="notice">Changes are blocked for {name}. {r.reason}</p>{/if}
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
        Checks · {pool.schedule?.days ? "Every " + pool.schedule.days + " days" : "Off"} · Last completed {pool.schedule
          ?.lastCompleted
          ? new Date(pool.schedule.lastCompleted * 1000).toLocaleString()
          : "Unknown"}
        {#if pool.schedule?.failedAt}
          · Failed {new Date(pool.schedule.failedAt * 1000).toLocaleString()}{/if}
        {#if pool.schedule?.next}
          · Next due {new Date(pool.schedule.next * 1000).toLocaleString()}{/if}
      </p>
    {:else if panel === "space" && level}
      <strong>{t("smart-" + level.preset)}</strong>
      <p>{t("smart-" + level.preset + "-help")}</p>
      <p>Estimated available · {estimate(level)}</p>
      {#each capacity.filter((x) => x.capacity.preset === level?.preset) as entry}
        <p>Physical disks · {bytes(i?.members.reduce((n, m) => n + m.disk.sizeBytes, 0) ?? 0)}</p>
        <p>
          Before reserves · {bytes(entry.capacity.rawBytes)}<br />Additional allocation · {bytes(
            entry.capacity.allocatableBytes,
          )}<br />Recovery reserve · {bytes(entry.capacity.reservedBytes)}
        </p>
        {#each entry.witness ?? [] as leg}
          {@const disk = i?.members.find((m) => m.records_guid === leg.member)?.disk}
          {#if disk}<p>{disk.serial} · {disk.id} · {bytes(leg.extents * 4194304)} available for allocation</p>{/if}
        {/each}
        <p>Levels share the same disks. Their estimates cannot be added together.</p>
      {/each}
      {#if can}<Row title={labels.grow} onclick={() => begin("grow")} />{/if}
    {:else if panel === "folder" && folder}
      {@const area = i?.areas.find((a) => a.id === folder?.area)}
      {@const binding = i?.bindings.find((b) => b.fs_uuid === folder?.area)}
      {@const paritySet = i?.paritySets?.find((ps) => ps.fs_uuid === folder?.area)}
      {@const parityStatus = paritySet ? i?.paritySetStatus?.find((s) => s.homeId === paritySet.home_id) : undefined}
      {@const mirror = i?.fastMirrorStatus?.find(m => m.fsUuid === folder?.area)}
      {@const folderLayoutLabel = mirror ? "FastMirror" : paritySet
        ? "Distributed parity"
        : area?.preset === "fast" && binding?.legs.length === 1
          ? "Unsafe"
          : t("smart-" + area?.preset)}
      {@const folderReadable = mirror ? mirror.mounted : paritySet
        ? Boolean(parityStatus ? parityStatus.mounted : paritySet.state === "ready")
        : Boolean(area?.readable)}
      <p>{folderLayoutLabel} · {folder.snapshots} snapshots · {folderReadable ? "Readable" : "Unavailable"}</p>
      <p>
        {pool.audit?.folders?.[folder.id]
          ? pool.audit.folders[folder.id].uncheckedFiles + " files outside protection checks"
          : "File coverage not checked"}
      </p>
      {#if paritySet}
        <p>Distributed parity folders are read-only over SMB. People can open and copy files, but cannot save changes over the network.</p>
      {:else if area?.preset === "superSafe" || area?.preset === "fast"}
        <p>{folderLayoutLabel} folders are read-only over SMB. People can open and copy files, but cannot save changes over the network.</p>
      {/if}
      <p>
        {folder.publication?.length
          ? folder.editors?.length
            ? "Shared with " + folder.publication.join(", ") + " · Can edit · " + folder.editors.join(", ")
            : "Published read-only for " + folder.publication.join(", ")
          : folder.publication
            ? "Not shared"
            : "Sharing unknown"}
      </p>
      {#if !folder.editors?.length && folder.renewalReason}
        <p>{renewalMessage(folder.renewalReason)}</p>
      {/if}
      {#if can}
        {#if !folder.retainedUntil}
          <Row
            title="Change layout"
            subtitle="Add or remove disks, or switch preset with a live before/after preview"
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
              ? "Missing"
              : "Retired · data may remain"
            : i.bindings
                .filter((a) => a.legs.includes(m.records_guid))
                .map((a) => t("smart-" + a.preset))
                .join(", ") || "Unused in " + name}
        />
      {/each}
    {:else if panel === "rescue"}
      <p>Pool ID · {pool.pool}</p>
      {#if !pool.decision && !i}<p>
          No verified history is available here. Do not initialize these disks. Check the original members at the console.
        </p>{/if}
      {#if pool.decision}
        {#each pool.decision.expected as d}<Row
            title={d.expected.disk.model + " · " + d.state}
            subtitle={d.expected.disk.serial + " · " + d.expected.disk.id}
          />{/each}
        <p>
          {pool.decision.review
            ? "Take the pool offline and deactivate excluded disks at the console."
            : "No verified history is available. Do not initialize these disks."}
        </p>
      {/if}
      <strong>Read-only rescue at the server console</strong>
      <p>
        Take the pool offline. Use the pool ID and verified storage mount with the console rescue tool. The “Before recovery” view
        skips log replay and can omit recent changes. Recovered view needs every disk and temporary overlay space. Copy files to
        separate storage. Never replay on the originals.
      </p>
      {#if i}
        <Button onclick={() => inspect("recovery-kit")}>Download recovery kit</Button>
        <p>Keep this sensitive file elsewhere. It describes the pool and contains no file data.</p>
        <fieldset>
          <legend>Simulate losing disks</legend>
          {#each i.members as m}<label>
              <input type="checkbox" value={m.records_guid} bind:group={lost} onchange={invalidatePreview} />{m.disk.model} · {m
                .disk.serial} · {m.disk.id}
            </label>{/each}
        </fieldset>
        <Button disabled={!lost.length} onclick={() => inspect("failure-preview")}>Simulate disk loss</Button>
        {#each forecast as item}<p>
            Simulation · {t("smart-" + item.profileAfterLoss.preset)} · {item.profileAfterLoss.readable
              ? "Readable"
              : "Unavailable"} · {i.folders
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
        Check again
      </Button>
    {/if}
    {#if message}<p role="status">{message}</p>{/if}
  </div>
  {#snippet actions()}
    {#if panel !== "newFolder" && panel !== "changeLayout"}
      <Button autofocus onclick={() => (open = false)}>Close</Button>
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
