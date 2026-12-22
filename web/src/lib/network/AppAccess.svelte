<script lang="ts">
  import { ApiFailure, api, iconUrl, type AppAccess, type RemoteApp } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Badge, Button, Dialog, Icon, showToast } from "../ui";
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
    error = "",
    setExposure = api.setAppExposure,
    onchanged,
    onconfigurecert,
    onmanagetailscale,
    onmanagenetbird,
  }: {
    current: AppAccess | null;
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

  const dialogTitle = $derived.by(() => {
    if (!targetApp) return "";
    if (targetMode === "netbird") return t("ui-netbird-share") + " · " + targetApp.name;
    if (targetMode === "home") return `Keep ${targetApp.name} on home network only?`;
    if (targetMode === "tailscale") return `Share ${targetApp.name} on Tailscale?`;
    return `Publish ${targetApp.name} over Public HTTPS?`;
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
      showToast("success", `${targetApp.name} updated`);
      await onchanged?.();
    } catch (e) {
      certRequiredError = e instanceof ApiFailure && e.code === "certificate-required";
      dialogError = describeNetworkRefusal(e, describe);
    } finally {
      busy = false;
    }
  }
</script>

<section class="feed-card" aria-label="App access">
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
        <strong>Finish signing in to Tailscale</strong>
        <p>{t("ui-app-access-scan-the-code-or-open-this")}</p>
        <a href={current.login} target="_blank" rel="noreferrer">{current.login}</a>
      </div>
    </div>
  {/if}

  {#if error}
    <div class="state-row error" role="alert">{error}</div>
  {:else if !current}
    <div class="state-row">Loading apps…</div>
  {:else if current.apps.length === 0}
    <div class="state-row">{t("ui-app-access-no-web-apps-installed")}</div>
  {:else}
    <div class="app-list">
      {#each current.apps as item (item.id)}
        {@const mode = appExposure(item)}
        {@const url = appAccessUrl(item, current.domain, current.ip, current.netbird?.ip)}
        {@const canTailscale = item.running && (connected || Boolean(onmanagetailscale))}
        {@const canPublic = item.running && (Boolean(current.domain) || Boolean(onconfigurecert))}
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
                {#if !item.running}<Badge tone="neutral">Stopped</Badge>{/if}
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
                  Only on your home network
                {/if}
              </div>
            </div>
          </div>

          <div class="mode-group" role="radiogroup" aria-label={`Access for ${item.name}`}>
            <button
              type="button"
              role="radio"
              aria-checked={mode === "home"}
              class:active={mode === "home"}
              onclick={() => requestMode(item, "home")}
            >
              Home only
            </button>
            <button
              type="button"
              role="radio"
              aria-checked={mode === "tailscale"}
              class:active={mode === "tailscale"}
              disabled={!canTailscale && mode !== "tailscale"}
              onclick={() => requestMode(item, "tailscale")}
            >
              Tailscale
            </button>
            <button
              type="button"
              role="radio"
              aria-checked={mode === "netbird"}
              class:active={mode === "netbird"}
              disabled={!item.running}
              onclick={() => requestMode(item, "netbird")}
            >
              NetBird
            </button>
            <button
              type="button"
              role="radio"
              aria-checked={mode === "public"}
              class:active={mode === "public"}
              disabled={!canPublic && mode !== "public"}
              onclick={() => requestMode(item, "public")}
            >
              Public HTTPS
            </button>
          </div>
          {#if modeHint[item.id]}
            <p class="mode-hint" role="status">{modeHint[item.id]}</p>
          {/if}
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
        Configure certificate
      </Button>
    {:else}
      <Button variant={targetMode === "home" ? "destructive" : "primary"} disabled={busy} onclick={applyMode}>
        {targetMode === "home" ? "Set to Home only" : targetMode === "tailscale" ? "Share on Tailscale" : targetMode === "netbird" ? t("ui-netbird-share") : "Publish HTTPS"}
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
    .app-row {
      flex-direction: column;
      align-items: stretch;
      gap: var(--enz-space-4);
      padding: var(--enz-space-6) var(--enz-space-7);
    }
    .mode-group {
      width: 100%;
      display: grid;
      grid-template-columns: repeat(2, minmax(0, 1fr));
      gap: 4px;
      border-radius: 12px;
      padding: 4px;
    }
    .mode-group button {
      padding: 0 var(--enz-space-2);
      text-align: center;
      font-size: var(--enz-text-label);
      min-height: 36px;
      border-radius: 8px;
    }
  }
  .mode-hint { margin: 4px 0 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); flex-basis: 100%; }
</style>
