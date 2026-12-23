<script lang="ts">
  // One server at a glance: whether it answers and needs a look, its pools,
  // apps, computers, processor and memory.
  import type { Snippet } from "svelte";
  import type { PeerState } from "../api/generated/PeerState";
  import type { PeerSummary } from "../api/generated/PeerSummary";
  import { binaryBytes, bytes, relativeTime, uptime } from "../format";
  import { t } from "../i18n";
  import { Badge, Icon, Meter } from "../ui";

  let {
    name,
    summary,
    state = "online",
    subtitle,
    lastSeen = 0,
    actions,
  }: {
    name: string;
    summary?: PeerSummary;
    state?: PeerState;
    /** Where it is, or that it is this server. */
    subtitle: string;
    /** When it last answered, Unix seconds. */
    lastSeen?: number;
    actions?: Snippet;
  } = $props();

  const memoryUsed = $derived(summary ? summary.memoryTotalBytes - summary.memoryAvailableBytes : 0);
  const tone = $derived(state === "unreachable" ? "neutral" : state !== "online" || summary?.condition === "attention" ? "warning" : "success");
  const status = $derived(
    state === "unreachable"
      ? t("servers-state-unreachable")
      : state === "unlinked"
        ? t("servers-state-unlinked")
        : state === "updateThis" || state === "updateOther"
          ? t("servers-state-update")
        : summary?.condition === "attention"
          ? t("servers-state-attention")
          : t("servers-state-good"),
  );
</script>

<article class="server">
  <header>
    <span class="icon"><Icon name="server" size={20} /></span>
    <span class="names">
      <span class="title"><span class="name">{name}</span><Badge {tone}>{status}</Badge></span>
      <span class="where">{subtitle}</span>
    </span>
    {#if actions}<span class="actions">{@render actions()}</span>{/if}
  </header>

  {#if state === "unreachable"}
    <p class="note">{lastSeen ? t("servers-unreachable-since", { when: relativeTime(lastSeen) }) : t("servers-unreachable-hint")}</p>
  {:else if state === "unlinked"}
    <p class="note">{t("servers-unlinked-hint")}</p>
  {:else if state === "updateThis" || state === "updateOther"}
    <p class="note">{t(state === "updateThis" ? "servers-update-this-hint" : "servers-update-other-hint")}</p>
  {:else if summary}
    {#if summary.attention.length}
      <ul class="attention">
        {#each summary.attention as line (line)}<li><Icon name="triangle-alert" size={14} /><span>{line}</span></li>{/each}
      </ul>
    {/if}
    <div class="figures">
      <div class="figure">
        <span class="label">{t("servers-apps")}</span>
        <span class="value">{t("servers-apps-running", { running: summary.appsRunning, installed: summary.appsInstalled })}</span>
      </div>
      <div class="figure">
        <span class="label">{t("servers-computers")}</span>
        <span class="value">{t("servers-computers-count", { count: summary.devices })}</span>
      </div>
      <div class="figure">
        <span class="label">{t("servers-processor")}</span>
        <span class="value">{summary.cpuPercent}%</span>
      </div>
      <div class="figure">
        <span class="label">{t("servers-memory")}</span>
        <span class="value">{t("servers-of", { used: binaryBytes(memoryUsed), total: binaryBytes(summary.memoryTotalBytes) })}</span>
      </div>
    </div>
    {#if summary.pools.length}
      <div class="pools">
        {#each summary.pools as pool (pool.name)}
          <div class="pool">
            <span class="pool-name">{pool.name}</span>
            {#if pool.sizeBytes && pool.usedBytes != null}
              <Meter value={pool.usedBytes} max={pool.sizeBytes} label={t("servers-pool-used", { name: pool.name })} tone={pool.usedBytes / pool.sizeBytes > 0.9 ? "warning" : "accent"} />
              <span class="pool-used">{t("servers-of", { used: bytes(pool.usedBytes), total: bytes(pool.sizeBytes) })}</span>
            {:else if pool.sizeBytes}
              <span class="pool-used">{t("servers-pool-raw", { total: bytes(pool.sizeBytes) })}</span>
            {:else}
              <span class="pool-used">{t("servers-pool-size-unknown")}</span>
            {/if}
          </div>
        {/each}
      </div>
      {#if summary.poolsBusy}<p class="note">{t("ui-pools-busy")}</p>{/if}
    {:else if summary.poolsBusy}
      <p class="note">{t("ui-pools-storage-change-in-progress")}</p>
    {:else}
      <p class="note">{t("servers-no-pools")}</p>
    {/if}
    <p class="footer">{t("servers-version-uptime", { version: summary.version, uptime: uptime(summary.uptimeSeconds) })}</p>
  {/if}
</article>

<style>
  .server {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
    padding: var(--enz-space-7) var(--enz-space-8);
    border-radius: var(--enz-shape-card);
    background: var(--enz-surface);
  }
  header { display: flex; align-items: center; gap: var(--enz-space-4); }
  .icon {
    display: grid;
    place-items: center;
    width: 40px;
    height: 40px;
    border-radius: var(--enz-radius-md);
    background: var(--enz-surface-alt);
    color: var(--enz-text);
    flex: none;
  }
  .names { display: flex; flex-direction: column; min-width: 0; flex: 1; }
  .title { display: flex; align-items: center; gap: var(--enz-space-4); min-width: 0; }
  .name { font-weight: var(--enz-weight-semibold); font-size: var(--enz-text-title3); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .where { color: var(--enz-text-muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .actions { display: inline-flex; gap: var(--enz-space-2); }
  .note, .footer { margin: 0; color: var(--enz-text-muted); }
  .attention { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: var(--enz-space-2); color: var(--enz-text); }
  .attention li { display: flex; align-items: center; gap: var(--enz-space-2); }
  .attention :global(svg) { color: var(--enz-rating); flex: none; }
  .figures { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: var(--enz-space-4); }
  .figure { display: flex; flex-direction: column; gap: var(--enz-space-1); }
  .label { color: var(--enz-text-muted); font-size: var(--enz-text-label); font-weight: var(--enz-weight-semibold); }
  .value { font-variant-numeric: tabular-nums; }
  .pools { display: flex; flex-direction: column; gap: var(--enz-space-3); }
  .pool { display: grid; grid-template-columns: minmax(64px, 120px) 1fr auto; align-items: center; gap: var(--enz-space-4); }
  .pool-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .pool-used { min-width: 14ch; text-align: end; color: var(--enz-text-muted); font-variant-numeric: tabular-nums; }
  @media (max-width: 720px) {
    .server { padding: var(--enz-space-5) var(--enz-space-6); }
    .figures { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  }
  @media (max-width: 480px) {
    header { flex-wrap: wrap; }
    .names { flex-basis: 60%; }
    .where { white-space: normal; }
    .actions { flex-basis: 100%; }
  }
</style>
