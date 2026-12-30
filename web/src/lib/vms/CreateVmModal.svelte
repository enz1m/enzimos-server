<script lang="ts">
  // A new virtual machine: from an installer, a disk image, a cloud image
  // (signed in to with an SSH key), or as a copy of a template.
  import { untrack } from "svelte";
  import { request } from "../api/client";
  import type { IsoImage } from "../api/generated/IsoImage";
  import type { IsoLibrary } from "../api/generated/IsoLibrary";
  import type { VmConfig } from "../api/generated/VmConfig";
  import type { VmDiskBus } from "../api/generated/VmDiskBus";
  import type { VmFirmware } from "../api/generated/VmFirmware";
  import type { VmHost } from "../api/generated/VmHost";
  import type { VmNicModel } from "../api/generated/VmNicModel";
  import type { VmOs } from "../api/generated/VmOs";
  import type { VmSummary } from "../api/generated/VmSummary";
  import { describe } from "../errors";
  import { binaryBytes } from "../format";
  import { t } from "../i18n";
  import ChangeDialog from "../storage/ChangeDialog.svelte";
  import { homeLabel, homeOptions, type Home } from "../storage/WorkloadHomes.svelte";
  import { Button, Icon, Segmented, SelectField, Switch, TextField } from "../ui";
  import { GIB } from "./labels";
  import { source } from "./source";
  import "./vms.css";
  import {DISK_IMAGE_RE, ISO_IMAGE_RE, isWindowsImage, validateVmName, parseWholeNumber } from "./vmHelpers";

  const VIRTIO_WIN_URL = "https://fedorapeople.org/groups/virt/virtio-win/direct-downloads/stable-virtio/virtio-win.iso";
  const VIRTIO_WIN_NAME = "virtio-win.iso";

  type SourceMode = "iso" | "import" | "cloud";

  let {
    open = $bindable(false),
    homes = [],
    host,
    library,
    taken,
    templates = [],
    oncreated,
    onlibrary,
    initialMode = "iso",
    initialAdvanced = false,
  }: {
    open: boolean;
    homes?: Home[];
    host: VmHost;
    library: IsoLibrary | null;
    taken: string[];
    templates?: VmSummary[];
    oncreated: (name: string) => void;
    onlibrary: () => void;
    initialMode?: SourceMode;
    initialAdvanced?: boolean;
  } = $props();

  let mode = $state<SourceMode>(untrack(() => initialMode));
  let fromTemplate = $state("");
  let name = $state("");
  let os = $state<VmOs>("linux");
  let pool = $state(untrack(() => homeOptions(homes, host.pools)[0]?.value ?? ""));
  let iso = $state("");
  let diskImage = $state("");
  let vcpus = $state("2");
  let memory = $state("4");
  let size = $state("32");
  let advanced = $state(untrack(() => initialAdvanced));
  let firmware = $state<VmFirmware>("uefi");
  let tpm = $state(false);
  let balloon = $state(true);
  let bus = $state<VmDiskBus>("virtio");
  let netMode = $state<"nat" | "lan" | "bridge">("nat");
  let netIface = $state("");
  let nicModel = $state<VmNicModel>("virtio");
  let passthroughPci = $state("");
  let passthroughUsb = $state("");
  let cloudUser = $state("ubuntu");
  let cloudKey = $state("");
  let driverStarted = $state(false);
  let error = $state("");

  const allNames = $derived(library?.images.map((i) => i.name) ?? []);
  const diskImages = $derived(allNames.filter((n) => DISK_IMAGE_RE.test(n)));
  const isoFiles = $derived(allNames.filter((n) => ISO_IMAGE_RE.test(n)));
  const pendingIsos = $derived(
    library?.transfers.filter((x) => x.state !== "failed" && ISO_IMAGE_RE.test(x.name)).map((x) => x.name) ?? [],
  );
  const allIsos = $derived([...isoFiles, ...pendingIsos.filter((p) => !isoFiles.includes(p))]);
  const installers = $derived(allIsos.filter((n) => !n.toLowerCase().startsWith("virtio-win")));
  const hasDrivers = $derived(allIsos.some((n) => n.toLowerCase().startsWith("virtio-win")));
  const lanIfaces = $derived(host.interfaces.filter((i) => i.kind === "ethernet"));
  const bridges = $derived(host.interfaces.filter((i) => i.kind === "bridge"));
  const freePci = $derived(host.pci.filter((d) => !d.hostUse && d.usedBy.length === 0));
  const freeUsb = $derived(host.usb.filter((u) => u.usedBy.length === 0));
  const onlineThreads = $derived(host.cpus.filter((c) => c.online).length);
  const maxRamGib = $derived(Math.max(1, Math.floor((host.memoryTotalBytes - 1024 ** 3) / 1024 ** 3)));

  let preserveDraft = false;

  $effect(() => {
    if (!open) return;
    untrack(() => {
      if (preserveDraft) syncMediaDefaults();
      else resetDefaults();
      preserveDraft = false;
    });
  });

  function syncMediaDefaults() {
    error = "";
    if (!pool && host.pools.length) pool = homeOptions(homes, host.pools)[0]?.value ?? "";
    if (!netIface) netIface = defaultLan;
    if (!iso && installers.length) iso = installers[0];
    if (!diskImage && diskImages.length) diskImage = diskImages[0];
    matchSystem();
  }

  function resetDefaults() {
    name = "";
    fromTemplate = "";
    cloudUser = "ubuntu";
    cloudKey = "";
    passthroughPci = "";
    passthroughUsb = "";
    mode = initialMode;
    advanced = initialAdvanced;
    osChosen = false;
    applyOsDefaults("linux");
    syncMediaDefaults();
  }

  const SIZES: Record<VmOs, [vcpus: string, memory: string, size: string]> = {
    linux: ["2", "4", "32"],
    windows11: ["4", "8", "64"],
    generic: ["2", "4", "32"],
  };
  function applyOsDefaults(nextOs: VmOs) {
    os = nextOs;
    [vcpus, memory, size] = SIZES[os];
    const windows = os === "windows11";
    firmware = windows ? "uefiSecureBoot" : "uefi";
    tpm = windows;
    balloon = !windows;
    bus = os === "linux" ? "virtio" : "sata";
    nicModel = os === "linux" ? "virtio" : "e1000e";
  }
  let osChosen = false;
  function matchSystem() {
    const next = mode !== "cloud" && isWindowsImage(mode === "iso" ? iso : diskImage) ? "windows11" : "linux";
    if (osChosen || next === os) return;
    const typed = [vcpus, memory, size].map((value, i) => (value === SIZES[os][i] ? null : value));
    applyOsDefaults(next);
    [vcpus, memory, size] = SIZES[os].map((value, i) => typed[i] ?? value);
  }

  async function startDrivers() {
    if (!library?.dataset || hasDrivers || driverStarted) return;
    driverStarted = true;
    try {
      await source.download({ url: VIRTIO_WIN_URL, name: VIRTIO_WIN_NAME, sha256: "" });
    } catch (e) {
      error = describe(e);
    }
  }

  const nameIssue = $derived(validateVmName(name, taken));
  const nameError = $derived(
    nameIssue === "invalid" ? t("vm-name-invalid") : nameIssue === "taken" ? t("vm-name-taken") : "",
  );
  const vcpuNum = $derived(parseWholeNumber(vcpus));
  const memNum = $derived(Number(memory));
  const sizeNum = $derived(Number(size));
  const needsDisk = $derived(!fromTemplate && (mode === "import" || mode === "cloud"));
  const canSubmit = $derived(
    nameIssue === null &&
      (fromTemplate
        ? true
        : !!pool &&
          vcpuNum >= 1 &&
          memNum > 0 &&
          sizeNum >= 1 &&
          (!needsDisk || !!diskImage) &&
          (mode !== "cloud" || (!cloudKey.trim() || !!cloudUser.trim()))),
  );

  const cloneRequest = () => ({ operation: "vm-clone", params: { name: fromTemplate, newName: name, template: false } });
  async function prepare() {
    if (fromTemplate) return cloneRequest();
    const selectedIso = mode === "iso" ? iso : "";
    const c: VmConfig = await source.preset(os, name, pool, selectedIso);
    c.cpu = { ...c.cpu, sockets: 1, cores: vcpuNum, threads: 1 };
    const memBytes = Math.round(memNum * 1024) * 1024 * 1024;
    const diskBytes = Math.round(sizeNum * 1024) * 1024 * 1024;
    c.memory = { ...c.memory, maxBytes: memBytes, currentBytes: memBytes, balloon };
    c.firmware = firmware;
    c.tpm = tpm;
    if (c.disks[0]?.source.kind === "volume") {
      c.disks[0].source.sizeBytes = diskBytes;
      c.disks[0].bus = bus;
    }
    if (c.networks[0]) {
      const chosenIface =
        netMode === "bridge"
          ? (bridges.some((b) => b.name === netIface) ? netIface : bridges[0]?.name ?? "")
          : (lanIfaces.some((i) => i.name === netIface) ? netIface : lanIfaces[0]?.name ?? "");
      c.networks[0].mode =
        netMode === "lan"
          ? { kind: "lan", interface: chosenIface }
          : netMode === "bridge"
            ? { kind: "bridge", bridge: chosenIface }
            : { kind: "nat" };
      c.networks[0].model = nicModel;
    }

    if (mode === "iso" && os === "windows11" && (hasDrivers || driverStarted) && !c.cdroms.some((d) => d.iso.toLowerCase().startsWith("virtio-win"))) {
      c.cdroms.push({
        iso: allIsos.find((n) => n.toLowerCase().startsWith("virtio-win")) ?? VIRTIO_WIN_NAME,
        sha256: "",
        transfer: "",
      });
    }

    if (passthroughPci) {
      const dev = freePci.find((d) => d.address === passthroughPci);
      if (dev) {
        c.pci = [
          {
            address: dev.address,
            vendorId: dev.vendorId,
            deviceId: dev.deviceId,
            name: dev.name,
            rom: "",
            romSha256: "",
            path: dev.path,
            serial: dev.serial,
          },
        ];
      }
    }
    if (passthroughUsb) {
      const dev = freeUsb.find((u) => `${u.vendorId}:${u.productId}:${u.port}` === passthroughUsb);
      if (dev) {
        c.usb = [{ vendorId: dev.vendorId, productId: dev.productId, name: dev.name, serial: dev.serial, port: dev.port }];
      }
    }

    if ((mode === "cloud" || mode === "import") && cloudUser.trim() && cloudKey.trim()) {
      const seedIso = await request<IsoImage>("POST", "/vms/seed", {
        user: cloudUser.trim(),
        key: cloudKey.trim(),
      });
      c.cdroms = [{ iso: seedIso.name, sha256: seedIso.sha256, transfer: "" }];
    }

    return { operation: "vm-create", params: { config: c, import: needsDisk ? diskImage : null } };
  }

  const facts = $derived(
    fromTemplate
      ? [{ label: t("vm-template"), value: fromTemplate }]
      : [
          { label: t("vm-create-step-os"), value: t(`vm-os-${os}`) },
          { label: t("stat-cpu"), value: vcpuNum >= 1 ? t("vm-hw-cpu-value", { count: vcpuNum }) : "–" },
          { label: t("stat-memory"), value: memNum > 0 ? `${memNum} GiB` : "–" },
          { label: t("vm-create-step-storage"), value: sizeNum >= 1 ? `${sizeNum} GiB` : "–" },
          { label: t("vm-pool"), value: pool ? homeLabel(homes, pool) : "–" },
        ],
  );
  const sources = $derived([
    { value: "iso", label: t("vm-create-iso") },
    { value: "import", label: t("vm-create-source-import") },
    { value: "cloud", label: t("vm-create-source-cloud") },
    ...(templates.length ? [{ value: "template", label: t("vm-template") }] : []),
  ]);
  function chooseSource(next: string) {
    fromTemplate = next === "template" ? templates[0].name : "";
    if (next !== "template") mode = next as SourceMode;
    if (next === "cloud" && os === "windows11") applyOsDefaults("linux");
    matchSystem();
  }
  const defaultLan = $derived(lanIfaces.find((i) => i.defaultRoute)?.name ?? lanIfaces[0]?.name ?? "");
  function chooseNetwork(next: string) {
    netMode = next as typeof netMode;
    netIface = next === "bridge" ? bridges[0].name : defaultLan;
  }
  function openLibrary() {
    preserveDraft = true;
    open = false;
    onlibrary();
  }
  const optional = (none: string, items: { value: string; label: string }[]) => [{ value: "", label: none }, ...items];
</script>

<ChangeDialog datasetName={name => homeLabel(homes, name)}
  bind:open
  icon="monitor"
  {facts}
  title={t("vm-create-title")}
  reviewTitle={t("vm-create-review", { name })}
  confirm={t("vm-create-confirm")}
  done={t("vm-created", { name })}
  request={() => (canSubmit ? cloneRequest() : null)}
  {prepare}
  ondone={() => oncreated(name)}
>
  {#snippet form()}
    <div class="vm-form">
      <Segmented label={t("vm-create-source-label")} options={sources} bind:value={() => (fromTemplate ? "template" : mode), chooseSource} />
      {#if fromTemplate}
        <SelectField label={t("vm-template")} bind:value={fromTemplate} options={templates.map((v) => ({ value: v.name, label: v.name }))} />
      {/if}
      <div class="vm-grid">
        <TextField autofocus label={t("vm-name")} need={!!nameIssue} bind:value={name} hint={!name ? t("vm-name-hint") : undefined} autocomplete="off" error={nameError || undefined} />
        {#if !fromTemplate}
          <SelectField
            label={t("vm-create-step-os")}
            bind:value={() => os, (next) => { osChosen = true; applyOsDefaults(next as VmOs); if (next === "windows11") startDrivers(); }}
            options={(["linux", "windows11", "generic"] as const).filter((v) => mode !== "cloud" || v !== "windows11").map((v) => ({ value: v, label: t(`vm-os-${v}`) }))}
          />
        {/if}
      </div>
      {#if !fromTemplate}
        <div class="media">
          {#if mode === "iso"}
            <SelectField label={t("vm-create-iso")} bind:value={() => iso, (next) => { iso = next; matchSystem(); }} disabled={!library?.dataset} options={optional(t("vm-create-no-iso"), installers.map((n) => ({ value: n, label: pendingIsos.includes(n) ? t("vm-iso-downloading-name", { name: n }) : n })))} />
          {:else}
            <SelectField label={t("vm-create-disk-image")} need={needsDisk && !diskImage} bind:value={() => diskImage, (next) => { diskImage = next; matchSystem(); }} disabled={!library?.dataset || !diskImages.length} options={diskImages.length ? diskImages.map((n) => ({ value: n, label: n })) : [{ value: "", label: t("vm-create-no-disks") }]} />
          {/if}
          <Button variant="ghost" onclick={openLibrary}>{t("vms-library")}</Button>
        </div>
        {#if !library?.dataset}<p class="vm-hint">{t("vm-create-no-library")}</p>{/if}
        {#if mode === "iso" && os === "windows11" && library?.dataset}
          <p class="vm-note info">
            <Icon name="download" size={16} />
            <span>{hasDrivers ? t("vm-create-drivers-ready") : driverStarted ? t("vm-create-drivers-downloading") : t("vm-create-drivers-offer")}</span>
            {#if !hasDrivers && !driverStarted}<Button onclick={startDrivers}>{t("vm-create-drivers-download")}</Button>{/if}
          </p>
        {/if}
        {#if mode === "cloud"}{@render signIn()}{/if}
        <div class="sizes">
          <TextField type="number" label={t("vm-cpu-count")} need={!(vcpuNum >= 1) && t("vm-cpu-invalid")} bind:value={vcpus} />
          <TextField type="number" label={t("vm-memory-max")} need={!(memNum > 0) && t("form-positive")} bind:value={memory} />
          <TextField type="number" label={t("vm-create-disk-size")} need={!(sizeNum >= 1) && t("form-at-least-one")} bind:value={size} />
        </div>
        <p class="vm-hint">{t("vm-create-host-headroom", { threads: onlineThreads, free: binaryBytes(host.memoryAvailableBytes) })}</p>
        <SelectField label={t("vm-pool")} bind:value={pool} disabled={!host.pools.length} options={homeOptions(homes, host.pools)} />
        <details bind:open={advanced}>
          <summary>{t("net-advanced")}</summary>
          <div class="vm-form">
            <SelectField label={t("vm-firmware")} bind:value={firmware} options={["uefiSecureBoot", "uefi", "bios"].map((v) => ({ value: v, label: t(`vm-firmware-${v}`) }))} />
            <div class="vm-line"><span>{t("vm-tpm")}</span><Switch label={t("vm-tpm")} bind:checked={tpm} /></div>
            <div class="vm-line"><span>{t("vm-memory-balloon")}<span class="vm-hint">{t("vm-memory-balloon-hint")}</span></span><Switch label={t("vm-memory-balloon")} bind:checked={balloon} /></div>
            <SelectField label={t("vm-net-mode")} bind:value={() => netMode, chooseNetwork} hint={t(`vm-net-${netMode}-hint`)} options={["nat", ...(lanIfaces.length ? ["lan"] : []), ...(bridges.length ? ["bridge"] : [])].map((v) => ({ value: v, label: t(`vm-net-${v}`) }))} />
            {#if netMode === "lan"}
              <SelectField label={t("vm-net-interface")} bind:value={netIface} options={lanIfaces.map((i) => ({ value: i.name, label: i.defaultRoute ? t("vm-net-uplink", { name: i.name }) : i.name }))} />
            {:else if netMode === "bridge"}
              <SelectField label={t("vm-net-bridge-name")} bind:value={netIface} options={bridges.map((b) => ({ value: b.name, label: b.name }))} />
            {/if}
            <div class="vm-grid">
              <SelectField label={t("vm-net-model")} bind:value={nicModel} options={["virtio", "e1000e"].map((v) => ({ value: v, label: t(`vm-nic-${v}`) }))} />
              <SelectField label={t("vm-disk-bus")} bind:value={bus} options={["virtio", "sata", "scsi"].map((v) => ({ value: v, label: t(`vm-bus-${v}`) }))} />
            </div>
            {#if freePci.length}
              <SelectField label={t("vm-create-pci")} bind:value={passthroughPci} options={optional(t("vm-create-no-pci", { count: freePci.length }), freePci.map((d) => ({ value: d.address, label: `${d.name} (${d.address})` })))} />
            {/if}
            {#if freeUsb.length}
              <SelectField label={t("vm-create-usb")} bind:value={passthroughUsb} options={optional(t("vm-create-no-usb", { count: freeUsb.length }), freeUsb.map((u) => ({ value: `${u.vendorId}:${u.productId}:${u.port}`, label: u.name })))} />
            {/if}
            {#if mode === "import"}{@render signIn()}{/if}
          </div>
        </details>
      {/if}
      {#if error}<p class="vm-error" role="alert">{error}</p>{/if}
    </div>
  {/snippet}
</ChangeDialog>

{#snippet signIn()}
  <div class="vm-grid">
    <TextField label={t("login-name")} need={!!cloudKey.trim() && !cloudUser.trim()} bind:value={cloudUser} placeholder="ubuntu" autocomplete="off" />
    <TextField label={t("vm-create-ssh-key")} bind:value={cloudKey} placeholder="ssh-ed25519 AAAA…" autocomplete="off" />
  </div>
  <p class="vm-hint">{t("vm-create-cloud-init-hint")}</p>
{/snippet}

<style>
  .media { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: end; gap: var(--enz-space-3); }
  .media :global(.button) { height: var(--enz-field-height); }
  .sizes { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); align-items: end; gap: var(--enz-space-6); }
  .vm-note { align-items: center; }
  .vm-note span { flex: 1; }
  summary { width: fit-content; cursor: pointer; color: var(--enz-text-muted); font-weight: var(--enz-weight-medium); }
  details[open] summary { margin-bottom: var(--enz-space-6); }
</style>
