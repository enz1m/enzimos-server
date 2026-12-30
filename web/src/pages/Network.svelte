<script lang="ts">
  import { validate, wholeNumberError } from "../lib/ui/validation";
  import RenameWarning from "../lib/settings/RenameWarning.svelte";
  // Network page: reachability feed with a sticky safe-edit rail on desktop.
  // Desktop shows a 2-column feed + sticky right rail (Live Traffic, Safe IP/DNS,
  // Certificate & DDNS). Mobile collapses the top reachability block into a
  // compact verdict strip and opens Safe IP/DNS in a focused sheet dialog.
  import { onMount } from "svelte";
  import {
    api, ApiFailure,
    request,
    type AppAccess as AppAccessData,
    type DashboardCertificate,
    type NetInterface,
    type NetworkOverview,
    type VpnOverview,
    type VpnPeerAdded,
  } from "../lib/api/client";
  import type { SystemStats } from "../lib/api/generated/SystemStats";
  import { describe } from "../lib/errors";
  import { relativeTime } from "../lib/format";
  import { t } from "../lib/i18n";
  import AppAccess from "../lib/network/AppAccess.svelte";
  import CertificateCard from "../lib/network/CertificateCard.svelte";
  import IpFields, { fromProfile, toRequest, type IpForm } from "../lib/network/IpFields.svelte";
  import {
    controlServerHost,
    DEFAULT_TAILSCALE_CONTROL_URL,
    describeNetworkRefusal,
    editableInterfaces,
    formatSpeed,
    isCustomControlUrl,
    missingPrimaryGateway,
    primaryInterface,
    primaryIpv4,
    reachabilityVerdict,
    validateControlUrl,
    type HardwareNetworkStatus,
    type TrafficSample,
    type WifiAdapterStatus,
    type WifiNetwork,
  } from "../lib/network/network";
  import SafeEditCard from "../lib/network/SafeEditCard.svelte";
  import TrafficCard from "../lib/network/TrafficCard.svelte";
  import Vpn from "../lib/network/Vpn.svelte";
  import ChangeDialog from "../lib/storage/ChangeDialog.svelte";
  import { Badge, Button, Dialog, Icon, Row, Section, Segmented, SelectField, Switch, TextField, showToast } from "../lib/ui";
  import { pollVisible } from "../lib/poll";

  let {
    load = api.network,
    keep = api.keepNetwork,
    undo = api.undoNetwork,
    rename = api.rename,
    loadAppAccess = api.appAccess,
    changeAccess = api.changeAccess,
    setAppExposure = api.setAppExposure,
    loadCertificate = api.certificate,
    saveCertificate = api.setCertificate,
    loadHardware,
    changeHardware,
    loadTraffic,
    stats = null,
    server = "",
    onnavigate,
    vpn = {},
    preview,
  }: {
    load?: () => Promise<NetworkOverview>;
    keep?: typeof api.keepNetwork;
    undo?: typeof api.undoNetwork;
    rename?: typeof api.rename;
    loadAppAccess?: () => Promise<AppAccessData>;
    changeAccess?: typeof api.changeAccess;
    setAppExposure?: typeof api.setAppExposure;
    loadCertificate?: () => Promise<DashboardCertificate>;
    saveCertificate?: typeof api.setCertificate;
    loadHardware?: () => Promise<HardwareNetworkStatus>;
    changeHardware?: (action: string, params: Record<string, unknown>) => Promise<unknown>;
    loadTraffic?: () => Promise<TrafficSample[]>;
    stats?: SystemStats | null;
    server?: string;
    onnavigate?: (page: string) => void;
    vpn?: { load?: () => Promise<VpnOverview>; addPeer?: typeof api.addVpnPeer; preview?: { settings?: boolean; added?: VpnPeerAdded } };
    preview?: "address" | "bond" | "rename" | "renamed" | "share";
  } = $props();

  let net = $state<NetworkOverview | null>(null);
  let error = $state("");
  let unreachable = $state(false);
  let now = $state(0);
  let deadline = $state(0);
  let retry = $state(0);
  let attempt = $state(0);
  let sequence = 0;
  let hadPending = false;

  // Companion network subsystems.
  let appAccess = $state<AppAccessData | null>(null);
  let appAccessError = $state("");
  let cert = $state<DashboardCertificate | null>(null);
  let vpnState = $state<VpnOverview | null>(null);
  let vpnSettingsOpen = $state(false);
  let hardware = $state<HardwareNetworkStatus | null>(null);
  let hardwareBusy = $state(false);
  let wifiNotice = $state("");

  let mobileDetailsOpen = $state(false);
  let mobileEditOpen = $state(false);

  let selectedNic = $state("");
  let railIp = $state<IpForm>(fromProfile(null));
  let railMtu = $state("");
  let railApplyOpen = $state(false);

  let certOpen = $state(false);

  let tailscaleOpen = $state(false);
  let tailscaleEnable = $state(true);
  let tailscaleBusy = $state(false);
  let tailscaleError = $state("");
  let tailscalePeersOpen = $state(false);
  let controlMode = $state<"default" | "custom">("default");
  let customControlUrl = $state("");

  const bird = $derived(appAccess?.netbird);
  const birdOnline = $derived(bird?.status === "Running");
  let birdOpen = $state(false);
  let birdBusy = $state(false);
  let birdError = $state("");
  let birdControl = $state("");
  let birdKey = $state("");
  let birdPeers = $state(false);
  let birdEnable = $state(false);

  $effect(() => {
    if (!birdOpen) birdKey = "";
  });

  function openBird(retry = false) {
    birdEnable = retry || !bird;
    if (retry && bird) birdControl = bird.controlUrl;
    birdKey = birdError = "";
    birdOpen = true;
  }

  async function saveBird() {
    birdBusy = true;
    try {
      const origin = birdEnable && birdControl.trim() ? validateControlUrl(birdControl) : undefined;
      if (origin === null) return;
      await changeAccess("netbird", birdEnable, undefined, origin, birdKey.trim() || undefined);
      birdOpen = false;
      await refreshAppAccess();
    } catch (e) {
      birdError = describe(e);
    } finally {
      birdKey = "";
      birdBusy = false;
    }
  }

  let wifiOpen = $state(false);
  let wifiDevice = $state("");
  let wifiSsid = $state("");
  let wifiPassword = $state("");
  let wifiError = $state("");
  let wifiScanning = $state(false);
  let wifiNetworks = $state<WifiNetwork[]>([]);
  let wolSendOpen = $state(false);
  let wolMac = $state("");
  const validMac = $derived(/^([\da-f]{2}:){5}[\da-f]{2}$/i.test(wolMac.trim()));
  let wolError = $state("");

  async function refresh() {
    const current = ++sequence;
    try {
      const result = await load();
      if (current !== sequence) return;
      const pendingEnded = hadPending && !result.pending;
      hadPending = Boolean(result.pending);
      net = result;
      retry = 0;
      now = performance.now();
      deadline = now + (net.pending?.remaining ?? 0) * 1000;
      unreachable = false;
      error = "";
      syncSelectedNic(result.interfaces, pendingEnded);
    } catch (e) {
      if (current !== sequence) return;
      attempt++;
      unreachable = true;
      retry = Math.min(8000, retry ? retry * 2 : 500);
      error = describe(e);
    }
  }

  function syncSelectedNic(interfaces: NetInterface[], reloadRail = false) {
    const editables = editableInterfaces(interfaces);
    const match = editables.find((i) => i.name === selectedNic);
    if (!match) {
      const pick = primaryInterface(editables) ?? editables[0];
      if (pick) loadNicIntoRail(pick);
    } else if (reloadRail) {
      loadNicIntoRail(match);
    }
  }

  function loadNicIntoRail(iface: NetInterface) {
    selectedNic = iface.name;
    railIp = fromProfile(iface.profile, iface.addresses);
    railMtu = iface.mtu && iface.mtu !== 1500 ? String(iface.mtu) : "";
  }

  function selectNicByName(name: string) {
    const iface = shown.find((i) => i.name === name);
    if (iface) loadNicIntoRail(iface);
  }

  async function refreshAppAccess() {
    try {
      appAccess = await loadAppAccess();
      appAccessError = "";
    } catch (e) {
      appAccessError = describe(e);
    }
  }

  async function refreshCert() {
    try {
      cert = await loadCertificate();
    } catch {
      cert = null;
    }
  }

  async function refreshHardware() {
    try {
      if (loadHardware) {
        hardware = await loadHardware();
      } else {
        hardware = await request<HardwareNetworkStatus>("POST", "/settings/hardware", { action: "status" });
      }
      if (!wifiDevice && hardware.wifi.length) wifiDevice = hardware.wifi[0];
    } catch {
      // Hardware endpoints are optional on VMs or minimal hosts.
    }
  }

  async function refreshCertAndAccess() {
    await Promise.all([refreshCert(), refreshAppAccess()]);
  }

  onMount(() => {
    void refresh();
    void refreshAppAccess();
    void refreshCert();
    void refreshHardware();
    let stopped = false;
    let accessTimer: ReturnType<typeof setTimeout>;
    async function pollAccess() {
      if (!stopped) {
        const delay = (bird && !birdOnline) || (appAccess?.enabled && appAccess.status !== "Running") ? 3000 : 15000;
        accessTimer = setTimeout(async () => {
          if (!stopped && !tailscaleOpen && !document.hidden) await refreshAppAccess();
          void pollAccess();
        }, delay);
      }
    }
    void pollAccess();
    const stopCert = pollVisible(() => {
      if (!certOpen) void refreshCert();
      if (!net?.pending && !unreachable) void refresh();
    }, 15_000);
    return () => {
      stopped = true;
      sequence++;
      clearTimeout(accessTimer);
      stopCert();
    };
  });

  // Follow pending network change every two seconds.
  $effect(() => {
    if (!net?.pending && !unreachable) return;
    void attempt;
    const timer = setTimeout(refresh, retry || 2000);
    const clockTimer = setInterval(() => {
      now = performance.now();
    }, 1000);
    return () => {
      clearTimeout(timer);
      clearInterval(clockTimer);
    };
  });

  const clock = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
  const left = $derived(net?.pending ? Math.max(0, Math.ceil((deadline - now) / 1000)) : 0);
  let deciding = $state(false);

  async function decide(keepIt: boolean) {
    if (!net?.pending || !left) return;
    const id = net.pending.id;
    deciding = true;
    try {
      await (keepIt ? keep(id) : undo(id));
      showToast("success", keepIt ? t("net-kept") : t("net-undone"));
    } catch (e) {
      showToast("error", t("net-decide-failed"), describe(e));
    } finally {
      deciding = false;
      void refresh();
    }
  }

  const shown = $derived((net?.interfaces ?? []).filter((i) => i.kind !== "wireguard"));
  const editables = $derived(editableInterfaces(shown));
  const freeWired = $derived(shown.filter((i) => i.kind === "ethernet" && !i.portOf));
  const lanBridge = $derived(shown.find((i) => i.name === "enzimos-lan") ?? null);
  const verdict = $derived(reachabilityVerdict(net, appAccess, cert, vpnState, t));
  const tailscaleConnected = $derived(appAccess?.status === "Running");

  const wolMap = $derived(new Map((hardware?.wired ?? []).map((w) => [w.name, w.enabled])));
  const wifiAdapters = $derived<WifiAdapterStatus[]>(
    hardware?.wifiAdapters?.length
      ? hardware.wifiAdapters
      : (hardware?.wifi ?? []).map((device) => ({ device, enabled: null, ssid: null })),
  );
  const wifiAdapterMap = $derived(new Map(wifiAdapters.map((w) => [w.device, w])));
  const wifiRadioKnown = $derived(wifiAdapters.find((w) => w.enabled !== null)?.enabled ?? null);
  const extraWifiAdapters = $derived(
    wifiAdapters.filter((adapter) => !shown.some((i) => i.name === adapter.device)),
  );
  const tailscalePeers = $derived(appAccess?.peers ?? []);
  const tailscalePeerCount = $derived(appAccess?.peerCount ?? tailscalePeers.length);
  const tailscaleCustomControl = $derived(isCustomControlUrl(appAccess?.controlUrl));
  const normalizedCustomControl = $derived(validateControlUrl(customControlUrl));

  const kindLabel = (i: NetInterface) => t(`net-kind-${i.kind}`);

  function ifaceLine(i: NetInterface): string {
    if (i.portOf) return t("net-port-of", { name: i.portOf });
    const parts: string[] = [];
    if (i.profile) parts.push(i.profile.ipv4Method === "manual" ? t("net-fixed") : t("net-auto"));
    const v4 = primaryIpv4(i, true);
    if (v4) parts.push(v4);
    else if (!i.state.startsWith("connected")) parts.push(t(`net-state-${i.state.split(" ")[0]}`, {}) || i.state);
    if (wolMap.has(i.name)) parts.push(wolMap.get(i.name) ? t("net-wol-on") : t("net-wol-off"));
    if (i.vlan?.id) parts.push(t("net-vlan-on", { id: i.vlan.id, parent: i.vlan.parent ?? "" }));
    if (i.ports.length) parts.push(t("net-ports", { ports: i.ports.join(", ") }));
    return parts.join(" · ") || i.state;
  }

  function railAddressRequest() {
    const target = shown.find((i) => i.name === selectedNic);
    if (!target) return null;
    if (railIp.v4 === "manual" && !railIp.address.includes("/")) return null;
    if (missingPrimaryGateway(target, railIp)) return null;
    const params: Record<string, unknown> = { change: "address", interface: target.name, ...toRequest(railIp) };
    if (target.kind === "ethernet" || target.kind === "bond") {
      params.mtu = String(railMtu ?? "").trim() ? Number(railMtu) : 0;
    }
    return { operation: "network-change", params };
  }

  function triggerRailApply() {
    mobileEditOpen = false;
    railApplyOpen = true;
  }

  let bondOpen = $state(false);
  let bondMode = $state("active-backup");
  let bondMembers = $state<string[]>([]);
  const bondName = $derived.by(() => {
    for (let n = 0; ; n++) if (!shown.some((i) => i.name === `bond${n}`)) return `bond${n}`;
  });
  function startBond() {
    bondMembers = freeWired.slice(0, 2).map((i) => i.name);
    bondMode = "active-backup";
    bondOpen = true;
  }
  const toggleMember = (name: string) =>
    (bondMembers = bondMembers.includes(name) ? bondMembers.filter((m) => m !== name) : [...bondMembers, name]);

  let vlanOpen = $state(false);
  let vlanParent = $state("");
  let vlanId = $state("");
  const vlanError = $derived(wholeNumberError(Number(vlanId), 1, 4094));
  let vlanIp = $state<IpForm>(fromProfile(null));
  const vlanParents = $derived(shown.filter((i) => ["ethernet", "bond", "bridge"].includes(i.kind) && !i.portOf));
  function startVlan() {
    vlanParent = vlanParents.find((i) => i.primary)?.name ?? vlanParents[0]?.name ?? "";
    vlanId = "";
    vlanIp = fromProfile(null);
    vlanOpen = true;
  }

  let shareOpen = $state(false);
  let shareShown = false;
  let removeOpen = $state(false);
  let removing = $state<NetInterface | null>(null);
  function toggleSharing(on: boolean) {
    if (on) shareOpen = true;
    else if (lanBridge) {
      removing = lanBridge;
      removeOpen = true;
    }
  }

  async function runHardware(action: string, params: Record<string, unknown>) {
    if (changeHardware) return await changeHardware(action, params);
    return await request("POST", "/settings/hardware", { action, ...params });
  }

  async function toggleWol(device: string, enabled: boolean) {
    hardwareBusy = true;
    try {
      await runHardware("wol", { device, enabled });
      showToast("success", t(enabled ? "net-wol-enabled" : "net-wol-disabled", { name: device }));
      await refreshHardware();
    } catch (e) {
      showToast("error", t("net-wol-failed"), describe(e));
    } finally {
      hardwareBusy = false;
    }
  }

  async function connectWifi() {
    hardwareBusy = true;
    wifiError = "";
    wifiNotice = "";
    try {
      await runHardware("wifi", { device: wifiDevice, ssid: wifiSsid.trim(), password: wifiPassword });
      wifiPassword = "";
      wifiOpen = false;
      showToast("success", t("net-wifi-connecting", { name: wifiSsid.trim() }));
      await Promise.all([refresh(), refreshHardware()]);
    } catch (e) {
      wifiError = describeNetworkRefusal(e, describe, t);
    } finally {
      hardwareBusy = false;
    }
  }

  async function toggleWifiRadio(enabled: boolean) {
    hardwareBusy = true;
    wifiNotice = "";
    try {
      await runHardware("wifi-radio", { enabled });
      showToast("success", t(enabled ? "net-wifi-on" : "net-wifi-off"));
      await Promise.all([refresh(), refreshHardware()]);
    } catch (e) {
      const msg = describeNetworkRefusal(e, describe, t);
      wifiNotice = msg;
      showToast("error", t("net-wifi-refused"), msg);
      await refreshHardware();
    } finally {
      hardwareBusy = false;
    }
  }

  async function disconnectWifi(device: string) {
    hardwareBusy = true;
    wifiNotice = "";
    try {
      await runHardware("wifi-disconnect", { device });
      showToast("success", t("net-disconnected", { name: device }));
      await Promise.all([refresh(), refreshHardware()]);
    } catch (e) {
      const msg = describeNetworkRefusal(e, describe, t);
      wifiNotice = msg;
      showToast("error", t("net-disconnect-refused"), msg);
    } finally {
      hardwareBusy = false;
    }
  }

  async function scanWifi() {
    if (!wifiDevice) return;
    wifiScanning = true;
    wifiError = "";
    try {
      const reply = (await runHardware("wifi-scan", { device: wifiDevice })) as { networks?: WifiNetwork[] };
      wifiNetworks = reply?.networks ?? [];
      if (wifiNetworks.length === 0) wifiError = t("net-wifi-none");
    } catch (e) {
      wifiError = describeNetworkRefusal(e, describe, t);
    } finally {
      wifiScanning = false;
    }
  }

  function openWifiDialog(device: string) {
    wifiDevice = device;
    wifiError = "";
    wifiNetworks = [];
    wifiOpen = true;
  }

  async function sendWolPacket() {
    hardwareBusy = true;
    wolError = "";
    try {
      await runHardware("send", { mac: wolMac.trim() });
      wolSendOpen = false;
      wolMac = "";
      showToast("success", t("net-wol-sent"));
    } catch (e) {
      wolError = describe(e);
    } finally {
      hardwareBusy = false;
    }
  }

  function openTailscale(enable: boolean) {
    tailscaleEnable = enable;
    tailscaleError = "";
    if (enable) {
      const saved = appAccess?.controlUrl;
      if (isCustomControlUrl(saved)) {
        controlMode = "custom";
        customControlUrl = saved ?? "";
      } else {
        controlMode = "default";
        customControlUrl = "";
      }
    }
    tailscaleOpen = true;
  }

  function openRemoteControl() {
    if (verdict.remoteKind === "netbird") openBird();
    else if (verdict.remoteKind === "wireguard") {
      vpnSettingsOpen = true;
    } else {
      openTailscale(!appAccess?.enabled);
    }
  }

  async function saveTailscale() {
    tailscaleBusy = true;
    tailscaleError = "";
    try {
      let controlUrl: string | undefined;
      if (tailscaleEnable) {
        if (controlMode === "custom") {
          if (!normalizedCustomControl) {
            tailscaleError = t("net-control-invalid");
            tailscaleBusy = false;
            return;
          }
          controlUrl = normalizedCustomControl;
        } else {
          controlUrl = DEFAULT_TAILSCALE_CONTROL_URL;
        }
      }
      await changeAccess("tailscale", tailscaleEnable, undefined, controlUrl);
      tailscaleOpen = false;
      await refreshAppAccess();
    } catch (e) {
      tailscaleError = describeNetworkRefusal(e, describe, t);
    } finally {
      tailscaleBusy = false;
    }
  }

  function peerLastSeen(lastSeen: string | null): string {
    if (!lastSeen) return t("net-seen-never");
    const ms = Date.parse(lastSeen);
    if (!Number.isFinite(ms)) return t("net-seen-recently");
    return t("net-seen", { when: relativeTime(Math.floor(ms / 1000)) });
  }

  // Server rename.
  // svelte-ignore state_referenced_locally
  let renameOpen = $state(preview === "rename" || preview === "renamed");
  let newName = $state("");
  let renameError = $state("");
  let warning: RenameWarning;
  let renaming = $state(false);
  // svelte-ignore state_referenced_locally
  let renamed = $state<{ name: string; host: string; caPem: string } | null>(
    preview === "renamed" ? { name: "attic", host: "attic.local", caPem: "" } : null,
  );
  function openRename() {
    newName = "";
    renamed = null;
    renameError = "";
    renameOpen = true;
  }
  async function doRename(reviewed = false) {
    if (renaming) return;
    const name = newName.trim().toLowerCase();
    renaming = true;
    renameError = "";
    try {
      if (!(await warning.check(reviewed))) return;
      renamed = await rename(name);
    } catch (e) {
      renameError = e instanceof ApiFailure && e.code === "hostname-used" ? t("net-name-used", { name }) : describe(e);
    } finally {
      renaming = false;
    }
  }
  function saveCa() {
    if (!renamed) return;
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([renamed.caPem], { type: "application/x-pem-file" }));
    a.download = `${renamed.name}-ca.pem`;
    a.click();
    URL.revokeObjectURL(a.href);
  }
  let addressShown = false;
  const port = location.port && location.port !== "443" ? `:${location.port}` : "";

  $effect(() => {
    if (!net) return;
    if (preview === "address" && !mobileEditOpen && !addressShown) ((addressShown = true), (mobileEditOpen = true));
    if (preview === "bond" && !bondOpen && !bondMembers.length) startBond();
    if (preview === "share" && !shareOpen && !shareShown) ((shareShown = true), (shareOpen = true));
  });

  function editRouter() {
    const iface = primaryInterface(editables);
    if (!iface) return;
    onInterfaceClick(iface);
    if (!mobileEditOpen) document.querySelector(".side-rail")?.scrollIntoView();
  }

  function onInterfaceClick(iface: NetInterface) {
    if (iface.portOf || !iface.profile) return;
    loadNicIntoRail(iface);
    if (typeof window !== "undefined" && window.matchMedia("(max-width: 720px)").matches) {
      mobileEditOpen = true;
    }
  }
</script>

<div class="net-scroll">
  <div class="net-page">
    <header class="net-header">
      <h1>{t("net-title")}</h1>
      <div class="header-actions">
        {#if net}
          <button type="button" class="host-pill" onclick={openRename} title={t("net-rename")}>
            <Icon name="server" size={13} />
            <span class="mono">{net.hostname}.local</span>
            <Icon name="pencil" size={12} />
          </button>
        {/if}
        {#if editables.length}
          <span class="mobile-only">
            <Button icon="sliders-horizontal" onclick={() => (mobileEditOpen = true)}>{t("net-edit-ip")}</Button>
          </span>
        {/if}
      </div>
    </header>

    {#if net?.pending}
      <div class="pending">
        <div>
          <strong role="alert">{unreachable ? t("net-reconnecting") : t("net-pending-title")}</strong>
          <p aria-live="off">{t("net-pending-body", { what: net.pending.what, time: clock(left) })}</p>
        </div>
        <div class="buttons">
          <Button disabled={deciding || unreachable || !left} onclick={() => decide(false)}>{t("net-undo")}</Button>
          <Button variant="primary" disabled={deciding || unreachable || !left} onclick={() => decide(true)}>{t("net-keep")}</Button>
        </div>
      </div>
    {/if}

    {#if error && !net}
      <Section>
        <Row icon="triangle-alert" title={t("net-unavailable")} subtitle={error}>
          {#snippet trailing()}<Button onclick={refresh}>{t("startup-retry")}</Button>{/snippet}
        </Row>
      </Section>
    {:else if net}
      <div class="asym">
        <div class="feed">
          <section class="verdict" aria-label={t("net-reachability")}>
            <div class="verdict-head">
              <div class="verdict-title-wrap">
                <span class="status-dot {verdict.tone}" aria-hidden="true"></span>
                <h2 class="desktop-title">{verdict.title}</h2>
                <h2 class="mobile-title">{verdict.compactTitle}</h2>
                {#if net.routerReachable === false && primaryInterface(editables)}
                  <Button onclick={editRouter}>{t("net-settings")}</Button>
                {/if}
              </div>
              <button
                type="button"
                class="mobile-expand"
                aria-expanded={mobileDetailsOpen}
                aria-label={t("net-show-details")}
                onclick={() => (mobileDetailsOpen = !mobileDetailsOpen)}
              >
                <Icon name={mobileDetailsOpen ? "chevron-down" : "chevron-right"} size={16} />
              </button>
            </div>

            <div class="compact-chips" class:hidden={mobileDetailsOpen}>
              <button type="button" class="chip" onclick={openRename}>
                <Icon name="server" size={12} />
                <span class="mono">{verdict.homeHost}</span>
              </button>
              <button
                type="button"
                class="chip"
                class:active={verdict.remoteActive}
                onclick={openRemoteControl}
              >
                <Icon name={verdict.remoteKind === "wireguard" ? "shield-check" : "key-round"} size={12} />
                <span>{verdict.remoteLabel}</span>
              </button>
              <button
                type="button"
                class="chip"
                class:active={verdict.publicActive}
                onclick={() => (certOpen = true)}
              >
                <Icon name="lock" size={12} />
                <span>{verdict.publicActive ? verdict.publicDomain : t("net-https-off")}</span>
              </button>
            </div>

            <div class="ways" class:mobile-shown={mobileDetailsOpen}>
              <button type="button" class="way" onclick={openRename}>
                <span class="way-label"><Icon name="server" size={13} /> {t("net-at-home")}</span>
                <span class="way-value mono">{verdict.homeHost}</span>
                <span class="way-detail">{verdict.homeDetail}</span>
              </button>
              <button type="button" class="way" onclick={openRemoteControl}>
                <span class="way-label"><Icon name={verdict.remoteKind === "wireguard" ? "shield-check" : "key-round"} size={13} /> {verdict.remoteLabel}</span>
                <span class="way-value mono">{verdict.remoteAddress}</span>
                <span class="way-detail">{verdict.remoteDetail}</span>
              </button>
              <button type="button" class="way" onclick={() => (certOpen = true)}>
                <span class="way-label"><Icon name="lock" size={13} /> {t("net-public-web")}</span>
                <span class="way-value mono">{verdict.publicDomain}</span>
                <span class="way-detail">{verdict.publicDetail}</span>
              </button>
            </div>
          </section>

          <AppAccess
            onapps={() => onnavigate?.("apps")}
            current={appAccess}
            error={appAccessError}
            setExposure={setAppExposure}
            onchanged={refreshAppAccess}
            onconfigurecert={() => (certOpen = true)}
            onmanagenetbird={() => bird ? showToast("error", t("ui-netbird-unavailable")) : openBird()}
            onmanagetailscale={() => openTailscale(true)}
          />

          <section class="feed-card" aria-label={t("net-card-cables-wifi")}>
            <div class="card-head">
              <h2 class="card-title"><Icon name="network" size={16} /> {t("net-card-cables-wifi")}</h2>
              <div class="head-actions">
                {#if freeWired.length >= 2}
                  <Button icon="plus" onclick={startBond}>{t("net-kind-bond")}</Button>
                {/if}
                {#if vlanParents.length}
                  <Button icon="plus" onclick={startVlan}>{t("net-kind-vlan")}</Button>
                {/if}
              </div>
            </div>

            {#if wifiNotice}
              <div class="inline-alert" role="alert">
                <Icon name="triangle-alert" size={14} />
                <span>{wifiNotice}</span>
              </div>
            {/if}

            <div class="iface-grid">
              {#each shown as iface (iface.name)}
                {@const isEditable = !iface.portOf && Boolean(iface.profile)}
                {@const isSelected = isEditable && selectedNic === iface.name}
                {@const speed = formatSpeed(iface.speedMbps)}
                {@const connected = iface.state.startsWith("connected")}
                {@const wifiMeta = iface.kind === "wifi" ? wifiAdapterMap.get(iface.name) : undefined}
                <div class="iface-card" class:selected={isSelected}>
                  <div class="iface-top">
                    <div class="iface-name">
                      {#if isEditable}
                        <button type="button" class="iface-title-btn" onclick={() => onInterfaceClick(iface)}>
                          <strong>{kindLabel(iface)} · {iface.name}</strong>
                        </button>
                      {:else}
                        <strong>{kindLabel(iface)} · {iface.name}</strong>
                      {/if}
                      {#if iface.primary}<Badge tone="accent">{t("net-primary")}</Badge>{/if}
                    </div>
                    {#if iface.kind === "wifi" && wifiRadioKnown !== null}
                      {#key wifiRadioKnown}
                        <Switch
                          size="row"
                          label={t("net-kind-wifi") + " " + iface.name}
                          checked={wifiRadioKnown}
                          disabled={hardwareBusy}
                          onchange={(next) => void toggleWifiRadio(next)}
                        />
                      {/key}
                    {:else}
                      <Badge tone={connected ? "success" : "neutral"}>
                        {connected ? speed || t("net-state-connected") : t(`net-state-${iface.state.split(" ")[0]}`)}
                      </Badge>
                    {/if}
                  </div>
                  <div class="iface-sub">
                    {#if iface.kind === "wifi"}
                      {wifiMeta?.ssid
                        ? t("net-wifi-to", { name: wifiMeta.ssid })
                        : wifiMeta?.enabled === false
                          ? t("net-off")
                          : ifaceLine(iface)}
                    {:else}
                      {ifaceLine(iface)}
                    {/if}
                  </div>
                  <div class="iface-foot">
                    {#if isEditable}
                      <button
                        type="button"
                        class="inline-action"
                        aria-label={(isSelected ? t("net-editing-ip-dns") : t("net-edit-ip-dns")) + " " + iface.name}
                        onclick={() => onInterfaceClick(iface)}
                      >
                        {isSelected ? t("net-editing-ip-dns") : t("net-edit-ip-dns")}
                      </button>
                    {/if}
                    {#if wolMap.has(iface.name)}
                      <button
                        type="button"
                        class="inline-action"
                        aria-label={(wolMap.get(iface.name) ? t("net-wol-disable") : t("net-wol-enable")) + " " + iface.name}
                        disabled={hardwareBusy}
                        onclick={() => void toggleWol(iface.name, !wolMap.get(iface.name))}
                      >
                        <Icon name="zap" size={12} />
                        {wolMap.get(iface.name) ? t("net-wol-disable") : t("net-wol-enable")}
                      </button>
                    {/if}
                    {#if iface.kind === "wifi"}
                      <button
                        type="button"
                        class="inline-action"
                        aria-label={(wifiMeta?.ssid ? t("net-wifi-switch") : t("net-wifi-connect")) + " " + iface.name}
                        disabled={hardwareBusy || wifiRadioKnown === false}
                        onclick={() => openWifiDialog(iface.name)}
                      >
                        {wifiMeta?.ssid ? t("net-wifi-switch") : t("net-wifi-connect")}
                      </button>
                      {#if wifiMeta?.ssid || connected}
                        <button
                          type="button"
                          class="inline-action danger"
                          aria-label={t("ui-app-access-disconnect") + " " + iface.name}
                          disabled={hardwareBusy}
                          onclick={() => void disconnectWifi(iface.name)}
                        >
                          {t("ui-app-access-disconnect")}
                        </button>
                      {/if}
                    {/if}
                    {#if iface.managed && !iface.portOf && iface.name !== "enzimos-lan" && !shown.some((c) => c.vlan?.parent === iface.name)}
                      <button
                        type="button"
                        class="inline-action danger"
                        aria-label={t("net-remove") + " " + iface.name}
                        onclick={() => {
                          removing = iface;
                          removeOpen = true;
                        }}
                      >
                        {t("net-remove")}
                      </button>
                    {/if}
                  </div>
                </div>
              {/each}

              {#each extraWifiAdapters as adapter (adapter.device)}
                <div class="iface-card">
                  <div class="iface-top">
                    <div class="iface-name"><strong>{t("net-kind-wifi")} · {adapter.device}</strong></div>
                    {#if adapter.enabled !== null}
                      {#key adapter.enabled}
                        <Switch
                          size="row"
                          label={t("net-kind-wifi") + " " + adapter.device}
                          checked={adapter.enabled}
                          disabled={hardwareBusy}
                          onchange={(next) => void toggleWifiRadio(next)}
                        />
                      {/key}
                    {:else}
                      <Badge tone={adapter.ssid ? "success" : "neutral"}>{t(adapter.ssid ? "net-state-connected" : "net-off")}</Badge>
                    {/if}
                  </div>
                  <div class="iface-sub">
                    {adapter.ssid
                      ? t("net-wifi-to", { name: adapter.ssid })
                      : adapter.enabled === false
                        ? t("net-off")
                        : t("net-state-disconnected")}
                  </div>
                  <div class="iface-foot">
                    <button
                      type="button"
                      class="inline-action"
                      aria-label={(adapter.ssid ? t("net-wifi-switch") : t("net-wifi-connect")) + " " + adapter.device}
                      disabled={hardwareBusy || adapter.enabled === false}
                      onclick={() => openWifiDialog(adapter.device)}
                    >
                      {adapter.ssid ? t("net-wifi-switch") : t("net-wifi-connect")}
                    </button>
                    {#if adapter.ssid}
                      <button
                        type="button"
                        class="inline-action danger"
                        aria-label={t("ui-app-access-disconnect") + " " + adapter.device}
                        disabled={hardwareBusy}
                        onclick={() => void disconnectWifi(adapter.device)}
                      >
                        {t("ui-app-access-disconnect")}
                      </button>
                    {/if}
                  </div>
                </div>
              {/each}
            </div>

            <div class="bridge-footer">
              <div class="bridge-row">
                <div class="bridge-left">
                  <Icon name="share-2" size={15} />
                  <div>
                    <div class="bridge-title">{t("net-share")}</div>
                    <div class="bridge-sub">
                      {lanBridge
                        ? t("net-share-on", { name: "enzimos-lan", port: lanBridge.ports.join(", ") })
                        : t("net-share-off")}
                    </div>
                  </div>
                </div>
                {#key lanBridge}
                  <Switch size="row" label={t("net-share")} checked={!!lanBridge} onchange={toggleSharing} disabled={!!net?.pending} />
                {/key}
              </div>

              <div class="bridge-row">
                <div class="bridge-left">
                  <Icon name="power" size={15} />
                  <div>
                    <div class="bridge-title">{t("net-wake-another-machine")}</div>
                    <div class="bridge-sub">{t("net-wol-hint")}</div>
                  </div>
                </div>
                <Button onclick={() => ((wolError = ""), (wolSendOpen = true))}>{t("net-wol-send")}</Button>
              </div>
            </div>
          </section>

          <section class="feed-card" aria-label={t("net-card-remote-access")}>
            <div class="card-head">
              <h2 class="card-title"><Icon name="shield-check" size={16} /> {t("net-card-remote-access")}</h2>
            </div>

            {#if appAccess}
              <div class="remote-row">
                <div class="remote-left">
                  <Icon name="key-round" size={16} />
                  <div>
                    <div class="remote-title">
                      <span>{tailscaleCustomControl ? "Headscale" : "Tailscale"}</span>
                      <Badge tone={tailscaleConnected ? "success" : appAccess.enabled ? "warning" : "neutral"}>
                        {tailscaleConnected ? t("ui-app-access-connected") : appAccess.enabled ? t("net-state-connecting") : t("net-off")}
                      </Badge>
                      {#if tailscaleCustomControl}
                        <Badge tone="neutral">{controlServerHost(appAccess.controlUrl)}</Badge>
                      {/if}
                    </div>
                    <div class="remote-sub">
                      {#if appAccess.ip}
                        <span class="mono">{appAccess.ip}</span>
                        {#if tailscalePeerCount > 0}
                          · {t("net-devices-count", { count: tailscalePeerCount })}
                        {/if}
                      {:else if appAccess.enabled}
                        {appAccess.login ? t("ui-app-access-finish-signing-in-below") : t("ui-app-access-waiting-for-the-tailscale-node")}
                      {:else}
                        {t("net-tailscale-off-hint")}
                      {/if}
                    </div>
                  </div>
                </div>
                <div class="head-actions">
                  {#if tailscaleConnected && tailscalePeers.length > 0}
                    <Button variant="ghost" onclick={() => (tailscalePeersOpen = !tailscalePeersOpen)}>
                      {tailscalePeersOpen ? t("net-devices-hide") : t("net-devices-show", { count: tailscalePeerCount })}
                    </Button>
                  {/if}
                  {#if !tailscaleConnected && !appAccess.login}
                    <Button target={tailscaleCustomControl ? "Headscale" : "Tailscale"} onclick={() => openTailscale(true)}>
                      {appAccess.enabled ? t("ui-app-access-retry-login") : t("ui-certificate-set-up")}
                    </Button>
                  {/if}
                  {#if appAccess.enabled}
                    <Button target={tailscaleCustomControl ? "Headscale" : "Tailscale"} onclick={() => openTailscale(false)}>{t("ui-app-access-disconnect")}</Button>
                  {/if}
                </div>
              </div>

              {#if tailscaleConnected && tailscalePeersOpen && tailscalePeers.length > 0}
                <div class="peers-drawer">
                  {#each tailscalePeers as peer (peer.name)}
                    <div class="ts-peer-row">
                      <div class="ts-peer-left">
                        <span class="peer-dot" class:online={peer.online} aria-hidden="true"></span>
                        <div>
                          <div class="ts-peer-name">{peer.name}</div>
                          <div class="remote-sub">
                            {[peer.os, peer.online ? t("ui-shares-online") : peerLastSeen(peer.lastSeen)].filter(Boolean).join(" · ")}
                          </div>
                        </div>
                      </div>
                      <Badge tone={peer.online ? "success" : "neutral"}>{t(peer.online ? "ui-shares-online" : "net-offline")}</Badge>
                    </div>
                  {/each}
                </div>
              {/if}

              <div class="remote-row">
                <div class="remote-left">
                  <Icon name="key-round" size={16} />
                  <div>
                    <div class="remote-title">
                      <span>NetBird</span>
                      <Badge tone={birdOnline ? "success" : bird ? "warning" : "neutral"}>
                        {birdOnline ? t("ui-app-access-connected") : !bird ? t("ui-smart-pool-off") : bird.status === "Connecting" || bird.login ? t("ui-netbird-connecting") : t("ui-netbird-unavailable")}
                      </Badge>
                    </div>
                    <div class="remote-sub">
                      {#if bird?.login}
                        <a href={bird.login} target="_blank" rel="noreferrer">{t("ui-netbird-login")}</a>
                        <span class="mono">{bird.code ?? ""}</span>
                      {:else if bird?.status === "Failed"}
                        {bird.reason === "key" ? t("ui-netbird-error-key") : bird.reason === "login" ? t("ui-netbird-error-login") : bird.reason === "management" ? t("ui-netbird-error-server") : t("ui-netbird-error-client")}
                      {:else if bird}
                        <span class="mono">{bird.ip ?? ""}</span> {controlServerHost(bird.controlUrl)}
                      {:else}
                        {t("ui-netbird-description")}
                      {/if}
                    </div>
                  </div>
                </div>
                <div class="head-actions">
                  {#if birdOnline}
                    <Button variant="ghost" onclick={() => (birdPeers = !birdPeers)}>
                      {birdPeers ? t("net-devices-hide") : t("net-devices-show", { count: bird?.peerCount ?? 0 })}
                    </Button>
                  {/if}
                  {#if bird?.retryable}
                    <Button target="NetBird" onclick={() => openBird(true)}>{t("ui-app-access-retry-login")}</Button>
                  {/if}
                  <Button target="NetBird" onclick={() => openBird()}>{bird ? t("ui-app-access-disconnect") : t("ui-certificate-set-up")}</Button>
                </div>
              </div>
              {#if birdOnline && birdPeers && bird?.peers?.length}
                <div class="peers-drawer">
                  {#each bird.peers as peer}
                    <div class="ts-peer-row">
                      <span class="ts-peer-name">{peer.name}</span>
                      <Badge tone={peer.online ? "success" : "neutral"}>{peer.online ? t("ui-shares-online") : t("net-offline")}</Badge>
                    </div>
                  {/each}
                </div>
              {/if}
            {/if}

            <div class="vpn-divider">
              <Vpn {server} {...vpn} bind:settingsOpen={vpnSettingsOpen} onloaded={(v) => (vpnState = v)} />
            </div>
          </section>
        </div>

        <aside class="side-rail">
          <TrafficCard {stats} load={loadTraffic} />

          <div class="desktop-safe-edit">
            <SafeEditCard
              interfaces={editables}
              bind:selected={selectedNic}
              bind:ip={railIp}
              bind:mtu={railMtu}
              pending={!!net.pending}
              onselect={selectNicByName}
              onapply={triggerRailApply}
            />
          </div>

          <CertificateCard
            status={cert}
            bind:open={certOpen}
            saveCert={saveCertificate}
            onchanged={refreshCertAndAccess}
          />
        </aside>
      </div>
    {/if}
  </div>
</div>

<Dialog bind:open={mobileEditOpen} icon="network" title={t("net-address-title", { name: selectedNic })}>
  <SafeEditCard
    interfaces={editables}
    bind:selected={selectedNic}
    bind:ip={railIp}
    bind:mtu={railMtu}
    pending={!!net?.pending}
    embedded
    onselect={selectNicByName}
    onapply={triggerRailApply}
  />
</Dialog>

<ChangeDialog
  icon="network"
  bind:open={railApplyOpen}
  title={t("net-address-title", { name: selectedNic })}
  reviewTitle={t("net-review-title")}
  confirm={t("net-apply")}
  done={t("net-applied")}
  request={railAddressRequest}
  ondone={refresh}
/>

<ChangeDialog
  icon="network"
  facts={[
    { label: t("net-bond-mode"), value: t(`net-bond-${bondMode === "802.3ad" ? "lacp" : bondMode}`) },
    { label: t("net-bond-members"), value: bondMembers.join(", ") || "–" },
  ]}
  bind:open={bondOpen}
  title={t("net-bond-title", { name: bondName })}
  reviewTitle={t("net-review-title")}
  confirm={t("net-apply")}
  done={t("net-applied")}
  request={() =>
    bondMembers.length >= 2
      ? { operation: "network-change", params: { change: "bond", name: bondName, mode: bondMode, members: bondMembers } }
      : null}
  ondone={refresh}
>
  {#snippet form()}
    <SelectField
      label={t("net-bond-mode")}
      hint={t(`net-bond-${bondMode === "802.3ad" ? "lacp" : bondMode}-hint`)}
      bind:value={bondMode}
      options={["active-backup", "802.3ad", "balance-alb"].map((m) => ({
        value: m,
        label: t(`net-bond-${m === "802.3ad" ? "lacp" : m}`),
      }))}
    />
    <fieldset>
      <legend>{t("net-bond-members")}</legend>
      {#each freeWired as i (i.name)}
        <label class="check">
          <input type="checkbox" checked={bondMembers.includes(i.name)} onchange={() => toggleMember(i.name)} />
          <span class="member"><span>{i.name}</span><span class="muted">{ifaceLine(i)}</span></span>
        </label>
      {/each}
    </fieldset>
    <p class="note">{t("net-revert-note")}</p>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  icon="network"
  facts={[
    { label: t("net-vlan-parent"), value: vlanParent || "–" },
    { label: t("net-vlan-id"), value: String(vlanId ?? "").trim() || "–" },
  ]}
  bind:open={vlanOpen}
  title={t("net-vlan-title")}
  reviewTitle={t("net-review-title")}
  confirm={t("net-apply")}
  done={t("net-applied")}
  request={() => {
    const id = Number(vlanId);
    if (!vlanParent || vlanError) return null;
    return { operation: "network-change", params: { change: "vlan", parent: vlanParent, id, ...toRequest(vlanIp) } };
  }}
  ondone={refresh}
>
  {#snippet form()}
    <div class="pair">
      <SelectField label={t("net-vlan-parent")} bind:value={vlanParent} options={vlanParents.map((i) => ({ value: i.name, label: i.name }))} />
      <TextField label={t("net-vlan-id")} type="number" need={vlanError} bind:value={vlanId} placeholder="20" hint={t("net-vlan-id-hint")} />
    </div>
    <IpFields bind:value={vlanIp} />
  {/snippet}
</ChangeDialog>

<ChangeDialog
  icon="network"
  bind:open={shareOpen}
  title={t("net-share-title-dialog")}
  reviewTitle={t("net-review-title")}
  confirm={t("net-share-confirm")}
  done={t("net-applied")}
  request={() => ({ operation: "network-change", params: { change: "lan-bridge" } })}
  ondone={refresh}
>
  {#snippet form()}
    <p>{t("net-share-explain")}</p>
    <ul class="effects">
      <li>{t("net-share-effect-move")}</li>
      <li>{t("net-share-effect-drop")}</li>
      <li>{t("net-share-effect-vms")}</li>
    </ul>
    <p class="note">{t("net-revert-note")}</p>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  icon="network"
  bind:open={removeOpen}
  title={removing?.name === "enzimos-lan" ? t("net-share-stop-title") : t("net-remove-title", { name: removing?.name ?? "" })}
  reviewTitle={t("net-review-title")}
  confirm={removing?.name === "enzimos-lan" ? t("net-share-stop") : t("net-remove")}
  destructive
  done={t("net-applied")}
  request={() => (removing ? { operation: "network-change", params: { change: "remove", interface: removing.name } } : null)}
  ondone={refresh}
/>

<Dialog submitOnEnter={birdEnable && !bird} bind:open={birdOpen} icon="network" title={birdEnable ? t("ui-netbird-connect") : t("ui-netbird-disconnect")} dismissible={!birdBusy}>
  <div class="dialog-stack">
    {#if birdEnable}
      <TextField label={t("ui-netbird-url")} placeholder="https://api.netbird.io" type="url" autocomplete="off" bind:value={birdControl} />
      <TextField label={t("ui-netbird-key")} hint={t("ui-netbird-hint")} type="password" autocomplete="off" bind:value={birdKey} />
    {:else}
      <p class="dialog-copy">{t("ui-netbird-stop")}</p>
    {/if}
    {#if birdError}<p class="error" role="alert">{birdError}</p>{/if}
  </div>
  {#snippet actions()}
    <Button disabled={birdBusy} onclick={() => (birdOpen = false)}>{t("ui-certificate-cancel")}</Button>
    <Button variant={birdEnable ? "primary" : "destructive"} disabled={birdBusy} invalid={(birdEnable && !!birdControl.trim() && !validateControlUrl(birdControl))} onclick={saveBird}>
      {birdEnable ? t("ui-app-access-enable") : t("ui-app-access-disconnect")}
    </Button>
  {/snippet}
</Dialog>

<Dialog
  bind:open={tailscaleOpen}
  submitOnEnter={tailscaleEnable && !appAccess?.enabled}
  icon="network"
  title={tailscaleEnable ? t("ui-app-access-connect-tailscale") : t("ui-app-access-disconnect-tailscale")}
  dismissible={!tailscaleBusy}
>
  <div class="dialog-stack">
    <p class="dialog-copy">
      {tailscaleEnable
        ? t("ui-app-access-start-the-native-client-and-sign")
        : t("ui-app-access-stop-this-node-and-remove-all")}
    </p>
    {#if tailscaleEnable}
      <Segmented
        label={t("net-control-server")}
        bind:value={controlMode}
        options={[{ value: "default", label: "Tailscale" }, { value: "custom", label: t("net-control-own") }]}
      />
      {#if controlMode === "custom"}
        <TextField
          label={t("net-control-address")}
          placeholder="https://control.example.com:8443"
          bind:value={customControlUrl}
          autocomplete="off"
          hint={t("net-control-hint")}
        />
      {/if}
    {/if}
    {#if tailscaleError}<p class="error" role="alert">{tailscaleError}</p>{/if}
  </div>
  {#snippet actions()}
    <Button disabled={tailscaleBusy} onclick={() => (tailscaleOpen = false)}>{t("ui-certificate-cancel")}</Button>
    <Button
      variant={tailscaleEnable ? "primary" : "destructive"}
      disabled={tailscaleBusy} invalid={(tailscaleEnable && controlMode === "custom" && !normalizedCustomControl)}
      onclick={saveTailscale}
    >
      {tailscaleEnable ? t("ui-app-access-enable") : t("ui-automation-stop")}
    </Button>
  {/snippet}
</Dialog>

<Dialog bind:open={wifiOpen} icon="network" title={t("net-wifi-title")} dismissible={!hardwareBusy && !wifiScanning}>
  <form use:validate={() => !wifiSsid.trim() || wifiPassword.length < 8} onsubmit={(e) => { e.preventDefault(); void connectWifi(); }}>
    {#if wifiAdapters.length > 1}
      <SelectField
        label={t("settings-wifi-adapter")}
        bind:value={wifiDevice}
        options={wifiAdapters.map((a) => ({ value: a.device, label: a.device }))}
      />
    {/if}
    <div class="scan-row">
      <span class="field-caption">{t("net-wifi-nearby")}</span>
      <Button icon="refresh-cw" disabled={wifiScanning || hardwareBusy} onclick={scanWifi}>
        {wifiScanning ? t("net-wifi-scanning") : t("net-wifi-scan")}
      </Button>
    </div>
    {#if wifiNetworks.length > 0}
      <div class="wifi-list" role="group" aria-label={t("net-wifi-nearby")}>
        {#each wifiNetworks as netItem (netItem.ssid)}
          <button
            type="button"
            class="wifi-item"
            class:selected={wifiSsid === netItem.ssid}
            aria-pressed={wifiSsid === netItem.ssid}
            onclick={() => (wifiSsid = netItem.ssid)}
          >
            <span class="wifi-ssid">
              <strong>{netItem.ssid}</strong>
              {#if netItem.connected}<Badge tone="success">{t("net-wifi-connected")}</Badge>{/if}
            </span>
            <span class="wifi-meta">{netItem.signal}% · {netItem.security || t("net-wifi-open")}</span>
          </button>
        {/each}
      </div>
    {/if}
    <TextField label={t("settings-wifi-ssid")} need={!wifiSsid.trim()} bind:value={wifiSsid} autocomplete="off" />
    <TextField label={t("settings-wifi-password")} type="password" autocomplete="new-password" need={wifiPassword.length < 8 && t("form-wifi")} bind:value={wifiPassword} />
    <p class="hint">{t("net-wifi-note")}</p>
    {#if wifiError}<p class="error" role="alert">{wifiError}</p>{/if}
  </form>
  {#snippet actions()}
    <Button disabled={hardwareBusy || wifiScanning} onclick={() => (wifiOpen = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={hardwareBusy} invalid={!wifiSsid.trim() || wifiPassword.length < 8} onclick={connectWifi}>{t("settings-wifi-connect")}</Button>
  {/snippet}
</Dialog>

<Dialog bind:open={wolSendOpen} icon="power" title={t("net-wake-another-machine")} dismissible={!hardwareBusy}>
  <form use:validate={() => !validMac} onsubmit={(e) => { e.preventDefault(); void sendWolPacket(); }}>
    <TextField label={t("net-mac")} placeholder="00:11:22:33:44:55" need={!validMac && t("form-mac")} bind:value={wolMac} autocomplete="off" />
    {#if wolError}<p class="error" role="alert">{wolError}</p>{/if}
  </form>
  {#snippet actions()}
    <Button disabled={hardwareBusy} onclick={() => (wolSendOpen = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={hardwareBusy} invalid={!validMac} onclick={sendWolPacket}>{t("settings-wol-send-button")}</Button>
  {/snippet}
</Dialog>

<RenameWarning bind:this={warning} busy={renaming} confirm={() => doRename(true)} />

<Dialog bind:open={renameOpen} icon={renamed ? "check" : "pencil"} title={renamed ? t("net-renamed-title", { name: renamed.name }) : t("net-rename-title")}>
  {#if renamed}
    <div class="renamed">
      <p>{t("net-renamed-body", { host: renamed.host })}</p>
      <p class="hint">{t("net-renamed-ca")}</p>
      <div class="buttons">
        <Button icon="download" onclick={saveCa}>{t("net-renamed-download")}</Button>
      </div>
    </div>
  {:else}
    <form use:validate={() => !newName.trim()} onsubmit={(e) => { e.preventDefault(); void doRename(); }}>
      <TextField label={t("net-rename-name")} bind:value={newName} hint={t("net-rename-hint")} autocomplete="off" error={renameError} />
      <ul class="effects">
        <li>{t("net-rename-effect-address")}</li>
        <li>{t("net-rename-effect-certificate")}</li>
        <li>{t("net-rename-effect-devices")}</li>
      </ul>
    </form>
  {/if}
  {#snippet actions()}
    {#if renamed}
      <Button onclick={() => (renameOpen = false)}>{t("close")}</Button>
      <Button variant="primary" autofocus onclick={() => (location.href = `https://${renamed!.host}${port}/`)}>
        {t("net-renamed-open", { host: renamed.host })}
      </Button>
    {:else}
      <Button onclick={() => (renameOpen = false)}>{t("cancel")}</Button>
      <Button variant="primary" disabled={renaming} invalid={!newName.trim()} onclick={() => doRename()}>{t("net-rename-confirm")}</Button>
    {/if}
  {/snippet}
</Dialog>

<style>
  .net-scroll {
    container-type: inline-size;
    flex: 1;
    min-height: 0;
    overflow-y: auto;
  }
  .net-page {
    max-width: 1180px;
    padding: var(--enz-space-6) var(--enz-space-10) var(--enz-space-14);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-8);
  }
  .net-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-5);
    flex-wrap: wrap;
  }
  .net-header h1 {
    margin: 0;
    font-size: var(--enz-text-large-title);
    font-weight: var(--enz-weight-bold);
    letter-spacing: -0.02em;
    color: var(--enz-text);
  }
  .header-actions {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
  }
  .host-pill {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-3);
    height: 28px;
    padding: 0 var(--enz-space-5);
    border-radius: var(--enz-shape-button);
    border: 1px solid var(--enz-border);
    background: var(--enz-surface);
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-footnote);
    cursor: pointer;
    transition: background var(--enz-motion-fast) ease, color var(--enz-motion-fast) ease;
  }
  .host-pill:hover {
    background: var(--enz-surface-hover);
    color: var(--enz-text);
  }
  .mobile-only { display: none; }

  .pending {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-6);
    position: sticky;
    top: var(--enz-space-4);
    z-index: 5;
    padding: var(--enz-space-6) var(--enz-space-7);
    border-radius: var(--enz-shape-card);
    border: 1px solid var(--enz-border);
    background: var(--enz-warning-soft);
    color: var(--enz-text);
    box-shadow: var(--enz-elevation-2);
  }
  .pending p { margin: var(--enz-space-2) 0 0; color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
  .buttons { display: flex; gap: var(--enz-space-4); flex: none; }

  .asym {
    display: grid;
    grid-template-columns: minmax(0, 1.55fr) 340px;
    gap: var(--enz-space-8);
    align-items: start;
  }
  .feed {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-7);
    min-width: 0;
  }
  .side-rail {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-7);
    position: sticky;
    top: var(--enz-space-6);
  }

  .verdict {
    background: linear-gradient(135deg, var(--enz-surface) 60%, var(--enz-accent-soft) 165%);
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    padding: var(--enz-space-7) var(--enz-space-8);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-6);
  }
  .verdict-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
  }
  .verdict-title-wrap {
    display: flex;
    align-items: center;
    gap: var(--enz-space-4);
    min-width: 0;
  }
  .status-dot {
    width: 9px;
    height: 9px;
    border-radius: 50%;
    flex: none;
  }
  .status-dot.success { background: var(--enz-tone-success-fg, #1e7e34); }
  .status-dot.warning { background: var(--enz-tone-warning-fg, #b45309); }
  .status-dot.error { background: var(--enz-danger, #d70015); }
  .verdict h2 {
    margin: 0;
    font-size: var(--enz-text-title3);
    font-weight: var(--enz-weight-bold);
    letter-spacing: -0.015em;
    color: var(--enz-text);
  }
  .mobile-title, .mobile-expand, .compact-chips { display: none; }

  .ways {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: var(--enz-space-4);
  }
  .way {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
    padding: var(--enz-space-5) var(--enz-space-6);
    border-radius: var(--enz-radius-md);
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    color: var(--enz-text);
    font: inherit;
    text-align: left;
    cursor: pointer;
    min-width: 0;
    transition: border-color var(--enz-motion-fast) ease, background var(--enz-motion-fast) ease;
  }
  .way:hover {
    border-color: var(--enz-border-strong);
    background: var(--enz-surface-elevated);
  }
  .way-label {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-2);
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
  }
  .way-value {
    font-size: var(--enz-text-monospace);
    color: var(--enz-text);
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .way-detail {
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .feed-card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    overflow: hidden;
  }
  .card-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    padding: var(--enz-space-7) var(--enz-space-8);
    border-bottom: 1px solid var(--enz-border);
  }
  .card-title {
    margin: 0;
    font-size: var(--enz-text-section);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-3);
  }
  .head-actions {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
  }

  .iface-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: var(--enz-space-5);
    padding: var(--enz-space-7) var(--enz-space-8);
  }
  .iface-card {
    padding: var(--enz-space-6);
    border-radius: var(--enz-radius-md);
    background: var(--enz-surface-elevated);
    border: 1px solid var(--enz-border);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-3);
    min-width: 0;
    transition: border-color var(--enz-motion-fast) ease, box-shadow var(--enz-motion-fast) ease;
  }
  .iface-card.selected {
    border-color: var(--enz-accent);
    box-shadow: 0 0 0 1px var(--enz-accent);
  }
  .iface-title-btn {
    border: 0;
    background: transparent;
    padding: 0;
    color: inherit;
    font: inherit;
    cursor: pointer;
    text-align: left;
  }
  .iface-title-btn:hover { color: var(--enz-accent); }
  .iface-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-3);
  }
  .iface-name {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    min-width: 0;
    font-size: var(--enz-text-body);
    color: var(--enz-text);
  }
  .iface-sub {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    overflow-wrap: anywhere;
  }
  .iface-foot {
    display: flex;
    align-items: center;
    gap: var(--enz-space-4);
    flex-wrap: wrap;
  }
  .iface-foot:empty { display: none; }
  .inline-action {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-2);
    border: 0;
    background: transparent;
    padding: 0;
    color: var(--enz-accent-ink-on-soft);
    font: inherit;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
  }
  .inline-action:hover { text-decoration: underline; }
  .inline-action.danger { color: var(--enz-danger); }
  .inline-action:disabled { opacity: 0.5; cursor: default; }

  .bridge-footer {
    border-top: 1px solid var(--enz-border);
    display: flex;
    flex-direction: column;
  }
  .bridge-row, .remote-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-5);
    padding: var(--enz-space-6) var(--enz-space-8);
    border-top: 1px solid var(--enz-border);
    flex-wrap: wrap;
  }
  .bridge-row { flex-wrap: nowrap; }
  .bridge-row:first-child, .remote-row:first-child { border-top: 0; }
  .bridge-left, .remote-left {
    display: flex;
    align-items: center;
    gap: var(--enz-space-5);
    min-width: 0;
  }
  .bridge-left :global(.icon), .remote-left :global(.icon) { color: var(--enz-text-muted); flex: none; }
  .bridge-title, .remote-title {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
  }
  .bridge-sub, .remote-sub {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    margin-top: 2px;
  }
  .vpn-divider {
    border-top: 1px solid var(--enz-border);
  }
  .inline-alert {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    margin: var(--enz-space-5) var(--enz-space-8) 0;
    padding: var(--enz-space-4) var(--enz-space-5);
    border-radius: var(--enz-radius-md);
    background: var(--enz-danger-soft);
    color: var(--enz-tone-error-fg);
    font-size: var(--enz-text-footnote);
  }
  .inline-alert :global(.icon) { flex: none; }
  .peers-drawer {
    border-top: 1px solid var(--enz-border);
    background: var(--enz-surface-elevated);
    padding: var(--enz-space-4) var(--enz-space-8);
    display: flex;
    flex-direction: column;
  }
  .ts-peer-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    padding: var(--enz-space-4) 0;
    border-top: 1px solid var(--enz-border);
  }
  .ts-peer-row:first-child { border-top: 0; }
  .ts-peer-left {
    display: flex;
    align-items: center;
    gap: var(--enz-space-4);
    min-width: 0;
  }
  .peer-dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--enz-border-strong);
    flex: none;
  }
  .peer-dot.online { background: var(--enz-tone-success-fg, #1e7e34); }
  .ts-peer-name {
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
  }
  .dialog-stack, .field-block {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
  }
  .field-caption {
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-medium);
    color: var(--enz-text-muted);
  }
  .scan-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
  }
  .wifi-list {
    display: flex;
    flex-direction: column;
    max-height: 180px;
    overflow-y: auto;
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-radius-md);
    background: var(--enz-surface-elevated);
  }
  .wifi-item {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    padding: var(--enz-space-4) var(--enz-space-5);
    border: 0;
    border-top: 1px solid var(--enz-border);
    background: transparent;
    color: var(--enz-text);
    font: inherit;
    font-size: var(--enz-text-footnote);
    text-align: left;
    cursor: pointer;
  }
  .wifi-item:first-child { border-top: 0; }
  .wifi-item:hover { background: var(--enz-surface-hover); }
  .wifi-item.selected { background: var(--enz-accent-soft); }
  .wifi-ssid {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-3);
    min-width: 0;
  }
  .wifi-meta {
    color: var(--enz-text-muted);
    font-size: var(--enz-text-label);
    white-space: nowrap;
  }

  .mono { font-family: var(--enz-font-mono); font-size: var(--enz-text-monospace); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
  .pair { display: grid; grid-template-columns: 1fr 1fr; gap: var(--enz-space-5); align-items: start; }
  .hint, .note { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .dialog-copy { margin: 0; color: var(--enz-text-muted); }
  .error { margin: 0; color: var(--enz-error); }
  fieldset { display: flex; flex-direction: column; gap: var(--enz-space-3); margin: 0; padding: 0; border: 0; }
  legend { margin-bottom: var(--enz-space-2); padding: 0; font-weight: var(--enz-weight-semibold); color: var(--enz-text); }
  .check { display: flex; align-items: flex-start; gap: var(--enz-space-4); cursor: pointer; }
  .check input { margin-top: 3px; }
  .member { display: flex; flex-direction: column; gap: var(--enz-space-1); }
  .line :global(.select) { flex: none; }
  .muted { color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  form, .renamed { display: flex; flex-direction: column; gap: var(--enz-space-5); }
  .renamed p { margin: 0; }
  .effects { margin: 0; padding-left: var(--enz-space-7); color: var(--enz-text-muted); font-size: var(--enz-text-label); }

  @container (max-width: 760px) {
    .asym { grid-template-columns: minmax(0, 1fr); }
    .side-rail { position: static; }
  }

  @media (max-width: 720px) {
    .net-page {
      padding: var(--enz-space-4) var(--enz-space-6) var(--enz-space-12);
      gap: var(--enz-space-6);
    }
    .net-header h1 { font-size: 20px; }
    .host-pill { display: none; }
    .mobile-only { display: inline-flex; }
    .desktop-safe-edit { display: none; }

    .verdict {
      padding: var(--enz-space-5) var(--enz-space-6);
      gap: var(--enz-space-4);
    }
    .desktop-title { display: none; }
    .mobile-title {
      display: block;
      font-size: var(--enz-text-section);
      font-weight: var(--enz-weight-semibold);
    }
    .mobile-expand {
      display: inline-flex;
      align-items: center;
      justify-content: center;
      width: 28px;
      height: 28px;
      border-radius: var(--enz-shape-button);
      border: 0;
      background: transparent;
      color: var(--enz-text-muted);
      cursor: pointer;
      flex: none;
    }
    .compact-chips {
      display: flex;
      align-items: center;
      gap: var(--enz-space-3);
      flex-wrap: wrap;
    }
    .compact-chips.hidden { display: none; }
    .chip {
      display: inline-flex;
      align-items: center;
      gap: var(--enz-space-2);
      height: 24px;
      padding: 0 var(--enz-space-4);
      border-radius: var(--enz-shape-badge);
      border: 1px solid var(--enz-border);
      background: var(--enz-surface);
      color: var(--enz-text-muted);
      font: inherit;
      font-size: var(--enz-text-label);
      font-weight: var(--enz-weight-medium);
      cursor: pointer;
    }
    .chip.active {
      color: var(--enz-text);
      border-color: var(--enz-border-strong);
    }
    .ways {
      display: none;
      grid-template-columns: 1fr;
    }
    .ways.mobile-shown { display: grid; }

    .card-head { padding: var(--enz-space-6) var(--enz-space-7); }
    .iface-grid {
      grid-template-columns: 1fr;
      padding: var(--enz-space-6) var(--enz-space-7);
    }
    .bridge-row, .remote-row {
      padding: var(--enz-space-6) var(--enz-space-7);
    }
    .pending {
      flex-direction: column;
      align-items: flex-start;
    }
  }
  @media (max-width: 720px), (pointer: coarse) {
    .inline-action,
    .iface-title-btn {
      min-height: 44px;
      display: inline-flex;
      align-items: center;
    }
    .iface-title-btn { margin-block: calc(-1 * var(--enz-space-4)); }
    .iface-foot { margin-block: calc(-1 * var(--enz-space-4)); }
  }
</style>
