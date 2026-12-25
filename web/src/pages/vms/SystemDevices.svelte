<script lang="ts">
  import { formatHostUse, formatIommuProblem } from "../../lib/vms/labels";
  // System devices: every PCI device by IOMMU group, which ones vfio-pci
  // claims at boot, CPU isolation and the IOMMU options. Changes rebuild and
  // sign the server's kernel image and apply at the next start.
  import { onMount } from "svelte";
  import type { BootOptions } from "../../lib/api/generated/BootOptions";
  import type { ComputerCheck } from "../../lib/api/generated/ComputerCheck";
  import type { VmHost } from "../../lib/api/generated/VmHost";
  import { describe } from "../../lib/errors";
  import { t } from "../../lib/i18n";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import { Badge, Button, Icon, PageHeader, Question, Row, Section, Switch } from "../../lib/ui";
  import { builtInGraphics, companions, hostNeeds, pciGroups } from "../../lib/vms/groups";
  import { source } from "../../lib/vms/source";
  import "../../lib/vms/vms.css";

  let host = $state<VmHost | null>(null);
  let error = $state("");
  let draft = $state<BootOptions>({ vfio: [], isolatedCpus: [], acsOverride: false, iommu: false, sriovVfs: [], gvtg: false });
  let saveOpen = $state(false);

  async function load() {
    try {
      host = await source.host();
      draft = structuredClone($state.snapshot(host.boot.configured));
      error = "";
    } catch (e) {
      error = describe(e);
    }
  }
  onMount(load);

  let check = $state<ComputerCheck | null>(null);
  let checking = $state(false);
  let checkError = $state("");
  async function checkComputer() {
    checking = true;
    checkError = "";
    try {
      check = await source.computerCheck();
    } catch (e) {
      checkError = describe(e);
    }
    checking = false;
  }
  const checkLook = { good: ["circle-check", "success"], note: ["info", "neutral"], problem: ["triangle-alert", "error"] } as const;

  const groups = $derived(host ? pciGroups(host) : []);
  const locked = $derived(!!host?.boot.locked);
  const same = (a: unknown[], b: unknown[]) => a.length === b.length && [...a].sort().join() === [...b].sort().join();
  const sameSriov = (a: BootOptions["sriovVfs"], b: BootOptions["sriovVfs"]) =>
    JSON.stringify([...a].sort((x, y) => x.address.localeCompare(y.address))) ===
    JSON.stringify([...b].sort((x, y) => x.address.localeCompare(y.address)));
  const changed = $derived(
    !!host &&
      (!same(draft.vfio, host.boot.configured.vfio) ||
        !same(draft.isolatedCpus, host.boot.configured.isolatedCpus) ||
        !sameSriov(draft.sriovVfs, host.boot.configured.sriovVfs) ||
        draft.gvtg !== host.boot.configured.gvtg ||
        draft.acsOverride !== host.boot.configured.acsOverride ||
        draft.iommu !== host.boot.configured.iommu),
  );
  const shareableGpus = $derived(host?.pci.filter((d) => d.kind === "gpu" && !!d.sharing) ?? []);
  const sriovCount = (address: string) => draft.sriovVfs.find((s) => s.address === address)?.numVfs ?? 0;
  function setSriov(address: string, driver: string, numVfs: number) {
    const rest = draft.sriovVfs.filter((s) => s.address !== address);
    draft.sriovVfs = numVfs > 0 ? [...rest, { address, driver, numVfs }] : rest;
    if (numVfs > 0 && !draft.iommu) draft.iommu = true;
  }
  const online = $derived(host?.cpus.filter((c) => c.online) ?? []);

  // Binding the GPU that shows the server's own screen needs a confirmation.
  let screenAsk = $state<string | null>(null);
  let screenOpen = $state(false);
  const showsScreen = (address: string) => !!host?.pci.find((d) => d.address === address && d.kind === "gpu" && d.hostUse?.includes("screen"));
  // The server hands drives over when the VM starts, after checking their serial number.
  const isDrive = (address: string) => host?.pci.find((d) => d.address === address)?.kind === "storage";
  const ownChip = $derived((host?.pci ?? []).some((d) => d.bootVga && builtInGraphics(d)));
  const screenBound = $derived(draft.vfio.some(showsScreen));
  function toggleVfio(address: string, on: boolean, confirmed = false) {
    if (!host) return;
    const set = companions(host, address).filter((a) => !on || !isDrive(a));
    if (on && !confirmed && set.some(showsScreen)) {
      screenAsk = address;
      screenOpen = true;
      return;
    }
    draft.vfio = on ? [...new Set([...draft.vfio, ...set])].sort() : draft.vfio.filter((a) => !set.includes(a));
  }
  function toggleCpu(id: number) {
    const next = draft.isolatedCpus.includes(id) ? draft.isolatedCpus.filter((c) => c !== id) : [...draft.isolatedCpus, id].sort((a, b) => a - b);
    // The server keeps at least one CPU for itself.
    if (next.length < online.length) draft.isolatedCpus = next;
  }
  const blocked = (address: string) =>
    !host ||
    companions(host, address).some((a) => {
      const d = host!.pci.find((x) => x.address === a);
      return d ? hostNeeds(d) : false;
    });
</script>

<PageHeader title={t("devices-sys-title")} description={t("devices-sys-description")}>
  {#snippet actions()}
    <Button variant="primary" size="lg" disabled={!changed || locked} onclick={() => (saveOpen = true)}>{t("devices-sys-save")}</Button>
  {/snippet}
</PageHeader>

{#if error && !host}
  <Section><Row icon="triangle-alert" title={t("vms-unavailable")} subtitle={error} /></Section>
{:else if !host}
  <p class="loading">{t("loading")}</p>
{:else}
  {#if host.boot.reverted}
    <p class="vm-note warning"><Icon name="triangle-alert" size={16} /><span>{host.boot.reverted}</span></p>
  {/if}
  {#if host.boot.locked}
    <p class="vm-note warning"><Icon name="lock" size={16} /><span>{host.boot.locked}</span></p>
  {/if}
  {#if host.boot.restartNeeded}
    <p class="vm-note info"><Icon name="refresh-cw" size={16} /><span>{t("devices-sys-restart")}</span></p>
  {/if}

  <Section title={t("devices-check")}>
    <Row icon="monitor" title={check ? check.summary : t("devices-check-title")} subtitle={checkError || t("devices-check-hint")}>
      {#snippet trailing()}<Button disabled={checking} onclick={checkComputer}>{check ? t("devices-check-again") : t("devices-check-start")}</Button>{/snippet}
    </Row>
    {#each check?.points ?? [] as point (point.title)}
      <Row icon={checkLook[point.state][0]} title={point.title} subtitle={point.text}>
        {#snippet trailing()}<Badge tone={checkLook[point.state][1]}>{t(`devices-check-${point.state}`)}</Badge>{/snippet}
      </Row>
    {/each}
  </Section>

  <Section title={t("devices-sys-status")}>
    <Row icon="shield" title={host.iommu ? t("devices-sys-iommu-on") : t("devices-sys-iommu-off")} subtitle={host.iommu ? t("devices-sys-iommu-on-hint", { count: host.iommuGroups.length }) : formatIommuProblem(host.iommuProblem)}>
      {#snippet trailing()}<Badge tone={host!.iommu ? "success" : "warning"}>{host!.iommu ? t("devices-sys-on") : t("devices-sys-off")}</Badge>{/snippet}
    </Row>
    <Row icon="cpu" title={host.cpuModel || t("devices-sys-cpu")} subtitle={host.kvm ? t("devices-sys-kvm-on") : (host.kvmProblem ?? "")}>
      {#snippet trailing()}<Badge tone={host!.kvm ? "success" : "error"}>{host!.kvm ? t("devices-sys-on") : t("devices-sys-off")}</Badge>{/snippet}
    </Row>
    <Row
      icon="monitor"
      title={host.graphics.accel3dAvailable ? t("devices-sys-3d-on") : t("devices-sys-3d-off")}
      subtitle={host.graphics.accel3dAvailable
        ? t("devices-sys-3d-on-hint", { node: host.graphics.defaultRenderNode ?? "" })
        : (host.graphics.problem ?? "")}
    >
      {#snippet trailing()}
        {#if host!.graphics.venusAvailable}<Badge tone="accent">Vulkan (Venus)</Badge>{/if}
        <Badge tone={host!.graphics.accel3dAvailable ? "success" : "neutral"}>{host!.graphics.accel3dAvailable ? t("devices-sys-on") : t("devices-sys-off")}</Badge>
      {/snippet}
    </Row>
    <div class="vm-line inset">
      <span>{t("devices-sys-iommu-option")}<span class="vm-hint">{t("devices-sys-iommu-option-hint")}</span><span class="params">{host.cpuVendor === "amd" ? "iommu=pt" : "intel_iommu=on iommu=pt"}</span></span>
      <Switch label={t("devices-sys-iommu-option")} bind:checked={draft.iommu} disabled={locked} />
    </div>
  </Section>

  {#if shareableGpus.length > 0}
    <Section title={t("devices-sys-gpu-sharing")} description={t("devices-sys-gpu-sharing-hint")}>
      {#each shareableGpus as gpu (gpu.address)}
        {@const s = gpu.sharing!}
        <div class="group">
          <div class="vm-line">
            <span class="text">
              <span class="name">{gpu.name} <Badge tone="accent">{s.family}</Badge>{#if s.ready} <Badge tone="success">{t("devices-sys-gpu-ready")}</Badge>{/if}</span>
              <span class="vm-hint">{s.note}</span>
            </span>
            {#if s.kind === "intelSriov" || s.kind === "amdSriov"}
              <Switch
                label={t("devices-sys-gpu-share-toggle")}
                checked={sriovCount(gpu.address) > 0}
                disabled={locked}
                onchange={(on) => setSriov(gpu.address, gpu.driver, on ? Math.min(2, s.totalVfs || 2) : 0)}
              />
            {:else if s.kind === "intelGvtg"}
              <Switch
                label={t("devices-sys-gpu-gvtg-toggle")}
                bind:checked={draft.gvtg}
                disabled={locked}
              />
            {/if}
          </div>
          {#if (s.kind === "intelSriov" || s.kind === "amdSriov") && sriovCount(gpu.address) > 0}
            <div class="sriov-count">
              <label class="sriov-label">
                <span>{t("devices-sys-gpu-vf-count")}</span>
                <select
                  class="sriov-select"
                  value={String(sriovCount(gpu.address))}
                  disabled={locked}
                  onchange={(e) => setSriov(gpu.address, gpu.driver, Number(e.currentTarget.value))}
                >
                  {#each Array.from({ length: Math.max(1, s.totalVfs) }, (_, i) => i + 1) as count (count)}
                    <option value={String(count)}>{t("devices-sys-gpu-vf-option", { count })}</option>
                  {/each}
                </select>
              </label>
              <span class="params">{s.kind === "amdSriov" ? `sriov_numvfs=${sriovCount(gpu.address)} (${gpu.driver || "amdgpu"})` : `xe.max_vfs=${sriovCount(gpu.address)}`}</span>
            </div>
          {/if}
          {#if s.mdevTypes.length > 0}
            <span class="vm-hint">{t("devices-sys-gpu-mdev-list", { types: s.mdevTypes.map((m) => `${m.name} (${m.available})`).join(", ") })}</span>
          {/if}
        </div>
      {/each}
    </Section>
  {/if}

  <Section title={t("devices-sys-pci")} description={t("devices-sys-pci-hint")}>
    {#if screenBound}<p class="vm-note error"><Icon name="triangle-alert" size={16} /><span>{t(ownChip ? "devices-sys-screen-builtin" : "devices-sys-screen-warning")}</span></p>{/if}
    {#if groups.length === 0}<Row icon="cpu" title={t("devices-sys-pci-none")} />{/if}
    {#each groups as group (group.id ?? "none")}
      <div class="group">
        <span class="group-title">{group.id === null ? t("vm-pci-no-group") : t("vm-pci-group", { id: group.id })}{group.devices.length > 1 ? ` · ${t("devices-sys-group-together", { count: group.devices.length })}` : ""}</span>
        {#each group.devices as d (d.address)}
          {@const off = locked || group.id === null || blocked(d.address) || (isDrive(d.address) && !draft.vfio.includes(d.address))}
          <label class="vm-check" class:disabled={off}>
            <input type="checkbox" disabled={off} checked={draft.vfio.includes(d.address)} onchange={(e) => { toggleVfio(d.address, e.currentTarget.checked); e.currentTarget.checked = draft.vfio.includes(d.address); }} aria-label={t("devices-sys-bind", { name: d.name })} />
            <span class="text">
              <span class="name">{d.name} <Badge>{t(`pci-kind-${d.kind}`)}</Badge>{#if d.driver === "vfio-pci"} <Badge tone="accent">vfio-pci</Badge>{/if}</span>
              <span class="vm-hint">{d.vendor} · {d.address} · {d.driver || t("pci-no-driver")}{d.usedBy.length ? ` · ${t("vm-used-by", { vms: d.usedBy.join(", ") })}` : ""}</span>
              {#if isDrive(d.address) && !d.hostUse}<span class="vm-hint">{t("devices-sys-drive-hint")}</span>{/if}
              {#if d.hostUse}<span class="warn"><Icon name="triangle-alert" size={14} />{formatHostUse(d.hostUse)}</span>{/if}
            </span>
          </label>
        {/each}
      </div>
    {/each}
  </Section>

  <Section title={t("devices-sys-usb")} description={t("devices-sys-usb-hint")}>
    {#if host.usb.length === 0}<Row icon="usb" title={t("vm-usb-none")} />{/if}
    {#each host.usb as dev (dev.port)}
      <Row
        icon="usb"
        title={dev.name}
        subtitle={[
          t("vm-usb-detail", { id: `${dev.vendorId}:${dev.productId}`, port: dev.port }),
          dev.serial ? t("vm-usb-serial", { serial: dev.serial }) : "",
          dev.usedBy.length ? t("vm-used-by", { vms: dev.usedBy.join(", ") }) : "",
          dev.hostUse ? t("pci-host-use", { use: dev.hostUse }) : "",
        ].filter(Boolean).join(" · ")}
      >
        {#snippet trailing()}
          {#if dev.hostUse}<Badge tone="warning">{t("vm-usb-host-badge")}</Badge>{/if}
          {#if dev.liveVm}<Badge tone="accent">{t("vm-usb-live-badge", { vm: dev.liveVm })}</Badge>{/if}
        {/snippet}
      </Row>
    {/each}
  </Section>

  <Section title={t("devices-sys-isolate")} description={t("devices-sys-isolate-hint")}>
    <div class="pad">
      <div class="vm-chips">
        {#each host.cpus as cpu (cpu.id)}
          <button type="button" class="vm-chip" aria-pressed={draft.isolatedCpus.includes(cpu.id)} disabled={!cpu.online || locked} title={t("vm-cpu-chip", { core: cpu.core, socket: cpu.socket })} onclick={() => toggleCpu(cpu.id)}>{cpu.id}</button>
        {/each}
      </div>
      <p class="vm-hint">{draft.isolatedCpus.length ? t("devices-sys-isolated", { cpus: draft.isolatedCpus.join(", "), left: online.length - draft.isolatedCpus.length }) : t("devices-sys-isolated-none")}</p>
    </div>
  </Section>

  <details class="advanced">
    <summary>{t("devices-sys-advanced")}</summary>
    <Section>
      <p class="vm-note error"><Icon name="triangle-alert" size={16} /><span><strong>{t("devices-sys-acs")}</strong><br />{t("devices-sys-acs-warning")}</span></p>
      <div class="vm-line inset">
        <span>{t("devices-sys-acs")}<span class="vm-hint">{t("devices-sys-acs-hint")}{host.boot.acsOverrideSupported ? "" : ` ${t("devices-sys-acs-unsupported")}`}</span><span class="params">pcie_acs_override=downstream,multifunction</span></span>
        <Switch label={t("devices-sys-acs")} bind:checked={draft.acsOverride} disabled={locked || (!host.boot.acsOverrideSupported && !draft.acsOverride)} />
      </div>
    </Section>
  </details>
{/if}

<Question
  bind:open={() => screenOpen, (open) => { screenOpen = open; if (!open) screenAsk = null; }}
  icon="monitor"
  title={t("devices-sys-screen-title")}
  text={t(ownChip ? "devices-sys-screen-builtin" : "devices-sys-screen-warning")}
  confirm={t("devices-sys-screen-confirm")}
  destructive
  onconfirm={() => { if (screenAsk) toggleVfio(screenAsk, true, true); screenAsk = null; screenOpen = false; }}
/>

<ChangeDialog
  bind:open={saveOpen}
  icon="cpu"
  title={t("devices-sys-save-title")}
  confirm={t("devices-sys-save")}
  done={t("devices-sys-saved")}
  request={() => ({ operation: "vm-boot-options", params: { ...$state.snapshot(draft), acceptConsoleLoss: screenBound } })}
  ondone={load}
/>

<style>
  .loading { color: var(--enz-text-muted); }
  .pad { padding: var(--enz-space-3) var(--enz-space-5); display: flex; flex-direction: column; gap: var(--enz-space-4); }
  .params { font-family: var(--enz-font-mono); font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .inset { padding: var(--enz-space-3) var(--enz-space-5); }
  .group { display: flex; flex-direction: column; gap: var(--enz-space-3); padding: var(--enz-space-4) var(--enz-space-5); }
  .group + .group { border-top: 1px solid var(--enz-border); }
  .group-title { font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); }
  .text { display: flex; flex-direction: column; gap: var(--enz-space-1); min-width: 0; }
  .name { overflow-wrap: anywhere; }
  .warn { display: flex; gap: var(--enz-space-2); align-items: center; font-size: var(--enz-text-label); color: var(--enz-tone-warning-fg); }
  .sriov-count { display: flex; flex-direction: column; gap: var(--enz-space-2); max-width: 320px; }
  .sriov-label { display: flex; flex-direction: column; gap: var(--enz-space-2); font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }
  .sriov-select { height: var(--enz-field-height); padding: 0 var(--enz-space-5); border: var(--enz-stroke-hairline) solid var(--enz-field-border); border-radius: var(--enz-shape-field); background: var(--enz-field); color: var(--enz-text); font: inherit; }
  .advanced { display: flex; flex-direction: column; gap: var(--enz-space-5); }
  .advanced summary { cursor: pointer; width: fit-content; color: var(--enz-text-muted); font-weight: var(--enz-weight-semibold); padding: var(--enz-space-2); border-radius: var(--enz-shape-row); }
  .advanced summary:focus-visible { outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring); }
  .advanced[open] summary { margin-bottom: var(--enz-space-5); }
  .vm-check input[type="checkbox"] { width: 18px; height: 18px; flex: none; }
  @media (pointer: coarse), (max-width: 720px) {
    .vm-check input[type="checkbox"] { width: 24px; height: 24px; }
  }
</style>
