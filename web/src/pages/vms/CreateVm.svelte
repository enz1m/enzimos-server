<script lang="ts">
  import { homeLabel, type Home } from "../../lib/storage/WorkloadHomes.svelte";
  // A new VM in five short steps, from a preset the server provides. The
  // last step reviews the root service's plan.
  import { untrack } from "svelte";
  import type { IsoLibrary } from "../../lib/api/generated/IsoLibrary";
  import type { VmConfig } from "../../lib/api/generated/VmConfig";
  import type { VmDiskBus } from "../../lib/api/generated/VmDiskBus";
  import type { VmHost } from "../../lib/api/generated/VmHost";
  import type { VmNicModel } from "../../lib/api/generated/VmNicModel";
  import type { VmOs } from "../../lib/api/generated/VmOs";
  import { describe } from "../../lib/errors";
  import { binaryBytes } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import { Button, Icon, Meter, Section, SelectField, Switch, TextField } from "../../lib/ui";
  import { GIB } from "../../lib/vms/labels";
  import { source } from "../../lib/vms/source";
  import "../../lib/vms/vms.css";

  const VIRTIO_WIN_URL = "https://fedorapeople.org/groups/virt/virtio-win/direct-downloads/stable-virtio/virtio-win.iso";
  const VIRTIO_WIN_NAME = "virtio-win.iso";
  const NAME = /^[a-z](?:[a-z0-9-]{0,30}[a-z0-9])?$/;

  let { homes = [], host, library, taken, onback, oncreated, onlibrary, preview }: {
    homes?: Home[];
    host: VmHost;
    library: IsoLibrary | null;
    /** Names in use. */
    taken: string[];
    onback: () => void;
    oncreated: (name: string) => void;
    onlibrary: () => void;
    /** Opens at this step with a preset loaded (screenshots). */
    preview?: number;
  } = $props();

  let step = $state(0);
  let os = $state<VmOs>("linux");
  let name = $state("");
  let pool = $state(untrack(() => host.pools[0] ?? ""));
  let iso = $state("");
  let config = $state<VmConfig | null>(null);
  let error = $state("");
  let reviewOpen = $state(false);
  let driverStarted = $state(false);
  // Form fields as text.
  let picked = $state(false);
  let advanced = $state(false);
  let f = $state({ vcpus: "2", sockets: "1", cores: "2", threads: "1", memory: "4", size: "32", bus: "virtio", mode: "nat", iface: "", model: "virtio" });
  let balloon = $state(true);
  let tpm = $state(false);
  let firmware = $state("uefi");

  let diskImage = $state("");
  const names = $derived(library?.images.map(i => i.name) ?? []);
  const disks = $derived(names.filter(n => /\.(raw|img|qcow2|vmdk|vhdx)$/i.test(n)));
  const images = $derived(names.filter(n => /\.iso$/i.test(n)));
  const pending = $derived(library?.transfers.filter((x) => x.state !== "failed" && /\.iso$/i.test(x.name)).map((x) => x.name) ?? []);
  const isos = $derived([...images, ...pending.filter((p) => !images.includes(p))]);
  const installers = $derived(isos.filter((n) => !n.toLowerCase().startsWith("virtio-win")));
  const hasDrivers = $derived(isos.some((n) => n.toLowerCase().startsWith("virtio-win")));
  const lan = $derived(host.interfaces.filter((i) => i.kind === "ethernet"));
  const bridges = $derived(host.interfaces.filter((i) => i.kind === "bridge"));

  $effect(() => {
    if (preview !== undefined) untrack(() => { name = "gaming"; os = "windows11"; iso = installers[0] ?? ""; step = 1; if (preview > 1) next(preview); });
  });

  async function startDrivers() {
    if (!library?.dataset || hasDrivers || driverStarted) return;
    driverStarted = true;
    try {
      await source.download({ url: VIRTIO_WIN_URL, name: VIRTIO_WIN_NAME, sha256: "" });
    } catch (e) {
      error = describe(e);
    }
  }

  function choose(next: VmOs) {
    os = next;
    picked = true;
    if (next === "windows11") startDrivers();
    step = 1;
  }

  async function next(to: number) {
    error = "";
    if (step === 1 && to > 1) {
      if (!NAME.test(name) || taken.includes(name) || !pool) return;
      try {
        const c = await source.preset(os, name, pool, iso);
        if (os === "windows11" && (hasDrivers || driverStarted) && !c.cdroms.some((d) => d.iso.toLowerCase().startsWith("virtio-win"))) {
          c.cdroms.push({ iso: isos.find((n) => n.toLowerCase().startsWith("virtio-win")) ?? VIRTIO_WIN_NAME, sha256: "", transfer: "" });
        }
        config = c;
        f = {
          vcpus: String(c.cpu.sockets * c.cpu.cores * c.cpu.threads), sockets: String(c.cpu.sockets), cores: String(c.cpu.cores), threads: String(c.cpu.threads),
          memory: String(c.memory.maxBytes / GIB),
          size: String(c.disks[0]?.source.kind === "volume" ? c.disks[0].source.sizeBytes / GIB : 32),
          bus: c.disks[0]?.bus ?? "virtio",
          mode: c.networks[0]?.mode.kind ?? "nat",
          iface: lan.find((i) => i.defaultRoute)?.name ?? lan[0]?.name ?? "",
          model: c.networks[0]?.model ?? "virtio",
        };
        balloon = c.memory.balloon;
        tpm = c.tpm;
        firmware = c.firmware;
      } catch (e) {
        error = describe(e);
        return;
      }
    }
    step = to;
  }

  const num = (s: string | number | null | undefined) => { const text = String(s ?? "").trim(); return /^\d+$/.test(text) ? Number(text) : NaN; };
  const vcpus = $derived(advanced ? num(f.sockets) * num(f.cores) * num(f.threads) : num(f.vcpus));
  const memory = $derived(Math.round(Number(f.memory) * 1024) * 1024 * 1024);
  const size = $derived(Math.round(Number(f.size) * 1024) * 1024 * 1024);
  const nameError = $derived(name && !NAME.test(name) ? t("vm-name-invalid") : taken.includes(name) ? t("vm-name-taken") : undefined);

  function final(): VmConfig | null {
    if (!config || !(vcpus >= 1) || !(memory > 0) || !(size >= GIB)) return null;
    const c = structuredClone($state.snapshot(config));
    c.cpu = advanced ? { ...c.cpu, sockets: num(f.sockets), cores: num(f.cores), threads: num(f.threads) } : { ...c.cpu, sockets: 1, cores: num(f.vcpus), threads: 1 };
    c.memory = { ...c.memory, maxBytes: memory, currentBytes: memory, balloon };
    c.firmware = firmware as VmConfig["firmware"];
    c.tpm = tpm;
    if (c.disks[0]?.source.kind === "volume") {
      c.disks[0].source.sizeBytes = size;
      c.disks[0].bus = f.bus as VmDiskBus;
    }
    if (c.networks[0]) {
      c.networks[0].mode = f.mode === "lan" ? { kind: "lan", interface: f.iface } : f.mode === "bridge" ? { kind: "bridge", bridge: f.iface } : { kind: "nat" };
      c.networks[0].model = f.model as VmNicModel;
    }
    return c;
  }
  const STEPS = ["vm-create-step-os", "vm-create-step-basics", "vm-create-step-cpu", "vm-create-step-storage", "vm-create-step-network"];
  const OSES: { os: VmOs; icon: string }[] = [
    { os: "windows11", icon: "monitor" },
    { os: "linux", icon: "monitor" },
    { os: "generic", icon: "monitor" },
  ];
</script>

<div class="back"><Button variant="ghost" icon="chevron-left" onclick={onback}>{t("vms-title")}</Button></div>
<header class="head">
  <div>
    <h1>{t("vm-create-title")}</h1>
    <p>{t("vm-create-step", { step: step + 1, count: STEPS.length, name: t(STEPS[step]) })}</p>
  </div>
</header>

<ol class="steps" aria-label={t("vm-create-steps")}>
  {#each STEPS as s, i (s)}
    <li class:done={i < step} class:current={i === step}><span class="n">{i + 1}</span><span class="label">{t(s)}</span></li>
  {/each}
</ol>
<div class="progress"><Meter label={t("vm-create-steps")} value={step + 1} max={STEPS.length} /></div>

{#if step === 0}
  <div class="oses">
    {#each OSES as o (o.os)}
      <button type="button" class="os" class:chosen={picked && os === o.os} onclick={() => choose(o.os)}>
        <Icon name={o.icon} size={28} />
        <span class="os-name">{t(`vm-os-${o.os}`)}</span>
        <span class="vm-hint">{t(`vm-os-${o.os}-hint`)}</span>
      </button>
    {/each}
  </div>
  <p class="vm-hint">{t("vm-create-choose")}</p>
{:else if step === 1}
  <Section title={t("vm-create-step-basics")}>
    <div class="vm-form pad">
      <TextField label={t("vm-name")} bind:value={name} hint={t("vm-name-hint")} error={nameError} />
      {#if host.pools.length}
        <SelectField label={t("vm-pool")} bind:value={pool} options={host.pools.map((p) => ({ value: p, label: homeLabel(homes,p) }))} hint={t("vm-pool-hint")} />
      {:else}
        <p class="vm-error">{t("vm-create-no-pool")}</p>
      {/if}
      {#if !library?.dataset}
        <p class="vm-note info"><Icon name="info" size={16} /><span>{t("vm-create-no-library")} <Button variant="ghost" onclick={onlibrary}>{t("vm-library-open")}</Button></span></p>
      {:else}
        {#if disks.length}
          <SelectField label="First disk" bind:value={diskImage} options={[{ value: "", label: "Create a blank disk" }, ...disks.map(value => ({ value, label: value }))]} hint="Choose a standalone image. Set the disk size at least as large as its virtual capacity. Attach a NoCloud seed below for cloud-ready Linux." />
        {/if}
        <SelectField label={t("vm-create-iso")} bind:value={iso} options={[{ value: "", label: t("vm-create-no-iso") }, ...installers.map((n) => ({ value: n, label: pending.includes(n) ? t("vm-iso-downloading-name", { name: n }) : n }))]} hint={t("vm-create-iso-hint")} />
        {#if os === "windows11"}
          <p class="vm-note info">
            <Icon name="download" size={16} />
            <span>{hasDrivers ? t("vm-create-drivers-ready") : driverStarted ? t("vm-create-drivers-downloading") : t("vm-create-drivers-offer")}
              {#if !hasDrivers && !driverStarted}<Button variant="ghost" onclick={startDrivers}>{t("vm-create-drivers-download")}</Button>{/if}
            </span>
          </p>
        {/if}
      {/if}
    </div>
  </Section>
{:else if step === 2}
  <Section title={t("vm-hw-processor")}>
    <div class="vm-form pad">
      {#if !advanced}<TextField type="number" label={t("vm-cpu-count")} bind:value={f.vcpus} />{/if}
      <details class="advanced" bind:open={advanced}>
        <summary>{t("vm-cpu-topology")}</summary>
        <div class="vm-grid">
          <TextField type="number" label={t("vm-cpu-sockets")} bind:value={f.sockets} />
          <TextField type="number" label={t("vm-cpu-cores")} bind:value={f.cores} />
          <TextField type="number" label={t("vm-cpu-threads")} bind:value={f.threads} />
        </div>
      </details>
      <p class="vm-hint">{Number.isFinite(vcpus) ? t("vm-cpu-total-host", { count: vcpus, host: host.cpus.filter((c) => c.online).length }) : t("vm-cpu-invalid")}</p>
      <TextField type="number" label={t("vm-memory-max")} bind:value={f.memory} hint={t("vm-memory-host", { total: binaryBytes(host.memoryTotalBytes), free: binaryBytes(host.memoryAvailableBytes) })} />
      <div class="vm-line"><span>{t("vm-memory-balloon")}<span class="vm-hint">{t("vm-memory-balloon-hint")}</span></span><Switch label={t("vm-memory-balloon")} bind:checked={balloon} /></div>
      <SelectField label={t("vm-firmware")} bind:value={firmware} options={["uefiSecureBoot", "uefi", "bios"].map((v) => ({ value: v, label: t(`vm-firmware-${v}`) }))} />
      <div class="vm-line"><span>{t("vm-tpm")}<span class="vm-hint">{t("vm-tpm-hint")}</span></span><Switch label={t("vm-tpm")} bind:checked={tpm} /></div>
      <p class="vm-hint">{t("vm-create-more-later")}</p>
    </div>
  </Section>
{:else if step === 3}
  <Section title={t("vm-hw-storage")}>
    <div class="vm-form pad">
      <TextField type="number" label={t("vm-disk-size")} bind:value={f.size} hint={t("vm-disk-size-hint", { pool })} />
      <SelectField label={t("vm-disk-bus")} bind:value={f.bus} options={["virtio", "sata", "scsi"].map((b) => ({ value: b, label: t(`vm-bus-${b}`) }))} hint={os === "windows11" && f.bus !== "sata" ? t("vm-create-virtio-windows") : undefined} />
      {#if config}
        <p class="vm-hint">{t("vm-create-drives", { isos: config.cdroms.map((d) => d.iso).filter(Boolean).join(", ") || t("vm-hw-cdrom-empty") })}</p>
      {/if}
    </div>
  </Section>
{:else if step === 4}
  <Section title={t("vm-hw-network")}>
    <div class="vm-form pad">
      <SelectField label={t("vm-net-mode")} bind:value={f.mode} options={[{ value: "nat", label: t("vm-net-nat") }, { value: "lan", label: t("vm-net-lan") }, ...(bridges.length ? [{ value: "bridge", label: t("vm-net-bridge") }] : [])]} hint={t(`vm-net-${f.mode}-hint`)} />
      {#if f.mode === "lan"}
        <SelectField label={t("vm-net-interface")} bind:value={f.iface} options={lan.map((i) => ({ value: i.name, label: i.defaultRoute ? t("vm-net-uplink", { name: i.name }) : i.name }))} />
      {:else if f.mode === "bridge"}
        <SelectField label={t("vm-net-bridge-name")} bind:value={f.iface} options={bridges.map((b) => ({ value: b.name, label: b.name }))} />
      {/if}
      <SelectField label={t("vm-net-model")} bind:value={f.model} options={[{ value: "virtio", label: t("vm-nic-virtio") }, { value: "e1000e", label: t("vm-nic-e1000e") }]} />
    </div>
  </Section>
{/if}

{#if error}<p class="vm-error" role="alert">{error}</p>{/if}

{#if step > 0}
  <div class="nav">
    <Button onclick={() => (step -= 1)}>{t("change-back")}</Button>
    {#if step < STEPS.length - 1}
      <Button variant="primary" disabled={step === 1 && (!NAME.test(name) || taken.includes(name) || !pool)} onclick={() => next(step + 1)}>{t("vm-next")}</Button>
    {:else}
      <Button variant="primary" disabled={!final()} onclick={() => (reviewOpen = true)}>{t("change-review")}</Button>
    {/if}
  </div>
{/if}

<ChangeDialog
  bind:open={reviewOpen}
  title={t("vm-create-review", { name })}
  confirm={t("vm-create-confirm")}
  done={t("vm-created", { name })}
  request={() => {
    const c = final();
    return c ? { operation: "vm-create", params: { config: c, import: diskImage || null } } : null;
  }}
  ondone={() => oncreated(name)}
/>

<style>
  .back { margin: 0 0 calc(-1 * var(--enz-space-4)) calc(-1 * var(--enz-space-3)); }
  .head { display: flex; align-items: center; gap: var(--enz-space-5); }
  .progress { display: none; }
  .advanced summary { cursor: pointer; width: fit-content; color: var(--enz-text-muted); font-size: var(--enz-text-label); margin-bottom: var(--enz-space-4); }
  h1 { margin: 0; font-size: var(--enz-text-title1); font-weight: var(--enz-weight-extrabold); }
  .head p { margin: var(--enz-space-2) 0 0; color: var(--enz-text-muted); }
  .steps { margin: 0; padding: 0; list-style: none; display: flex; gap: var(--enz-space-3); flex-wrap: wrap; }
  .steps li { display: flex; align-items: center; gap: var(--enz-space-3); color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .steps li + li::before { content: ""; width: 20px; height: 1px; background: var(--enz-border); }
  .n { display: grid; place-items: center; width: 22px; height: 22px; border-radius: 50%; background: var(--enz-surface-alt); font-variant-numeric: tabular-nums; }
  .current { color: var(--enz-text); font-weight: var(--enz-weight-semibold); }
  .current .n { background: var(--enz-accent-filled); color: var(--enz-accent-filled-ink); }
  .done .n { background: var(--enz-accent-soft); color: var(--enz-accent-ink-on-soft); }
  @media (max-width: 600px) { .steps { display: none; } .progress { display: block; } }
  .oses { display: grid; grid-template-columns: repeat(auto-fit, minmax(220px, 1fr)); gap: var(--enz-space-6); }
  .os { display: flex; flex-direction: column; align-items: flex-start; gap: var(--enz-space-3); padding: var(--enz-space-7); border: 2px solid transparent; border-radius: var(--enz-shape-card); background: var(--enz-surface); color: var(--enz-text); font: inherit; text-align: start; cursor: pointer; }
  .os:hover { background: var(--enz-surface-hover); }
  .os.chosen { border-color: var(--enz-accent); }
  .os:focus-visible { outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring); }
  .os-name { font-weight: var(--enz-weight-semibold); font-size: var(--enz-text-title3); }
  .pad { padding: var(--enz-space-4) var(--enz-space-3); max-width: 560px; }
  .nav { display: flex; justify-content: flex-end; gap: var(--enz-space-3); }
</style>
