<script lang="ts">
  // The WireGuard VPN: on or off, the address phones dial, whether peers
  // reach the home network, and the peers. A phone's configuration and QR
  // code are shown once: the server keeps no private keys.
  import { onMount } from "svelte";
  import { api, type VpnOverview, type VpnPeer, type VpnPeerAdded } from "../api/client";
  import { describe } from "../errors";
  import { bytes, relativeTime } from "../format";
  import { t } from "../i18n";
  import ChangeDialog from "../storage/ChangeDialog.svelte";
  import { Badge, Button, Dialog, Icon, Row, Section, Switch, TextField } from "../ui";

  let {
    load = api.vpn,
    addPeer = api.addVpnPeer,
    server = "",
    preview,
  }: {
    load?: () => Promise<VpnOverview>;
    addPeer?: typeof api.addVpnPeer;
    server?: string;
    /** Opens a dialog at once (demo). */
    preview?: { settings?: boolean; added?: VpnPeerAdded };
  } = $props();

  let vpn = $state<VpnOverview | null>(null);
  let error = $state("");
  const refresh = () => load().then((v) => (vpn = v)).catch((e) => (error = describe(e)));
  onMount(refresh);

  // Settings, reviewed like other changes.
  // svelte-ignore state_referenced_locally
  let settingsOpen = $state(preview?.settings ?? false);
  let enabled = $state(true);
  let endpoint = $state("");
  let port = $state("51820");
  let lanAccess = $state(false);
  function editSettings() {
    enabled = true;
    endpoint = vpn?.endpoint ?? "";
    port = String(vpn?.port ?? 51820);
    lanAccess = vpn?.lanAccess ?? false;
    settingsOpen = true;
  }
  $effect(() => {
    if (preview?.settings && vpn && !endpoint) {
      endpoint = vpn.endpoint;
      lanAccess = vpn.lanAccess;
    }
  });

  // Adding a phone or laptop.
  // svelte-ignore state_referenced_locally
  let addOpen = $state(!!preview?.added);
  let peerName = $state("");
  // svelte-ignore state_referenced_locally
  let added = $state<VpnPeerAdded | null>(preview?.added ?? null);
  let adding = $state(false);
  let addError = $state("");
  function startAdd() {
    peerName = "";
    added = null;
    addError = "";
    addOpen = true;
  }
  async function add() {
    adding = true;
    addError = "";
    try {
      added = await addPeer(peerName.trim());
      refresh();
    } catch (e) {
      addError = describe(e);
    } finally {
      adding = false;
    }
  }
  function saveConfig() {
    if (!added) return;
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([added.config], { type: "text/plain" }));
    a.download = `${server || "server"}-${added.peer.name.replace(/[^A-Za-z0-9-]+/g, "-").toLowerCase()}.conf`;
    a.click();
    URL.revokeObjectURL(a.href);
  }

  let removing = $state<VpnPeer | null>(null);
  let removeOpen = $state(false);

  function peerLine(p: VpnPeer): string {
    const seen = p.latestHandshake ? t("vpn-peer-seen", { when: relativeTime(p.latestHandshake) }) : t("vpn-peer-never");
    const traffic = p.received || p.sent ? ` · ↓ ${bytes(p.received ?? 0)} ↑ ${bytes(p.sent ?? 0)}` : "";
    return `${p.address} · ${seen}${traffic}`;
  }
</script>

<Section title={t("vpn-title")} description={t("vpn-description")}>
  {#snippet actions()}{#if vpn?.enabled}<Button icon="plus" onclick={startAdd}>{t("vpn-add")}</Button>{/if}{/snippet}
  {#if error}
    <Row icon="triangle-alert" title={t("vpn-unavailable")} subtitle={error} />
  {:else if vpn && !vpn.enabled}
    <Row icon="shield" title={t("vpn-off")} subtitle={t("vpn-off-hint")}>
      {#snippet trailing()}<Button onclick={editSettings}>{t("vpn-set-up")}</Button>{/snippet}
    </Row>
  {:else if vpn}
    <Row
      icon="shield-check"
      title={t("vpn-on", { endpoint: `${vpn.endpoint}:${vpn.port}` })}
      subtitle={vpn.lanAccess ? t("vpn-reach-lan", { networks: vpn.lanSubnets.join(", ") || "–" }) : t("vpn-reach-server")}
    >
      {#snippet trailing()}
        {#if !vpn!.running}<Badge tone="error">{t("vpn-not-running")}</Badge>{/if}
        <Button onclick={editSettings}>{t("vpn-change")}</Button>
      {/snippet}
    </Row>
    <Row icon="info" title={t("vpn-router")} subtitle={t("vpn-router-hint", { port: String(vpn.port) })} />
    {#if vpn.peers.length}<p class="subhead">{t("vpn-peers")}</p>{/if}
    {#each vpn.peers as peer (peer.id)}
      <Row icon={peer.device ? "laptop" : "smartphone"} title={peer.name} subtitle={peerLine(peer)}>
        {#snippet trailing()}
          {#if peer.device}<Badge>{t("vpn-peer-paired")}</Badge>{/if}
          <Button onclick={() => ((removing = peer), (removeOpen = true))}>{t("vpn-peer-remove-button")}</Button>
        {/snippet}
      </Row>
    {:else}
      <Row icon="smartphone" title={t("vpn-no-peers")} subtitle={t("vpn-no-peers-hint")} />
    {/each}
  {/if}
</Section>

<ChangeDialog
  bind:open={settingsOpen}
  title={t("vpn-settings-title")}
  confirm={t("vpn-settings-save")}
  done={t("vpn-settings-saved")}
  request={() => (enabled && !endpoint.trim() ? null : { operation: "vpn-set", params: { enabled, endpoint: endpoint.trim(), port: Number(port) || 51820, lanAccess } })}
  ondone={refresh}
>
  {#snippet form()}
    <div class="line"><span>{t("vpn-enabled")}</span><Switch label={t("vpn-enabled")} bind:checked={enabled} /></div>
    {#if enabled}
      <TextField label={t("vpn-endpoint")} bind:value={endpoint} placeholder="home.example.net" hint={t("vpn-endpoint-hint")} autocomplete="off" />
      <TextField label={t("vpn-port")} type="number" bind:value={port} hint={t("vpn-port-hint")} />
      <div class="line">
        <span>{t("vpn-lan")}<small>{t("vpn-lan-hint")}</small></span>
        <Switch label={t("vpn-lan")} bind:checked={lanAccess} />
      </div>
    {/if}
  {/snippet}
</ChangeDialog>

<ChangeDialog
  bind:open={removeOpen}
  title={t("vpn-peer-remove-title", { name: removing?.name ?? "" })}
  confirm={t("vpn-peer-remove")}
  destructive
  done={t("vpn-peer-removed", { name: removing?.name ?? "" })}
  request={() => (removing ? { operation: "vpn-peer-remove", params: { id: removing.id } } : null)}
  ondone={refresh}
/>

<Dialog bind:open={addOpen} title={added ? t("vpn-added-title", { name: added.peer.name }) : t("vpn-add")} wide={!!added}>
  {#if added}
    <div class="added">
      <div class="qr" aria-label={t("vpn-qr")}>{@html added.qrSvg}</div>
      <div class="steps">
        <p>{t("vpn-added-scan")}</p>
        <p class="note warning"><Icon name="triangle-alert" size={16} /><span>{t("vpn-added-once")}</span></p>
        <Button icon="download" onclick={saveConfig}>{t("vpn-added-download")}</Button>
      </div>
    </div>
  {:else}
    <form onsubmit={(e) => { e.preventDefault(); add(); }}>
      <TextField label={t("vpn-peer-name")} bind:value={peerName} placeholder={t("vpn-peer-name-placeholder")} autocomplete="off" />
      <p class="hint">{t("vpn-add-hint")}</p>
      {#if addError}<p class="error" role="alert">{addError}</p>{/if}
    </form>
  {/if}
  {#snippet actions()}
    {#if added}
      <Button variant="primary" autofocus onclick={() => (addOpen = false)}>{t("vpn-added-done")}</Button>
    {:else}
      <Button onclick={() => (addOpen = false)}>{t("cancel")}</Button>
      <Button variant="primary" disabled={adding || !peerName.trim()} onclick={add}>{t("vpn-add-create")}</Button>
    {/if}
  {/snippet}
</Dialog>

<style>
  .subhead { margin: var(--enz-space-4) 0 var(--enz-space-1); padding: 0 var(--enz-space-5); font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
  .line span { display: flex; flex-direction: column; gap: var(--enz-space-1); }
  .line small, .hint { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  form { display: flex; flex-direction: column; gap: var(--enz-space-5); }
  .added { display: grid; grid-template-columns: 240px 1fr; gap: var(--enz-space-8); align-items: center; }
  .qr { width: 240px; height: 240px; padding: 8px; box-sizing: border-box; border-radius: var(--enz-shape-row); overflow: hidden; background: #fff; }
  .qr :global(svg) { display: block; width: 100%; height: 100%; }
  .steps { display: flex; flex-direction: column; align-items: flex-start; gap: var(--enz-space-4); }
  .steps p { margin: 0; }
  .note { display: flex; gap: var(--enz-space-3); align-items: flex-start; color: var(--enz-text); }
  .note :global(.icon) { flex: none; margin-top: 2px; color: var(--enz-tone-warning-fg); }
  .error { margin: 0; color: var(--enz-error); }
</style>
