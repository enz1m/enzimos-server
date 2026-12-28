<script lang="ts">
  // A VM's hardware. Every change is planned as `vm-update` with the whole
  // new configuration, so the review shows exactly what changes.
  import { untrack } from "svelte";
  import { ApiFailure, finished } from "../api/client";
  import type { IsoLibrary } from "../api/generated/IsoLibrary";
  import type { UsbDevice } from "../api/generated/UsbDevice";
  import type { VmConfig } from "../api/generated/VmConfig";
  import type { VmDetails } from "../api/generated/VmDetails";
  import type { VmDiskBus } from "../api/generated/VmDiskBus";
  import type { VmFirmware } from "../api/generated/VmFirmware";
  import type { VmHost } from "../api/generated/VmHost";
  import type { VmImageFormat } from "../api/generated/VmImageFormat";
  import type { VmNicModel } from "../api/generated/VmNicModel";
  import type { VmUsbAttachment } from "../api/generated/VmUsbAttachment";
  import { describe, describeOperationError, failure } from "../errors";
  import { binaryBytes } from "../format";
  import { t } from "../i18n";
  import { formatHostUse, formatIommuProblem } from "./labels";
  import ChangeDialog from "../storage/ChangeDialog.svelte";
  import { Badge, Button, Dialog, Icon, Row, Section, SelectField, Switch, TextField, showToast } from "../ui";
  import { GIB, vmFacts } from "./labels";
  import { builtInGraphics, dashboardScreen, stillThere } from "./groups";
  import PciPicker from "./PciPicker.svelte";
  import { source } from "./source";
  import "./vms.css";

  let { details, host, library, onchanged }: { details: VmDetails; host: VmHost; library: IsoLibrary | null; onchanged: () => void } = $props();
  const config = $derived(details.config);
  const stopped = $derived(details.state === "stopped" || details.state === "crashed");
  const running = $derived(details.state === "running");

  type Kind =
    | "cpu" | "memory" | "firmware" | "graphics" | "disk-add" | "disk-resize" | "disk-remove" | "cdrom" | "cdrom-add" | "cdrom-remove"
    | "nic" | "nic-remove" | "pci" | "mdev" | "usb" | "folder-add" | "folder-remove";
  let kind = $state<Kind>("cpu");
  let open = $state(false);
  let index = $state(0);
  let draft = $state<VmConfig>(untrack(() => structuredClone($state.snapshot(details.config))));
  // Text fields of the open form.
  // Every key the forms bind, so a closed dialog's form has values too.
  const blank = { sockets: "", cores: "", threads: "", max: "", current: "", firmware: "", renderNode: "", size: "", bus: "", format: "", diskKind: "", physical: "", iso: "", mode: "", iface: "", bridge: "", mac: "", model: "", share: "", tag: "", mdevChoice: "" };
  let f = $state<Record<string, string>>({ ...blank });
  let flags = $state<Record<string, boolean>>({ balloon: false, hugepages: false, tpm: false, readOnly: true, accel3d: false, vulkan: false, mdevDisplay: true });
  let pinning = $state<number[]>([]);
  let pci = $state<string[]>([]);
  let consoleOk = $state(false);
  const takesScreen = $derived(pci.some((a) => !!host.pci.find((d) => d.address === a && d.kind === "gpu" && d.hostUse?.includes("screen"))));
  let roms = $state<Record<string, string>>({});
  let usb = $state<string[]>([]);

  let liveUsbOpen = $state(false);
  let reviewUsb = $state(false);
  let pendingUsb = $state<UsbDevice>();
  let liveUsbBusy = $state("");

  const duplicateUsbIds = $derived.by(() => {
    const counts = new Map<string, number>();
    for (const d of host.usb) {
      const id = `${d.vendorId}:${d.productId}`;
      counts.set(id, (counts.get(id) ?? 0) + 1);
    }
    return new Set([...counts.entries()].filter(([, c]) => c > 1).map(([id]) => id));
  });
  const usbKey = (u: { vendorId: string; productId: string; serial: string; port: string }) =>
    `${u.vendorId}:${u.productId}:${u.serial || u.port}`;
  const ownGraphics = $derived(host.pci.some((d) => pci.includes(d.address) && builtInGraphics(d)));
  const hardwareNodes = $derived(host.graphics.renderNodes.filter((n) => n.hardware));
  const mdevProfiles = $derived(
    host.pci.flatMap((d) =>
      (d.sharing?.mdevTypes ?? []).map((m) => ({
        key: `${d.address}|${m.name}`,
        parentAddress: d.address,
        parentName: d.name,
        typeName: m.name,
        description: m.description,
        available: m.available,
      })),
    ),
  );

  async function liveAttachUsb(dev: UsbDevice) {
    liveUsbBusy = dev.port;
    try {
      const op = await finished(
        await source.usbAttach(config.name, {
          vendorId: dev.vendorId,
          productId: dev.productId,
          serial: dev.serial,
          port: dev.port,
        }),
      );
      if (op.state === "completed") {
        showToast("success", t("vm-usb-live-attached", { name: dev.name }));
        liveUsbOpen = false;
        onchanged();
      } else {
        showToast("error", t("vm-usb-live-failed"), describeOperationError(op.error, op.result));
      }
    } catch (e) {
      if (e instanceof ApiFailure && e.code === "vm-pool-confirmation") {
        pendingUsb = dev;
        liveUsbOpen = false;
        reviewUsb = true;
        return;
      }
      showToast("error", ...failure(t("vm-usb-live-failed"), e));
    } finally {
      liveUsbBusy = "";
    }
  }

  async function liveDetachUsb(att: VmUsbAttachment) {
    liveUsbBusy = usbKey(att);
    try {
      const op = await finished(
        await source.usbDetach(config.name, {
          vendorId: att.vendorId,
          productId: att.productId,
          serial: att.serial,
          port: att.port,
        }),
      );
      if (op.state === "completed") {
        showToast("success", t("vm-usb-live-detached", { name: att.name }));
        onchanged();
      } else {
        showToast("error", t("vm-usb-live-failed"), describeOperationError(op.error, op.result));
      }
    } catch (e) {
      showToast("error", ...failure(t("vm-usb-live-failed"), e));
    } finally {
      liveUsbBusy = "";
    }
  }

  const icons: Record<Kind, string> = {
    cpu: "cpu", memory: "memory-stick", firmware: "shield", graphics: "monitor", mdev: "monitor", pci: "cpu", usb: "usb",
    "disk-add": "hard-drive", "disk-resize": "hard-drive", "disk-remove": "hard-drive", cdrom: "archive", "cdrom-add": "archive", "cdrom-remove": "archive",
    nic: "network", "nic-remove": "network", "folder-add": "folder", "folder-remove": "folder",
  };
  const noForm: Kind[] = ["disk-remove", "cdrom-remove", "nic-remove", "folder-remove", "cdrom-add"];
  const liveKinds: Kind[] = ["cdrom", "memory"];

  function edit(next: Kind, i = 0) {
    kind = next;
    index = i;
    draft = structuredClone($state.snapshot(config));
    const c = draft;
    const disk = c.disks[i];
    const nic = c.networks[i];
    f = {
      sockets: String(c.cpu.sockets),
      cores: String(c.cpu.cores),
      threads: String(c.cpu.threads),
      max: String(c.memory.maxBytes / GIB),
      current: String(c.memory.currentBytes / GIB),
      firmware: c.firmware,
      renderNode: c.graphics.renderNode,
      size: next === "disk-resize" && disk?.source.kind === "volume" ? String(disk.source.sizeBytes / GIB) : "32",
      bus: "virtio",
      format: "raw",
      diskKind: "volume",
      physical: host.disks.find((d) => !d.usedBy.length)?.diskId ?? "",
      iso: c.cdroms[i]?.iso ?? "",
      mode: monitorVm && bridges.length && (!nic || offBridge) ? "bridge" : (nic?.mode.kind ?? "nat"),
      iface: nic?.mode.kind === "lan" ? nic.mode.interface : (lanInterfaces[0]?.name ?? ""),
      bridge: nic?.mode.kind === "bridge" ? nic.mode.bridge : (bridges[0]?.name ?? ""),
      mac: nic?.mac ?? "",
      model: nic?.model ?? "virtio",
      share: host.shares[0] ?? "",
      tag: host.shares[0] ?? "",
      mdevChoice: c.mdev[0] ? `${c.mdev[0].parentAddress}|${c.mdev[0].typeName}` : "",
    };
    flags = { balloon: c.memory.balloon, hugepages: c.memory.hugepages, tpm: c.tpm, readOnly: true, accel3d: c.graphics.accel3d, vulkan: c.graphics.vulkan, rescueScreen: c.graphics.rescueScreen, mdevDisplay: c.mdev[0]?.display ?? true };
    pinning = [...c.cpu.pinning];
    pci = c.pci.filter((p) => stillThere(host, p)).map((p) => p.address);
    consoleOk = c.consoleLossAccepted;
    roms = Object.fromEntries(c.pci.map((p) => [p.address, p.rom]));
    usb = c.usb.map((u) => usbKey(u));
    if (next === "cdrom-add") draft.cdroms.push({ iso: "", sha256: "", transfer: "" });
    if (next === "cdrom-remove") draft.cdroms.splice(i, 1);
    if (next === "disk-remove") draft.disks.splice(i, 1);
    if (next === "nic-remove") draft.networks.splice(i, 1);
    if (next === "folder-remove") draft.sharedFolders.splice(i, 1);
    open = true;
  }

  const int = (s: string | number | null | undefined) => { const text = String(s ?? "").trim(); return /^\d+$/.test(text) ? Number(text) : NaN; };
  const gib = (s: string) => {
    const n = Number(s);
    return Number.isFinite(n) && n > 0 ? Math.round(n * 1024) * 1024 * 1024 : NaN;
  };
  const vcpus = $derived(int(f.sockets) * int(f.cores) * int(f.threads));
  const lanInterfaces = $derived(host.interfaces.filter((i) => i.kind === "ethernet"));
  const bridges = $derived(host.interfaces.filter((i) => i.kind === "bridge"));
  // Whoever sits at this VM needs the server too, and only a bridge reaches it from the home network.
  const monitorVm = $derived(config.pci.some(builtInGraphics));
  const offBridge = $derived(monitorVm && config.networks.length > 0 && !config.networks.some((n) => n.mode.kind === "bridge"));
  const isos = $derived((library?.images ?? []).map((i) => i.name).concat((library?.transfers ?? []).map((x) => x.name)).filter(name => /\.iso$/i.test(name)));
  const nextDiskId = $derived.by(() => {
    for (let n = 0; ; n++) if (!config.disks.some((d) => d.id === `disk${n}`)) return `disk${n}`;
  });

  function request() {
    const c: VmConfig = structuredClone($state.snapshot(draft));
    switch (kind) {
      case "cpu": {
        if (!(vcpus >= 1)) return null;
        if (pinning.length && pinning.length !== vcpus) return null;
        c.cpu = { sockets: int(f.sockets), cores: int(f.cores), threads: int(f.threads), pinning: [...pinning] };
        break;
      }
      case "memory": {
        const max = gib(f.max);
        const current = flags.balloon ? gib(f.current) : max;
        if (!(max > 0) || !(current > 0) || current > max) return null;
        c.memory = { maxBytes: max, currentBytes: current, balloon: flags.balloon, hugepages: flags.hugepages };
        break;
      }
      case "firmware":
        c.firmware = f.firmware as VmFirmware;
        c.tpm = flags.tpm;
        break;
      case "graphics":
        c.graphics = {
          accel3d: flags.accel3d,
          vulkan: flags.accel3d && flags.vulkan,
          renderNode: flags.accel3d ? f.renderNode : "",
          rescueScreen: flags.rescueScreen,
        };
        break;
      case "mdev":
        if (!f.mdevChoice) {
          c.mdev = [];
        } else {
          const prof = mdevProfiles.find((p) => p.key === f.mdevChoice);
          if (!prof) return null;
          const prev = c.mdev.find((m) => m.parentAddress === prof.parentAddress && m.typeName === prof.typeName);
          c.mdev = [{
            parentAddress: prof.parentAddress,
            typeName: prof.typeName,
            uuid: prev?.uuid ?? "",
            name: `${prof.parentName} (${prof.typeName})`,
            display: flags.mdevDisplay,
          }];
        }
        break;
      case "disk-add": {
        if (f.diskKind === "physical") {
          const d = host.disks.find((x) => x.diskId === f.physical);
          if (!d) return null;
          c.disks.push({ id: nextDiskId, bus: f.bus as VmDiskBus, source: { kind: "physical", diskId: d.diskId, byId: d.byId, model: d.model, serial: d.serial, sizeBytes: d.sizeBytes } });
        } else {
          const size = gib(f.size);
          if (!(size >= GIB)) return null;
          c.disks.push({ id: nextDiskId, bus: f.bus as VmDiskBus, source: { kind: "volume", sizeBytes: size, format: f.format as VmImageFormat } });
        }
        break;
      }
      case "disk-resize": {
        const disk = c.disks[index];
        const size = gib(f.size);
        if (disk?.source.kind !== "volume" || !(size > disk.source.sizeBytes)) return null;
        disk.source.sizeBytes = size;
        break;
      }
      case "cdrom":
        c.cdroms[index].iso = f.iso;
        break;
      case "nic": {
        const mode = f.mode === "lan" ? { kind: "lan" as const, interface: f.iface } : f.mode === "bridge" ? { kind: "bridge" as const, bridge: f.bridge } : { kind: "nat" as const };
        if ((mode.kind === "lan" && !f.iface) || (mode.kind === "bridge" && !f.bridge)) return null;
        const nic = { mode, mac: f.mac.trim().toLowerCase(), model: f.model as VmNicModel };
        if (index >= c.networks.length) c.networks.push(nic);
        else c.networks[index] = nic;
        break;
      }
      case "pci":
        c.pci = pci.map((address) => {
          const d = host.pci.find((x) => x.address === address);
          return { address, vendorId: d?.vendorId ?? "", deviceId: d?.deviceId ?? "", name: d?.name ?? address, rom: roms[address] ?? "", romSha256: "", path: d?.path ?? "", serial: d?.serial ?? "" };
        });
        c.consoleLossAccepted = takesScreen && consoleOk;
        break;
      case "usb":
        c.usb = usb.map((k) => {
          const d = host.usb.find((u) => usbKey(u) === k);
          if (d) {
            return { vendorId: d.vendorId, productId: d.productId, name: d.name, serial: d.serial, port: d.port };
          }
          const prev = config.usb.find((u) => usbKey(u) === k);
          if (prev) return prev;
          const [vendorId, productId] = k.split(":");
          return { vendorId, productId, name: `${vendorId}:${productId}`, serial: "", port: "" };
        });
        break;
      case "folder-add":
        if (!f.share || !/^[A-Za-z0-9_-]{1,36}$/.test(f.tag)) return null;
        c.sharedFolders.push({ share: f.share, tag: f.tag, readOnly: flags.readOnly });
        break;
    }
    return { operation: "vm-update", params: { name: config.name, config: c } };
  }

  const titles: Record<Kind, string> = {
    cpu: "vm-hw-cpu-title", memory: "vm-hw-memory-title", firmware: "vm-hw-firmware-title", graphics: "vm-hw-graphics-title",
    "disk-add": "vm-hw-disk-add", "disk-resize": "vm-hw-disk-resize", "disk-remove": "vm-hw-disk-remove", cdrom: "vm-hw-cdrom-title",
    "cdrom-add": "vm-hw-cdrom-add", "cdrom-remove": "vm-hw-cdrom-remove", nic: "vm-hw-nic-title", "nic-remove": "vm-hw-nic-remove",
    pci: "vm-hw-pci-title", mdev: "vm-hw-mdev-title", usb: "vm-hw-usb-title", "folder-add": "vm-hw-folder-add", "folder-remove": "vm-hw-folder-remove",
  };
  const busOptions = [
    { value: "virtio", label: t("vm-bus-virtio") },
    { value: "sata", label: t("vm-bus-sata") },
    { value: "scsi", label: t("vm-bus-scsi") },
  ];
  const usage = (id: string) => details.diskUsage.find((u) => u.disk === id)?.usedBytes;
  function modeLabel(i: number) {
    const m = config.networks[i].mode;
    return m.kind === "lan" ? t("vm-net-lan-on", { iface: m.interface }) : m.kind === "bridge" ? t("vm-net-bridge-on", { bridge: m.bridge }) : t("vm-net-nat");
  }
  function togglePin(cpu: number) {
    pinning = pinning.includes(cpu) ? pinning.filter((c) => c !== cpu) : pinning.length < vcpus ? [...pinning, cpu] : pinning;
  }
  // Only a VM with adjustable memory can change its memory while it runs.
  const editable = (k: Kind) => stopped || (liveKinds.includes(k) && (k !== "memory" || config.memory.balloon));
</script>

{#if !stopped}
  <p class="vm-note info"><Icon name="info" size={16} /><span>{t("vm-hw-stop-first")}</span></p>
{/if}

<Section title={t("vm-hw-processor")}>
  <Row icon="cpu" title={t("vm-hw-cpu-value", { count: config.cpu.sockets * config.cpu.cores * config.cpu.threads })} subtitle={t("vm-hw-topology", { sockets: config.cpu.sockets, cores: config.cpu.cores, threads: config.cpu.threads }) + (config.cpu.pinning.length ? ` · ${t("vm-hw-pinned", { cpus: config.cpu.pinning.join(", ") })}` : "")}>
    {#snippet trailing()}{#if editable("cpu")}<Button onclick={() => edit("cpu")}>{t("vm-change")}</Button>{/if}{/snippet}
  </Row>
  <Row icon="memory-stick" title={binaryBytes(config.memory.maxBytes)} subtitle={[config.memory.balloon ? t("vm-hw-balloon-on", { current: binaryBytes(config.memory.currentBytes) }) : t("vm-hw-balloon-off"), config.memory.hugepages ? t("vm-hw-hugepages") : ""].filter(Boolean).join(" · ")}>
    {#snippet trailing()}{#if editable("memory")}<Button onclick={() => edit("memory")}>{t("vm-change")}</Button>{/if}{/snippet}
  </Row>
  <Row icon="shield" title={t(`vm-firmware-${config.firmware}`)} subtitle={config.tpm ? t("vm-hw-tpm-on") : t("vm-hw-tpm-off")}>
    {#snippet trailing()}{#if editable("firmware")}<Button onclick={() => edit("firmware")}>{t("vm-change")}</Button>{/if}{/snippet}
  </Row>
  {#if config.pci.some(builtInGraphics)}
    <Row icon="monitor" title={t("vm-hw-monitor")} subtitle={dashboardScreen(config) ? t("vm-hw-monitor-rescue") : t("vm-hw-monitor-hint")}>
      {#snippet trailing()}{#if editable("graphics")}<Button onclick={() => edit("graphics")}>{t("vm-change")}</Button>{/if}{/snippet}
    </Row>
  {:else}
  <Row
    icon="monitor"
    title={config.graphics.accel3d ? (config.graphics.vulkan ? t("vm-hw-3d-venus") : t("vm-hw-3d-virgl")) : t("vm-hw-3d-off")}
    subtitle={config.graphics.accel3d
      ? (config.graphics.renderNode || host.graphics.defaultRenderNode || t("vm-hw-3d-auto"))
      : (host.graphics.accel3dAvailable ? t("vm-hw-3d-ready", { node: host.graphics.defaultRenderNode ?? "" }) : (host.graphics.problem ?? t("vm-hw-3d-unavailable")))}
  >
    {#snippet trailing()}
      {#if config.graphics.accel3d}<Badge tone="accent">{config.graphics.vulkan ? "VirGL + Vulkan" : "VirGL"}</Badge>{/if}
      {#if editable("graphics")}<Button disabled={!host.graphics.accel3dAvailable && !config.graphics.accel3d} onclick={() => edit("graphics")}>{t("vm-change")}</Button>{/if}
    {/snippet}
  </Row>
  {/if}
</Section>

<Section title={t("vm-hw-storage")}>
  {#each config.disks as disk, i (disk.id)}
    {@const used = usage(disk.id)}
    <Row
      icon="hard-drive"
      title={disk.source.kind === "volume" ? t("vm-hw-disk-volume", { id: disk.id, size: binaryBytes(disk.source.sizeBytes) }) : t("vm-hw-disk-physical", { id: disk.id, model: disk.source.model })}
      subtitle={[t(`vm-bus-short-${disk.bus}`), disk.source.kind === "volume" ? (used !== undefined ? t("vm-hw-disk-used", { used: binaryBytes(used) }) : "") : `${disk.source.serial} · ${binaryBytes(disk.source.sizeBytes)}`].filter(Boolean).join(" · ")}
    >
      {#snippet trailing()}
        {#if disk.source.kind === "volume"}{#if stopped}<Button onclick={() => edit("disk-resize", i)}>{t("vm-hw-grow")}</Button>{/if}{:else}<Badge>{t("vm-hw-passthrough")}</Badge>{/if}
        {#if stopped}<Button variant="ghost" icon="trash-2" onclick={() => edit("disk-remove", i)}>{t("vm-remove")}</Button>{/if}
      {/snippet}
    </Row>
  {/each}
  {#each config.cdroms as drive, i (i)}
    <Row icon="archive" title={drive.iso || t("vm-hw-cdrom-empty")} subtitle={t("vm-hw-cdrom")}>
      {#snippet trailing()}
        <Button onclick={() => edit("cdrom", i)}>{t("vm-change")}</Button>
        {#if stopped}<Button variant="ghost" icon="trash-2" onclick={() => edit("cdrom-remove", i)}>{t("vm-remove")}</Button>{/if}
      {/snippet}
    </Row>
  {/each}
  <div class="vm-footer">
    {#if stopped}<Button variant="ghost" icon="plus" onclick={() => edit("cdrom-add")}>{t("vm-hw-cdrom-add")}</Button>{/if}
    {#if stopped}<Button variant="ghost" icon="plus" onclick={() => edit("disk-add")}>{t("vm-hw-disk-add")}</Button>{/if}
  </div>
</Section>

<Section title={t("vm-hw-network")}>
  {#each config.networks as nic, i (nic.mac || i)}
    <Row icon="network" title={modeLabel(i)} subtitle={`${nic.mac || t("vm-hw-mac-auto")} · ${t(`vm-nic-${nic.model}`)}`}>
      {#snippet trailing()}
        {#if stopped}<Button target={modeLabel(i) + " · " + (nic.mac || i + 1)} onclick={() => edit("nic", i)}>{t("vm-change")}</Button>{/if}
        {#if stopped}<Button target={modeLabel(i) + " · " + (nic.mac || i + 1)} variant="ghost" icon="trash-2" onclick={() => edit("nic-remove", i)}>{t("vm-remove")}</Button>{/if}
      {/snippet}
    </Row>
  {/each}
  {#if config.networks.length === 0}<Row icon="network" title={t("vm-hw-no-network")} />{/if}
  {#if offBridge}<p class="vm-note info"><Icon name="info" size={16} /><span>{t(bridges.length ? "vm-net-monitor-bridge" : "vm-net-monitor-share")}</span></p>{/if}
  <div class="vm-footer">{#if stopped}<Button variant="ghost" icon="plus" onclick={() => edit("nic", config.networks.length)}>{t("vm-hw-nic-add")}</Button>{/if}</div>
</Section>

<Section title={t("vm-hw-passthrough-title")} description={host.iommu ? undefined : (host.iommuProblem ? `${formatIommuProblem(host.iommuProblem)} ${t("vm-hw-usb-still-available")}` : undefined)}>
  {#each config.pci as dev (dev.address)}
    {@const hostDev = host.pci.find((d) => d.address === dev.address)}
    <Row icon="cpu" title={dev.name} subtitle={[dev.address, hostDev?.physfn ? t("vm-gpu-vf-of", { parent: hostDev.physfn }) : "", dev.rom ? t("vm-hw-rom", { rom: dev.rom }) : ""].filter(Boolean).join(" · ")}>
      {#snippet trailing()}
        {#if hostDev?.physfn}<Badge tone="accent">{t("vm-gpu-vf-badge")}</Badge>{/if}
        {#if !stillThere(host, dev)}<Badge tone="warning">{t("vm-hw-pci-gone")}</Badge>{/if}
      {/snippet}
    </Row>
  {/each}
  {#each config.mdev as dev (dev.uuid || dev.typeName)}
    <Row icon="cpu" title={dev.name || dev.typeName} subtitle={`${dev.parentAddress} · ${dev.typeName}`}>
      {#snippet trailing()}<Badge tone="accent">{t("vm-gpu-mdev-badge")}</Badge>{/snippet}
    </Row>
  {/each}
  {#if running && details.liveUsb.length > 0}
    {#each details.liveUsb as dev (usbKey(dev))}
      <Row
        icon="usb"
        title={dev.name}
        subtitle={[`USB ${dev.vendorId}:${dev.productId}`, dev.serial ? t("vm-usb-serial", { serial: dev.serial }) : dev.port ? t("vm-usb-port", { port: dev.port }) : ""].filter(Boolean).join(" · ")}
      >
        {#snippet trailing()}
          <Badge tone={dev.connected ? "success" : "warning"}>{dev.connected ? t("vm-usb-state-connected") : t("vm-usb-state-reconnecting")}</Badge>
          <Badge tone={dev.persistent ? "neutral" : "accent"}>{dev.persistent ? t("vm-usb-permanent") : t("vm-usb-this-run")}</Badge>
          <Button target={[dev.name, dev.serial || dev.port].filter(Boolean).join(" · ")} variant="ghost" disabled={liveUsbBusy === usbKey(dev)} onclick={() => liveDetachUsb(dev)}>{t("vm-usb-detach")}</Button>
        {/snippet}
      </Row>
    {/each}
  {:else}
    {#each config.usb as dev (usbKey(dev))}
      <Row
        icon="usb"
        title={dev.name}
        subtitle={[`USB ${dev.vendorId}:${dev.productId}`, dev.serial ? t("vm-usb-serial", { serial: dev.serial }) : dev.port ? t("vm-usb-port", { port: dev.port }) : ""].filter(Boolean).join(" · ")}
      >
        {#snippet trailing()}<Badge>{t("vm-usb-permanent")}</Badge>{/snippet}
      </Row>
    {/each}
  {/if}
  {#if config.pci.length === 0 && config.mdev.length === 0 && config.usb.length === 0 && (!running || details.liveUsb.length === 0)}
    <Row icon="cpu" title={t("vm-hw-no-passthrough")} />
  {/if}
  <div class="vm-footer">
    {#if stopped}
      <Button variant="ghost" icon="plus" onclick={() => edit("usb")}>{t("vm-hw-usb-choose")}</Button>
      <Button variant="ghost" icon="plus" disabled={!host.iommu} onclick={() => edit("pci")}>{t("vm-hw-pci-choose")}</Button>
      {#if mdevProfiles.length > 0}<Button variant="ghost" icon="plus" onclick={() => edit("mdev")}>{t("vm-hw-mdev-choose")}</Button>{/if}
    {:else if running}
      <Button variant="ghost" icon="plus" onclick={() => (liveUsbOpen = true)}>{t("vm-usb-live-attach-btn")}</Button>
    {/if}
  </div>
</Section>

<Section title={t("vm-hw-folders")} description={t("vm-hw-folders-hint")}>
  {#each config.sharedFolders as folder, i (folder.tag)}
    <Row icon="folder" title={folder.share} subtitle={t("vm-hw-folder-mount", { tag: folder.tag }) + (folder.readOnly ? ` · ${t("vm-hw-read-only")}` : "")}>
      {#snippet trailing()}{#if stopped}<Button variant="ghost" icon="trash-2" onclick={() => edit("folder-remove", i)}>{t("vm-remove")}</Button>{/if}{/snippet}
    </Row>
  {/each}
  {#if config.sharedFolders.length === 0}<Row icon="folder" title={t("vm-hw-no-folders")} />{/if}
  <div class="vm-footer">{#if stopped}<Button variant="ghost" icon="plus" disabled={host.shares.length === 0} onclick={() => edit("folder-add")}>{t("vm-hw-folder-add")}</Button>{/if}</div>
</Section>

<ChangeDialog
  bind:open
  icon={icons[kind]}
  facts={noForm.includes(kind) ? [] : vmFacts(config)}
  title={t(titles[kind], { name: config.name })}
  confirm={t("vm-hw-apply")}
  destructive={kind === "disk-remove"}
  done={t("vm-hw-done", { name: config.name })}
  {request}
  form={noForm.includes(kind) ? undefined : form}
  ondone={onchanged}
/>

{#snippet form()}
  <div class="vm-form">
    {#if kind === "cpu"}
      <div class="vm-grid">
        <TextField type="number" label={t("vm-cpu-sockets")} bind:value={f.sockets} />
        <TextField type="number" label={t("vm-cpu-cores")} bind:value={f.cores} />
        <TextField type="number" label={t("vm-cpu-threads")} bind:value={f.threads} />
      </div>
      <p class="vm-hint">{Number.isFinite(vcpus) ? t("vm-cpu-total", { count: vcpus }) : t("vm-cpu-invalid")}</p>
      <div class="pin">
        <span class="label">{t("vm-cpu-pinning")}</span>
        <span class="vm-hint">{t("vm-cpu-pinning-hint", { count: Number.isFinite(vcpus) ? vcpus : 0, chosen: pinning.length })}</span>
        <div class="vm-chips">
          {#each host.cpus as cpu (cpu.id)}
            <button type="button" class="vm-chip" aria-pressed={pinning.includes(cpu.id)} disabled={!cpu.online} title={t("vm-cpu-chip", { core: cpu.core, socket: cpu.socket })} onclick={() => togglePin(cpu.id)}>{cpu.id}</button>
          {/each}
        </div>
        {#if pinning.length}<div><Button variant="ghost" onclick={() => (pinning = [])}>{t("vm-cpu-unpin")}</Button></div>{/if}
      </div>
    {:else if kind === "memory"}
      {#if stopped}
        <TextField type="number" label={t("vm-memory-max")} bind:value={f.max} hint={t("vm-memory-host", { total: binaryBytes(host.memoryTotalBytes), free: binaryBytes(host.memoryAvailableBytes) })} />
      {:else}
        <Row title={t("vm-memory-max")} subtitle={t("vm-settings-stop-first")}>{#snippet trailing()}{f.max}{/snippet}</Row>
      {/if}
      <div class="vm-line"><span>{t("vm-memory-balloon")}<span class="vm-hint">{t("vm-memory-balloon-hint")}</span></span><Switch label={t("vm-memory-balloon")} bind:checked={flags.balloon} disabled={flags.hugepages || !stopped} /></div>
      {#if flags.balloon}<TextField type="number" label={t("vm-memory-current")} bind:value={f.current} hint={stopped ? undefined : t("vm-memory-live")} />{/if}
      <div class="vm-line"><span>{t("vm-memory-hugepages")}<span class="vm-hint">{t("vm-memory-hugepages-hint")}</span></span><Switch label={t("vm-memory-hugepages")} bind:checked={flags.hugepages} disabled={flags.balloon || !stopped} /></div>
    {:else if kind === "firmware"}
      <SelectField label={t("vm-firmware")} bind:value={f.firmware} options={["uefiSecureBoot", "uefi", "bios"].map((v) => ({ value: v, label: t(`vm-firmware-${v}`) }))} />
      <div class="vm-line"><span>{t("vm-tpm")}<span class="vm-hint">{t("vm-tpm-hint")}</span></span><Switch label={t("vm-tpm")} bind:checked={flags.tpm} /></div>
    {:else if kind === "graphics" && config.pci.some(builtInGraphics)}
      <div class="vm-line">
        <span>{t("vm-rescue-screen")}<span class="vm-hint">{t("vm-rescue-screen-hint")}</span></span>
        <Switch label={t("vm-rescue-screen")} bind:checked={flags.rescueScreen} />
      </div>
    {:else if kind === "graphics"}
      <div class="vm-line">
        <span>{t("vm-graphics-3d-toggle")}<span class="vm-hint">{t("vm-graphics-3d-hint")}</span></span>
        <Switch label={t("vm-graphics-3d-toggle")} bind:checked={flags.accel3d} disabled={!host.graphics.accel3dAvailable && !flags.accel3d} />
      </div>
      {#if !host.graphics.accel3dAvailable && host.graphics.problem}
        <p class="vm-note warning"><Icon name="triangle-alert" size={16} /><span>{host.graphics.problem}</span></p>
      {/if}
      {#if flags.accel3d}
        <div class="vm-line">
          <span>{t("vm-graphics-venus-toggle")}<span class="vm-hint">{host.graphics.venusAvailable ? t("vm-graphics-venus-hint") : (host.graphics.venusProblem ?? t("vm-graphics-venus-hint"))}</span></span>
          <Switch label={t("vm-graphics-venus-toggle")} bind:checked={flags.vulkan} disabled={!host.graphics.venusAvailable && !flags.vulkan} />
        </div>
        {#if hardwareNodes.length > 1}
          <SelectField
            label={t("vm-graphics-render-node")}
            bind:value={f.renderNode}
            options={[{ value: "", label: t("vm-hw-3d-auto") }, ...hardwareNodes.map((n) => ({ value: n.path, label: `${n.name} (${n.path})` }))]}
          />
        {/if}
        {#if config.os === "windows11"}
          <p class="vm-note info"><Icon name="info" size={16} /><span>{t("vm-graphics-windows-hint")}</span></p>
        {/if}
      {/if}
    {:else if kind === "mdev"}
      <SelectField
        label={t("vm-hw-mdev-profile")}
        bind:value={f.mdevChoice}
        options={[{ value: "", label: t("vm-hw-mdev-none") }, ...mdevProfiles.map((p) => ({ value: p.key, label: t("vm-hw-mdev-option", { parent: p.parentName, type: p.typeName, free: p.available }) }))]}
        hint={t("vm-hw-mdev-hint")}
      />
      {#if f.mdevChoice}
        <div class="vm-line"><span>{t("vm-hw-mdev-display")}</span><Switch label={t("vm-hw-mdev-display")} bind:checked={flags.mdevDisplay} /></div>
      {/if}
    {:else if kind === "disk-add"}
      <SelectField label={t("vm-disk-kind")} bind:value={f.diskKind} options={[{ value: "volume", label: t("vm-disk-kind-volume") }, { value: "physical", label: t("vm-disk-kind-physical") }]} />
      {#if f.diskKind === "volume"}
        <TextField type="number" label={t("vm-disk-size")} bind:value={f.size} />
        <SelectField label={t("vm-disk-format")} bind:value={f.format} options={[{ value: "raw", label: t("vm-format-raw") }, { value: "qcow2", label: t("vm-format-qcow2") }]} hint={t("vm-disk-format-hint")} />
      {:else if host.disks.length}
        <SelectField label={t("vm-disk-physical")} bind:value={f.physical} options={host.disks.map((d) => ({ value: d.diskId, label: `${d.model} · ${d.serial} · ${binaryBytes(d.sizeBytes)}${d.usedBy.length ? ` (${d.usedBy.join(", ")})` : ""}` }))} hint={t("vm-disk-physical-hint")} />
      {:else}
        <p class="vm-error">{t("vm-disk-physical-none")}</p>
      {/if}
      <SelectField label={t("vm-disk-bus")} bind:value={f.bus} options={busOptions} />
    {:else if kind === "disk-resize"}
      <TextField type="number" label={t("vm-disk-size")} bind:value={f.size} hint={t("vm-disk-grow-hint")} />
    {:else if kind === "cdrom"}
      <SelectField label={t("vm-hw-cdrom")} bind:value={f.iso} options={[{ value: "", label: t("vm-hw-cdrom-empty") }, ...isos.map((n) => ({ value: n, label: n }))]} hint={stopped ? undefined : t("vm-hw-cdrom-live")} />
    {:else if kind === "nic"}
      <SelectField label={t("vm-net-mode")} bind:value={f.mode} options={[{ value: "nat", label: t("vm-net-nat") }, { value: "lan", label: t("vm-net-lan") }, ...(bridges.length ? [{ value: "bridge", label: t("vm-net-bridge") }] : [])]} hint={t(`vm-net-${f.mode}-hint`)} />
      {#if f.mode === "lan"}
        <SelectField label={t("vm-net-interface")} bind:value={f.iface} options={lanInterfaces.map((i) => ({ value: i.name, label: i.defaultRoute ? t("vm-net-uplink", { name: i.name }) : i.name }))} />
      {:else if f.mode === "bridge"}
        <SelectField label={t("vm-net-bridge-name")} bind:value={f.bridge} options={bridges.map((b) => ({ value: b.name, label: b.name }))} />
      {/if}
      <SelectField label={t("vm-net-model")} bind:value={f.model} options={[{ value: "virtio", label: t("vm-nic-virtio") }, { value: "e1000e", label: t("vm-nic-e1000e") }]} />
      <TextField label={t("vm-net-mac")} bind:value={f.mac} placeholder="52:54:00:…" hint={t("vm-net-mac-hint")} />
    {:else if kind === "pci"}
      <PciPicker {host} vm={config.name} bind:selected={pci} bind:roms romFiles={(library?.roms ?? []).map((r) => r.name)} />
      {#if takesScreen}
        <label class="vm-check"><input type="checkbox" bind:checked={consoleOk} /><span class="text"><span class="name">{t(ownGraphics ? "vm-pci-builtin-confirm" : "vm-pci-console-confirm")}</span><span class="vm-hint">{t(ownGraphics ? "vm-pci-builtin-confirm-hint" : "vm-pci-console-confirm-hint")}</span></span></label>
      {/if}
    {:else if kind === "usb"}
      {#if host.usb.length === 0 && config.usb.length === 0}<p class="vm-hint">{t("vm-usb-none")}</p>{/if}
      {#each host.usb as dev (dev.port)}
        {@const k = usbKey(dev)}
        {@const id = `${dev.vendorId}:${dev.productId}`}
        {@const blockedHost = !!dev.hostUse}
        <label class="vm-check" class:disabled={blockedHost}>
          <input type="checkbox" disabled={blockedHost} checked={usb.includes(k)} onchange={(e) => (usb = e.currentTarget.checked ? [...usb, k] : usb.filter((u) => u !== k))} />
          <span class="usb-opt">
            <span>{dev.name}</span>
            <span class="vm-hint">
              {t("vm-usb-detail", { id, port: dev.port })}{dev.serial ? ` · ${t("vm-usb-serial", { serial: dev.serial })}` : ""}{dev.usedBy.filter((u) => u !== config.name).length ? ` · ${t("vm-used-by", { vms: dev.usedBy.filter((u) => u !== config.name).join(", ") })}` : ""}
            </span>
            {#if dev.hostUse}<span class="vm-error">{formatHostUse(dev.hostUse)}</span>{/if}
            {#if duplicateUsbIds.has(id) && !dev.serial}<span class="vm-hint">{t("vm-usb-duplicate-port-hint", { id, port: dev.port })}</span>{/if}
          </span>
        </label>
      {/each}
      <p class="vm-hint">{t("vm-usb-hint")}</p>
    {:else if kind === "folder-add"}
      <SelectField label={t("vm-folder-share")} bind:value={f.share} options={host.shares.map((s) => ({ value: s, label: s }))} />
      <TextField label={t("vm-folder-tag")} bind:value={f.tag} hint={t("vm-folder-tag-hint", { tag: f.tag || "TAG" })} />
      <div class="vm-line"><span>{t("vm-hw-read-only")}</span><Switch label={t("vm-hw-read-only")} bind:checked={flags.readOnly} /></div>
    {/if}
  </div>
{/snippet}

<ChangeDialog
  bind:open={reviewUsb}
  title={t("vm-usb-live-title", { name: config.name })}
  confirm={t("vm-usb-attach")}
  done={t("vm-usb-live-attached", { name: pendingUsb?.name ?? "" })}
  request={() => pendingUsb ? { operation: "vm-usb-attach", params: { name: config.name, vendorId: pendingUsb.vendorId, productId: pendingUsb.productId, serial: pendingUsb.serial, port: pendingUsb.port } } : null}
  ondone={onchanged}
/>

<Dialog bind:open={liveUsbOpen} title={t("vm-usb-live-title", { name: config.name })}>
  <div class="vm-form">
    <p class="vm-hint">{t("vm-usb-live-hint")}</p>
    {#if host.usb.length === 0}
      <p class="vm-hint">{t("vm-usb-none")}</p>
    {:else}
      {#each host.usb as dev (dev.port)}
        {@const alreadyHere = dev.liveVm === config.name}
        {@const busyOther = !!dev.liveVm && dev.liveVm !== config.name}
        {@const blocked = !!dev.hostUse || busyOther || alreadyHere}
        <div class="vm-line">
          <span class="usb-opt">
            <span>{dev.name}</span>
            <span class="vm-hint">
              {t("vm-usb-detail", { id: `${dev.vendorId}:${dev.productId}`, port: dev.port })}{dev.serial ? ` · ${t("vm-usb-serial", { serial: dev.serial })}` : ""}
            </span>
            {#if dev.hostUse}
              <span class="vm-hint">{formatHostUse(dev.hostUse)}</span>
            {:else if busyOther}
              <span class="vm-hint">{t("vm-usb-in-use-live", { vm: dev.liveVm ?? "" })}</span>
            {:else if alreadyHere}
              <span class="vm-hint">{t("vm-usb-state-connected")}</span>
            {/if}
          </span>
          <Button target={dev.name + " · " + dev.port}
            variant={alreadyHere ? "ghost" : "primary"}
            disabled={blocked || liveUsbBusy === dev.port}
            onclick={() => liveAttachUsb(dev)}
          >
            {alreadyHere ? t("vm-usb-state-connected") : t("vm-usb-attach")}
          </Button>
        </div>
      {/each}
    {/if}
  </div>
  {#snippet actions()}
    <Button autofocus onclick={() => (liveUsbOpen = false)}>{t("close")}</Button>
  {/snippet}
</Dialog>

<style>
  .pin { display: flex; flex-direction: column; gap: var(--enz-space-3); }
  .label { color: var(--enz-text); }
  .usb-opt { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
</style>
