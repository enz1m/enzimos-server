<script lang="ts">
  import { t } from "../i18n";
  import { untrack } from "svelte";
  import { api } from "../api/client";
  import { bytes } from "../format";
  import { Badge, Button, Icon, Switch, TextField } from "../ui";
  import {
    LAYOUT_PRESETS,
    availableRolesForMedia,
    buildLayoutPolicy,
    computeLocalPreview,
    formatEta,
    formatMappingCap,
    formatSampleAge,
    policiesEqual,
    presetFromPolicy,
    roleDescription,
    roleLabel,
    type DiskAllocation,
    type DiskInfo,
    type DiskRole,
    type HostBudgetSummary,
    type LayoutPolicySpec,
    type LayoutPreviewResult,
    type PresetKey,
    formatInitialAllocation, isDiskLowSpace,
  } from "./layout";

  let {
    mode = "create",
    poolId,
    folderId = "",
    folderName = $bindable(""),
    disks,
    budget = null,
    hasPendingAllocations = false,
    currentFolder = null,
    initialPreset = "safe",
    initialUseParity = false,
    prereqError,
    needsNewAllocation,
    submitting = false,
    message = "",
    takenNames = [],
    canCalibrate = true,
    onSubmit,
    onCancel,
    onCalibrate,
  }: {
    mode?: "create" | "change";
    poolId: string;
    folderId?: string;
    folderName?: string;
    disks: DiskInfo[];
    budget?: HostBudgetSummary | null;
    hasPendingAllocations?: boolean;
    currentFolder?: {
      policy: LayoutPolicySpec;
      participatingMembers: string[];
      sharedWithSiblings: boolean;
      usedBytes: number | null;
      smbEditingActive: boolean;
    } | null;
    initialPreset?: PresetKey;
    initialUseParity?: boolean;
    prereqError?: (policy: LayoutPolicySpec, participatingMembers: string[], preview: LayoutPreviewResult) => string | null;
    needsNewAllocation?: (policy: LayoutPolicySpec, participatingMembers: string[]) => boolean;
    submitting?: boolean;
    /** Progress, or why a change failed. Stands with the buttons, which stay in view. */
    message?: string;
    /** Names of the folders already in this pool. */
    takenNames?: string[];
    canCalibrate?: boolean;
    onSubmit?: (
      policy: LayoutPolicySpec,
      folderName: string,
      preview: LayoutPreviewResult,
      initialSizeBytes?: number | null,
      automaticParity?: boolean,
    ) => Promise<void> | void;
    onCancel?: () => void;
    onCalibrate?: () => Promise<void> | void;
  } = $props();

  const savedInit = untrack(() => (currentFolder ? presetFromPolicy(currentFolder.policy) : null));
  let preset = $state<PresetKey>(untrack(() => savedInit?.preset ?? initialPreset));
  let useParity = $state(untrack(() => savedInit?.useParity ?? initialUseParity));
  let scopeMode = $state<"auto" | "exact">(
    untrack(() => (currentFolder ? (currentFolder.policy.scope.mode === "exact" ? "exact" : "auto") : "auto")),
  );
  let selectedMembers = $state<string[]>(
    untrack(() => (currentFolder ? [...currentFolder.participatingMembers] : disks.map((d) => d.memberGuid))),
  );
  let diskRoles = $state<Record<string, DiskRole>>(
    untrack(() => {
      if (currentFolder) {
        const set = new Set(currentFolder.participatingMembers);
        return Object.fromEntries(
          disks.map((d) => [d.memberGuid, (set.has(d.memberGuid) ? "data" : "excluded") as DiskRole]),
        );
      }
      return Object.fromEntries(disks.map((d) => [d.memberGuid, "data" as DiskRole]));
    }),
  );

  let step = $state<"edit" | "confirm">("edit");
  let ackRisk = $state(false);
  let calibrating = $state(false);
  let initialSizeGib = $state("16");
  let useAvailable = $state(true);
  let cacheMode = $state<"writeThrough" | "writeBack">("writeThrough");

  const hasFastMirrorRole = $derived(
    preset === "custom" && disks.some((d) => d.media === "ssd" && diskRoles[d.memberGuid] === "fastMirror"),
  );

  // Prevent combining Fast mirror + Distributed parity (Design #5).
  $effect(() => {
    if (hasFastMirrorRole && useParity) {
      useParity = false;
    }
  });

  const policy = $derived(
    buildLayoutPolicy({
      preset,
      useParity: hasFastMirrorRole ? false : useParity,
      scopeMode,
      selectedMembers,
      diskRoles,
      disks,
      cacheMode,
    }),
  );

  const automatic = $derived(
    mode === "create" && (policy.recipe.kind === "parity" || policy.recipe.kind === "fastMirror") && useAvailable,
  );
  const isUnchanged = $derived(
    mode === "change" && currentFolder != null && policiesEqual(policy, currentFolder.policy),
  );

  const localPreview = $derived(
    computeLocalPreview({
      disks,
      policy,
      budget,
      hasPendingAllocations,
      currentFolder,
    }),
  );

  let serverPreview = $state<LayoutPreviewResult | null>(null);
  let previewState = $state<"loading" | "verified" | "error">("loading");
  let previewError = $state("");
  let previewSeq = 0;

  // Bind server preview strictly to current policy & requested allocation size; clear stale response immediately on change.
  $effect(() => {
    const reqPolicy = policy;
    const reqBytes = !automatic && showInitialSize && initialSizeBytes != null && initialSizeBytes > 0 ? initialSizeBytes : 0;
    const seq = ++previewSeq;
    serverPreview = null;
    previewState = "loading";
    previewError = "";
    const payload: Record<string, unknown> = {
      pool: poolId,
      policy: reqPolicy,
      requestedBytes: reqBytes,
      ...(mode === "change" && folderId ? { op: { op: "changeFolder", folder_id: folderId } } : {}),
    };
    void api
      .smartForecast("layout-preview", payload)
      .then((res) => {
        if (seq !== previewSeq) return;
        if (res && typeof res === "object" && "allocationPerTb" in res) {
          serverPreview = res as LayoutPreviewResult;
          previewState = "verified";
        } else {
          serverPreview = null;
          previewState = "error";
          previewError = "Server returned an unexpected preview response.";
        }
      })
      .catch((e) => {
        if (seq !== previewSeq) return;
        serverPreview = null;
        previewState = "error";
        previewError = e instanceof Error ? e.message : "Could not validate layout with server.";
      });
  });

  const preview = $derived(previewState === "verified" && serverPreview ? serverPreview : localPreview);
  const nameError = $derived.by(() => {
    if (mode !== "create") return "";
    const trimmed = folderName.trim();
    if (!trimmed) return "";
    if (!/^[a-z]/.test(trimmed)) return "Folder name must start with a lowercase letter (a–z).";
    if (!/^[a-z][a-z0-9_-]{0,31}$/.test(trimmed)) {
      return "Use only lowercase letters, numbers, hyphens, or underscores (up to 32 characters).";
    }
    if (takenNames.includes(trimmed)) return `This pool already has a folder called ${trimmed}. Choose another name.`;
    return "";
  });
  // Another person can take the name while this one is being reviewed.
  $effect(() => {
    if (nameError && !submitting) step = "edit";
  });
  const activePrereq = $derived(
    prereqError && previewState === "verified" && serverPreview && !isUnchanged
      ? prereqError(policy, serverPreview.participatingMembers, serverPreview)
      : null,
  );
  const showInitialSize = $derived.by(() => {
    if (mode !== "create") return false;
    const members = preview.participatingMembers;
    if (needsNewAllocation) return needsNewAllocation(policy, members);
    return (
      policy.recipe.kind === "single" ||
      policy.recipe.kind === "parity" ||
      policy.recipe.kind === "fastMirror"
    );
  });
  const parsedSizeGib = $derived.by(() => {
    if (automatic) return (preview.automaticMemberBytes ?? 0) / 2 ** 30;
    const raw = initialSizeGib.trim();
    if (!/^\d+$/.test(raw)) return null;
    const n = Number(raw);
    return Number.isSafeInteger(n) ? n : null;
  });
  const initialSizeBytes = $derived(
    showInitialSize && parsedSizeGib != null ? parsedSizeGib * 1024 * 1024 * 1024 : null,
  );
  const maxSizeGib = $derived(policy.recipe.kind === "fastMirror" ? 65536 : 16384);
  const sizeError = $derived.by(() => {
    if (!showInitialSize) return "";
    if (automatic && !parsedSizeGib) return "At least 1 GiB must be free on each disk after reserves.";
    if (parsedSizeGib == null || parsedSizeGib < 1) {
      return "Enter a whole number of GiB (at least 1 GiB).";
    }
    if (parsedSizeGib > maxSizeGib) {
      return policy.recipe.kind === "parity"
        ? "Initial size per disk cannot exceed 16,384 GiB for distributed parity."
        : policy.recipe.kind === "fastMirror"
          ? "Fast mirror size cannot exceed 65,536 GiB."
          : "Initial folder size cannot exceed 16,384 GiB.";
    }
    if (policy.recipe.kind === "fastMirror") {
      const maxAuto = preview.automaticMemberBytes ?? 0;
      if (!automatic && maxAuto > 0 && initialSizeBytes != null && initialSizeBytes > maxAuto) {
        return `Selected size (${parsedSizeGib} GiB) exceeds full Fast mirror capacity (${bytes(maxAuto)}).`;
      }
      return "";
    }
    const members = preview.participatingMembers;
    const allocs = members
      .map((g) => {
        const fromPreview = preview.allocationPerTb.find((a) => a.memberGuid === g)?.allocatableBytes;
        const fromDisk = disks.find((d) => d.memberGuid === g)?.allocatableBytes;
        return typeof fromPreview === "number" && Number.isFinite(fromPreview) ? fromPreview : fromDisk;
      })
      .filter((v): v is number => typeof v === "number" && Number.isFinite(v));
    if (allocs.length > 0 && initialSizeBytes != null) {
      const minFree = Math.min(...allocs);
      if (initialSizeBytes > minFree) {
        return `Selected size (${parsedSizeGib} GiB) exceeds free space on the smallest chosen disk (${bytes(minFree)}).`;
      }
    }
    return "";
  });
  const canProceed = $derived(
    previewState === "verified" &&
      serverPreview != null &&
      serverPreview.valid &&
      !activePrereq &&
      !isUnchanged &&
      (mode !== "create" || (folderName.trim().length > 0 && !nameError && !sizeError)),
  );
  const duringAccessText = $derived.by(() => {
    const ch = preview.change;
    if (!ch) return "";
    if (ch.mode === "online") return "During the move, files stay available.";
    if (ch.mode === "shortPause") return "During the move, saving pauses briefly.";
    return "During the move, this folder is offline.";
  });
  const targetSupportsSmbEdit = $derived(preview.change?.smbEditingSupported ?? !preview.change?.smbEditingBecomesReadonly);
  const afterAccessText = $derived(
    preview.change?.smbEditingBecomesReadonly
      ? "Editing will pause until the server verifies this layout."
      : "After the move, people with edit permission can save files over the network.",
  );
  const customDataCount = $derived(
    preset === "custom" ? disks.filter((d) => (diskRoles[d.memberGuid] ?? "data") === "data").length : 0,
  );
  const riskAckLabel = $derived.by(() => {
    if (preview.failuresTolerated === 0) {
      return preview.participatingMembers.length > 1
        ? "I understand that if any of these disks fails, I’ll lose all files in this folder."
        : "I understand that if this disk fails, I’ll lose all files in this folder.";
    }
    if (preview.change?.smbEditingBecomesReadonly) {
      return "I understand that anyone editing over the network will lose the ability to save.";
    }
    return "I understand that this change reduces disk failure protection for this folder.";
  });

  // Join before and after allocations by memberGuid so removed disks are NEVER dropped (Design #6).
  interface CombinedBar {
    memberGuid: string;
    label: string;
    beforeBytes: number;
    afterBytes: number;
    status: "added" | "removed" | "kept";
    lowSpace: boolean;
  }

  const combinedBars = $derived.by<CombinedBar[]>(() => {
    const beforeMap = new Map<string, DiskAllocation>(
      (preview.change?.beforePerDiskBytes ?? []).map((b) => [b.memberGuid, b]),
    );
    const afterMap = new Map<string, DiskAllocation>(preview.allocationPerTb.map((a) => [a.memberGuid, a]));
    const guids = new Set<string>([...beforeMap.keys(), ...afterMap.keys()]);
    const rows: CombinedBar[] = [];
    for (const guid of guids) {
      const b = beforeMap.get(guid);
      const a = afterMap.get(guid);
      const d = disks.find((x) => x.memberGuid === guid);
      const serial = d?.serial ? ` · ${d.serial}` : "";
      const model = d?.model ?? a?.model ?? b?.model ?? guid.slice(0, 8);
      rows.push({
        memberGuid: guid,
        label: `${model}${serial}`,
        beforeBytes: b?.modeledBytesPerTb ?? 0,
        afterBytes: a?.modeledBytesPerTb ?? 0,
        status: !b && a ? "added" : b && !a ? "removed" : "kept",
        // Only the server knows how much of a disk is free.
        lowSpace:
          previewState === "verified" && a && d ? isDiskLowSpace(d.sizeBytes, a.allocatableBytes, a.incrementalLvBytes) : false,
      });
    }
    return rows;
  });

  const maxBar = $derived(
    Math.max(1, ...combinedBars.map((r) => Math.max(r.beforeBytes, r.afterBytes))),
  );

  const curFailures = $derived.by(() => {
    if (!currentFolder) return 0;
    const r = currentFolder.policy.recipe;
    if (r.kind === "copies") return Math.max(0, r.n - 1);
    if (r.kind === "parity") return r.p;
    if (r.kind === "fastMirror") return 1;
    return 0;
  });

  const losesProtectionOrEdit = $derived(
    Boolean(
      (mode === "change" && preview.failuresTolerated < curFailures) ||
        preview.change?.smbEditingBecomesReadonly ||
        (mode === "create" && preview.failuresTolerated === 0),
    ),
  );

  const announcement = $derived.by(() => {
    if (previewState === "loading") return "Checking layout with server…";
    if (previewState === "error") return `Preview unavailable: ${previewError}`;
    if (!preview.valid) return preview.refusals[0]?.message ?? "Layout needs adjustment.";
    if (isUnchanged) return "Current layout selected; no changes pending.";
    return `${preview.failuresTolerated} disk failure${preview.failuresTolerated === 1 ? "" : "s"} tolerated.`;
  });

  function toggleMember(guid: string) {
    if (selectedMembers.includes(guid)) {
      selectedMembers = selectedMembers.filter((g) => g !== guid);
    } else {
      selectedMembers = [...selectedMembers, guid];
    }
  }

  function setRole(guid: string, role: DiskRole) {
    diskRoles = { ...diskRoles, [guid]: role };
  }

  async function runCalibrate() {
    if (!onCalibrate || calibrating) return;
    calibrating = true;
    try {
      await onCalibrate();
    } finally {
      calibrating = false;
    }
  }

  const modeBadge = (m: "online" | "shortPause" | "offline") =>
    m === "online" ? "Files stay available" : m === "shortPause" ? "Brief cutover pause" : "Offline transfer";
</script>

<div class="builder">
  <p class="sr-only" aria-live="polite">{announcement}</p>

  {#if step === "edit"}
    <div class="scroll-body">
      {#if mode === "create"}
        <div>
          <TextField
            label="Folder name"
            bind:value={folderName}
            placeholder="media"
            hint={t("folder-name-rule")}
            error={nameError || undefined}
          />
        </div>
      {/if}

      <fieldset class="group reset-fs">
        <legend class="label">Layout preset</legend>
        <div class="presets">
          {#each LAYOUT_PRESETS as item (item.key)}
            {@const unavailNote =
              item.key === "superFast" &&
              !(disks.some((d) => d.media === "ssd") && disks.some((d) => d.media === "hdd"))
                ? "Needs 1 SSD and 1 HDD"
                : item.key === "superSafe" && disks.length < 3
                  ? "Needs 3 disks"
                  : (item.key === "safe" || item.key === "fast") && disks.length < 2
                    ? "Needs 2 disks"
                    : null}
            <label class="preset-card" class:active={preset === item.key}>
              <input
                class="sr-only"
                type="radio"
                name="layout-preset"
                value={item.key}
                checked={preset === item.key}
                onchange={() => (preset = item.key)}
              />
              <span class="preset-head">
                <strong>{item.label}</strong>
                {#if preset === item.key}<Icon name="check" size={14} />{/if}
              </span>
              <span class="preset-tag">{t(`folder-preset-${item.key}`)}</span>
              {#if unavailNote}
                <span class="preset-unavail">{unavailNote}</span>
              {/if}
            </label>
          {/each}
        </div>
      </fieldset>

      {#if preset === "safe" || preset === "custom"}
        <div class="option-row">
          <div class="opt-copy">
            <strong>Distributed parity</strong>
            <p class="muted">
              {#if hasFastMirrorRole}
                Unavailable while an SSD is assigned to Fast mirror. Change SSD role to Data or Not used to enable distributed parity.
              {:else}
                Spreads 1 disk's worth of parity across all chosen disks (needs at least 3 disks).
              {/if}
            </p>
          </div>
          <Switch bind:checked={useParity} disabled={hasFastMirrorRole} label="Enable distributed parity" />
        </div>
      {/if}

      {#if preset !== "custom"}
        <fieldset class="option-row reset-fs">
          <legend class="sr-only">Disk selection</legend>
          <div class="opt-copy">
            <div class="opt-title" aria-hidden="true">Disk selection</div>
            <p class="muted">
              {scopeMode === "auto"
                ? "Auto uses any eligible disk in this pool as it grows."
                : "Explicit choice pins this folder to the disks you select below."}
            </p>
          </div>
          <div class="seg-buttons">
            <label class="pill" class:selected={scopeMode === "auto"}>
              <input
                class="sr-only"
                type="radio"
                name="disk-scope"
                value="auto"
                checked={scopeMode === "auto"}
                onchange={() => (scopeMode = "auto")}
              />
              {#if scopeMode === "auto"}<Icon name="check" size={12} />{/if}
              Auto
            </label>
            <label class="pill" class:selected={scopeMode === "exact"}>
              <input
                class="sr-only"
                type="radio"
                name="disk-scope"
                value="exact"
                checked={scopeMode === "exact"}
                onchange={() => (scopeMode = "exact")}
              />
              {#if scopeMode === "exact"}<Icon name="check" size={12} />{/if}
              Choose disks
            </label>
          </div>
        </fieldset>
      {/if}

      {#if preset === "custom" || scopeMode === "exact"}
        <div class="group">
          <div class="label">{preset === "custom" ? "Per-disk roles" : "Participating disks"}</div>
          {#if preset === "custom"}
            <p class="muted">
              SSD roles: <strong>Cache</strong> speeds up reads without adding a protected copy; <strong>Fast mirror</strong> keeps a copy on SSD{useParity ? " (turn off distributed parity to select Fast mirror)" : ""}.
            </p>
          {/if}
          <div class="disk-list">
            {#each disks as d (d.memberGuid)}
              <div class="disk-row">
                <div class="disk-meta">
                  <strong>{d.model}</strong>
                  <span class="muted">
                    {d.serial} · {d.media === "unknown" ? "Media unknown" : d.media.toUpperCase()} · {d.allocatableBytes != null ? `${bytes(d.allocatableBytes)} free` : "Free space unknown"}
                  </span>
                </div>
                {#if preset === "custom"}
                  <fieldset class="role-pills reset-fs" aria-label={`Role for ${d.model} ${d.serial}`}>
                    {#each availableRolesForMedia(d.media) as r (r)}
                      {@const roleDisabled = r === "fastMirror" && useParity}
                      <label
                        class="pill"
                        class:selected={(diskRoles[d.memberGuid] ?? "data") === r}
                        class:disabled={roleDisabled}
                        title={roleDescription(r)}
                      >
                        <input
                          class="sr-only"
                          type="radio"
                          name={"role-" + d.memberGuid}
                          value={r}
                          disabled={roleDisabled}
                          checked={(diskRoles[d.memberGuid] ?? "data") === r}
                          onchange={() => setRole(d.memberGuid, r)}
                        />
                        {#if (diskRoles[d.memberGuid] ?? "data") === r}<Icon name="check" size={12} />{/if}
                        {roleLabel(r)}
                      </label>
                    {/each}
                  </fieldset>
                {:else}
                  <input
                    type="checkbox"
                    checked={selectedMembers.includes(d.memberGuid)}
                    onchange={() => toggleMember(d.memberGuid)}
                    aria-label={"Include " + d.model + " " + d.serial}
                  />
                {/if}
              </div>
            {/each}
          </div>
        </div>
      {/if}

      {#if policy.cache && policy.cache.members.length > 0}
        <div class="group">
          <div class="group-head">
            <span class="group-label">SSD cache mode</span>
          </div>
          <fieldset class="role-pills" aria-label="SSD cache mode">
            <label class="role-pill" class:selected={cacheMode === "writeThrough"}>
              <input type="radio" name="cache-mode" value="writeThrough" bind:group={cacheMode} />
              Write-through (read cache)
            </label>
            <label class="role-pill" class:selected={cacheMode === "writeBack"}>
              <input type="radio" name="cache-mode" value="writeBack" bind:group={cacheMode} />
              Write-back (2 SSDs required)
            </label>
          </fieldset>
          {#if cacheMode === "writeBack"}
            <p class="hint">
              {t("smart-write-back-risk")}
            </p>
          {/if}
          <p class="hint">{t("smart-cache-pause")}</p>
        </div>
      {/if}

      {#if mode === "create" && policy.recipe.kind === "parity"}
        <p class="parity-plain-hint">
          {#if policy.recipe.p === 2}
            <strong>Double parity — survives up to 2 disk failures.</strong>
            Fixed double-parity set (no automatic spanning).
          {:else if policy.scope.mode === "exact"}
            <strong>Pinned single-parity set — survives 1 disk failure.</strong>
            Pinned to the selected disks and will not auto-grow when new disks are added.
          {:else}
            <strong>One folder across the pool — grows automatically when you add disks.</strong>
            If 1 disk fails, nothing is lost. Once spanning multiple groups, losing 2 disks in one group loses that group's files while other groups stay readable.
          {/if}
        </p>
        {#if showInitialSize || preview.automaticMemberBytes}
          <Switch bind:checked={useAvailable} label={showInitialSize ? "Use all matching free space" : "Create a new set with the remaining space"} />
        {/if}
        {#if automatic && preview.automaticMemberBytes}
          <p>New parity set · {bytes(preview.automaticMemberBytes)} per disk after reserves. Larger sets can take hours or days to prepare and rebuild. The server verifies free space again before starting.</p>
        {:else if !showInitialSize}
          <p>This folder will share the existing parity set and its remaining space.</p>
        {/if}
      {/if}
      {#if mode === "create" && policy.recipe.kind === "fastMirror"}
        <Switch bind:checked={useAvailable} label="Use full SSD capacity" />
        {#if automatic && preview.automaticMemberBytes}
          <p>Fast mirror · {bytes(preview.automaticMemberBytes)} — full capacity of your selected SSDs after reserves.</p>
        {/if}
      {/if}
      {#if mode === "create" && policy.scope.mode === "auto" && policy.recipe.kind === "copies"}
        <p>Uses an existing matching area or creates one on the selected disks. The area grows as you write.</p>
      {/if}
      {#if showInitialSize && !automatic}
        <div class="group">
          <TextField
            label={policy.recipe.kind === "parity" ? "Initial size per disk (GiB)" : policy.recipe.kind === "fastMirror" ? "Fast mirror size (GiB)" : "Initial folder size (GiB)"}
            inputmode="numeric"
            bind:value={initialSizeGib}
            placeholder="16"
            hint={policy.recipe.kind === "parity"
              ? preview.valid && preview.participatingMembers.length >= 3 && parsedSizeGib != null && parsedSizeGib >= 1
                ? `${parsedSizeGib} GiB per disk · ${parsedSizeGib * (preview.participatingMembers.length - 1)} GiB before filesystem and integrity overhead (${preview.participatingMembers.length} disks, 1 disk's worth of distributed parity; max 16,384 GiB per disk).`
                : "Allocates this size on each chosen disk (1–16,384 GiB per disk; needs at least 3 disks)."
              : policy.recipe.kind === "fastMirror"
                ? "Allocates this size on both the SSD and HDD sides (1–65,536 GiB)."
                : "Allocates a dedicated single-disk area of this size on the chosen disk (1–16,384 GiB)."}
            error={sizeError || undefined}
          />
        </div>
      {/if}

      <div class="preview-card">
        <div class="preview-head">
          <strong>Live layout preview</strong>
          {#if previewState === "loading"}
            <Badge tone="neutral">Checking…</Badge>
          {:else if previewState === "error"}
            <Badge tone="warning">Estimate only</Badge>
          {:else if preview.valid}
            <Badge tone="neutral">
              {preview.failuresTolerated} failure{preview.failuresTolerated === 1 ? "" : "s"} tolerated
            </Badge>
          {:else}
            <Badge tone="warning">Needs adjustment</Badge>
          {/if}
        </div>

        {#if previewState === "error"}
          <div class="alert warning">
            <Icon name="triangle-alert" size={15} />
            <span>
              <strong>Server preview unavailable — estimate only.</strong> {previewError} Submission stays disabled until the server validates this layout.
            </span>
          </div>
        {/if}

        <p class="summary">
          {preview.valid ? preview.failureSummary : (preview.refusals[0]?.message ?? "Adjust your selections to continue.")}
        </p>

        <div class="stats">
          <div class="stat">
            <span class="stat-label">Layout capacity</span>
            <strong>{mode === "create" && policy.recipe.kind === "parity" && !showInitialSize && !(automatic && preview.automaticMemberBytes)
              ? "Shared with existing folders"
              : preview.usableBytes != null ? bytes(preview.usableBytes) : "Unknown"}</strong>
            <span class="muted">
              {preview.capacityApproximate ? "Approximate — free space not yet checked" : showInitialSize && initialSizeBytes != null && !sizeError ? "Verified fit · free space checked" : "Free space checked"}
              {#if preview.capacityApproximate && onCalibrate && canCalibrate}
                · <button type="button" class="link-btn" disabled={calibrating} onclick={runCalibrate}>
                  {calibrating ? "Refreshing…" : "Refresh free space"}
                </button>
              {/if}
            </span>
          </div>
          <div class="stat">
            <span class="stat-label">Estimated max speed</span>
            {#if preview.speedEstimate.calibrated}
              <strong>
                {preview.speedEstimate.singleStreamReadMbS} MB/s read · {preview.speedEstimate.sustainedWriteMbS} MB/s write
              </strong>
              <span class="muted">
                Buffered read estimate (writes inferred; repeated reads can reflect page cache){formatSampleAge(preview.speedEstimate.sampleAgeSeconds) ? ` · ${formatSampleAge(preview.speedEstimate.sampleAgeSeconds)}` : ""}
              </span>
            {:else}
              <strong>Unknown</strong>
              <span class="muted">
                {#if onCalibrate && canCalibrate}
                  Run calibration to estimate speed ·
                  <button type="button" class="link-btn" disabled={calibrating} onclick={runCalibrate}>
                    {calibrating ? "Calibrating…" : "Calibrate disks"}
                  </button>
                {:else}
                  Disk calibration is unavailable while the pool has an active job or unhealthy parity set
                {/if}
              </span>
            {/if}
          </div>
        </div>

        <div class="group">
          <div class="label">
            {preview.change
              ? "Space used for every 1 TB you save (before → after)"
              : "Space used for every 1 TB you save"}
          </div>
          <div class="bars">
            {#each combinedBars as row (row.memberGuid)}
              <div class="bar-row">
                <div class="bar-top">
                  <span class="bar-name">
                    {row.label}
                    {#if preview.change && row.status === "added"}
                      <Badge tone="neutral">Added</Badge>
                    {:else if preview.change && row.status === "removed"}
                      <Badge tone="warning">Removed</Badge>
                    {/if}
                    {#if row.lowSpace}
                      <Badge tone="warning">Low space</Badge>
                    {/if}
                  </span>
                  <span class="bar-val">
                    {#if preview.change}
                      Before {bytes(row.beforeBytes)} → After {bytes(row.afterBytes)}
                    {:else}
                      {bytes(row.afterBytes)}
                    {/if}
                  </span>
                </div>
                <div class="bar-tracks">
                  {#if preview.change}
                    <div class="bar-track-wrap">
                      <span class="bar-legend">Before</span>
                      <div class="bar-track">
                        <div class="bar-fill before-fill" style:width={(row.beforeBytes / maxBar) * 100 + "%"}></div>
                      </div>
                    </div>
                  {/if}
                  <div class="bar-track-wrap">
                    {#if preview.change}<span class="bar-legend">After</span>{/if}
                    <div class="bar-track">
                      <div class="bar-fill" style:width={(row.afterBytes / maxBar) * 100 + "%"}></div>
                    </div>
                  </div>
                </div>
              </div>
            {/each}
          </div>
        </div>

        {#if preview.change && !isUnchanged}
          <div class="change-box">
            <div class="preview-head">
              <strong>Change plan</strong>
              <Badge tone={preview.change.mode === "online" ? "neutral" : "warning"}>
                {modeBadge(preview.change.mode)}
              </Badge>
            </div>
            <div class="change-grid">
              <div>
                <span class="stat-label">Data to move</span>
                <strong>{preview.change.bytesToMove != null ? `${bytes(preview.change.bytesToMove)} (full-copy estimate)` : "Unknown"}</strong>
              </div>
              <div>
                <span class="stat-label">Estimated time</span>
                <strong>{formatEta(preview.change.estimatedSeconds)}</strong>
              </div>
            </div>
            <p class="muted">{preview.change.protectionDuringChange}</p>
            <p class="muted">{preview.change.releaseNote}</p>
            <div class="alert" class:warning={!targetSupportsSmbEdit || preview.change.mode !== "online"} class:info={targetSupportsSmbEdit && preview.change.mode === "online"}>
              <Icon name={!targetSupportsSmbEdit || preview.change.mode !== "online" ? "triangle-alert" : "info"} size={16} />
              <span>
                <strong>{duringAccessText}</strong> {afterAccessText}
              </span>
            </div>
          </div>
        {:else if isUnchanged}
          <p class="muted">No changes selected yet. Pick a different preset or disk set to preview a layout change.</p>
        {/if}

        {#if activePrereq}
          <div class="alert warning" role="alert">
            <Icon name="triangle-alert" size={15} />
            <span>{activePrereq}</span>
          </div>
        {/if}

        {#if preview.refusals.length}
          <div class="alerts">
            {#each preview.refusals as ref (ref.code)}
              <div class="alert danger">
                <Icon name="triangle-alert" size={15} />
                <span>{ref.message}</span>
              </div>
            {/each}
          </div>
        {/if}
        {#if preview.warnings.length}
          <div class="alerts">
            {#each preview.warnings as w}
              <div class="alert info">
                <Icon name="info" size={15} />
                <span>{w}</span>
              </div>
            {/each}
          </div>
        {/if}

        {#if preview.hostBudget}
          <details class="tech-details" open={preview.refusals.some((r) => r.code === "mapping-cap")}>
            <summary>Server slice limits</summary>
            <p class="muted">{formatMappingCap(preview.hostBudget)}</p>
          </details>
        {/if}
      </div>
    </div>

    <div class="footer-actions">
      {#if message}<p class="message" role="status">{message}</p>{/if}
      {#if onCancel}
        <Button onclick={onCancel}>Cancel</Button>
      {/if}
      {#if onSubmit}
        <Button
          variant="primary"
          disabled={!canProceed}
          onclick={() => {
            ackRisk = false;
            step = "confirm";
          }}
        >
          {mode === "create" ? "Review folder" : "Review layout change"}
        </Button>
      {/if}
    </div>
  {:else}
    <div class="scroll-body">
      <div class="confirm-card">
        <strong>{mode === "create" ? `Confirm new folder · ${folderName.trim()}` : `Confirm layout change · ${folderName}`}</strong>
        <p class="muted">{preview.failureSummary}</p>

        {#if mode === "change"}
          <div class="change-grid">
            <div>
              <span class="stat-label">Protection before</span>
              <strong>{curFailures} disk failure{curFailures === 1 ? "" : "s"}</strong>
            </div>
            <div>
              <span class="stat-label">Protection after</span>
              <strong>{preview.failuresTolerated} disk failure{preview.failuresTolerated === 1 ? "" : "s"}</strong>
            </div>
          </div>
          {@const added = combinedBars.filter((b) => b.status === "added")}
          {@const removed = combinedBars.filter((b) => b.status === "removed")}
          {#if added.length}
            <p class="muted"><strong>Disks added:</strong> {added.map((a) => a.label).join(", ")}</p>
          {/if}
          {#if removed.length}
            <p class="muted"><strong>Disks removed:</strong> {removed.map((r) => r.label).join(", ")}</p>
          {/if}
          {#if preview.change && !isUnchanged}
            <p class="muted">
              <strong>Data to move:</strong> {preview.change.bytesToMove != null ? `${bytes(preview.change.bytesToMove)} (full-copy estimate)` : "Unknown"} · {formatEta(preview.change.estimatedSeconds)}
            </p>
            <div class="alert" class:warning={!targetSupportsSmbEdit || preview.change.mode !== "online"} class:info={targetSupportsSmbEdit && preview.change.mode === "online"}>
              <Icon name={!targetSupportsSmbEdit || preview.change.mode !== "online" ? "triangle-alert" : "info"} size={16} />
              <span><strong>{duringAccessText}</strong> {afterAccessText}</span>
            </div>
          {/if}
        {:else}
          <p class="muted">
            <strong>Disks:</strong> {combinedBars.map((b) => b.label).join(", ")}
          </p>
          {#if (showInitialSize || automatic) && parsedSizeGib != null && parsedSizeGib >= 1}
            <p class="muted">
              <strong>Initial allocation:</strong>
              {formatInitialAllocation(policy.recipe, parsedSizeGib, preview.participatingMembers.length)}
            </p>
          {/if}
          {#if policy.recipe.kind === "parity"}
            <div class="alert info">
              <Icon name="info" size={16} />
              <span>Network editing starts after the server verifies parity and checks the filesystem. New sets can take hours or days to prepare.</span>
            </div>
          {:else if policy.recipe.kind === "single"}
            <div class="alert info">
              <Icon name="info" size={16} />
              <span>Unsafe folders are writable over SMB, with no redundancy: losing this disk loses its files.</span>
            </div>
          {/if}
        {/if}

        {#if losesProtectionOrEdit}
          <label class="ack-row">
            <input type="checkbox" bind:checked={ackRisk} />
            <span>{riskAckLabel}</span>
          </label>
        {/if}
      </div>
    </div>

    <div class="footer-actions">
      {#if message}<p class="message" role="status">{message}</p>{/if}
      <Button disabled={submitting} onclick={() => (step = "edit")}>Back</Button>
      {#if onSubmit && serverPreview}
        <Button
          variant="primary"
          disabled={!canProceed || submitting || (losesProtectionOrEdit && !ackRisk)}
          onclick={() => onSubmit(policy, folderName.trim(), serverPreview!, initialSizeBytes, automatic)}
        >
          {submitting ? "Submitting…" : mode === "create" ? "Create folder" : "Apply layout"}
        </Button>
      {/if}
    </div>
  {/if}
</div>

<style>
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip: rect(0 0 0 0);
    white-space: nowrap;
  }
  .reset-fs {
    border: 0;
    margin: 0;
    padding: 0;
    min-width: 0;
  }
  .builder {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
    min-width: 0;
  }
  .scroll-body {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
    min-width: 0;
  }
  .group {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-3);
    min-width: 0;
  }
  .label,
  .stat-label {
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text-muted);
    text-transform: uppercase;
    letter-spacing: 0.03em;
  }
  .presets {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    grid-auto-rows: 1fr;
    gap: var(--enz-space-3);
  }
  .preset-card {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 3px;
    padding: var(--enz-space-4) var(--enz-space-4);
    border-radius: var(--enz-shape-card);
    border: 1.5px solid var(--enz-border);
    background: var(--enz-surface);
    color: var(--enz-text);
    text-align: left;
    cursor: pointer;
    min-width: 0;
  }
  .preset-card:has(input:focus-visible),
  .pill:has(input:focus-visible) {
    outline: 2px solid var(--enz-accent);
    outline-offset: 2px;
  }
  .preset-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    width: 100%;
    gap: 6px;
  }
  .preset-card strong {
    font-size: var(--enz-text-body);
  }
  .preset-tag {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }
  .preset-unavail {
    display: inline-block;
    margin-top: 2px;
    padding: 2px 7px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-warning-soft);
    color: var(--enz-text);
    font-size: var(--enz-text-caption);
    font-weight: var(--enz-weight-medium);
    white-space: normal;
    line-height: 1.3;
  }
  .preset-card.active {
    border-color: var(--enz-accent);
    background: var(--enz-accent-soft);
  }
  .option-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    padding: var(--enz-space-4) var(--enz-space-5);
    border-radius: var(--enz-shape-card);
    border: 1px solid var(--enz-border);
    background: var(--enz-surface-elevated);
    flex-wrap: wrap;
  }
  .opt-copy {
    flex: 1 1 220px;
    min-width: 0;
  }
  .opt-title {
    font-weight: var(--enz-weight-semibold);
    font-size: var(--enz-text-body);
  }
  .seg-buttons,
  .role-pills {
    display: flex;
    gap: var(--enz-space-2);
    flex-wrap: wrap;
  }
  .pill {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 5px 11px;
    border-radius: var(--enz-radius-full);
    border: 1.5px solid var(--enz-border-strong);
    background: var(--enz-surface);
    color: var(--enz-text);
    font-size: var(--enz-text-footnote);
    cursor: pointer;
    user-select: none;
  }
  /* High contrast (>= 7:1) in both light and dark themes (Design #12). */
  .pill.selected {
    border-color: var(--enz-accent);
    background: var(--enz-accent-soft);
    color: var(--enz-text);
    font-weight: var(--enz-weight-semibold);
  }
  .pill.disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }
  .disk-list {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
  }
  .disk-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    padding: var(--enz-space-3) var(--enz-space-4);
    border-radius: var(--enz-shape-row);
    border: 1px solid var(--enz-border);
    background: var(--enz-surface);
    flex-wrap: wrap;
  }
  .disk-meta {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .preview-card,
  .confirm-card {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
    padding: var(--enz-space-5);
    border-radius: var(--enz-shape-card);
    border: 1px solid var(--enz-border-strong);
    background: var(--enz-surface-elevated);
    min-width: 0;
  }
  .preview-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
  }
  .summary {
    margin: 0;
    font-size: var(--enz-text-body);
  }
  .stats,
  .change-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: var(--enz-space-4);
  }
  .stat {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .bars {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-3);
  }
  .bar-row {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--enz-text-footnote);
  }
  .bar-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
  }
  .bar-name {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    overflow-wrap: anywhere;
  }
  .bar-tracks {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .bar-track-wrap {
    display: grid;
    grid-template-columns: auto 1fr;
    align-items: center;
    gap: 8px;
  }
  .bar-legend {
    font-size: var(--enz-text-caption);
    color: var(--enz-text-muted);
    min-width: 42px;
  }
  .bar-track {
    height: 8px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-surface-alt);
    overflow: hidden;
    grid-column: -1 / 1;
  }
  .bar-track-wrap:has(.bar-legend) .bar-track {
    grid-column: 2;
  }
  .bar-fill {
    height: 100%;
    border-radius: var(--enz-radius-full);
    background: var(--enz-accent);
  }
  /* >= 3.5:1 contrast against track in both light and dark themes (Design #12). */
  .bar-fill.before-fill {
    background: var(--enz-text-muted);
    opacity: 0.78;
  }
  .bar-val {
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-caption);
    color: var(--enz-text-muted);
  }
  .change-box {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-3);
    padding: var(--enz-space-4);
    border-radius: var(--enz-shape-row);
    border: 1px solid var(--enz-border);
    background: var(--enz-surface);
  }
  .alerts {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
  }
  .alert {
    display: flex;
    align-items: flex-start;
    gap: var(--enz-space-3);
    padding: var(--enz-space-3) var(--enz-space-4);
    border-radius: var(--enz-shape-row);
    font-size: var(--enz-text-footnote);
    color: var(--enz-text);
  }
  .alert.danger {
    background: var(--enz-danger-soft);
    border-left: 3px solid var(--enz-danger);
  }
  .alert.warning {
    background: var(--enz-warning-soft);
    border-left: 3px solid var(--enz-warning, var(--enz-accent));
  }
  .alert.info {
    background: var(--enz-surface-alt);
    color: var(--enz-text-muted);
  }
  .muted {
    margin: 0;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    overflow-wrap: anywhere;
  }
  .tech-details {
    border-top: 1px solid var(--enz-border);
    padding-top: var(--enz-space-3);
    font-size: var(--enz-text-footnote);
  }
  .tech-details summary {
    cursor: pointer;
    color: var(--enz-text-muted);
    font-weight: var(--enz-weight-medium);
  }
  .link-btn {
    border: none;
    background: none;
    color: var(--enz-accent);
    padding: 0;
    font: inherit;
    cursor: pointer;
    text-decoration: underline;
  }
  .ack-row {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    font-size: var(--enz-text-footnote);
    cursor: pointer;
  }
  /* The dialog's body scrolls; the buttons stay in view over its padding. */
  .footer-actions {
    position: sticky;
    bottom: calc(-1 * var(--enz-space-10));
    z-index: 1;
    display: flex;
    justify-content: flex-end;
    gap: var(--enz-space-3);
    margin: 0 calc(-1 * var(--enz-space-10)) calc(-1 * var(--enz-space-10));
    padding: var(--enz-space-6) var(--enz-space-10) var(--enz-space-10);
    background: var(--enz-surface-elevated);
    border-top: 1px solid var(--enz-border);
    flex-wrap: wrap;
  }
  .message { flex: 1 0 100%; max-height: 30vh; margin: 0; overflow-y: auto; overflow-wrap: anywhere; }
  @media (max-width: 600px) {
    .presets {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
    .stats,
    .change-grid {
      grid-template-columns: 1fr;
    }
    .disk-row {
      flex-direction: column;
      align-items: flex-start;
    }
  }
  @media (max-width: 360px) {
    .presets {
      grid-template-columns: 1fr;
    }
  }
</style>
