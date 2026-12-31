<script lang="ts">
  import type { AppDetails } from "../../lib/api/generated/AppDetails";
  import type { Share } from "../../lib/api/generated/Share";
  import {
    ALLOWED_CAPABILITIES,
    MEDIA_PRESETS,
    availableMediaPresets,
    claimedTemplateMountTargets,
    imageTag,
    type AdvancedDraft,
    type AdvancedTab,
    type AdvancedValidation,
  } from "../../lib/apps/apps";
  import { t } from "../../lib/i18n";
  import { Button, Icon, Switch } from "../../lib/ui";

  let {
    draft = $bindable(),
    details,
    shares,
    validation,
    createShares = $bindable([]),
    allowCreateShares = false,
    oncheckimage,
  }: {
    draft: AdvancedDraft;
    details: AppDetails | null;
    shares: Share[];
    validation: AdvancedValidation;
    createShares?: string[];
    allowCreateShares?: boolean;
    oncheckimage?: () => void;
  } = $props();

  let tab = $state<AdvancedTab>("folders");

  /** A problem is shown at its own field, or at its tab when that field isn't on screen. */
  function tabNeed(id: AdvancedTab) {
    const atField = id === tab && id === "resources" && Object.keys(validation.fields).length > 0;
    return atField ? undefined : validation.tabs[id];
  }

  const keepsImage = $derived(Boolean(oncheckimage && draft.imagePinned && draft.image.trim() === imageTag(draft.imagePinned)));
  const allowedCaps = $derived(details?.allowedCapabilities ?? [...ALLOWED_CAPABILITIES]);
  const vpnApps = $derived(details?.vpnApps ?? []);
  const externalMounts = $derived(details?.externalMounts ?? []);
  const claimedTargets = $derived(claimedTemplateMountTargets(details));
  const quickAddPresets = $derived(availableMediaPresets(details));
  const hostAllowed = $derived(Boolean(details?.permissions.hostNetwork));
  const macvlanAllowed = $derived(Boolean(details?.permissions.macvlan));

  const shareOptions = $derived([
    ...shares.map((s) => ({ value: s.name, label: s.readOnly ? t("apps-share-read-only", { name: s.name }) : s.name })),
    ...createShares
      .filter((name) => !shares.some((s) => s.name === name))
      .map((name) => ({ value: name, label: t("apps-create-share-option", { name }) })),
  ]);

  function addMediaPreset(preset: (typeof MEDIA_PRESETS)[number]) {
    if (claimedTargets.has(preset.target) || draft.extraMounts.some((m) => m.target === preset.target)) return;
    const existing = shares.find((s) => s.name.toLowerCase() === preset.id);
    const sourceName = existing ? existing.name : preset.id;
    if (!existing && allowCreateShares && !createShares.includes(sourceName)) {
      createShares = [...createShares, sourceName];
    }
    draft.extraMounts = [
      ...draft.extraMounts,
      {
        sourceKind: "share",
        source: sourceName,
        subpath: "",
        target: preset.target,
        readOnly: false,
      },
    ];
  }

  function addMountRow() {
    draft.extraMounts = [
      ...draft.extraMounts,
      {
        sourceKind: "share",
        source: shareOptions[0]?.value ?? "",
        subpath: "",
        target: "",
        readOnly: false,
      },
    ];
  }

  function removeMountRow(idx: number) {
    draft.extraMounts = draft.extraMounts.filter((_, i) => i !== idx);
  }

  function addPortRow() {
    draft.ports = [
      ...draft.ports,
      { hostPort: "", containerPort: "", protocol: "tcp", bind: "lan" },
    ];
  }

  function removePortRow(idx: number) {
    draft.ports = draft.ports.filter((_, i) => i !== idx);
  }

  function addEnvRow() {
    draft.envRows = [...draft.envRows, { key: "", value: "" }];
  }

  function removeEnvRow(idx: number) {
    draft.envRows = draft.envRows.filter((_, i) => i !== idx);
  }

  function addLabelRow() {
    draft.labelRows = [...draft.labelRows, { key: "", value: "" }];
  }

  function removeLabelRow(idx: number) {
    draft.labelRows = draft.labelRows.filter((_, i) => i !== idx);
  }

  let newDevice = $state("");
  function addDevice() {
    const dev = newDevice.trim();
    if (!dev || draft.extraDevices.includes(dev)) return;
    draft.extraDevices = [...draft.extraDevices, dev];
    newDevice = "";
  }

  function removeDevice(dev: string) {
    draft.extraDevices = draft.extraDevices.filter((d) => d !== dev);
  }

  function toggleCap(cap: string) {
    if (draft.extraCapabilities.includes(cap)) {
      draft.extraCapabilities = draft.extraCapabilities.filter((c) => c !== cap);
    } else {
      draft.extraCapabilities = [...draft.extraCapabilities, cap];
    }
  }
</script>

<div class="adv-root">
  <div class="adv-tabs" role="tablist" aria-label={t("apps-advanced-title")}>
    {#each [
      { id: "folders", label: t("apps-adv-tab-folders") },
      { id: "network", label: t("apps-adv-tab-network") },
      { id: "env", label: t("apps-adv-tab-env") },
      { id: "resources", label: t("apps-adv-tab-resources") },
      { id: "devices", label: t("apps-adv-tab-devices") },
    ] as item (item.id)}
      <button
        type="button"
        role="tab"
        class="adv-tab"
        class:active={tab === item.id}
        aria-selected={tab === item.id}
        data-need={tabNeed(item.id as AdvancedTab)}
        onclick={() => (tab = item.id as AdvancedTab)}
      >
        {item.label}
      </button>
    {/each}
  </div>

  {#if validation.errors.length}
    <div class="policy-alert" role="alert">
      <Icon name="triangle-alert" size={16} />
      <div>
        <strong>{t("apps-adv-policy-blocked")}</strong>
        <ul>
          {#each validation.errors as err, i (i)}
            <li>{err}</li>
          {/each}
        </ul>
      </div>
    </div>
  {/if}

  {#if tab === "folders"}
    <div class="adv-panel">
      <p class="panel-hint">{t("apps-adv-mounts-hint")}</p>
      {#if quickAddPresets.length}
      <div class="media-presets">
        <span class="preset-label">{t("apps-media-quick-add")}</span>
        <div class="preset-chips">
          {#each quickAddPresets as preset (preset.id)}
            {@const added = draft.extraMounts.some((m) => m.target === preset.target)}
            <button
              type="button"
              class="preset-chip"
              class:added
              disabled={added}
              onclick={() => addMediaPreset(preset)}
            >
              <Icon name={added ? "check" : "folder-plus"} size={14} />
              <span>{t(preset.labelKey)}</span>
              <span class="mono chip-path">{preset.target}</span>
            </button>
          {/each}
        </div>
      </div>
      {/if}

      {#if draft.extraMounts.length}
        <div class="row-list">
          {#each draft.extraMounts as mount, idx (idx)}
            <div class="mount-row">
              <select
                class="grid-input"
                aria-label={t("apps-adv-mount-kind")}
                bind:value={mount.sourceKind}
                onchange={() => {
                  mount.source =
                    mount.sourceKind === "external"
                      ? (externalMounts[0] ?? "")
                      : (shareOptions[0]?.value ?? "");
                }}
              >
                <option value="share">{t("apps-adv-source-share")}</option>
                {#if externalMounts.length}
                  <option value="external">{t("apps-adv-source-external")}</option>
                {/if}
              </select>

              {#if mount.sourceKind === "external"}
                <select class="grid-input" aria-label={t("apps-adv-mount-source")} bind:value={mount.source}>
                  {#each externalMounts as ext (ext)}
                    <option value={ext}>{ext}</option>
                  {/each}
                </select>
              {:else}
                <select class="grid-input" aria-label={t("apps-adv-mount-source")} bind:value={mount.source}>
                  {#each shareOptions as opt (opt.value)}
                    <option value={opt.value}>{opt.label}</option>
                  {/each}
                </select>
              {/if}

              <input
                class="grid-input mono"
                type="text"
                bind:value={mount.subpath}
                placeholder={t("apps-adv-mount-subpath")}
                aria-label={t("apps-adv-mount-subpath")}
              />
              <input
                class="grid-input mono"
                type="text"
                bind:value={mount.target}
                placeholder="/movies"
                aria-label={t("apps-adv-mount-target")}
              />
              <select
                class="grid-input"
                aria-label={t("apps-adv-mount-access")}
                value={mount.readOnly ? "ro" : "rw"}
                onchange={(e) => (mount.readOnly = (e.currentTarget as HTMLSelectElement).value === "ro")}
              >
                <option value="rw">{t("apps-adv-access-rw")}</option>
                <option value="ro">{t("apps-adv-access-ro")}</option>
              </select>
              <button
                type="button"
                class="icon-btn"
                aria-label={t("apps-adv-remove") + " " + (mount.target || mount.source || idx + 1)}
                onclick={() => removeMountRow(idx)}
              >
                <Icon name="x" size={14} />
              </button>
            </div>
          {/each}
        </div>
      {/if}

      <div class="panel-actions">
        <Button icon="plus" onclick={addMountRow}>{t("apps-adv-mount-add")}</Button>
      </div>
    </div>
  {:else if tab === "network"}
    <div class="adv-panel">
      <div class="aligned-grid">
        <label class="field-label" for="adv-net-mode">
          <span>{t("apps-adv-network-mode")}</span>
          <span class="hint">{t("apps-adv-network-hint")}</span>
        </label>
        <div class="field-control">
          <select id="adv-net-mode" class="grid-input" bind:value={draft.networkMode}>
            <option value="">{t("apps-adv-network-default")}</option>
            <option value="bridge">{t("apps-adv-network-bridge")}</option>
            <option value="host" disabled={!hostAllowed}>
              {hostAllowed ? t("apps-adv-network-host") : t("apps-adv-network-host-denied")}
            </option>
            {#if macvlanAllowed}
              <option value="macvlan">{t("apps-adv-network-macvlan")}</option>
            {/if}
            <option value="vpn-container" disabled={vpnApps.length === 0}>
              {vpnApps.length ? t("apps-adv-network-vpn") : t("apps-adv-network-vpn-none")}
            </option>
          </select>
        </div>

        {#if draft.networkMode === "vpn-container"}
          <label class="field-label" for="adv-vpn-app">
            <span>{t("apps-adv-vpn-app")}</span>
            <span class="hint">{t("apps-adv-vpn-hint")}</span>
          </label>
          <div class="field-control">
            <select id="adv-vpn-app" class="grid-input" bind:value={draft.vpnApp}>
              <option value="">{t("apps-adv-vpn-choose")}</option>
              {#each vpnApps as v (v)}
                <option value={v}>{v}</option>
              {/each}
            </select>
          </div>
        {/if}

        {#if draft.networkMode !== "vpn-container"}
          <label class="field-label" for="adv-web-port">
            <span>{t("apps-adv-web-port")}</span>
            <span class="hint">{t("apps-adv-web-port-hint")}</span>
          </label>
          <div class="field-control">
            <input
              id="adv-web-port"
              class="grid-input mono"
              class:invalid={Boolean(validation.portError)}
              type="number"
              min="1024"
              max="65535"
              bind:value={draft.webPort}
              placeholder={t("apps-adv-auto")}
            />
          </div>

          <label class="field-label" for="adv-web-bind">
            <span>{t("apps-adv-web-bind")}</span>
            <span class="hint">{t("apps-adv-web-bind-hint")}</span>
          </label>
          <div class="field-control">
            <select id="adv-web-bind" class="grid-input" bind:value={draft.webLoopback}>
              <option value="default">{t("apps-adv-bind-default")}</option>
              <option value="loopback">{t("apps-adv-bind-loopback")}</option>
              <option value="lan">{t("apps-adv-bind-lan")}</option>
            </select>
          </div>
        {/if}
      </div>

      {#if draft.networkMode !== "vpn-container"}
        <div class="sub-block">
          <div class="sub-head">
            <strong>{t("apps-adv-ports-title")}</strong>
            <Button icon="plus" onclick={addPortRow}>{t("apps-adv-port-add")}</Button>
          </div>
          {#each draft.ports as p, idx (idx)}
            <div class="port-row">
              <input class="grid-input mono" type="number" min="1024" max="65535" bind:value={p.hostPort} placeholder={t("apps-adv-host-port")} />
              <span class="arrow">→</span>
              <input class="grid-input mono" type="number" min="1" max="65535" bind:value={p.containerPort} placeholder={t("apps-adv-container-port")} />
              <select class="grid-input" bind:value={p.protocol}>
                <option value="tcp">TCP</option>
                <option value="udp">UDP</option>
              </select>
              <select class="grid-input" bind:value={p.bind}>
                <option value="lan">{t("apps-adv-bind-lan")}</option>
                <option value="loopback">{t("apps-adv-bind-loopback")}</option>
              </select>
              <button type="button" class="icon-btn" aria-label={t("apps-adv-remove") + " " + p.hostPort + " " + p.protocol} onclick={() => removePortRow(idx)}>
                <Icon name="x" size={14} />
              </button>
            </div>
          {/each}
        </div>
      {/if}
    </div>
  {:else if tab === "env"}
    <div class="adv-panel">
      <div class="sub-block">
        <div class="sub-head">
          <strong>{t("apps-adv-env-title")}</strong>
          <Button icon="plus" onclick={addEnvRow}>{t("apps-adv-env-add")}</Button>
        </div>
        {#each draft.envRows as row, idx (idx)}
          <div class="kv-edit-row">
            <input class="grid-input mono" type="text" bind:value={row.key} placeholder={t("apps-adv-ph-env-key")} />
            <input class="grid-input mono" type="text" bind:value={row.value} placeholder={t("apps-adv-ph-env-value")} />
            <button type="button" class="icon-btn" aria-label={t("apps-adv-remove") + " " + t("apps-adv-env-title") + " " + (row.key || idx + 1)} onclick={() => removeEnvRow(idx)}>
              <Icon name="x" size={14} />
            </button>
          </div>
          {#if validation.envErrors[idx]}
            <p class="field-err">{validation.envErrors[idx]}</p>
          {/if}
        {/each}
      </div>

      <div class="aligned-grid">
        <label class="field-label" for="adv-image">
          <span>{t("apps-adv-image")}</span>
          <span class="hint">{t(keepsImage ? "apps-adv-image-kept" : "apps-adv-image-hint")}</span>
        </label>
        <div class="field-control">
          <input
            id="adv-image"
            class="grid-input mono"
            type="text"
            bind:value={draft.image}
            placeholder={imageTag(details?.defaultImage ?? "registry/repo:tag")}
          />
          {#if keepsImage}
            <div><Button onclick={oncheckimage}>{t("apps-adv-image-check")}</Button></div>
          {/if}
        </div>

        <label class="field-label" for="adv-command">
          <span>{t("apps-adv-command")}</span>
          <span class="hint">{t("apps-adv-command-hint")}</span>
        </label>
        <div class="field-control">
          <input id="adv-command" class="grid-input mono" type="text" bind:value={draft.command} placeholder={t("apps-adv-default")} />
        </div>

        <label class="field-label" for="adv-extra-args">
          <span>{t("apps-adv-extra-args")}</span>
          <span class="hint">{t("apps-adv-extra-args-hint")}</span>
        </label>
        <div class="field-control">
          <input id="adv-extra-args" class="grid-input mono" type="text" bind:value={draft.extraArgs} placeholder="--flag value" />
        </div>
      </div>
    </div>
  {:else if tab === "resources"}
    <div class="adv-panel">
      <div class="aligned-grid">
        <label class="field-label" for="adv-mem">
          <span>{t("apps-adv-memory")}</span>
          <span class="hint">{t("apps-adv-memory-hint")}</span>
        </label>
        <div class="field-control">
          <input id="adv-mem" data-need={validation.fields.memory} class="grid-input mono" type="number" min="64" max="65536" bind:value={draft.memoryMb} placeholder={t("apps-adv-default")} />
        </div>

        <label class="field-label" for="adv-cpu">
          <span>{t("apps-adv-cpus")}</span>
          <span class="hint">{t("apps-adv-cpus-hint")}</span>
        </label>
        <div class="field-control">
          <input id="adv-cpu" data-need={validation.fields.cpus} class="grid-input mono" type="text" bind:value={draft.cpus} placeholder={t("apps-adv-ph-cpus")} />
        </div>

        <label class="field-label" for="adv-shm">
          <span>{t("apps-adv-shm")}</span>
          <span class="hint">{t("apps-adv-shm-hint")}</span>
        </label>
        <div class="field-control">
          <input id="adv-shm" data-need={validation.fields.shm} class="grid-input mono" type="number" min="16" max="8192" bind:value={draft.shmMb} placeholder={t("apps-adv-default")} />
        </div>

        <label class="field-label" for="adv-pids">
          <span>{t("apps-adv-pids")}</span>
          <span class="hint">{t("apps-adv-pids-hint")}</span>
        </label>
        <div class="field-control">
          <input id="adv-pids" data-need={validation.fields.pids} class="grid-input mono" type="number" min="64" max="32768" bind:value={draft.pidsLimit} placeholder="4096" />
        </div>

        <label class="field-label" for="adv-restart">
          <span>{t("apps-adv-restart")}</span>
          <span class="hint">{t("apps-adv-restart-hint")}</span>
        </label>
        <div class="field-control">
          <select id="adv-restart" class="grid-input" bind:value={draft.restartPolicy}>
            <option value="">unless-stopped ({t("apps-adv-default")})</option>
            <option value="unless-stopped">unless-stopped</option>
            <option value="always">always</option>
            <option value="on-failure">on-failure</option>
            <option value="no">no</option>
          </select>
        </div>

        <label class="field-label" for="adv-uid">
          <span>{t("apps-adv-uid-gid")}</span>
          <span class="hint">{t("apps-adv-uid-gid-hint")}</span>
        </label>
        <div class="field-control uid-pair">
          <input id="adv-uid" data-need={validation.fields.uid} class="grid-input mono" type="number" min="100" max="65534" bind:value={draft.uid} placeholder={t("apps-adv-ph-uid")} />
          <input class="grid-input mono" type="number" min="100" max="65534" bind:value={draft.gid} data-need={validation.fields.gid} placeholder={t("apps-adv-ph-gid")} aria-label="PGID" />
        </div>

        <label class="field-label" for="adv-hc-mode">
          <span>{t("apps-adv-healthcheck")}</span>
          <span class="hint">{t("apps-adv-healthcheck-hint")}</span>
        </label>
        <div class="field-control">
          <select id="adv-hc-mode" class="grid-input" bind:value={draft.healthMode}>
            <option value="default">{t("apps-adv-hc-default")}</option>
            <option value="custom">{t("apps-adv-hc-custom")}</option>
            <option value="disabled">{t("apps-adv-hc-disabled")}</option>
          </select>
        </div>

        {#if draft.healthMode === "custom"}
          <label class="field-label" for="adv-hc-test">
            <span>{t("apps-adv-hc-test")}</span>
            <span class="hint">CMD ... / CMD-SHELL ...</span>
          </label>
          <div class="field-control">
            <input id="adv-hc-test" data-need={validation.fields.healthTest} class="grid-input mono" type="text" bind:value={draft.healthTest} placeholder="CMD curl -fsS http://127.0.0.1:8080/" />
          </div>

          <div class="field-label"><span>{t("apps-adv-hc-timing")}</span></div>
          <div class="field-control hc-grid">
            <input class="grid-input mono" type="number" min="5" max="3600" bind:value={draft.healthInterval} placeholder={t("apps-adv-ph-hc-interval")} />
            <input class="grid-input mono" type="number" min="1" max="300" bind:value={draft.healthTimeout} placeholder={t("apps-adv-ph-hc-timeout")} />
            <input class="grid-input mono" type="number" min="1" max="20" bind:value={draft.healthRetries} placeholder={t("apps-adv-ph-hc-retries")} />
            <input class="grid-input mono" type="number" min="0" max="600" bind:value={draft.healthStartPeriod} placeholder={t("apps-adv-ph-hc-start")} />
          </div>
        {/if}
      </div>

      <div class="sub-block">
        <div class="sub-head">
          <strong>{t("apps-adv-labels")}</strong>
          <Button icon="plus" onclick={addLabelRow}>{t("apps-adv-label-add")}</Button>
        </div>
        {#each draft.labelRows as row, idx (idx)}
          <div class="kv-edit-row">
            <input class="grid-input mono" type="text" bind:value={row.key} placeholder={t("apps-adv-ph-label-key")} />
            <input class="grid-input mono" type="text" bind:value={row.value} placeholder={t("apps-adv-ph-label-value")} />
            <button type="button" class="icon-btn" aria-label={t("apps-adv-remove") + " " + t("apps-adv-labels") + " " + (row.key || idx + 1)} onclick={() => removeLabelRow(idx)}>
              <Icon name="x" size={14} />
            </button>
          </div>
        {/each}
      </div>
    </div>
  {:else if tab === "devices"}
    <div class="adv-panel">
      <div class="aligned-grid">
        <div class="field-label">
          <span>{t("apps-adv-nvidia")}</span>
          <span class="hint">{details?.nvidiaAvailable ? t("apps-adv-nvidia-hint") : t("apps-adv-nvidia-none")}</span>
        </div>
        <div class="field-control switch-cell">
          <Switch label={t("apps-adv-nvidia")} bind:checked={draft.nvidiaGpu} disabled={!details?.nvidiaAvailable && !draft.nvidiaGpu} />
        </div>

        <label class="field-label" for="adv-dev-input">
          <span>{t("apps-adv-devices")}</span>
          <span class="hint">{t("apps-adv-devices-hint")}</span>
        </label>
        <div class="field-control">
          <div class="device-add">
            <input id="adv-dev-input" class="grid-input mono" type="text" bind:value={newDevice} placeholder="/dev/dri/renderD128" />
            <Button icon="plus" onclick={addDevice}>{t("apps-adv-add")}</Button>
          </div>
          {#if draft.extraDevices.length}
            <div class="tag-list">
              {#each draft.extraDevices as dev (dev)}
                <span class="tag mono">
                  {dev}
                  <button type="button" class="tag-x" aria-label={t("apps-adv-remove") + " " + dev} onclick={() => removeDevice(dev)}>×</button>
                </span>
              {/each}
            </div>
          {/if}
        </div>
      </div>

      <div class="sub-block">
        <strong>{t("apps-adv-caps-title")}</strong>
        <p class="panel-hint">{t("apps-adv-caps-hint")}</p>
        <div class="cap-grid">
          {#each allowedCaps as cap (cap)}
            <label class="cap-item choice-card">
              <input
                type="checkbox"
                checked={draft.extraCapabilities.includes(cap)}
                onchange={() => toggleCap(cap)}
              />
              <span class="mono">{cap}</span>
            </label>
          {/each}
        </div>
      </div>
    </div>
  {/if}
</div>

<style>
  .adv-root { container-type: inline-size; display: flex; flex-direction: column; gap: var(--enz-space-4); }
  .adv-tabs {
    display: flex;
    flex-wrap: wrap;
    gap: var(--enz-space-2);
    border-bottom: 1px solid var(--enz-border);
    padding-bottom: var(--enz-space-3);
  }
  .adv-tab {
    appearance: none;
    border: 1px solid transparent;
    background: transparent;
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    padding: 6px 10px;
    border-radius: var(--enz-radius-sm);
    cursor: pointer;
  }
  .adv-tab:hover { color: var(--enz-text); background: var(--enz-surface-alt); }
  .adv-tab.active {
    color: var(--enz-accent);
    background: color-mix(in srgb, var(--enz-accent) 12%, transparent);
    border-color: color-mix(in srgb, var(--enz-accent) 30%, transparent);
  }
  .adv-panel { display: flex; flex-direction: column; gap: var(--enz-space-4); }
  .panel-hint { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .policy-alert {
    display: flex;
    gap: var(--enz-space-3);
    padding: var(--enz-space-3) var(--enz-space-4);
    border-radius: var(--enz-radius-sm);
    border: 1px solid color-mix(in srgb, var(--enz-error) 40%, transparent);
    background: color-mix(in srgb, var(--enz-error) 8%, transparent);
    color: var(--enz-error);
    font-size: var(--enz-text-footnote);
  }
  .policy-alert ul { margin: var(--enz-space-1) 0 0; padding-inline-start: var(--enz-space-5); }
  .media-presets { display: flex; flex-direction: column; gap: var(--enz-space-2); }
  .preset-label { font-size: var(--enz-text-label); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); text-transform: uppercase; letter-spacing: 0.04em; }
  .preset-chips { display: flex; flex-wrap: wrap; gap: var(--enz-space-2); }
  .preset-chip {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 5px 10px;
    border-radius: 999px;
    border: 1px solid var(--enz-border);
    background: var(--enz-surface);
    color: var(--enz-text);
    font: inherit;
    font-size: var(--enz-text-footnote);
    cursor: pointer;
  }
  .preset-chip:hover:not(:disabled) { border-color: var(--enz-accent); color: var(--enz-accent); }
  .preset-chip.added { opacity: 0.65; background: var(--enz-surface-alt); cursor: default; }
  .chip-path { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .row-list { display: flex; flex-direction: column; gap: var(--enz-space-2); }
  .mount-row {
    display: grid;
    grid-template-columns: 96px minmax(110px, 1fr) minmax(90px, 0.9fr) minmax(100px, 1fr) 86px auto;
    gap: var(--enz-space-2);
    align-items: center;
  }
  .port-row {
    display: grid;
    grid-template-columns: 1fr auto 1fr 78px 110px auto;
    gap: var(--enz-space-2);
    align-items: center;
  }
  .kv-edit-row {
    display: grid;
    grid-template-columns: minmax(120px, 1fr) minmax(140px, 1.4fr) auto;
    gap: var(--enz-space-2);
    align-items: center;
  }
  .aligned-grid {
    display: grid;
    grid-template-columns: minmax(160px, 0.95fr) minmax(0, 1.4fr);
    gap: var(--enz-space-3) var(--enz-space-5);
    align-items: center;
  }
  .field-label { display: flex; flex-direction: column; gap: 2px; font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); }
  .hint { font-size: var(--enz-text-label); font-weight: normal; color: var(--enz-text-muted); }
  .field-control { display: flex; flex-direction: column; gap: var(--enz-space-2); min-width: 0; }
  .switch-cell { align-items: flex-start; }
  .uid-pair { display: grid; grid-template-columns: 1fr 1fr; gap: var(--enz-space-2); }
  .uid-pair :global(.field-error), .adv-tabs :global(.field-error) { order: 1; grid-column: 1 / -1; flex-basis: 100%; }
  .hc-grid { display: grid; grid-template-columns: repeat(2, 1fr); gap: var(--enz-space-2); }
  .grid-input {
    width: 100%;
    min-width: 0;
    padding: 7px 10px;
    border-radius: var(--enz-radius-sm);
    border: 1px solid var(--enz-border);
    background: var(--enz-surface);
    color: var(--enz-text);
    font: inherit;
    font-size: var(--enz-text-footnote);
  }
  .grid-input.invalid { border-color: var(--enz-error); }
  .mono { font-family: var(--enz-font-mono); }
  .sub-block { display: flex; flex-direction: column; gap: var(--enz-space-2); padding-top: var(--enz-space-2); border-top: 1px solid var(--enz-border); }
  .sub-head { display: flex; justify-content: space-between; align-items: center; gap: var(--enz-space-3); }
  .device-add { display: flex; gap: var(--enz-space-2); }
  .tag-list { display: flex; flex-wrap: wrap; gap: var(--enz-space-2); }
  .tag {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 3px 8px;
    border-radius: var(--enz-radius-sm);
    background: var(--enz-surface-alt);
    border: 1px solid var(--enz-border);
    font-size: var(--enz-text-label);
  }
  .tag-x { border: 0; background: transparent; color: var(--enz-text-muted); cursor: pointer; font-size: 14px; padding: 0; line-height: 1; }
  .cap-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(150px, 1fr)); gap: var(--enz-space-2); }
  .cap-item { display: flex; align-items: center; gap: 8px; font-size: var(--enz-text-label); padding: 6px 8px; border: 1px solid var(--enz-border); border-radius: var(--enz-radius-sm); background: var(--enz-surface); }
  .icon-btn {
    appearance: none;
    border: 1px solid var(--enz-border);
    background: var(--enz-surface);
    color: var(--enz-text-muted);
    border-radius: var(--enz-radius-sm);
    width: 30px;
    height: 30px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
  }
  .icon-btn:hover { color: var(--enz-error); border-color: var(--enz-error); }
  .arrow { color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
  .field-err { margin: 0; color: var(--enz-error); font-size: var(--enz-text-label); }
  .panel-actions { display: flex; justify-content: flex-start; }

  @container (max-width: 560px) {
    .aligned-grid { grid-template-columns: 1fr; gap: var(--enz-space-2); }
    .field-control { margin-bottom: var(--enz-space-3); }
    .row-list { gap: var(--enz-space-5); }
    .mount-row { grid-template-columns: repeat(3, minmax(0, 1fr)) auto; }
    .mount-row > :nth-child(2) { grid-column: 2 / span 2; }
    .port-row { grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr) auto; }
    .port-row > :nth-child(4) { grid-area: 2 / 1; }
    .port-row > :nth-child(5) { grid-area: 2 / 3; }
    .mount-row > .icon-btn, .port-row > .icon-btn { grid-area: 1 / 4; }
  }
</style>
