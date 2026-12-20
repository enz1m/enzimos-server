<script lang="ts">
  import { t } from "../i18n";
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
  let title = $derived(action === "tailscale" ? (enabled ? t("ui-app-access-connect-tailscale") : t("ui-app-access-disconnect-tailscale")) :
    (enabled ? t("ui-custom-apps-share")+" " : t("ui-app-access-stop-sharing")+" ") + app?.name + (action === "public" ? " · HTTPS" : " · Tailscale"));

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

<Section title="Tailscale" description={t("ui-app-access-connect-this-server-to-your-tailnet")}>
  {#if current}
    <Row icon="key-round" title={connected ? t("ui-app-access-connected") : current.enabled ? t("ui-app-access-connecting-to-tailscale") : t("ui-app-access-tailscale-is-off")}
      subtitle={current.enabled ? current.ip ?? (current.login ? t("ui-app-access-finish-signing-in-below") : t("ui-app-access-waiting-for-the-tailscale-node")) : t("ui-app-access-use-the-built-in-client-without")}>
      {#snippet trailing()}
        {#if !connected && !current?.login}<Button onclick={() => confirm("tailscale", true)}>{current?.enabled ? t("ui-app-access-retry-login") : t("ui-certificate-set-up")}</Button>{/if}
        {#if current?.enabled}<Button onclick={() => confirm("tailscale", false)}>{t("ui-app-access-disconnect")}</Button>{/if}
      {/snippet}
    </Row>
    {#if current.login}
      <div class="login">
        {#if current.qr}<img src={"data:image/svg+xml;utf8," + encodeURIComponent(current.qr)} alt={t("ui-app-access-scan-to-sign-in-to-tailscale")} width="148" height="148" />{/if}
        <div>{t("ui-app-access-scan-the-code-or-open-this")}
          <a href={current.login} target="_blank" rel="noreferrer">{current.login}</a>
        </div>
      </div>
    {/if}
  {/if}
  {#if !open && error}<p role="alert">{error}</p>{/if}
</Section>
{#if current}
  <Section title={t("ui-app-access-app-access")} description={t("ui-app-access-public-https-uses-the-dashboard-listener")}>
    {#if !current.domain}
      <Row title={t("ui-app-access-enable-a-wildcard-certificate-for-public")} subtitle={t("ui-app-access-choose-a-dns-provider-under-dashboard")}>
        {#snippet trailing()}<Button onclick={() => onnavigate?.("settings")}>{t("ui-app-access-settings")}</Button>{/snippet}
      </Row>
    {/if}
    {#each current.apps as item (item.id)}
      <Row icon="globe" title={item.name} subtitle={!item.running ? t("ui-app-access-app-stopped") : item.public && current.domain ? "https://" + item.id + "." + current.domain : t("ui-app-access-public-https-off")}
        detail={item.tailnet && current.ip && item.running ? "http://" + current.ip + ":" + item.port : undefined}>
        {#snippet trailing()}
          <div class="controls">
            <Button disabled={!item.public && (!item.running || !current?.domain)} onclick={() => confirm("public", !item.public, item)}>{item.public ? t("ui-app-access-stop-https") : t("ui-app-access-share-https")}</Button>
            <Button disabled={!item.tailnet && (!item.running || !connected)} onclick={() => confirm("tailnet", !item.tailnet, item)}>{item.tailnet ? t("ui-app-access-stop-tailscale") : t("ui-app-access-share-on-tailscale")}</Button>
          </div>
        {/snippet}
      </Row>
    {:else}
      <Row title={t("ui-app-access-no-web-apps-installed")} />
    {/each}
  </Section>
{/if}
<Dialog bind:open {title} dismissible={!busy}>
  {#if action === "tailscale"}
    <p>{enabled ? t("ui-app-access-start-the-native-client-and-sign") : t("ui-app-access-stop-this-node-and-remove-all")}</p>
  {:else if !enabled}
    <p>{t("ui-app-access-stop-new-connections-to-this-app")}</p>
  {:else if action === "public"}
    <p>{t("ui-app-access-anyone-who-can-reach-the-dashboard")} {app?.id}.{current?.domain} {t("ui-app-access-to")} {current?.domain} {t("ui-app-access-with-a-cname-access-starts-when")}</p>
  {:else}
    <p>{t("ui-app-access-tailnet-peers-allowed-by-your-access")} {app?.port}{t("ui-app-access-the-app-handles-its-own-sign")}</p>
  {/if}
  {#if error}<p role="alert">{error}</p>{/if}
  {#snippet actions()}
    <Button disabled={busy} onclick={() => open = false}>{t("ui-certificate-cancel")}</Button>
    <Button variant={enabled ? "primary" : "destructive"} disabled={busy} onclick={save}>{enabled ? t("ui-app-access-enable") : t("ui-automation-stop")}</Button>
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
