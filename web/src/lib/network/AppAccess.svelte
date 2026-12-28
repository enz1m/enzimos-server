<script lang="ts">
  import { tick } from "svelte";
  import { MediaQuery } from "svelte/reactivity";
  import { ApiFailure, api, iconUrl, type AppAccess, type RemoteApp } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Badge, Button, Dialog, Icon, Select, showToast } from "../ui";
  import {
    appAccessUrl,
    appExposure,
    appExposureChanges,
    describeNetworkRefusal,
    exposureTarget,
    type AppExposureMode,
  } from "./network";

  let {
    current = null,
    onapps,
    error = "",
    setExposure = api.setAppExposure,
    onchanged,
    onconfigurecert,
    onmanagetailscale,
    onmanagenetbird,
  }: {
    current: AppAccess | null;
    onapps?: () => void;
    error?: string;
    setExposure?: typeof api.setAppExposure;
    onchanged?: () => void | Promise<void>;
    onconfigurecert?: () => void;
    onmanagenetbird?: () => void;
    onmanagetailscale?: () => void;
  } = $props();

  let open = $state(false);
  let busy = $state(false);
  let dialogError = $state("");
  let certRequiredError = $state(false);
  let targetApp = $state<RemoteApp | null>(null);
  let targetMode = $state<AppExposureMode>("home");
  let failedIcons = $state<Record<string, boolean>>({});
  let modeHint = $state<Record<string, string>>({});

  const connected = $derived(current?.status === "Running");
  const phone = new MediaQuery("max-width: 720px");
  const narrow = $derived(phone.current);
  let picked = $state<{ id: string; mode: AppExposureMode }>();
  async function pick(item: RemoteApp, next: AppExposureMode) {
    picked = { id: item.id, mode: next };
    requestMode(item, next);
    await tick();
    picked = undefined;
  }

  const modes = (item: RemoteApp, now: AppExposureMode) =>
    ([
      { value: "home", label: t("net-app-home"), possible: true },
      { value: "tailscale", label: "Tailscale", possible: item.running && (connected || Boolean(onmanagetailscale)) },
      { value: "netbird", label: "NetBird", possible: item.running },
      { value: "public", label: t("net-app-public"), possible: item.running && (Boolean(current?.domain) || Boolean(onconfigurecert)) },
    ] as const).map(({ value, label, possible }) => ({ value, label, disabled: !possible && now !== value }));

  const dialogTitle = $derived.by(() => {
    if (!targetApp) return "";
    if (targetMode === "netbird") return t("ui-netbird-share") + " · " + targetApp.name;
    if (targetMode === "home") return t("net-app-home-title", { name: targetApp.name });
    if (targetMode === "tailscale") return t("net-app-tailscale-title", { name: targetApp.name });
    return t("net-app-public-title", { name: targetApp.name });
  });

  function requestMode(item: RemoteApp, mode: AppExposureMode) {
    if (appExposureChanges(item, mode).length === 0) return;
    if (mode === "public" && !current?.domain) {
      onconfigurecert?.();
      return;
    }
    if (mode === "tailscale" && !connected) {
      modeHint = { ...modeHint, [item.id]: t("net-app-access-tailscale-off") };
      onmanagetailscale?.();
      return;
    }
    if (mode === "netbird" && current?.netbird?.status !== "Running") {
      modeHint = { ...modeHint, [item.id]: t("net-app-access-netbird-off") };
      onmanagenetbird?.();
      return;
    }
    if (modeHint[item.id]) {
      const next = { ...modeHint };
      delete next[item.id];
      modeHint = next;
    }
    targetApp = item;
    targetMode = mode;
    dialogError = "";
    certRequiredError = false;
    open = true;
  }

  async function applyMode() {
    if (!targetApp) return;
    busy = true;
    dialogError = "";
    certRequiredError = false;
    try {
      await setExposure(targetApp.id, exposureTarget(targetMode));
      open = false;
      showToast("success", t("net-app-updated", { name: targetApp.name }));
      await onchanged?.();
    } catch (e) {
      certRequiredError = e instanceof ApiFailure && e.code === "certificate-required";
      dialogError = describeNetworkRefusal(e, describe, t);
    } finally {
      busy = false;
    }
  }
</script>

<section class="feed-card" aria-label={t("net-card-app-access")}>
  <div class="card-head">
    <h2 class="card-title"><Icon name="globe" size={16} /> {t("net-card-app-access")}</h2>
    <div class="head-actions">
      {#if current && !current.domain && onconfigurecert}
        <Button variant="ghost" onclick={onconfigurecert}>{t("net-setup-https")}</Button>
      {/if}
    </div>
  </div>

  {#if current?.login}
    <div class="login-banner">
      {#if current.qr}
        <img
          src={"data:image/svg+xml;utf8," + encodeURIComponent(current.qr)}
          alt={t("ui-app-access-scan-to-sign-in-to-tailscale")}
          width="112"
          height="112"
        />
      {/if}
      <div class="login-copy">
        <strong>{t("net-tailscale-finish")}</strong>
        <p>{t("ui-app-access-scan-the-code-or-open-this")}</p>
        <a href={current.login} target="_blank" rel="noreferrer">{current.login}</a>
      </div>
    </div>
  {/if}

  {#if error}
    <div class="state-row error" role="alert">{error}</div>
  {:else if !current}
    <div class="state-row">{t("loading")}</div>
  {:else if current.apps.length === 0 && !current.custom?.length}
    <div class="state-row">{t("ui-app-access-no-web-apps-installed")}</div>
  {:else}
    <div class="app-list">
      {#each current.apps as item (item.id)}
        {@const mode = appExposure(item)}
        {@const url = appAccessUrl(item, current.domain, current.ip, current.netbird?.ip)}
        <div class="app-row">
          <div class="app-info">
            <div class="app-icon" aria-hidden="true">
              {#if !failedIcons[item.id]}
                <img
                  src={iconUrl(item.id)}
                  alt=""
                  width="28"
                  height="28"
                  onerror={() => (failedIcons = { ...failedIcons, [item.id]: true })}
                />
              {:else}
                <Icon name="globe" size={16} />
              {/if}
            </div>
            <div class="app-meta">
              <div class="app-name">
                <span>{item.name}</span>
                {#if !item.running}<Badge tone="neutral">{t("apps-status-stopped")}</Badge>{/if}
                {#if item.public && item.tailnet}<Badge tone="neutral">+ Tailscale</Badge>{/if}
              </div>
              <div class="app-sub">
                {#if url}
                  <a href={url} target="_blank" rel="noreferrer" class="mono">{url}</a>
                {:else if !item.running}
                  {t("ui-app-access-app-stopped")}
                {:else if item.netbird}
                  {t("ui-netbird-unavailable")}
                {:else}
                  {t("net-app-home-hint")}
                {/if}
              </div>
            </div>
          </div>

          {#if narrow}
            <Select
              label={t("net-app-access-for", { name: item.name })}
              bind:value={() => (picked?.id === item.id ? picked.mode : mode), (next) => pick(item, next as AppExposureMode)}
              options={modes(item, mode)}
            />
          {:else}
            <div class="mode-group" role="radiogroup" aria-label={t("net-app-access-for", { name: item.name })}>
              {#each modes(item, mode) as option (option.value)}
                <button
                  type="button"
                  role="radio"
                  aria-label={option.label + " " + item.name}
                  aria-checked={mode === option.value}
                  class:active={mode === option.value}
                  disabled={option.disabled}
                  onclick={() => requestMode(item, option.value)}
                >
                  {option.label}
                </button>
              {/each}
            </div>
          {/if}
          {#if modeHint[item.id]}
            <p class="mode-hint" role="status">{modeHint[item.id]}</p>
          {/if}
        </div>
      {/each}
      {#each current.custom ?? [] as app}
        <div class="app-row">
          <div class="app-meta">
            <div class="app-name">{app.name} <Badge tone="neutral">{t("ui-custom-apps-custom-supplied-by-you")}</Badge></div>
            <div class="app-sub">{app.running ? t("apps-web-ports") : t("ui-app-access-app-stopped")} · TCP {app.ports.join(", ")}</div>
          </div>
          <Button target={app.name} onclick={onapps}>{t("nav-apps")}</Button>
        </div>
      {/each}
    </div>
  {/if}
</section>

<Dialog bind:open icon="globe" title={dialogTitle} dismissible={!busy}>
  <div class="dialog-body">
    {#if targetMode === "home"}
      <p>{t("ui-app-access-stop-new-connections-to-this-app")}</p>
    {:else if targetMode === "public"}
      <p>
        {t("ui-app-access-anyone-who-can-reach-the-dashboard")}
        <span class="mono">{targetApp?.id}.{current?.domain}</span>
        {t("ui-app-access-to")}
        <span class="mono">{current?.domain}</span>
        {t("ui-app-access-with-a-cname-access-starts-when")}
      </p>
    {:else if targetMode === "netbird"}
      <p>{t("ui-netbird-access")} <span class="mono">{targetApp?.port}</span></p>
    {:else}
      <p>
        {t("ui-app-access-tailnet-peers-allowed-by-your-access")}
        {targetApp?.port}{t("ui-app-access-the-app-handles-its-own-sign")}
      </p>
    {/if}
    {#if dialogError}<p class="error" role="alert">{dialogError}</p>{/if}
  </div>
  {#snippet actions()}
    <Button disabled={busy} onclick={() => (open = false)}>{t("ui-certificate-cancel")}</Button>
    {#if certRequiredError && onconfigurecert}
      <Button
        variant="primary"
        disabled={busy}
        onclick={() => {
          open = false;
          onconfigurecert?.();
        }}
      >
        {t("net-app-certificate")}
      </Button>
    {:else}
      <Button variant={targetMode === "home" ? "destructive" : "primary"} disabled={busy} onclick={applyMode}>
        {targetMode === "home" ? t("net-app-home-confirm") : targetMode === "tailscale" ? t("ui-app-access-share-on-tailscale") : targetMode === "netbird" ? t("ui-netbird-share") : t("net-app-public-confirm")}
      </Button>
    {/if}
  {/snippet}
</Dialog>

<style>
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
  }
  .login-banner {
    display: flex;
    align-items: center;
    gap: var(--enz-space-6);
    padding: var(--enz-space-6) var(--enz-space-8);
    border-bottom: 1px solid var(--enz-border);
    background: var(--enz-surface-elevated);
    flex-wrap: wrap;
  }
  .login-banner img {
    border-radius: var(--enz-radius-md);
    background: #fff;
    padding: 4px;
    flex: none;
  }
  .login-copy {
    flex: 1 1 200px;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
    font-size: var(--enz-text-footnote);
  }
  .login-copy p { margin: 0; color: var(--enz-text-muted); }
  .login-copy a { color: var(--enz-accent); overflow-wrap: anywhere; }
  .state-row {
    padding: var(--enz-space-8);
    color: var(--enz-text-muted);
    font-size: var(--enz-text-body);
  }
  .state-row.error, .error { color: var(--enz-error); }
  .app-list {
    display: flex;
    flex-direction: column;
  }
  .app-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-6);
    padding: var(--enz-space-6) var(--enz-space-8);
    min-height: 58px;
    box-sizing: border-box;
    border-top: 1px solid var(--enz-border);
  }
  .app-row:first-child { border-top: 0; }
  .app-info {
    display: flex;
    align-items: center;
    gap: var(--enz-space-5);
    min-width: 0;
    flex: 1;
  }
  .app-icon {
    width: 30px;
    height: 30px;
    border-radius: var(--enz-radius-md);
    background: var(--enz-surface-alt);
    display: grid;
    place-items: center;
    overflow: hidden;
    flex: none;
    color: var(--enz-text-muted);
  }
  .app-icon img {
    width: 28px;
    height: 28px;
    object-fit: contain;
    display: block;
  }
  .app-meta {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .app-name {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
  }
  .app-sub {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .app-sub a {
    color: var(--enz-text-muted);
    text-decoration: none;
  }
  .app-sub a:hover {
    color: var(--enz-accent);
    text-decoration: underline;
  }
  .mono { font-family: var(--enz-font-mono); font-size: var(--enz-text-monospace); }
  .mode-group {
    display: inline-flex;
    align-items: center;
    padding: 2px;
    border-radius: var(--enz-shape-button-group);
    background: var(--enz-surface-alt);
    border: 1px solid var(--enz-border);
    flex-wrap: wrap;
  }
  .mode-group button {
    border: 0;
    background: transparent;
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    height: 26px;
    padding: 0 var(--enz-space-5);
    border-radius: var(--enz-shape-button);
    white-space: nowrap;
    cursor: pointer;
    transition: background var(--enz-motion-fast) ease, color var(--enz-motion-fast) ease;
  }
  .mode-group button:hover:not(:disabled):not(.active) {
    color: var(--enz-text);
  }
  .mode-group button.active {
    background: var(--enz-surface);
    color: var(--enz-text);
    font-weight: var(--enz-weight-semibold);
    box-shadow: var(--enz-elevation-1);
  }
  .mode-group button:disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }
  .dialog-body {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
  }
  .dialog-body p {
    margin: 0;
    color: var(--enz-text-muted);
    overflow-wrap: anywhere;
  }
  @media (max-width: 720px) {
    .card-head { padding: var(--enz-space-6) var(--enz-space-7); }
    .app-row { flex-wrap: wrap; gap: var(--enz-space-3); padding: var(--enz-space-4) var(--enz-space-7); }
    .app-row :global(select) { min-height: 44px; }
  }
  .mode-hint { margin: 4px 0 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); flex-basis: 100%; }
</style>
