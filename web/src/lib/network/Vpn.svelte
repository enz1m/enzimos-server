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
  import { Badge, Button, Dialog, Icon, Switch, TextField } from "../ui";

  let {
    load = api.vpn,
    addPeer = api.addVpnPeer,
    server = "",
    preview,
    settingsOpen = $bindable(preview?.settings ?? false),
    onloaded,
  }: {
    load?: () => Promise<VpnOverview>;
    addPeer?: typeof api.addVpnPeer;
    server?: string;
    /** Opens a dialog at once (demo). */
    preview?: { settings?: boolean; added?: VpnPeerAdded };
    settingsOpen?: boolean;
    onloaded?: (vpn: VpnOverview) => void;
  } = $props();

  let vpn = $state<VpnOverview | null>(null);
  let error = $state("");
  let peersOpen = $state(false);
  const refresh = () =>
    load()
      .then((v) => {
        vpn = v;
        error = "";
        onloaded?.(v);
      })
      .catch((e) => (error = describe(e)));
  onMount(() => {
    void refresh();
  });

  // Settings, reviewed like other changes.
  let enabled = $state(true);
  let endpoint = $state("");
  let port = $state("51820");
  let lanAccess = $state(false);
  let wasSettingsOpen = false;
  function hydrateSettings() {
    enabled = true;
    endpoint = vpn?.endpoint ?? "";
    port = String(vpn?.port ?? 51820);
    lanAccess = vpn?.lanAccess ?? false;
  }
  function editSettings() {
    hydrateSettings();
    settingsOpen = true;
  }
  $effect(() => {
    if (settingsOpen && !wasSettingsOpen && vpn) {
      hydrateSettings();
    }
    wasSettingsOpen = settingsOpen;
  });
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

<div class="vpn-block">
  {#if error}
    <div class="vpn-row">
      <div class="vpn-left">
        <Icon name="triangle-alert" size={16} />
        <div>
          <div class="vpn-title">{t("vpn-unavailable")}</div>
          <div class="vpn-sub">{error}</div>
        </div>
      </div>
    </div>
  {:else if vpn && !vpn.enabled}
    <div class="vpn-row">
      <div class="vpn-left">
        <Icon name="shield" size={16} />
        <div>
          <div class="vpn-title">WireGuard VPN</div>
          <div class="vpn-sub">Off</div>
        </div>
      </div>
      <div class="vpn-actions">
        <Button onclick={editSettings}>{t("vpn-set-up")}</Button>
      </div>
    </div>
  {:else if vpn}
    <div class="vpn-row">
      <div class="vpn-left">
        <Icon name="shield-check" size={16} />
        <div>
          <div class="vpn-title">
            <span>WireGuard VPN</span>
            {#if !vpn.running}
              <Badge tone="error">{t("vpn-not-running")}</Badge>
            {:else}
              <Badge tone="success">Active</Badge>
            {/if}
          </div>
          <div class="vpn-sub">
            <span class="mono">{vpn.endpoint}:{vpn.port}</span>
            · {vpn.peers.length} {vpn.peers.length === 1 ? "device" : "devices"}
          </div>
        </div>
      </div>
      <div class="vpn-actions">
        <Button variant="ghost" onclick={() => (peersOpen = !peersOpen)}>
          {peersOpen ? "Hide devices" : `Devices (${vpn.peers.length})`}
        </Button>
        <Button icon="plus" onclick={startAdd}>{t("vpn-add")}</Button>
        <Button onclick={editSettings}>{t("vpn-change")}</Button>
      </div>
    </div>

    {#if peersOpen}
      <div class="peers-panel">
        <div class="router-hint">
          <Icon name="info" size={14} />
          <span>{t("vpn-router-hint", { port: String(vpn.port) })}</span>
        </div>
        {#each vpn.peers as peer (peer.id)}
          <div class="peer-row">
            <div class="vpn-left">
              <Icon name={peer.device ? "laptop" : "smartphone"} size={15} />
              <div>
                <div class="peer-name">
                  <span>{peer.name}</span>
                  {#if peer.device}<Badge>{t("vpn-peer-paired")}</Badge>{/if}
                </div>
                <div class="vpn-sub">{peerLine(peer)}</div>
              </div>
            </div>
            <Button onclick={() => ((removing = peer), (removeOpen = true))}>{t("vpn-peer-remove-button")}</Button>
          </div>
        {:else}
          <div class="peer-empty">{t("vpn-no-peers")}</div>
        {/each}
      </div>
    {/if}
  {/if}
</div>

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
  icon="smartphone"
  bind:open={removeOpen}
  title={t("vpn-peer-remove-title", { name: removing?.name ?? "" })}
  confirm={t("vpn-peer-remove")}
  destructive
  done={t("vpn-peer-removed", { name: removing?.name ?? "" })}
  request={() => (removing ? { operation: "vpn-peer-remove", params: { id: removing.id } } : null)}
  ondone={refresh}
/>

<Dialog bind:open={addOpen} title={added ? t("vpn-added-title", { name: added.peer.name }) : t("vpn-add")} wide={!!added} dismissible={!added}>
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
  .vpn-block {
    display: flex;
    flex-direction: column;
  }
  .vpn-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-5);
    padding: var(--enz-space-6) var(--enz-space-8);
    flex-wrap: wrap;
  }
  .vpn-left {
    display: flex;
    align-items: center;
    gap: var(--enz-space-5);
    min-width: 0;
  }
  .vpn-left :global(.icon) { color: var(--enz-text-muted); flex: none; }
  .vpn-title, .peer-name {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
  }
  .vpn-sub {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    margin-top: 2px;
  }
  .mono { font-family: var(--enz-font-mono); font-size: var(--enz-text-monospace); }
  .vpn-actions {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
  }
  .peers-panel {
    border-top: 1px solid var(--enz-border);
    background: var(--enz-surface-elevated);
    padding: var(--enz-space-5) var(--enz-space-8);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
  }
  .router-hint {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
  }
  .peer-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    padding-top: var(--enz-space-4);
    border-top: 1px solid var(--enz-border);
  }
  .peer-empty {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }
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
  @media (max-width: 720px) {
    .vpn-row { padding: var(--enz-space-6) var(--enz-space-7); }
    .peers-panel { padding: var(--enz-space-5) var(--enz-space-7); }
    .added { grid-template-columns: 1fr; }
  }
</style>
