<script lang="ts">
  // Single-dialog New Virtual Machine flow: Install from ISO, Import disk
  // image, Cloud image (with NoCloud SSH seed), or clone a template.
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
  import { homeLabel, type Home } from "../storage/WorkloadHomes.svelte";
  import { Badge, Button, Icon, Switch } from "../ui";
  import { GIB } from "./labels";
  import { source } from "./source";
  import {DISK_IMAGE_RE, ISO_IMAGE_RE, validateVmName, parseWholeNumber } from "./vmHelpers";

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

  let dialog = $state<HTMLDialogElement>();
  let mode = $state<SourceMode>(untrack(() => initialMode));
  let fromTemplate = $state("");
  let name = $state("");
  let os = $state<VmOs>("linux");
  let pool = $state(untrack(() => host.pools[0] ?? ""));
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
  let preparing = $state(false);
  let error = $state("");

  // Prepared operation request for ChangeDialog.
  let reviewOpen = $state(false);
  let reviewRequest = $state<{ operation: string; params: Record<string, unknown> } | null>(null);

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
    if (!dialog) return;
    if (open && !dialog.open) {
      if (preserveDraft) {
        preserveDraft = false;
        syncMediaDefaults();
      } else {
        resetDefaults();
      }
      dialog.showModal();
    }
    if (!open && dialog.open) {
      dialog.close();
    }
  });

  function syncMediaDefaults() {
    error = "";
    preparing = false;
    if (!pool && host.pools.length) pool = host.pools[0];
    if (!netIface) netIface = lanIfaces.find((i) => i.defaultRoute)?.name ?? lanIfaces[0]?.name ?? "";
    if (!iso && installers.length) iso = installers[0];
    if (!diskImage && diskImages.length) diskImage = diskImages[0];
  }

  function resetDefaults() {
    name = "";
    fromTemplate = "";
    cloudUser = "ubuntu";
    cloudKey = "";
    passthroughPci = "";
    passthroughUsb = "";
    reviewRequest = null;
    mode = initialMode;
    advanced = initialAdvanced;
    syncMediaDefaults();
  }

  function applyOsDefaults(nextOs: VmOs) {
    os = nextOs;
    if (nextOs === "windows11") {
      vcpus = "4";
      memory = "8";
      size = "64";
      firmware = "uefiSecureBoot";
      tpm = true;
      balloon = false;
      bus = "sata";
      nicModel = "e1000e";
      startDrivers();
    } else if (nextOs === "linux") {
      vcpus = "2";
      memory = "4";
      size = "32";
      firmware = "uefi";
      tpm = false;
      balloon = true;
      bus = "virtio";
      nicModel = "virtio";
    } else {
      vcpus = "2";
      memory = "4";
      size = "32";
      firmware = "uefi";
      tpm = false;
      balloon = true;
      bus = "sata";
      nicModel = "e1000e";
    }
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
    !preparing &&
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

  async function prepareAndReview() {
    if (!canSubmit) return;
    error = "";
    if (fromTemplate) {
      reviewRequest = {
        operation: "vm-clone",
        params: { name: fromTemplate, newName: name, template: false },
      };
      reviewOpen = true;
      return;
    }

    preparing = true;
    try {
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

      reviewRequest = {
        operation: "vm-create",
        params: { config: c, import: needsDisk ? diskImage : null },
      };
      reviewOpen = true;
    } catch (e) {
      error = describe(e);
    } finally {
      preparing = false;
    }
  }

  const summaryText = $derived.by(() => {
    if (fromTemplate) return t("vm-create-summary-template", { template: fromTemplate });
    const parts = [
      sizeNum > 0 && pool ? `${sizeNum} GiB on ${homeLabel(homes, pool)}` : "",
      t(`vm-firmware-${firmware}`),
      needsDisk && diskImage ? t("vm-create-summary-import") : "",
    ].filter(Boolean);
    return parts.join(" · ");
  });
</script>

<dialog
  bind:this={dialog}
  class="create-dialog"
  aria-label={t("vm-create-title")}
  onclose={() => (open = false)}
>
  <header class="dlg-head">
    <div>
      <h2>{t("vm-create-title")}</h2>
      <p class="dlg-sub">{t("vm-create-subtitle")}</p>
    </div>
    <div class="dlg-head-right">
      {#if host.kvm}
        <Badge tone="accent">{host.iommu ? t("vm-create-kvm-iommu") : t("vm-create-kvm-ready")}</Badge>
      {/if}
    </div>
  </header>

  <div class="dlg-body">
    <!-- Source tiles -->
    <div class="source-grid" role="radiogroup" aria-label={t("vm-create-source-label")}>
      <button
        type="button"
        role="radio"
        aria-checked={!fromTemplate && mode === "iso"}
        class="source-tile"
        class:active={!fromTemplate && mode === "iso"}
        onclick={() => { fromTemplate = ""; mode = "iso"; }}
      >
        <span class="tile-title"><Icon name="archive" size={15} />{t("vm-create-source-iso")}</span>
        <span class="tile-desc">{t("vm-create-source-iso-desc")}</span>
      </button>

      <button
        type="button"
        role="radio"
        aria-checked={!fromTemplate && mode === "import"}
        class="source-tile"
        class:active={!fromTemplate && mode === "import"}
        onclick={() => { fromTemplate = ""; mode = "import"; }}
      >
        <span class="tile-title"><Icon name="hard-drive-download" size={15} />{t("vm-create-source-import")}</span>
        <span class="tile-desc">{t("vm-create-source-import-desc")}</span>
      </button>

      <button
        type="button"
        role="radio"
        aria-checked={!fromTemplate && mode === "cloud"}
        class="source-tile"
        class:active={!fromTemplate && mode === "cloud"}
        onclick={() => { fromTemplate = ""; mode = "cloud"; if (os === "windows11") applyOsDefaults("linux"); }}
      >
        <span class="tile-title"><Icon name="sparkles" size={15} />{t("vm-create-source-cloud")}</span>
        <span class="tile-desc">{t("vm-create-source-cloud-desc")}</span>
      </button>
    </div>

    {#if templates.length > 0}
      <div class="template-bar">
        <span class="tpl-label"><Icon name="layers" size={14} />{t("vm-create-or-template")}</span>
        <div class="tpl-pills">
          {#each templates as tpl (tpl.name)}
            <button
              type="button"
              class="tpl-pill"
              class:active={fromTemplate === tpl.name}
              onclick={() => (fromTemplate = fromTemplate === tpl.name ? "" : tpl.name)}
            >{tpl.name}</button>
          {/each}
        </div>
      </div>
    {/if}

    <!-- Aligned label-left / input-right fields -->
    <div class="field-rows">
      <div class="frow">
        <div class="flabel">
          <label for="vm-create-name">{t("vm-create-name-os")}</label>
          <span class="fhint">{t("vm-create-name-os-hint")}</span>
        </div>
        <div class="finputs split-2">
          <input
            id="vm-create-name"
            type="text"
            class="inp"
            class:invalid={!!nameError}
            bind:value={name}
            placeholder="ubuntu-server"
            autocomplete="off"
            spellcheck="false"
          />
          {#if !fromTemplate}
            <select
              aria-label={t("vm-create-step-os")}
              class="inp"
              value={os}
              onchange={(e) => applyOsDefaults(e.currentTarget.value as VmOs)}
            >
              <option value="linux">{t("vm-os-linux")}</option>
              {#if mode !== "cloud"}<option value="windows11">{t("vm-os-windows11")}</option>{/if}
              <option value="generic">{t("vm-os-generic")}</option>
            </select>
          {/if}
        </div>
      </div>
      {#if nameError}<p class="field-err">{nameError}</p>{/if}

      {#if !fromTemplate}
        <!-- Media row -->
        <div class="frow">
          <div class="flabel">
            <label for="vm-create-media">{mode === "iso" ? t("vm-create-iso") : t("vm-create-disk-image")}</label>
            <span class="fhint">
              {#if !library?.dataset}
                {t("vm-create-no-library")}
              {:else}
                {t("vm-create-from-library")}
              {/if}
            </span>
          </div>
          <div class="finputs media-row">
            {#if mode === "iso"}
              <select id="vm-create-media" class="inp" bind:value={iso} disabled={!library?.dataset}>
                <option value="">{t("vm-create-no-iso")}</option>
                {#each installers as img (img)}
                  <option value={img}>{pendingIsos.includes(img) ? t("vm-iso-downloading-name", { name: img }) : img}</option>
                {/each}
              </select>
            {:else}
              <select id="vm-create-media" class="inp" bind:value={diskImage} disabled={!library?.dataset || !diskImages.length}>
                {#if !diskImages.length}
                  <option value="">{t("vm-create-no-disks")}</option>
                {:else}
                  {#each diskImages as img (img)}
                    <option value={img}>{img}</option>
                  {/each}
                {/if}
              </select>
            {/if}
            <Button variant="ghost" onclick={() => { preserveDraft = true; open = false; onlibrary(); }}>{t("vms-library")}</Button>
          </div>
        </div>

        {#if mode === "iso" && os === "windows11" && library?.dataset}
          <p class="inline-note">
            <Icon name="download" size={14} />
            <span>
              {hasDrivers ? t("vm-create-drivers-ready") : driverStarted ? t("vm-create-drivers-downloading") : t("vm-create-drivers-offer")}
              {#if !hasDrivers && !driverStarted}
                <button type="button" class="link-btn" onclick={startDrivers}>{t("vm-create-drivers-download")}</button>
              {/if}
            </span>
          </p>
        {/if}

        <!-- Storage pool & resources -->
        <div class="frow">
          <div class="flabel">
            <label for="vm-create-pool">{t("vm-create-pool-resources")}</label>
            <span class="fhint">{t("vm-create-host-headroom", { threads: onlineThreads, free: binaryBytes(host.memoryAvailableBytes) })}</span>
          </div>
          <div class="finputs resources-grid">
            <select id="vm-create-pool" class="inp" bind:value={pool} disabled={!host.pools.length}>
              {#each host.pools as p (p)}
                <option value={p}>{homeLabel(homes, p)}</option>
              {/each}
            </select>
            <label class="unit-box">
              <input type="number" min="1" max={onlineThreads} bind:value={vcpus} aria-label={t("vm-cpu-count")} />
              <span>vCPU</span>
            </label>
            <label class="unit-box">
              <input type="number" min="1" max={maxRamGib} step="1" bind:value={memory} aria-label={t("vm-memory-max")} />
              <span>GiB</span>
            </label>
            <label class="unit-box">
              <input type="number" min="1" step="1" bind:value={size} aria-label={t("vm-disk-size")} />
              <span>GiB disk</span>
            </label>
          </div>
        </div>

        {#if mode === "cloud"}
          <div class="frow">
            <div class="flabel">
              <label for="vm-create-ci-user">{t("vm-create-cloud-init")}</label>
              <span class="fhint">{t("vm-create-cloud-init-hint")}</span>
            </div>
            <div class="finputs ci-grid">
              <input id="vm-create-ci-user" type="text" class="inp" bind:value={cloudUser} placeholder="ubuntu" />
              <input type="text" class="inp mono" bind:value={cloudKey} placeholder="ssh-ed25519 AAAA…" aria-label={t("vm-create-ssh-key")} />
            </div>
          </div>
        {/if}

        <!-- Advanced hardware & Cloud-init box -->
        <div class="adv-box">
          <button type="button" class="adv-toggle" aria-expanded={advanced} onclick={() => (advanced = !advanced)}>
            <div>
              <strong>{t("vm-create-advanced-title")}</strong>
              <span>{t("vm-create-advanced-hint")}</span>
            </div>
            <Icon name={advanced ? "chevron-down" : "chevron-right"} size={16} />
          </button>

          {#if advanced}
            <div class="adv-body">
              <div class="frow">
                <div class="flabel">
                  <label for="vm-adv-fw">{t("vm-create-fw-tpm")}</label>
                  <span class="fhint">{t("vm-create-fw-tpm-hint")}</span>
                </div>
                <div class="finputs fw-row">
                  <select id="vm-adv-fw" class="inp" bind:value={firmware}>
                    <option value="uefiSecureBoot">{t("vm-firmware-uefiSecureBoot")}</option>
                    <option value="uefi">{t("vm-firmware-uefi")}</option>
                    <option value="bios">{t("vm-firmware-bios")}</option>
                  </select>
                  <span class="tpm-toggle">
                    <span>TPM 2.0</span>
                    <Switch label={t("vm-tpm")} bind:checked={tpm} />
                  </span>
                </div>
              </div>

              <div class="frow">
                <div class="flabel">
                  <label for="vm-adv-net">{t("vm-hw-network")}</label>
                  <span class="fhint">{t(`vm-net-${netMode}-hint`)}</span>
                </div>
                <div class="finputs split-2">
                  <select id="vm-adv-net" class="inp" bind:value={netMode}>
                    <option value="nat">{t("vm-net-nat")}</option>
                    {#if lanIfaces.length}<option value="lan">{t("vm-net-lan")}</option>{/if}
                    {#if bridges.length}<option value="bridge">{t("vm-net-bridge")}</option>{/if}
                  </select>
                  {#if netMode === "lan" && lanIfaces.length}
                    <select class="inp" bind:value={netIface} aria-label={t("vm-net-interface")}>
                      {#each lanIfaces as i (i.name)}
                        <option value={i.name}>{i.defaultRoute ? t("vm-net-uplink", { name: i.name }) : i.name}</option>
                      {/each}
                    </select>
                  {:else if netMode === "bridge" && bridges.length}
                    <select class="inp" bind:value={netIface} aria-label={t("vm-net-bridge-name")}>
                      {#each bridges as b (b.name)}
                        <option value={b.name}>{b.name}</option>
                      {/each}
                    </select>
                  {:else}
                    <select class="inp" bind:value={nicModel} aria-label={t("vm-net-model")}>
                      <option value="virtio">{t("vm-nic-virtio")}</option>
                      <option value="e1000e">{t("vm-nic-e1000e")}</option>
                    </select>
                  {/if}
                </div>
              </div>

              <div class="frow">
                <div class="flabel">
                  <label for="vm-adv-bus">{t("vm-create-bus-balloon")}</label>
                  <span class="fhint">{t("vm-memory-balloon-hint")}</span>
                </div>
                <div class="finputs fw-row">
                  <select id="vm-adv-bus" class="inp" bind:value={bus}>
                    <option value="virtio">{t("vm-bus-virtio")}</option>
                    <option value="sata">{t("vm-bus-sata")}</option>
                    <option value="scsi">{t("vm-bus-scsi")}</option>
                  </select>
                  <span class="tpm-toggle">
                    <span>{t("vm-stat-balloon-label")}</span>
                    <Switch label={t("vm-memory-balloon")} bind:checked={balloon} />
                  </span>
                </div>
              </div>

              {#if freePci.length > 0 || freeUsb.length > 0}
                <div class="frow">
                  <div class="flabel">
                    <label for="vm-adv-pci">{t("vm-create-passthrough")}</label>
                    <span class="fhint">{t("vm-create-passthrough-hint")}</span>
                  </div>
                  <div class="finputs split-2">
                    {#if freePci.length > 0}
                      <select id="vm-adv-pci" class="inp" bind:value={passthroughPci} aria-label="PCI">
                        <option value="">{t("vm-create-no-pci", { count: freePci.length })}</option>
                        {#each freePci as d (d.address)}
                          <option value={d.address}>{d.name} ({d.address})</option>
                        {/each}
                      </select>
                    {/if}
                    {#if freeUsb.length > 0}
                      <select class="inp" bind:value={passthroughUsb} aria-label="USB">
                        <option value="">{t("vm-create-no-usb", { count: freeUsb.length })}</option>
                        {#each freeUsb as u (`${u.vendorId}:${u.productId}:${u.port}`)}
                          <option value={`${u.vendorId}:${u.productId}:${u.port}`}>{u.name}</option>
                        {/each}
                      </select>
                    {/if}
                  </div>
                </div>
              {/if}

              {#if mode === "import"}
                <div class="frow">
                  <div class="flabel">
                    <label for="vm-adv-ci-user">{t("vm-create-cloud-init")}</label>
                    <span class="fhint">{t("vm-create-cloud-init-hint")}</span>
                  </div>
                  <div class="finputs ci-grid">
                    <input id="vm-adv-ci-user" type="text" class="inp" bind:value={cloudUser} placeholder="ubuntu" />
                    <input type="text" class="inp mono" bind:value={cloudKey} placeholder="ssh-ed25519 AAAA…" aria-label={t("vm-create-ssh-key")} />
                  </div>
                </div>
              {/if}
            </div>
          {/if}
        </div>
      {/if}
    </div>

    {#if error}<p class="vm-error" role="alert">{error}</p>{/if}
  </div>

  <footer class="dlg-foot">
    <span class="foot-summary">{summaryText}</span>
    <div class="foot-actions">
      <Button onclick={() => (open = false)}>{t("cancel")}</Button>
      <Button variant="primary" disabled={!canSubmit} onclick={prepareAndReview}>
        {preparing ? t("vm-working") : t("vm-create-review-btn")}
      </Button>
    </div>
  </footer>
</dialog>

<ChangeDialog
  bind:open={reviewOpen}
  title={t("vm-create-review", { name })}
  confirm={t("vm-create-confirm")}
  done={t("vm-created", { name })}
  request={() => reviewRequest}
  ondone={() => {
    const created = name;
    resetDefaults();
    open = false;
    oncreated(created);
  }}
/>

<style>
  .create-dialog {
    width: min(720px, calc(100vw - 24px));
    max-height: calc(100vh - 32px);
    padding: 0;
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-dialog);
    background: var(--enz-surface-elevated);
    color: var(--enz-text);
    box-shadow: var(--enz-elevation-5);
    overflow: hidden;
  }
  .create-dialog[open] {
    display: flex;
    flex-direction: column;
  }
  .create-dialog::backdrop {
    background: var(--enz-overlay);
    backdrop-filter: blur(2px);
  }

  .dlg-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: var(--enz-space-5);
    padding: var(--enz-space-9) var(--enz-space-10) var(--enz-space-6);
    flex: none;
  }
  .dlg-head h2 {
    margin: 0;
    font-size: var(--enz-text-title);
    font-weight: var(--enz-weight-bold);
    letter-spacing: -0.015em;
  }
  .dlg-sub {
    margin: 2px 0 0;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }
  .dlg-head-right {
    flex: none;
  }

  .dlg-body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 0 var(--enz-space-10) var(--enz-space-8);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-7);
  }

  .source-grid {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: var(--enz-space-4);
  }
  .source-tile {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 4px;
    padding: var(--enz-space-6) var(--enz-space-7);
    border: 1.5px solid var(--enz-border);
    border-radius: 12px;
    background: var(--enz-surface);
    color: var(--enz-text);
    font: inherit;
    text-align: start;
    cursor: pointer;
    transition:
      border-color var(--enz-motion-fast) ease,
      background var(--enz-motion-fast) ease;
  }
  .source-tile:hover {
    background: var(--enz-surface-hover);
  }
  .source-tile.active {
    border-color: var(--enz-accent);
    background: var(--enz-accent-soft);
  }
  .source-tile.active .tile-title {
    color: var(--enz-accent-ink-on-soft);
  }
  .source-tile:focus-visible {
    outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring);
  }
  .tile-title {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-semibold);
  }
  .tile-desc {
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
    line-height: 1.38;
  }

  .template-bar {
    display: flex;
    align-items: center;
    gap: var(--enz-space-4);
    flex-wrap: wrap;
    padding: var(--enz-space-4) var(--enz-space-6);
    border-radius: 10px;
    background: var(--enz-background);
    border: 1px solid var(--enz-border);
  }
  .tpl-label {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text-muted);
  }
  .tpl-pills {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .tpl-pill {
    padding: 3px 10px;
    border-radius: var(--enz-radius-full);
    border: 1px solid var(--enz-border);
    background: var(--enz-surface);
    color: var(--enz-text);
    font: inherit;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
  }
  .tpl-pill.active {
    border-color: var(--enz-accent);
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
  }

  .field-rows {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-6);
  }
  .frow {
    display: grid;
    grid-template-columns: 184px minmax(0, 1fr);
    align-items: center;
    gap: var(--enz-space-6);
  }
  .flabel {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .flabel label {
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
  }
  .fhint {
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
    line-height: 1.35;
  }
  .finputs {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    min-width: 0;
  }
  .split-2 {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
    gap: var(--enz-space-3);
  }
  .media-row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: var(--enz-space-3);
  }
  .resources-grid {
    display: grid;
    grid-template-columns: minmax(0, 1.1fr) repeat(3, minmax(0, 0.85fr));
    gap: var(--enz-space-3);
  }
  .fw-row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: var(--enz-space-4);
    align-items: center;
  }
  .ci-grid {
    display: grid;
    grid-template-columns: 120px minmax(0, 1fr);
    gap: var(--enz-space-3);
  }

  .inp {
    width: 100%;
    min-width: 0;
    height: var(--enz-field-height);
    padding: 0 var(--enz-space-5);
    border: 1px solid var(--enz-field-border);
    border-radius: var(--enz-shape-field);
    background: var(--enz-field);
    color: var(--enz-text);
    font: inherit;
    font-size: var(--enz-text-body);
  }
  .inp.mono {
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-label);
  }
  .inp:focus {
    outline: none;
    border-color: var(--enz-accent);
    box-shadow: 0 0 0 2px color-mix(in srgb, var(--enz-accent) 22%, transparent);
  }
  .inp.invalid {
    border-color: var(--enz-error);
  }
  .field-err {
    margin: calc(-1 * var(--enz-space-4)) 0 0 200px;
    font-size: var(--enz-text-label);
    color: var(--enz-error);
  }

  .unit-box {
    display: flex;
    align-items: center;
    height: var(--enz-field-height);
    padding: 0 var(--enz-space-4);
    border: 1px solid var(--enz-field-border);
    border-radius: var(--enz-shape-field);
    background: var(--enz-field);
    gap: 4px;
    min-width: 0;
  }
  .unit-box:focus-within {
    border-color: var(--enz-accent);
    box-shadow: 0 0 0 2px color-mix(in srgb, var(--enz-accent) 22%, transparent);
  }
  .unit-box input {
    width: 100%;
    min-width: 0;
    border: 0;
    background: transparent;
    color: var(--enz-text);
    font: inherit;
    font-variant-numeric: tabular-nums;
    outline: none;
  }
  .unit-box span {
    flex: none;
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
    white-space: nowrap;
  }

  .tpm-toggle {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-3);
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    color: var(--enz-text-muted);
    white-space: nowrap;
  }

  .inline-note {
    margin: 0;
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    padding: var(--enz-space-4) var(--enz-space-5);
    border-radius: var(--enz-shape-row);
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
    font-size: var(--enz-text-label);
  }
  .link-btn {
    border: 0;
    background: none;
    color: inherit;
    font: inherit;
    font-weight: var(--enz-weight-semibold);
    text-decoration: underline;
    cursor: pointer;
    padding: 0 4px;
  }

  .adv-box {
    border: 1px solid var(--enz-border);
    border-radius: 12px;
    background: var(--enz-background);
    overflow: hidden;
  }
  .adv-toggle {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    padding: var(--enz-space-6) var(--enz-space-7);
    border: 0;
    background: transparent;
    color: var(--enz-text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .adv-toggle:hover {
    background: var(--enz-overlay-hover);
  }
  .adv-toggle > div {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .adv-toggle strong {
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-semibold);
  }
  .adv-toggle span {
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
  }
  .adv-body {
    padding: var(--enz-space-2) var(--enz-space-7) var(--enz-space-7);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
    border-top: 1px solid var(--enz-border);
    padding-top: var(--enz-space-6);
  }

  .dlg-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-5);
    padding: var(--enz-space-6) var(--enz-space-10);
    border-top: 1px solid var(--enz-border);
    background: var(--enz-surface-elevated);
    flex: none;
  }
  .foot-summary {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .foot-actions {
    display: flex;
    gap: var(--enz-space-3);
    flex: none;
  }

  @media (max-width: 680px) {
    .dlg-head {
      padding: var(--enz-space-7) var(--enz-space-7) var(--enz-space-5);
    }
    .dlg-body {
      padding: 0 var(--enz-space-7) var(--enz-space-7);
    }
    .dlg-foot {
      padding: var(--enz-space-5) var(--enz-space-7);
      flex-wrap: wrap;
    }
    .source-grid {
      grid-template-columns: 1fr;
    }
    .frow {
      grid-template-columns: 1fr;
      gap: var(--enz-space-2);
    }
    .field-err {
      margin-left: 0;
    }
    .split-2,
    .resources-grid,
    .ci-grid {
      grid-template-columns: 1fr;
    }
    .fw-row {
      grid-template-columns: 1fr;
    }
  }
</style>
