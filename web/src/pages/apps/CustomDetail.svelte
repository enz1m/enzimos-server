<script lang="ts">
  import { dateLocale, t } from "../../lib/i18n";
  import { deletedPool, homeLabel, type Home } from "../../lib/storage/WorkloadHomes.svelte";
  import { shownVersion } from "../../lib/apps/apps";
  import { Badge, Button, Icon } from "../../lib/ui";
  import { blockedOwner, blockedWrites, mainImage, pages, publisher, stateText, stateTone, type CustomApp } from "./custom";

  let { app, server, homes, part, onreview, onreplace, onlogs }: {
    app: CustomApp;
    server: string;
    homes: Home[];
    part: "problem" | "facts" | "settings";
    onreview: (change?: { prior?: boolean; writable?: string[] }) => void;
    onreplace: (root?: string) => void;
    onlogs: () => void;
  } = $props();

  const stack = $derived(app.plan.stack);
  const shares = $derived(Object.values(stack.services).flatMap((s) => s.mounts.filter((m) => m.kind !== "data")));
  const blocked = $derived(blockedWrites(app));
  const owner = $derived(blocked.length ? undefined : blockedOwner(app));
  const failed = $derived(stateTone(app.state) === "error");
</script>

{#if part === "problem"}
  {#if failed}
    <div class="problem" role="group" aria-label={t("custom-app-problem", { name: stack.name })}>
      <div class="head">
        <Icon name="triangle-alert" size={18} />
        <div>
          <strong>{t(app.state.code === "exited" ? "custom-app-exited" : "custom-app-problem", { name: stack.name })}</strong>
          <span>{blocked.length ? t("custom-app-blocked-writes") : owner ? t("custom-app-blocked-owner") : app.state.code === "too-large" ? t("custom-app-too-large") : stateText(app)}</span>
        </div>
      </div>
      {#if app.log}
        <div class="log"><span>{t("ui-custom-apps-last-log-lines")}</span><pre>{app.log.trimEnd()}</pre></div>
      {/if}
      <div class="buttons">
        {#if blocked.length}
          <Button variant="primary" onclick={() => onreview({ writable: blocked })}>{t("custom-app-allow-writes")}</Button>
        {/if}
        {#if owner}<Button variant="primary" onclick={() => onreplace(owner)}>{t("custom-app-show-setting")}</Button>{/if}
        <Button onclick={onlogs}>{t("custom-app-all-logs")}</Button>
        {#if blocked.length}<span>{t("custom-app-review-first")}</span>{/if}
      </div>
    </div>
  {/if}
{:else if part === "facts"}
  <div class="inspector-section">
    <h3>{t("custom-app-facts")}</h3>
    <div class="kv-card">
      {#each pages(stack, server) as page (page.url)}
        <div class="kv-row">
          <span class="kv-key">{t("custom-app-page")}</span>
          <span class="kv-val">
            {#if app.state.code === "running"}<a href={page.url} target="_blank" rel="noopener noreferrer">{page.url}</a>
            {:else}{t("custom-app-page-off", { address: page.url })}{/if}
          </span>
        </div>
      {/each}
      <div class="kv-row">
        <span class="kv-key">{t("ui-custom-apps-app-data")}</span>
        <span class="kv-val">{t("custom-app-data", { pool: app.poolDestroyed ? deletedPool(app.deletedPool) : homeLabel(homes, stack.pool), size: stack.dataGib })}</span>
      </div>
      {#each shares as m (m.kind + m.source + m.target)}
        <div class="kv-row">
          <span class="kv-key">{t(m.kind === "share" ? "ui-custom-apps-share" : "custom-app-server-folder")}</span>
          <span class="kv-val">{m.source} · {t(m.readOnly ? "ui-custom-apps-read-only" : "ui-custom-apps-can-write")}</span>
        </div>
      {/each}
      <div class="kv-row">
        <span class="kv-key">{t("custom-app-from")}</span>
        <span class="kv-val">{publisher(mainImage(app))}</span>
      </div>
      {#if Object.keys(stack.services).length > 1}
        <div class="kv-row">
          <span class="kv-key">{t("custom-app-parts")}</span>
          <span class="kv-val">{Object.keys(stack.services).join(", ")}</span>
        </div>
      {/if}
      <div class="kv-row">
        <span class="kv-key">{t("custom-app-access")}</span>
        <span class="kv-val">
          {#if app.plan.full}<Badge tone="warning">{t("custom-app-full")}</Badge>
          {:else}{t(shares.length ? "custom-app-limited-shares" : "custom-app-limited")}{/if}
        </span>
      </div>
    </div>
  </div>
{:else}
  <div class="inspector-section">
    <h3>{t("apps-settings")}</h3>
    <div class="kv-card">
      <div class="action-row">
        <span><strong>{t("custom-app-change")}</strong><span class="hint">{t("custom-app-change-hint")}</span></span>
        <Button onclick={() => onreplace()}>{t("ui-custom-apps-replace-definition")}</Button>
      </div>
    </div>
  </div>
  <div class="inspector-section">
    <h3>{t("custom-app-version")}</h3>
    <div class="kv-card">
      <div class="action-row">
        <span>
          <strong>{t("apps-version", { version: shownVersion(mainImage(app).reference) || mainImage(app).reference })}</strong>
          <span class="hint">{t("custom-app-version-hint")}</span>
        </span>
        <Button onclick={() => onreview()}>{t("ui-custom-apps-review-update")}</Button>
      </div>
      {#if app.beforeRestore}
        <div class="action-row">
          <span>
            <strong>{t("custom-before-restore", { date: new Date(app.beforeRestore.at * 1000).toLocaleString(dateLocale()) })}</strong>
            <span class="hint">{t("custom-copy-restore")}</span>
            <code style="overflow-wrap:anywhere">{app.beforeRestore.path}</code>
          </span>
        </div>
      {/if}
      {#if app.previousDefinition}
        <div class="action-row">
          <span><strong>{t("custom-app-previous")}</strong><span class="hint">{t("custom-app-previous-hint")}</span></span>
          <Button onclick={() => onreview({ prior: true })}>{t("custom-app-go-back")}</Button>
        </div>
      {/if}
    </div>
  </div>
{/if}

<style>
  h3 { margin: 0; font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); text-transform: uppercase; letter-spacing: 0.03em; }
  .problem {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
    padding: var(--enz-space-6);
    border: var(--enz-stroke-hairline) solid var(--enz-error);
    border-radius: var(--enz-shape-card);
    background: var(--enz-surface);
    max-width: 920px;
    box-sizing: border-box;
  }
  .head { display: flex; gap: var(--enz-space-4); }
  .head > :global(.icon) { color: var(--enz-error); flex: none; }
  .head > div { display: flex; flex-direction: column; gap: 3px; min-width: 0; overflow-wrap: anywhere; }
  .head span, .buttons span, .hint, .log span { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); line-height: 1.4; }
  .log {
    padding: var(--enz-space-4) var(--enz-space-5);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-field);
    background: var(--enz-background);
  }
  pre { margin: 5px 0 0; font: 12px/1.55 var(--enz-font-mono); white-space: pre-wrap; overflow-wrap: anywhere; color: var(--enz-text); }
  .buttons { display: flex; flex-wrap: wrap; align-items: center; gap: var(--enz-space-3); }
  .action-row { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--enz-space-6); padding: var(--enz-space-5); }
  .action-row + .action-row { border-top: var(--enz-stroke-hairline) solid var(--enz-border); }
  .action-row > span { flex: 1 1 16em; display: flex; flex-direction: column; gap: 2px; min-width: 0; }
  .action-row strong { font-weight: var(--enz-weight-medium); }
  @media (max-width: 700px) {
    .action-row > span { flex-basis: 100%; }
  }
</style>
