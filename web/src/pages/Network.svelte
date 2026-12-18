<script lang="ts">
  // The server's network: its name, each interface's addresses, bonds and
  // VLANs, sharing the wired connection with VMs and apps, and remote
  // access. A change waits for this page to keep it and undoes itself
  // otherwise, so a wrong address can't lock anyone out.
  import { onMount } from "svelte";
  import { api, type NetInterface, type NetworkOverview, type VpnOverview, type VpnPeerAdded } from "../lib/api/client";
  import { describe } from "../lib/errors";
  import { t } from "../lib/i18n";
  import IpFields, { fromProfile, toRequest, type IpForm } from "../lib/network/IpFields.svelte";
  import Vpn from "../lib/network/Vpn.svelte";
  import ChangeDialog from "../lib/storage/ChangeDialog.svelte";
  import { Badge, Button, Dialog, PageHeader, Row, Section, Select, Switch, TextField, showToast } from "../lib/ui";

  let {
    load = api.network,
    keep = api.keepNetwork,
    undo = api.undoNetwork,
    rename = api.rename,
    server = "",
    onnavigate,
    vpn = {},
    preview,
  }: {
    load?: () => Promise<NetworkOverview>;
    keep?: typeof api.keepNetwork;
    undo?: typeof api.undoNetwork;
    rename?: typeof api.rename;
    server?: string;
    onnavigate?: (page: string) => void;
    /** The VPN section's loaders (demo data). */
    vpn?: { load?: () => Promise<VpnOverview>; addPeer?: typeof api.addVpnPeer; preview?: { settings?: boolean; added?: VpnPeerAdded } };
    /** Opens a dialog at once (demo). */
    preview?: "address" | "bond" | "rename" | "renamed" | "share";
  } = $props();

  let net = $state<NetworkOverview | null>(null);
  let error = $state("");
  // Set while the server doesn't answer during a change.
  let unreachable = $state(false);
  let now = $state(0);
  let deadline = $state(0);

  let retry = $state(0);
  let attempt = $state(0);
  let sequence = 0;
  async function refresh() {
    const current = ++sequence;
    try {
      const result = await load();
      if (current !== sequence) return;
      net = result;
      retry = 0;
      now = performance.now();
      deadline = now + (net.pending?.remaining ?? 0) * 1000;
      unreachable = false;
      error = "";
    } catch (e) {
      if (current !== sequence) return;
      attempt++;
      unreachable = true;
      retry = Math.min(8000, retry ? retry * 2 : 500);
      error = describe(e);
    }
  }
  onMount(() => {
    void refresh();
    return () => { sequence++; };
  });
  // While a change waits, follow it every two seconds.
  $effect(() => {
    if (!net?.pending && !unreachable) return;
    void attempt;
    const timer = setTimeout(refresh, retry || 2000);
    const clockTimer = setInterval(() => { now = performance.now(); }, 1000);
    return () => { clearTimeout(timer); clearInterval(clockTimer); };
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
      refresh();
    }
  }

  const kindLabel = (i: NetInterface) => t(`net-kind-${i.kind}`);
  function subtitle(i: NetInterface): string {
    if (i.portOf) return t("net-port-of", { name: i.portOf });
    const parts: string[] = [t(`net-state-${i.state.split(" ")[0]}`, {}) || i.state];
    if (i.speedMbps) parts.push(i.speedMbps >= 1000 ? t("net-gbps", { n: i.speedMbps / 1000 }) : t("net-mbps", { n: i.speedMbps }));
    const v4 = i.addresses.filter((a) => !a.includes(":"));
    if (v4.length) parts.push(v4.join(", "));
    if (i.profile) parts.push(i.profile.ipv4Method === "manual" ? t("net-fixed") : t("net-auto"));
    if (i.vlan?.id) parts.push(t("net-vlan-on", { id: i.vlan.id, parent: i.vlan.parent ?? "" }));
    if (i.ports.length) parts.push(t("net-ports", { ports: i.ports.join(", ") }));
    return parts.join(" · ");
  }
  const shown = $derived((net?.interfaces ?? []).filter((i) => i.kind !== "wireguard"));
  const freeWired = $derived(shown.filter((i) => i.kind === "ethernet" && !i.portOf));
  const lanBridge = $derived(shown.find((i) => i.name === "enzimos-lan") ?? null);

  // Address settings of one interface.
  // svelte-ignore state_referenced_locally
  let addressOpen = $state(false);
  let editing = $state<NetInterface | null>(null);
  let ip = $state<IpForm>(fromProfile(null));
  let mtu = $state("");
  function editAddress(i: NetInterface) {
    editing = i;
    ip = fromProfile(i.profile, i.addresses);
    mtu = i.mtu && i.mtu !== 1500 ? String(i.mtu) : "";
    addressOpen = true;
  }
  const canMtu = $derived(editing?.kind === "ethernet" || editing?.kind === "bond");
  function addressRequest() {
    if (!editing) return null;
    if (ip.v4 === "manual" && !ip.address.includes("/")) return null;
    const params: Record<string, unknown> = { change: "address", interface: editing.name, ...toRequest(ip) };
    if (canMtu) params.mtu = mtu.trim() ? Number(mtu) : 0;
    return { operation: "network-change", params };
  }

  // A bond of two or more wired interfaces.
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
  const toggleMember = (name: string) => (bondMembers = bondMembers.includes(name) ? bondMembers.filter((m) => m !== name) : [...bondMembers, name]);

  // A VLAN on a wired interface, bond or bridge.
  let vlanOpen = $state(false);
  let vlanParent = $state("");
  let vlanId = $state("");
  let vlanIp = $state<IpForm>(fromProfile(null));
  const vlanParents = $derived(shown.filter((i) => ["ethernet", "bond", "bridge"].includes(i.kind) && !i.portOf));
  function startVlan() {
    vlanParent = vlanParents.find((i) => i.primary)?.name ?? vlanParents[0]?.name ?? "";
    vlanId = "";
    vlanIp = fromProfile(null);
    vlanOpen = true;
  }

  // Sharing the wired connection, and removing what this server made.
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

  // Renaming.
  // svelte-ignore state_referenced_locally
  let renameOpen = $state(preview === "rename" || preview === "renamed");
  let newName = $state("");
  let renameError = $state("");
  let renaming = $state(false);
  // svelte-ignore state_referenced_locally
  let renamed = $state<{ name: string; host: string; caPem: string } | null>(preview === "renamed" ? { name: "attic", host: "attic.local", caPem: "" } : null);
  async function doRename() {
    renaming = true;
    renameError = "";
    try {
      renamed = await rename(newName.trim().toLowerCase());
    } catch (e) {
      renameError = describe(e);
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
  const port = location.port && location.port !== "443" ? `:${location.port}` : "";

  $effect(() => {
    if (!net) return;
    if (preview === "address" && !addressOpen && !editing) editAddress(shown.find((i) => i.primary) ?? shown[0]);
    if (preview === "bond" && !bondOpen && !bondMembers.length) startBond();
    if (preview === "share" && !shareOpen && !shareShown) ((shareShown = true), (shareOpen = true));
  });
</script>

<PageHeader title={t("net-title")} description={t("net-description")} />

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

{#if error}
  <Section><Row icon="triangle-alert" title={t("net-unavailable")} subtitle={error} /></Section>
{:else if net}
  <Section title={t("net-name-title")}>
    <Row icon="server" title={net.hostname} subtitle={t("net-name-hint", { host: `${net.hostname}.local` })}>
      {#snippet trailing()}<Button onclick={() => ((newName = ""), (renamed = null), (renameError = ""), (renameOpen = true))}>{t("net-rename")}</Button>{/snippet}
    </Row>
  </Section>

  <Section title={t("net-interfaces")} description={t("net-interfaces-hint")}>
    {#snippet actions()}
      {#if freeWired.length >= 2}<Button icon="plus" onclick={startBond}>{t("net-bond-add")}</Button>{/if}
      {#if vlanParents.length}<Button icon="plus" onclick={startVlan}>{t("net-vlan-add")}</Button>{/if}
    {/snippet}
    {#each shown as i (i.name)}
      <Row icon={i.kind === "wifi" ? "network" : "network"} title={`${i.name} · ${kindLabel(i)}`} subtitle={subtitle(i)} detail={i.addresses.filter((a) => a.includes(":") && !a.startsWith("fe80")).join(", ") || undefined}>
        {#snippet trailing()}
          {#if i.primary}<Badge tone="accent">{t("net-primary")}</Badge>{/if}
          {#if i.managed && !i.portOf && i.name !== "enzimos-lan" && !shown.some(child => child.vlan?.parent === i.name)}<Button onclick={() => ((removing = i), (removeOpen = true))}>{t("net-remove")}</Button>{/if}
          {#if !i.portOf && i.profile}<Button onclick={() => editAddress(i)}>{t("net-settings")}</Button>{/if}
        {/snippet}
      </Row>
    {/each}
  </Section>

  <Section title={t("net-share-title")} description={t("net-share-description")}>
    <Row icon="share-2" title={t("net-share")} subtitle={lanBridge ? t("net-share-on", { name: "enzimos-lan", port: lanBridge.ports.join(", ") }) : t("net-share-off")}>
      {#snippet trailing()}{#key lanBridge}<Switch size="row" label={t("net-share")} checked={!!lanBridge} onchange={toggleSharing} disabled={!!net?.pending} />{/key}{/snippet}
    </Row>
  </Section>

  <Vpn {server} {...vpn} />

  <Section title={t("net-tailscale-title")}>
    <Row icon="key-round" title="Tailscale" subtitle={t("net-tailscale-hint")}>
      {#snippet trailing()}<Button onclick={() => onnavigate?.("apps")}>{t("net-tailscale-open")}</Button>{/snippet}
    </Row>
  </Section>
{/if}

<ChangeDialog
  bind:open={addressOpen}
  title={t("net-address-title", { name: editing?.name ?? "" })}
  reviewTitle={t("net-review-title")}
  confirm={t("net-apply")}
  done={t("net-applied")}
  request={addressRequest}
  ondone={refresh}
>
  {#snippet form()}
    <IpFields bind:value={ip} />
    {#if canMtu}
      <details class="advanced" open={!!mtu}>
        <summary>{t("net-advanced")}</summary>
        <TextField label={t("net-mtu")} type="number" bind:value={mtu} placeholder="1500" hint={t("net-mtu-hint")} />
      </details>
    {/if}
    <p class="note">{t("net-revert-note")}</p>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  bind:open={bondOpen}
  title={t("net-bond-title", { name: bondName })}
  reviewTitle={t("net-review-title")}
  confirm={t("net-apply")}
  done={t("net-applied")}
  request={() => (bondMembers.length >= 2 ? { operation: "network-change", params: { change: "bond", name: bondName, mode: bondMode, members: bondMembers } } : null)}
  ondone={refresh}
>
  {#snippet form()}
    <div class="line">
      <span>{t("net-bond-mode")}</span>
      <Select label={t("net-bond-mode")} bind:value={bondMode} options={["active-backup", "802.3ad", "balance-alb"].map((m) => ({ value: m, label: t(`net-bond-${m === "802.3ad" ? "lacp" : m}`) }))} />
    </div>
    <p class="hint">{t(`net-bond-${bondMode === "802.3ad" ? "lacp" : bondMode}-hint`)}</p>
    <fieldset>
      <legend>{t("net-bond-members")}</legend>
      {#each freeWired as i (i.name)}
        <label class="check"><input type="checkbox" checked={bondMembers.includes(i.name)} onchange={() => toggleMember(i.name)} /><span class="member"><span>{i.name}</span><span class="muted">{subtitle(i)}</span></span></label>
      {/each}
    </fieldset>
    <p class="note">{t("net-revert-note")}</p>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  bind:open={vlanOpen}
  title={t("net-vlan-title")}
  reviewTitle={t("net-review-title")}
  confirm={t("net-apply")}
  done={t("net-applied")}
  request={() => {
    const id = Number(vlanId);
    if (!vlanParent || !(id >= 1 && id <= 4094)) return null;
    return { operation: "network-change", params: { change: "vlan", parent: vlanParent, id, ...toRequest(vlanIp) } };
  }}
  ondone={refresh}
>
  {#snippet form()}
    <div class="pair">
      <div class="line"><span>{t("net-vlan-parent")}</span><Select label={t("net-vlan-parent")} bind:value={vlanParent} options={vlanParents.map((i) => ({ value: i.name, label: i.name }))} /></div>
      <TextField label={t("net-vlan-id")} type="number" bind:value={vlanId} placeholder="20" hint={t("net-vlan-id-hint")} />
    </div>
    <IpFields bind:value={vlanIp} />
  {/snippet}
</ChangeDialog>

<ChangeDialog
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
  bind:open={removeOpen}
  title={removing?.name === "enzimos-lan" ? t("net-share-stop-title") : t("net-remove-title", { name: removing?.name ?? "" })}
  reviewTitle={t("net-review-title")}
  confirm={removing?.name === "enzimos-lan" ? t("net-share-stop") : t("net-remove")}
  destructive
  done={t("net-applied")}
  request={() => (removing ? { operation: "network-change", params: { change: "remove", interface: removing.name } } : null)}
  ondone={refresh}
/>

<Dialog bind:open={renameOpen} title={renamed ? t("net-renamed-title", { name: renamed.name }) : t("net-rename-title")}>
  {#if renamed}
    <div class="renamed">
      <p>{t("net-renamed-body", { host: renamed.host })}</p>
      <p class="hint">{t("net-renamed-ca")}</p>
      <div class="buttons">
        <Button icon="download" onclick={saveCa}>{t("net-renamed-download")}</Button>
      </div>
    </div>
  {:else}
    <form onsubmit={(e) => { e.preventDefault(); doRename(); }}>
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
      <Button variant="primary" autofocus onclick={() => (location.href = `https://${renamed!.host}${port}/`)}>{t("net-renamed-open", { host: renamed.host })}</Button>
    {:else}
      <Button onclick={() => (renameOpen = false)}>{t("cancel")}</Button>
      <Button variant="primary" disabled={renaming || !newName.trim()} onclick={doRename}>{t("net-rename-confirm")}</Button>
    {/if}
  {/snippet}
</Dialog>

<style>
  .pending {
    display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6);
    position: sticky; top: var(--enz-space-4); z-index: 1;
    padding: var(--enz-space-6) var(--enz-space-7);
    border-radius: var(--enz-shape-row); background: var(--enz-warning-soft); color: var(--enz-text);
  }
  .pending p { margin: var(--enz-space-2) 0 0; color: var(--enz-text-muted); }
  .buttons { display: flex; gap: var(--enz-space-4); flex: none; }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
  .pair { display: grid; grid-template-columns: 1fr 1fr; gap: var(--enz-space-5); align-items: end; }
  .hint, .note { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  fieldset { display: flex; flex-direction: column; gap: var(--enz-space-3); margin: 0; padding: 0; border: 0; }
  legend { margin-bottom: var(--enz-space-2); padding: 0; font-weight: var(--enz-weight-semibold); color: var(--enz-text); }
  .check { display: flex; align-items: flex-start; gap: var(--enz-space-4); cursor: pointer; }
  .check input { margin-top: 3px; }
  .member { display: flex; flex-direction: column; gap: var(--enz-space-1); }
  .line :global(.select) { flex: none; }
  .advanced summary { cursor: pointer; color: var(--enz-text-muted); font-size: var(--enz-text-label); margin-bottom: var(--enz-space-4); }
  .muted { color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  form, .renamed { display: flex; flex-direction: column; gap: var(--enz-space-5); }
  .renamed p { margin: 0; }
  .effects { margin: 0; padding-left: var(--enz-space-7); color: var(--enz-text-muted); font-size: var(--enz-text-label); }
</style>
