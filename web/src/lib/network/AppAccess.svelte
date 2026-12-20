<script lang="ts">
  import { onMount } from "svelte";
  import { api, type AppAccess, type RemoteApp } from "../api/client";
  import { describe } from "../errors";
  import { Button, Dialog, Row, Section } from "../ui";

  let { onnavigate }: { onnavigate?: (page: string) => void } = $props();
  let current = $state<AppAccess>();
  let error = $state("");
  let open = $state(false);
  let busy = $state(false);
  let action = $state<"tailscale" | "public" | "tailnet">("tailscale");
  let app = $state<RemoteApp>();
  let enabled = $state(false);
  let connected = $derived(current?.status === "Running");
  let title = $derived(action === "tailscale" ? (enabled ? "Connect Tailscale" : "Disconnect Tailscale") :
    (enabled ? "Share " : "Stop sharing ") + app?.name + (action === "public" ? " over HTTPS" : " on Tailscale"));

  async function refresh() {
    try {
      current = await api.appAccess();
      error = "";
    } catch (e) { error = describe(e); }
  }
  onMount(() => {
    let stopped = false;
    let timer: ReturnType<typeof setTimeout>;
    async function poll() {
      if (!busy && !open) await refresh();
      if (!stopped) timer = setTimeout(poll, current?.enabled && !connected ? 3000 : 15000);
    }
    void poll();
    return () => { stopped = true; clearTimeout(timer); };
  });
  function confirm(kind: typeof action, next: boolean, item?: RemoteApp) {
    action = kind;
    app = item;
    enabled = next;
    error = "";
    open = true;
  }
  async function save() {
    busy = true;
    try {
      await api.changeAccess(action, enabled, app?.id);
      open = false;
      await refresh();
    } catch (e) { error = describe(e); }
    finally { busy = false; }
  }
</script>

<Section title="Tailscale" description="Connect this server to your tailnet. Each app stays private until you choose to share it.">
  {#if current}
    <Row icon="key-round" title={connected ? "Connected" : current.enabled ? "Connecting to Tailscale" : "Tailscale is off"}
      subtitle={current.enabled ? current.ip ?? (current.login ? "Finish signing in below." : "Waiting for the Tailscale node…") : "Use the built-in client without changing host DNS or firewall rules."}>
      {#snippet trailing()}
        {#if !connected && !current?.login}<Button onclick={() => confirm("tailscale", true)}>{current?.enabled ? "Retry login" : "Set up"}</Button>{/if}
        {#if current?.enabled}<Button onclick={() => confirm("tailscale", false)}>Disconnect</Button>{/if}
      {/snippet}
    </Row>
    {#if current.login}
      <div class="login">
        {#if current.qr}<img src={"data:image/svg+xml;utf8," + encodeURIComponent(current.qr)} alt="Scan to sign in to Tailscale" width="148" height="148" />{/if}
        <div>Scan the code or open this private sign-in link.
          <a href={current.login} target="_blank" rel="noreferrer">{current.login}</a>
        </div>
      </div>
    {/if}
  {/if}
  {#if !open && error}<p role="alert">{error}</p>{/if}
</Section>
{#if current}
  <Section title="App access" description="Public HTTPS uses the dashboard listener. Tailscale Serve uses the app’s port inside the encrypted tailnet.">
    {#if !current.domain}
      <Row title="Enable a wildcard certificate for public HTTPS" subtitle="Choose a DNS provider under Dashboard certificate.">
        {#snippet trailing()}<Button onclick={() => onnavigate?.("settings")}>Settings</Button>{/snippet}
      </Row>
    {/if}
    {#each current.apps as item (item.id)}
      <Row icon="globe" title={item.name} subtitle={!item.running ? "App stopped" : item.public && current.domain ? "https://" + item.id + "." + current.domain : "Public HTTPS off"}
        detail={item.tailnet && current.ip && item.running ? "http://" + current.ip + ":" + item.port : undefined}>
        {#snippet trailing()}
          <div class="controls">
            <Button disabled={!item.public && (!item.running || !current?.domain)} onclick={() => confirm("public", !item.public, item)}>{item.public ? "Stop HTTPS" : "Share HTTPS"}</Button>
            <Button disabled={!item.tailnet && (!item.running || !connected)} onclick={() => confirm("tailnet", !item.tailnet, item)}>{item.tailnet ? "Stop Tailscale" : "Share on Tailscale"}</Button>
          </div>
        {/snippet}
      </Row>
    {:else}
      <Row title="No web apps installed" />
    {/each}
  </Section>
{/if}
<Dialog bind:open {title} dismissible={!busy}>
  {#if action === "tailscale"}
    <p>{enabled ? "Start the native client and sign in with Tailscale. No app is shared automatically." : "Stop this node and remove all of its app shares. Public HTTPS is unchanged."}</p>
  {:else if !enabled}
    <p>Stop new connections to this app through the selected address.</p>
  {:else if action === "public"}
    <p>Anyone who can reach the dashboard listener can reach this app. Enable the app’s own authentication first. Point {app?.id}.{current?.domain} to {current?.domain} with a CNAME. Access starts when the wildcard certificate is ready.</p>
  {:else}
    <p>Tailnet peers allowed by your access rules can reach this app on port {app?.port}. The app handles its own sign-in.</p>
  {/if}
  {#if error}<p role="alert">{error}</p>{/if}
  {#snippet actions()}
    <Button disabled={busy} onclick={() => open = false}>Cancel</Button>
    <Button variant={enabled ? "primary" : "destructive"} disabled={busy} onclick={save}>{enabled ? "Enable" : "Stop"}</Button>
  {/snippet}
</Dialog>
<style>
  .login, .controls { display: flex; flex-wrap: wrap; align-items: center; gap: var(--enz-space-4); }
  .login { padding: var(--enz-space-6); }
  .login div { flex: 1 1 210px; min-width: 0; }
  a { display: block; overflow-wrap: anywhere; }
  .controls { justify-content: flex-end; }
  p { overflow-wrap: anywhere; }
  [role="alert"] { color: var(--enz-error); }
  @media(max-width: 620px) { .controls { flex-direction: column; align-items: end; } }
</style>
