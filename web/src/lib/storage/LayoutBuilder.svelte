<script lang="ts">
  import { sentence } from "../errors";
  import { t } from "../i18n";
  import { tick, untrack, type Snippet } from "svelte";
  import { api } from "../api/client";
  import { driveName } from "./drives";
  import { binaryBytes, bytes } from "../format";
  import { Badge, Button, Dialog, Icon, Segmented, Select, Switch, TextField } from "../ui";
  import {
    LAYOUT_PRESETS,
    availableRolesForMedia,
    buildLayoutPolicy,
    computeLocalPreview,
    formatEta,
    formatSampleAge,
    policiesEqual,
    presetFromPolicy,
    type DiskAllocation,
    type DiskInfo,
    type DiskRole,
    type HostBudgetSummary,
    type LayoutPolicySpec,
    type LayoutPreviewResult,
    type PresetKey,
    isDiskLowSpace,
    parityDisks,
    suggestedSizeGib,
    warningKey,
  } from "./layout";

  let {
    mode = "create",
    open = $bindable(true),
    notices,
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
    hasParity = false,
    hasFastMirror = false,
    submitting = false,
    message = "",
    takenNames = [],
    canCalibrate = true,
    onSubmit,
    onCancel,
    onCalibrate,
  }: {
    mode?: "create" | "change";
    open?: boolean;
    /** What else the person must know about the pool, shown first. */
    notices?: Snippet;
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
    hasParity?: boolean;
    hasFastMirror?: boolean;
    needsNewAllocation?: (policy: LayoutPolicySpec, participatingMembers: string[]) => boolean;
    submitting?: boolean;
    /** Progress, or why a change failed. Stands with the buttons, which stay in view. */
    message?: string;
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
  const NEEDS: Record<PresetKey, number> = { unsafe: 1, safe: 2, superSafe: 3, fast: 2, superFast: 2, custom: 1 };
  /** How many disks each preset lets fail. Custom depends on what is picked. */
  const SHIELDS: Record<PresetKey, number | null> = { unsafe: 0, safe: 1, superSafe: 2, fast: 0, superFast: 1, custom: null };
  const missingFor = (key: PresetKey) =>
    key === "superFast" && !(disks.some((d) => d.media === "ssd") && disks.some((d) => d.media === "hdd"))
      ? t("folder-needs-mixed")
      : disks.length < NEEDS[key]
        ? t("folder-needs-disks", { count: NEEDS[key] })
        : null;
  // A new folder offers what the disks can do. One disk leaves nothing to pick.
  const offered = $derived(
    mode === "create" ? LAYOUT_PRESETS.filter((key) => !missingFor(key) && !(key === "custom" && disks.length === 1)) : LAYOUT_PRESETS,
  );
  const beyond = $derived(mode === "create" ? LAYOUT_PRESETS.filter((key) => missingFor(key)) : []);

  let preset = $state<PresetKey>(
    untrack(() => savedInit?.preset ?? (offered.includes(initialPreset) ? initialPreset : (offered[0] ?? initialPreset))),
  );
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
  let more = $state(false);
  let review: HTMLElement | undefined = $state();
  let top: HTMLElement | undefined = $state();
  // The name takes the focus only when that doesn't scroll a warning away.
  let told = $state(false);
  $effect(() => {
    told = !!top?.firstElementChild?.childElementCount;
  });
  let ackRisk = $state(false);
  let calibrating = $state(false);
  let initialSizeGib = $state("16");
  let sizeEdited = $state(false);
  let useAvailable = $state(true);
  let cacheMode = $state<"writeThrough" | "writeBack">("writeThrough");

  const hasFastMirrorRole = $derived(
    preset === "custom" && disks.some((d) => d.media === "ssd" && diskRoles[d.memberGuid] === "fastMirror"),
  );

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
  let measured: Promise<unknown> | undefined;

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
    const space = hasFastMirror && reqPolicy.recipe.kind === "parity"
      ? (measured ??= api.smartForecast("space", { pool: poolId }).catch((error) => {
          measured = undefined;
          throw error;
        }))
      : Promise.resolve();
    void space
      .then(() => api.smartForecast("layout-preview", payload))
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
        previewError = sentence(e);
      });
  });

  const preview = $derived(previewState === "verified" && serverPreview ? serverPreview : localPreview);
  const nameError = $derived.by(() => {
    if (mode !== "create") return "";
    const trimmed = folderName.trim();
    if (!trimmed) return "";
    if (!/^[a-z][a-z0-9_-]{0,31}$/.test(trimmed)) return t("folder-name-rule");
    if (takenNames.includes(trimmed)) return t("folder-name-taken", { name: trimmed });
    return "";
  });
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
  // Only a checked preview knows how much is free on a disk the caller has no figure for.
  const roomOn = (g: string) =>
    disks.find((d) => d.memberGuid === g)?.allocatableBytes ??
    (previewState === "verified" ? preview.allocationPerTb.find((a) => a.memberGuid === g)?.allocatableBytes : null);
  const smallestRoom = $derived.by(() => {
    if (policy.recipe.kind === "fastMirror") return preview.automaticMemberBytes || null;
    const free = preview.participatingMembers
      .map(roomOn)
      .filter((v): v is number => typeof v === "number" && Number.isFinite(v));
    return free.length ? Math.min(...free) : null;
  });
  $effect(() => {
    if (sizeEdited || automatic || !showInitialSize) return;
    // A folder on one disk grows only when someone asks for it, so it starts large and leaves room for another.
    if (policy.recipe.kind === "single") {
      if (smallestRoom != null) initialSizeGib = String(suggestedSizeGib(smallestRoom));
      return;
    }
    if (mode !== "create") return;
    const members = disks.filter((d) => preview.participatingMembers.includes(d.memberGuid));
    const room = Math.min(smallestRoom ?? Infinity, ...members.map((d) => d.sizeBytes));
    if (Number.isFinite(room)) {
      const limit = Math.floor(room / 2 ** 30);
      if (limit < Number(initialSizeGib) || (!initialSizeGib && previewState === "verified")) {
        initialSizeGib = limit > 0 ? String(Math.min(16, limit)) : "";
      }
    }
  });
  const sizeHint = $derived.by(() => {
    if (smallestRoom == null) return undefined;
    const most = t(parity ? "folder-size-free-each" : "folder-size-free", { size: binaryBytes(smallestRoom) });
    return policy.recipe.kind === "single" && initialSizeBytes
      ? `${most} ${t("folder-size-left", { left: binaryBytes(Math.max(0, smallestRoom - initialSizeBytes)) })}`
      : most;
  });
  const sizeError = $derived.by(() => {
    if (!showInitialSize) return "";
    if (automatic && !parsedSizeGib) return previewState === "verified" ? t("folder-size-none") : "";
    if (parsedSizeGib == null || parsedSizeGib < 1) return t("folder-size-whole");
    if (parsedSizeGib > maxSizeGib) return t("folder-size-max", { max: maxSizeGib });
    if (!automatic && smallestRoom != null && initialSizeBytes != null && initialSizeBytes > smallestRoom) {
      return t("folder-size-over", { size: binaryBytes(smallestRoom) });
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
  const riskAckLabel = $derived.by(() => {
    if (mode === "create") return t("folder-ack");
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

  // Join before and after allocations by memberGuid so removed disks are NEVER dropped.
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
      const model = (d && driveName(d, t)) ?? a?.model ?? b?.model ?? guid.slice(0, 8);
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
    if (previewState === "loading") return t("folder-checking");
    if (previewState === "error") return `${t("folder-check-failed")} ${previewError}`;
    if (!preview.valid) return refusalTexts[0] ?? "";
    if (isUnchanged) return "Current layout selected; no changes pending.";
    return t("folder-may-fail", { count: preview.failuresTolerated });
  });

  const placesNeeded = $derived(
    (policy.recipe.kind === "parity" ? preview.participatingMembers.length : policy.recipe.kind === "fastMirror" ? 2 : 0) +
      ((policy.cache?.members.length ?? 0) >= 2 ? 2 : 0),
  );
  const refusalTexts = $derived(
    preview.refusals
      .filter((ref) => !(sizeError && ["parity-member-size", "unsafe-size", "insufficient-space", "insufficient-capacity"].includes(ref.code)))
      .map((ref) => {
        if (ref.code === "super-fast-requires-mixed-media") return t("folder-refuse-mixed");
        if (ref.code === "single-disk-only") return t("folder-refuse-single");
        if (ref.code === "insufficient-disks") {
          const r = policy.recipe;
          return t("folder-refuse-disks", { count: r.kind === "copies" ? r.n : r.kind === "parity" ? 3 : r.kind === "single" ? 1 : 2 });
        }
        if (ref.code === "smart-parity-full" && preview.hostBudget)
          return [
            t(policy.recipe.kind === "parity" ? "folder-refuse-full" : "folder-refuse-full-other"),
            t("smart-parity-disks", { ...parityDisks(preview.hostBudget), needed: placesNeeded }),
            ...(policy.recipe.kind === "parity" && hasParity ? [t("folder-refuse-full-share")] : []),
          ].join(" ");
        return ref.message;
      }),
  );
  const warningTexts = $derived(
    [...new Set(preview.warnings)]
      .map((w) => ({ key: warningKey(w), w }))
      .filter(({ key }) => !(key === "folder-warn-lost" && step === "edit" && offered.length === 1))
      .filter(({ key }, i, all) => all.findIndex((x) => x.key && x.key === key) === (key ? i : -1) && !(step === "confirm" && key === "folder-warn-lost"))
      .map(({ key, w }) => ({ key, text: key ? t(key) : w })),
  );
  const lowDisks = $derived(combinedBars.filter((b) => b.lowSpace).map((b) => b.label));
  const parity = $derived(policy.recipe.kind === "parity");
  const shares = $derived(parity && !showInitialSize && !(automatic && preview.automaticMemberBytes));
  const facts = $derived.by(() => {
    const none = "–";
    const known = preview.valid;
    const count = preview.participatingMembers.length;
    const room = !known
      ? none
      : shares
        ? t("folder-room-shared")
        : policy.recipe.kind === "single"
          ? initialSizeBytes && !sizeError ? binaryBytes(initialSizeBytes) : none
          : preview.usableBytes == null
            ? t("folder-room-unknown")
            : preview.capacityApproximate || previewState !== "verified"
              ? t("folder-room-about", { size: bytes(preview.usableBytes) })
              : bytes(preview.usableBytes);
    return [
      { label: t("folder-fact-fail"), value: known ? t(parity ? "folder-fail-group" : "folder-fail-count", { count: preview.failuresTolerated }) : none },
      { label: t("folder-fact-takes"), value: known ? bytes(preview.allocationPerTb.reduce((sum, a) => sum + a.modeledBytesPerTb, 0)) : none },
      { label: t("folder-fact-room"), value: room },
      { label: t("disks-title"), value: t(policy.scope.mode === "auto" ? "folder-disks-auto" : "folder-disks-chosen", { count }), minor: true },
    ];
  });
  const takesNow = $derived.by(() => {
    if (!(showInitialSize || automatic) || !parsedSizeGib) return "";
    const size = automatic ? bytes(preview.automaticMemberBytes ?? 0) : `${parsedSizeGib} GiB`;
    return policy.recipe.kind === "fastMirror"
      ? t("folder-takes-sides", { size })
      : t("folder-takes-each", { size, count: preview.participatingMembers.length });
  });

  async function go(to: "edit" | "confirm") {
    ackRisk = false;
    step = to;
    await tick();
    review?.focus();
  }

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
  const spaceTitle = $derived(
    t(policy.recipe.kind === "fastMirror" ? "folder-use-ssd" : showInitialSize ? "folder-use-all" : "folder-use-new-set"),
  );
</script>

{#snippet presets()}
  {#if offered.length === 1}
    <div class="preset active only">
      <strong>{t(`folder-level-${offered[0]}`)}</strong>
      <span class="preset-note">{t("folder-only-one")}</span>
    </div>
  {:else}
  <div class="presets" role="radiogroup" aria-label={t("folder-protection")}>
    {#each offered as key (key)}
      {@const lacks = missingFor(key)}
      {@const shields = SHIELDS[key]}
      <label class="preset" class:active={preset === key}>
        <input class="sr-only" type="radio" name="layout-preset" value={key} bind:group={preset} />
        <span class="preset-head">
          <strong>{t(`folder-level-${key}`)}</strong>
          {#if shields === null}
            <Icon name="sliders-horizontal" size={15} />
          {:else}
            <span class="shields" class:none={!shields} title={t("folder-may-fail", { count: shields })}>
              {#each Array(shields || 1) as _}<Icon name={shields ? "shield" : "triangle-alert"} size={15} />{/each}
              <span class="sr-only">{t("folder-may-fail", { count: shields })}</span>
            </span>
          {/if}
        </span>
        <span class="preset-note" class:lacks={!!lacks}>{lacks ?? t(`folder-preset-${key}${key === "safe" && useParity ? "-parity" : ""}`)}</span>
      </label>
    {/each}
  </div>
  {/if}
  {#if beyond.length}
    <details>
      <summary>{t("folder-more-disks")}</summary>
      <ul class="beyond">
        {#each beyond as key (key)}
          <li><strong>{t(`folder-level-${key}`)}</strong> · {t(`folder-preset-${key}`)} · {missingFor(key)}</li>
        {/each}
      </ul>
      <p class="muted">{t("folder-more-later")}</p>
    </details>
  {/if}
{/snippet}

{#snippet option(title: string, note: string, control?: Snippet)}
  <div class="option"><span class="copy"><strong>{title}</strong><small>{note}</small></span>{@render control?.()}</div>
{/snippet}

{#snippet paritySwitch()}<Switch bind:checked={useParity} disabled={hasFastMirrorRole} label={t("pool-parity")} />{/snippet}
{#snippet scopeChoice()}
  <Segmented
    label={t("disks-title")}
    options={[{ value: "auto", label: t("snapshot-automatic") }, { value: "exact", label: t("folder-disks-choose") }]}
    bind:value={() => scopeMode, (v) => (scopeMode = v as typeof scopeMode)}
  />
{/snippet}

{#snippet about(d: DiskInfo)}
  {@const free = roomOn(d.memberGuid)}
  <span class="copy">
    <strong>{driveName(d, t)}</strong>
    <small>{[d.serial, d.media === "unknown" ? "" : d.media.toUpperCase(), free == null ? "" : t("folder-disk-free", { size: bytes(free) })].filter(Boolean).join(" · ")}</small>
  </span>
{/snippet}

{#snippet parityChoice()}
  {#if preset === "safe" || preset === "custom"}
    {@render option(t("pool-parity"), t(hasFastMirrorRole ? "folder-parity-no-mirror" : "folder-parity-help"), paritySwitch)}
    {#if useParity}<p class="muted">{t("smart-parity-one-disk")}</p>{/if}
  {/if}
{/snippet}

{#snippet diskChoice()}
  {#if preset !== "custom"}
    {@render option(t("disks-title"), t(scopeMode === "exact" ? "folder-disks-exact" : preset === "unsafe" ? "folder-disks-one" : "folder-disks-any"), scopeChoice)}
    {#if scopeMode === "exact"}
      <div class="disks">
        {#each disks as d (d.memberGuid)}
          <label class="disk">
            <input type="checkbox" checked={selectedMembers.includes(d.memberGuid)} onchange={() => toggleMember(d.memberGuid)} />
            {@render about(d)}
          </label>
        {/each}
      </div>
    {/if}
  {/if}
{/snippet}

{#snippet roles()}
  {#if preset === "custom"}
    <div class="disks">
      {#each disks as d (d.memberGuid)}
        <div class="disk">
          {@render about(d)}
          <Select
            label={`${driveName(d, t)} ${d.serial}`}
            options={availableRolesForMedia(d.media).map((role) => ({ value: role, label: t(`folder-role-${role}`), disabled: role === "fastMirror" && useParity }))}
            bind:value={() => diskRoles[d.memberGuid] ?? "data", (v) => setRole(d.memberGuid, v as DiskRole)}
          />
        </div>
      {/each}
    </div>
    {#if disks.some((d) => d.media === "ssd")}<p class="muted">{t("folder-roles-help")}</p>{/if}
  {/if}
  {#if policy.cache && policy.cache.members.length > 0}
    <Segmented
      label={t("folder-role-cache")}
      options={[{ value: "writeThrough", label: t("folder-cache-read") }, { value: "writeBack", label: t("folder-cache-both") }]}
      bind:value={() => cacheMode, (v) => (cacheMode = v as typeof cacheMode)}
    />
    {#if cacheMode === "writeBack"}{@render note("warning", t("smart-write-back-risk"))}{/if}
    <p class="muted">{t("smart-cache-pause")}</p>
  {/if}
{/snippet}

{#snippet note(tone: "danger" | "warning" | "info", text: string)}
  <div class="alert {tone}"><Icon name={tone === "info" ? "info" : "triangle-alert"} size={15} /><span>{text}</span></div>
{/snippet}

{#snippet sizeField()}
  <TextField
    label={t(parity ? "folder-size-each" : "folder-size")}
    inputmode="numeric"
    bind:value={() => initialSizeGib, (value) => { sizeEdited = true; initialSizeGib = value; }}
    hint={sizeHint}
    error={sizeError || undefined}
  />
{/snippet}

{#snippet spaceSwitch()}<Switch bind:checked={useAvailable} label={spaceTitle} />{/snippet}
{#snippet space()}
  {#if policy.recipe.kind === "fastMirror" || (parity && (showInitialSize || preview.automaticMemberBytes))}
    {@render option(spaceTitle, automatic ? takesNow : t(shares ? "folder-shares-set" : "folder-space-choose"), spaceSwitch)}
  {:else if parity}
    <p class="muted">{t("folder-shares-set")}</p>
  {/if}
  {#if showInitialSize && !automatic && policy.recipe.kind !== "single"}{@render sizeField()}{/if}
{/snippet}

{#snippet measure()}
  {#if onCalibrate && canCalibrate && (!preview.speedEstimate.calibrated || preview.capacityApproximate)}
    <Button disabled={calibrating} onclick={runCalibrate}>{t(calibrating ? "folder-measuring" : "folder-measure")}</Button>
  {/if}
{/snippet}
{#snippet speed()}
  {@const s = preview.speedEstimate}
  {@render option(
    t("folder-speed"),
    s.calibrated
      ? t("folder-speed-value", { read: String(s.singleStreamReadMbS), write: String(s.sustainedWriteMbS) })
      : t(onCalibrate && canCalibrate ? "folder-speed-unknown" : "folder-speed-later"),
    measure,
  )}
{/snippet}

{#snippet problems()}
  {#if previewState === "error"}{@render note("warning", `${t("folder-check-failed")} ${previewError}`)}{/if}
  {#if activePrereq}{@render note("warning", activePrereq)}{/if}
  {#each refusalTexts as text (text)}{@render note("danger", text)}{/each}
  {#if sizeError && policy.recipe.kind !== "single" && (automatic || !more)}{@render note("danger", sizeError)}{/if}
{/snippet}
{#snippet warnings()}
  {#if lowDisks.length}{@render note("warning", t("folder-warn-low", { disks: lowDisks.join(", ") }))}{/if}
  {#if preview.valid && parity && policy.scope.mode === "auto"}{@render note("info", t("folder-warn-group"))}{/if}
  {#each warningTexts as { key, text } (text)}{@render note(key === "folder-warn-lost" ? "warning" : "info", text)}{/each}
{/snippet}

{#if mode === "create"}
  <Dialog bind:open title={step === "edit" ? t("ui-smart-pool-new-folder") : t("folder-create-title", { name: folderName.trim() })} icon="folder-plus" {facts}>
    <p class="sr-only" aria-live="polite">{announcement}</p>
    {#if step === "edit"}
      <div class="form">
        <div class="notices" bind:this={top}>{@render notices?.()}</div>
        <TextField label={t("plan-name")} autofocus={!told} need={!folderName.trim() && t("form-folder")} bind:value={folderName} error={nameError || undefined} />
        {@render presets()}
        {@render roles()}
        {#if policy.recipe.kind === "single"}{@render sizeField()}{/if}
        {@render problems()}
        {@render warnings()}
        <details bind:open={more}>
          <summary>{t("folder-options")}</summary>
          <div class="form">
            {@render parityChoice()}
            {#if disks.length > 1}{@render diskChoice()}{/if}
            {@render space()}
            {@render speed()}
          </div>
        </details>
      </div>
    {:else}
      <div class="form" tabindex="-1" bind:this={review}>
        <div class="notices" bind:this={top}>{@render notices?.()}</div>
        <dl class="review">
          <div><dt>{t("folder-protection")}</dt><dd>{t(parity ? "pool-parity" : `folder-level-${preset}`)}</dd></div>
          <div><dt>{t("disks-title")}</dt>{#each combinedBars as b (b.memberGuid)}<dd>{b.label}</dd>{/each}</div>
          {#if policy.cache?.members.length}
            <div>
              <dt>{t("ui-smart-pool-ssd-cache")}</dt>
              {#each disks.filter((d) => policy.cache?.members.includes(d.memberGuid)) as d (d.memberGuid)}
                <dd>{driveName(d, t)} · {d.serial || d.memberGuid}</dd>
              {/each}
              <dd class="muted">{t(cacheMode === "writeBack" ? "cache-save-help" : "cache-read-help")}</dd>
            </div>
          {/if}
          {#if takesNow}<div><dt>{t("folder-takes-now")}</dt><dd>{takesNow}</dd></div>{/if}
        </dl>
        {#if parity && (needsNewAllocation?.(policy, preview.participatingMembers) ?? true)}{@render note("info", t("folder-parity-wait"))}{/if}
        {#if policy.cache?.members.length && cacheMode === "writeBack"}{@render note("warning", t("smart-write-back-risk"))}{/if}
        {@render problems()}
        {@render warnings()}
        {#if losesProtectionOrEdit}
          <label class="ack-row"><input type="checkbox" bind:checked={ackRisk} /><span>{riskAckLabel}</span></label>
        {/if}
      </div>
    {/if}
    {#snippet actions()}
      {#if message}<p class="message" role="status">{message}</p>{/if}
      {#if step === "edit"}
        <Button size="lg" onclick={onCancel}>{t("cancel")}</Button>
        <Button size="lg" variant="primary" invalid={!canProceed} onclick={() => go("confirm")}>{t("vm-next")}</Button>
      {:else}
        <Button size="lg" disabled={submitting} onclick={() => go("edit")}>{t("change-back")}</Button>
        <Button
          size="lg"
          variant="primary"
          disabled={!canProceed || submitting || (losesProtectionOrEdit && !ackRisk)}
          onclick={() => onSubmit?.(policy, folderName.trim(), serverPreview!, initialSizeBytes, automatic)}
        >
          {t(submitting ? "step-creating" : "folder-create")}
        </Button>
      {/if}
    {/snippet}
  </Dialog>
{:else}
<div class="builder">
  <p class="sr-only" aria-live="polite">{announcement}</p>

  {#if step === "edit"}
    <div class="scroll-body">
      {@render presets()}
      {@render roles()}
      {@render parityChoice()}
      {@render diskChoice()}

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
            <strong>{preview.usableBytes != null ? bytes(preview.usableBytes) : "Unknown"}</strong>
            <span class="muted">
              {preview.capacityApproximate ? "Approximate — free space not yet checked" : "Free space checked"}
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
          invalid={!canProceed}
          onclick={() => {
            ackRisk = false;
            step = "confirm";
          }}
        >
          Review layout change
        </Button>
      {/if}
    </div>
  {:else}
    {@const added = combinedBars.filter((b) => b.status === "added")}
    {@const removed = combinedBars.filter((b) => b.status === "removed")}
    <div class="scroll-body">
      <div class="confirm-card">
        <strong>{`Confirm layout change · ${folderName}`}</strong>
        <p class="muted">{preview.failureSummary}</p>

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
          onclick={() => onSubmit(policy, folderName, serverPreview!)}
        >
          {submitting ? "Submitting…" : "Apply layout"}
        </Button>
      {/if}
    </div>
  {/if}
</div>
{/if}

<style>
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip: rect(0 0 0 0);
    white-space: nowrap;
  }
  .form { display: flex; flex-direction: column; gap: 16px; min-width: 0; outline: 0; color: var(--enz-text); }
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
  .presets { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); grid-auto-rows: 1fr; gap: 8px; }
  .preset {
    position: relative;
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
    padding: 10px 12px;
    border: 1px solid var(--enz-border);
    border-radius: 10px;
    background: var(--enz-surface);
    color: var(--enz-text);
    cursor: pointer;
  }
  .preset.only { cursor: default; }
  .beyond { display: flex; flex-direction: column; gap: 6px; margin: 10px 0; padding: 0; list-style: none; font-size: 12px; }
  .preset:hover { border-color: var(--enz-border-strong); }
  .preset.active { border-color: var(--enz-accent); background: var(--enz-accent-soft); }
  .preset:has(input:focus-visible) { outline: 2px solid var(--enz-accent); outline-offset: 2px; }
  .preset-head { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 6px; }
  .preset-note, small { font-size: 12px; color: var(--enz-text-muted); }
  .preset-note.lacks { color: var(--enz-tone-warning-fg); }
  .shields { display: inline-flex; flex: none; color: var(--enz-tone-success-fg); }
  .shields.none { color: var(--enz-tone-error-fg); }
  strong { font-weight: var(--enz-weight-semibold); }
  .notices { display: contents; }
  .notices > :global(:not(:has(*))) { display: none; }
  details > .form { padding-top: 14px; }
  summary { width: fit-content; color: var(--enz-text-muted); cursor: pointer; }
  .option { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px 14px; }
  .copy { display: flex; flex: 1 1 0; flex-direction: column; min-width: min(150px, 100%); overflow-wrap: anywhere; }
  .disks { border: 1px solid var(--enz-border); border-radius: 10px; background: var(--enz-surface); }
  .disk { display: flex; align-items: center; gap: 10px; padding: 8px 12px; }
  .disk + .disk { border-top: 1px solid var(--enz-border); }
  .disk > :global(.select) { min-width: 0; max-width: 50%; }
  .disk > :global(.select select) { min-width: 0; max-width: 100%; text-overflow: ellipsis; }
  .disk input { flex: none; margin: 0; }
  .review { display: flex; flex-direction: column; gap: 10px; margin: 0; }
  .review dt { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .review dd { margin: 0; overflow-wrap: anywhere; }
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
  /* >= 3.5:1 contrast against track in both light and dark themes. */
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
    .stats,
    .change-grid {
      grid-template-columns: 1fr;
    }
  }
</style>
