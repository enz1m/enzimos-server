<script lang="ts">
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
    formatParityShare,
    roleLabel,
    type DiskInfo,
    type DiskRole,
    type HostBudgetSummary,
    type LayoutPolicySpec,
    type LayoutPreviewResult,
    type PresetKey,
  } from "./layout";

  let {
    mode = "create",
    poolId,
    folderId = "",
    folderName = $bindable(""),
    disks,
    budget,
    hasPendingAllocations = false,
    currentFolder = null,
    initialPreset = "safe",
    initialUseParity = false,
    onSubmit,
    onCalibrate,
  }: {
    mode?: "create" | "change";
    poolId: string;
    folderId?: string;
    folderName?: string;
    disks: DiskInfo[];
    budget: HostBudgetSummary;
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
    onSubmit?: (policy: LayoutPolicySpec, folderName: string) => void;
    onCalibrate?: () => void;
  } = $props();

  let preset = $state<PresetKey>(untrack(() => initialPreset));
  let useParity = $state(untrack(() => initialUseParity));
  let scopeMode = $state<"auto" | "exact">(untrack(() => (currentFolder ? "exact" : "auto")));
  let selectedMembers = $state<string[]>(
    untrack(() => (currentFolder ? [...currentFolder.participatingMembers] : disks.map((d) => d.memberGuid))),
  );
  let diskRoles = $state<Record<string, DiskRole>>(
    untrack(() => Object.fromEntries(disks.map((d) => [d.memberGuid, "data" as DiskRole]))),
  );

  const policy = $derived(
    buildLayoutPolicy({
      preset,
      useParity,
      scopeMode,
      selectedMembers,
      diskRoles,
      disks,
    }),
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
  let previewSeq = 0;

  $effect(() => {
    const reqPolicy = policy;
    const seq = ++previewSeq;
    const payload: Record<string, unknown> = {
      pool: poolId,
      policy: reqPolicy,
      requestedBytes: 0,
      ...(mode === "change" && folderId ? { op: { op: "changeFolder", folder_id: folderId } } : {}),
    };
    void api
      .smartForecast("layout-preview", payload)
      .then((res) => {
        if (seq === previewSeq && res && typeof res === "object" && "allocationPerTb" in res) {
          serverPreview = res as LayoutPreviewResult;
        }
      })
      .catch(() => {
        if (seq === previewSeq) serverPreview = null;
      });
  });

  const preview = $derived(serverPreview ?? localPreview);
  const maxBar = $derived(
    Math.max(
      1,
      ...preview.allocationPerTb.map((a) => a.modeledBytesPerTb),
      ...(preview.change?.beforePerDiskBytes.map((a) => a.modeledBytesPerTb) ?? []),
    ),
  );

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

  const modeBadge = (m: "online" | "shortPause" | "offline") =>
    m === "online" ? "Online · no downtime" : m === "shortPause" ? "Brief cutover pause" : "Offline transfer";
</script>

<div class="builder">
  {#if mode === "create"}
    <TextField label="Folder name" bind:value={folderName} placeholder="media" />
  {/if}

  <div class="group">
    <div class="label">Layout preset</div>
    <div class="presets" role="radiogroup" aria-label="Layout preset">
      {#each LAYOUT_PRESETS as item (item.key)}
        <button
          type="button"
          class="preset-card"
          class:active={preset === item.key}
          role="radio"
          aria-checked={preset === item.key}
          onclick={() => (preset = item.key)}
        >
          <strong>{item.label}</strong>
          <span>{item.tagline}</span>
        </button>
      {/each}
    </div>
  </div>

  {#if preset === "safe" || preset === "custom"}
    <div class="option-row">
      <div>
        <strong>Distributed parity</strong>
        <p class="muted">
          Spreads 1 disk's worth of parity across all chosen disks (needs at least 3 disks). Never uses a dedicated parity disk.
        </p>
      </div>
      <Switch bind:checked={useParity} label="Enable distributed parity" />
    </div>
  {/if}

  {#if preset !== "custom"}
    <div class="option-row">
      <div>
        <strong>Disk selection</strong>
        <p class="muted">
          {scopeMode === "auto"
            ? "Auto uses any eligible disk in this pool as it grows."
            : "Explicit choice pins this folder to the disks you select below."}
        </p>
      </div>
      <div class="seg-buttons">
        <button type="button" class:selected={scopeMode === "auto"} onclick={() => (scopeMode = "auto")}>Auto</button>
        <button type="button" class:selected={scopeMode === "exact"} onclick={() => (scopeMode = "exact")}>
          Choose disks
        </button>
      </div>
    </div>
  {/if}

  {#if preset === "custom" || scopeMode === "exact"}
    <div class="group">
      <div class="label">{preset === "custom" ? "Per-disk roles" : "Participating disks"}</div>
      <div class="disk-list">
        {#each disks as d (d.memberGuid)}
          <div class="disk-row">
            <div class="disk-meta">
              <strong>{d.model}</strong>
              <span class="muted">
                {d.serial} · {d.media.toUpperCase()} · {bytes(d.allocatableBytes)} free
              </span>
            </div>
            {#if preset === "custom"}
              <div class="role-pills">
                {#each availableRolesForMedia(d.media) as r (r)}
                  <button
                    type="button"
                    class:selected={(diskRoles[d.memberGuid] ?? "data") === r}
                    onclick={() => setRole(d.memberGuid, r)}
                  >
                    {roleLabel(r)}
                  </button>
                {/each}
              </div>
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

  <div class="preview-card" aria-live="polite">
    <div class="preview-head">
      <strong>Live layout preview</strong>
      {#if preview.valid}
        <Badge tone="neutral">{preview.failuresTolerated} failure{preview.failuresTolerated === 1 ? "" : "s"} tolerated</Badge>
      {:else}
        <Badge tone="warning">Needs adjustment</Badge>
      {/if}
    </div>

    <p class="summary">{preview.failureSummary}</p>

    {#if policy.recipe.kind === "parity" && preview.participatingMembers.length >= 3}
      <p class="parity-note">
        <Icon name="shield" size={14} />
        <span>{formatParityShare(policy.recipe.p, preview.participatingMembers.length)}</span>
      </p>
    {/if}

    <div class="stats">
      <div class="stat">
        <span class="stat-label">Usable space</span>
        <strong>{bytes(preview.usableBytes)}</strong>
        <span class="muted">{preview.capacityApproximate ? "Approximate (free-extent witness pending)" : "Verified via VG free extents"}</span>
      </div>
      <div class="stat">
        <span class="stat-label">Estimated max speed</span>
        {#if preview.speedEstimate.calibrated}
          <strong>
            {preview.speedEstimate.singleStreamReadMbS} MB/s read · {preview.speedEstimate.sustainedWriteMbS} MB/s write
          </strong>
          <span class="muted">Estimated from calibrated disk speeds</span>
        {:else}
          <strong>Unknown</strong>
          <span class="muted">
            Run calibration to estimate speed
            {#if onCalibrate}
              · <button type="button" class="link-btn" onclick={onCalibrate}>Calibrate disks</button>
            {/if}
          </span>
        {/if}
      </div>
    </div>

    <div class="group">
      <div class="label">
        {preview.change ? "Per-disk allocation per 1 TB (before → after)" : "Per-disk allocation per 1 TB of data"}
      </div>
      <div class="bars">
        {#each preview.allocationPerTb as alloc (alloc.memberGuid)}
          {@const before = preview.change?.beforePerDiskBytes.find((b) => b.memberGuid === alloc.memberGuid)}
          <div class="bar-row">
            <span class="bar-name">{alloc.model}</span>
            <div class="bar-tracks">
              {#if before}
                <div class="bar-track before" title={"Before: " + bytes(before.modeledBytesPerTb)}>
                  <div class="bar-fill muted-fill" style:width={(before.modeledBytesPerTb / maxBar) * 100 + "%"}></div>
                </div>
              {/if}
              <div class="bar-track" title={"After: " + bytes(alloc.modeledBytesPerTb)}>
                <div class="bar-fill" style:width={(alloc.modeledBytesPerTb / maxBar) * 100 + "%"}></div>
              </div>
            </div>
            <span class="bar-val">
              {#if before}{bytes(before.modeledBytesPerTb)} → {/if}{bytes(alloc.modeledBytesPerTb)}
            </span>
          </div>
        {/each}
      </div>
    </div>

    {#if preview.change}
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
            <strong>{preview.change.bytesToMove != null ? bytes(preview.change.bytesToMove) : "Unknown"}</strong>
          </div>
          <div>
            <span class="stat-label">Estimated time</span>
            <strong>{formatEta(preview.change.estimatedSeconds)}</strong>
          </div>
        </div>
        <p class="muted">{preview.change.protectionDuringChange}</p>
        <p class="muted">{preview.change.releaseNote}</p>
        {#if preview.change.smbEditingBecomesReadonly}
          <div class="alert warning">
            <Icon name="triangle-alert" size={16} />
            <span>
              <strong>SMB editing will pause / become read-only.</strong>
              {preview.change.mode === "offline"
                ? " Editing pauses during offline transfer and this layout is read-only over SMB until qualified."
                : " Moving outside the qualified two-disk Safe geometry makes SMB shares read-only."}
            </span>
          </div>
        {/if}
      </div>
    {/if}

    <p class="cap-note muted">{formatMappingCap(preview.hostBudget)}</p>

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
  </div>

  {#if onSubmit}
    <div class="actions">
      <Button
        variant="primary"
        disabled={!preview.valid || (mode === "create" && !folderName.trim())}
        onclick={() => onSubmit(policy, folderName.trim())}
      >
        {mode === "create" ? "Create folder" : "Review layout change"}
      </Button>
    </div>
  {/if}
</div>

<style>
  .builder {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-6);
  }
  .group {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-3);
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
    gap: var(--enz-space-3);
  }
  .preset-card {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
    padding: var(--enz-space-4) var(--enz-space-5);
    border-radius: var(--enz-shape-card);
    border: 1px solid var(--enz-border);
    background: var(--enz-surface);
    color: var(--enz-text);
    text-align: left;
    cursor: pointer;
  }
  .preset-card strong {
    font-size: var(--enz-text-body);
  }
  .preset-card span {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }
  .preset-card.active {
    border-color: var(--enz-accent);
    background: var(--enz-accent-soft);
  }
  .option-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-6);
    padding: var(--enz-space-4) var(--enz-space-5);
    border-radius: var(--enz-shape-card);
    border: 1px solid var(--enz-border);
    background: var(--enz-surface-elevated);
  }
  .seg-buttons,
  .role-pills {
    display: flex;
    gap: var(--enz-space-2);
    flex-wrap: wrap;
  }
  .seg-buttons button,
  .role-pills button {
    padding: 4px 10px;
    border-radius: var(--enz-radius-full);
    border: 1px solid var(--enz-border-strong);
    background: var(--enz-surface);
    color: var(--enz-text);
    font-size: var(--enz-text-footnote);
    cursor: pointer;
  }
  .seg-buttons button.selected,
  .role-pills button.selected {
    border-color: var(--enz-accent);
    background: var(--enz-accent);
    color: #fff;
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
    padding: var(--enz-space-3) var(--enz-space-5);
    border-radius: var(--enz-shape-row);
    border: 1px solid var(--enz-border);
    background: var(--enz-surface);
  }
  .disk-meta {
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  .preview-card {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
    padding: var(--enz-space-6);
    border-radius: var(--enz-shape-card);
    border: 1px solid var(--enz-border-strong);
    background: var(--enz-surface-elevated);
  }
  .preview-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
  }
  .summary {
    margin: 0;
    font-size: var(--enz-text-body);
  }
  .parity-note {
    display: flex;
    align-items: center;
    gap: var(--enz-space-2);
    margin: 0;
    font-size: var(--enz-text-footnote);
    color: var(--enz-accent);
    font-weight: var(--enz-weight-medium);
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
  }
  .bars {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
  }
  .bar-row {
    display: grid;
    grid-template-columns: 140px 1fr auto;
    align-items: center;
    gap: var(--enz-space-4);
    font-size: var(--enz-text-footnote);
  }
  .bar-tracks {
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .bar-track {
    height: 8px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-surface-alt);
    overflow: hidden;
  }
  .bar-fill {
    height: 100%;
    border-radius: var(--enz-radius-full);
    background: var(--enz-accent);
  }
  .bar-fill.muted-fill {
    background: var(--enz-text-subtle);
    opacity: 0.55;
  }
  .bar-val {
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-caption);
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
  }
  .alert.danger {
    background: var(--enz-danger-soft);
    color: var(--enz-danger);
  }
  .alert.warning {
    background: var(--enz-accent-soft);
    color: var(--enz-text);
  }
  .alert.info {
    background: var(--enz-surface-alt);
    color: var(--enz-text-muted);
  }
  .muted {
    margin: 0;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }
  .cap-note {
    border-top: 1px solid var(--enz-border);
    padding-top: var(--enz-space-3);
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
  .actions {
    display: flex;
    justify-content: flex-end;
  }
</style>
