<script lang="ts">
  // Throwaway virtual machines for coding agents: the list, and one of them
  // when `open` names it.
  import type { Sandbox } from "../lib/api/generated/Sandbox";
  import type { SandboxesOverview } from "../lib/api/generated/SandboxesOverview";
  import { untilTime } from "../lib/format";
  import { t } from "../lib/i18n";
  import { pollVisible } from "../lib/poll";
  import { used } from "../lib/sandboxes/choices";
  import NewSandbox from "../lib/sandboxes/NewSandbox.svelte";
  import OpenSandbox from "../lib/sandboxes/OpenSandbox.svelte";
  import SandboxSettings from "../lib/sandboxes/SandboxSettings.svelte";
  import { source } from "../lib/sandboxes/source";
  import { doing, explain, inGb, maker, oneDecimal } from "../lib/sandboxes/texts";
  import { Button, Icon, IconButton, Meter, PageHeader, Question, Row, Section, showToast } from "../lib/ui";

  let { open, onnavigate }: { open?: string; onnavigate?: (page: string) => void } = $props();

  let overview = $state<SandboxesOverview | null>(null);
  let error = $state("");
  let making = $state(false);
  let setting = $state(false);
  let deleting = $state<Sandbox | null>(null);
  let deletingAll = $state(false);
  let problem = $state("");
  /** The sandboxes something is being done with. */
  let busy = $state<string[]>([]);
  let working = $state(false);

  async function refresh() {
    try {
      overview = await source.overview();
      error = "";
    } catch (e) {
      error = explain(e);
    }
  }
  $effect(() => {
    void refresh();
    return pollVisible(refresh, 5000);
  });

  const opened = $derived(open ? overview?.sandboxes.find((s) => s.id === open) : undefined);
  const running = $derived(overview?.sandboxes.some((s) => s.startedAt) ?? false);
  const ready = $derived(overview?.image.phase === "ready");
  const inUse = $derived(overview ? used(overview) : { memory: 0, storage: 0 });

  /** Runs one change of the whole feature, with its error at the top. */
  async function whole(change: () => Promise<void>) {
    working = true;
    try {
      await change();
      return true;
    } catch (e) {
      showToast("error", explain(e));
      return false;
    } finally {
      await refresh();
      working = false;
    }
  }

  async function act(id: string, action: "start" | "stop" | "restart") {
    busy.push(id);
    // Shows what it is doing now, before that is done.
    const look = setTimeout(refresh, 300);
    try {
      if (action !== "start") await source.stop(id);
      if (action !== "stop") await source.start(id);
    } catch (e) {
      showToast("error", explain(e));
    } finally {
      clearTimeout(look);
      await refresh();
      busy = busy.filter((other) => other !== id);
    }
  }

  async function remove() {
    if (!deleting) return;
    const { id } = deleting;
    working = true;
    problem = "";
    try {
      await source.remove(id);
      deleting = null;
      if (open === id) onnavigate?.("developer");
    } catch (e) {
      problem = explain(e);
    } finally {
      await refresh();
      working = false;
    }
  }

  async function removeAll() {
    if (await whole(source.deleteAll)) deletingAll = false;
  }

  async function made(id: string) {
    onnavigate?.(`sandbox:${id}`);
    await refresh();
    await act(id, "start");
  }

  const line = (s: Sandbox) =>
    [maker(s), doing(s), s.load ? t("sandbox-of", { used: inGb(s.load.memoryMib), total: inGb(s.memoryMib) }) : ""].filter(Boolean).join(" · ");
  const end = (s: Sandbox) =>
    s.phase === "damaged" ? t("sandbox-damaged-hint")
    : s.stopsAt ? t("sandbox-stops", { when: untilTime(s.stopsAt) })
    : s.deletedAt ? t("sandbox-deleted", { when: untilTime(s.deletedAt) })
    : undefined;
</script>

{#if !overview}
  {#if error}
    <Section>
      <Row icon="triangle-alert" title={t("sandbox-unavailable")} subtitle={error}>
        {#snippet trailing()}<Button onclick={refresh}>{t("startup-retry")}</Button>{/snippet}
      </Row>
    </Section>
  {:else}
    <p class="loading" role="status">{t("loading")}</p>
  {/if}
{:else if !overview.on}
  <PageHeader title={t("nav-developer")} />
  <div class="hero">
    <span class="mark"><Icon name="box" size={28} /></span>
    <h2>{t("sandbox-list")}</h2>
    <p>{t("sandbox-intro")}</p>
    {#if overview.host.virtualization}
      <Button size="lg" variant="primary" disabled={working} onclick={() => whole(() => source.configure(overview!.limits))}>{t("sandbox-turn-on")}</Button>
      <small>{t("sandbox-download", { gb: oneDecimal(overview.image.bytes / 1e9) })}</small>
    {:else}
      <p class="need"><Icon name="triangle-alert" size={16} /><span>{t("sandbox-error-no-virtualization")}</span></p>
    {/if}
  </div>
  {#if overview.sandboxes.length}
    <Section>
      <Row icon="archive" title={t("sandbox-kept", { count: overview.sandboxes.length })} subtitle={t("sandbox-kept-hint", { gb: oneDecimal(inUse.storage) })}>
        {#snippet trailing()}<Button variant="destructive" onclick={() => (deletingAll = true)}>{t("sandbox-delete-all")}</Button>{/snippet}
      </Row>
    </Section>
  {/if}
{:else if open && opened}
  <OpenSandbox sandbox={opened} limits={overview.limits} door={overview.ssh} busy={busy.includes(opened.id)} onback={() => onnavigate?.("developer")} onact={(action) => act(opened.id, action)} ondelete={() => (deleting = opened)} onchanged={refresh} />
{:else}
  <PageHeader title={t("nav-developer")}>
    {#snippet actions()}
      <Button size="lg" icon="settings" onclick={() => (setting = true)}>{t("sandbox-settings")}</Button>
      <Button size="lg" variant="primary" icon="plus" disabled={!ready} onclick={() => (making = true)}>{t("sandbox-new")}</Button>
    {/snippet}
  </PageHeader>
  {#if open}
    <Section><Row icon="info" title={t("sandbox-gone")} /></Section>
  {/if}
  {#if overview.problem}
    <Section><Row icon="triangle-alert" title={t("sandbox-problem")} subtitle={t("sandbox-problem-hint")} /></Section>
  {:else if !ready}
    <Section>
      {#if overview.image.problem}
        <Row icon="triangle-alert" title={t("sandbox-fetch-failed")} subtitle={t(overview.image.problem === "storage-short" ? "sandbox-fetch-no-space" : "sandbox-fetch-failed-hint")}>
          {#snippet trailing()}<Button disabled={working} onclick={() => whole(source.fetchImage)}>{t("startup-retry")}</Button>{/snippet}
        </Row>
      {:else}
        <Row icon="download" title={t("sandbox-fetching")} subtitle={t("sandbox-fetching-hint")}>
          {#snippet trailing()}<span class="progress"><Meter label={t("sandbox-fetching")} value={overview!.image.fetchedBytes} max={overview!.image.bytes} /></span>{/snippet}
        </Row>
      {/if}
    </Section>
  {/if}
  {#if overview.sandboxes.length}
    <div class="use">
      <div><span>{t("sandbox-memory-used")}</span><b>{t("sandbox-of", { used: oneDecimal(inUse.memory), total: inGb(overview.limits.maxMemoryMib) })}</b><Meter label={t("sandbox-memory-used")} value={inUse.memory * 1024} max={overview.limits.maxMemoryMib} /></div>
      <div><span>{t("sandbox-storage-used")}</span><b>{t("sandbox-of", { used: oneDecimal(inUse.storage), total: overview.limits.maxStorageGib })}</b><Meter label={t("sandbox-storage-used")} value={inUse.storage} max={overview.limits.maxStorageGib} /></div>
    </div>
    <Section title={t("sandbox-list")}>
      {#snippet actions()}{#if running}<Button disabled={working} onclick={() => whole(source.stopAll)}>{t("sandbox-stop-all")}</Button>{/if}{/snippet}
      {#each overview.sandboxes as s (s.id)}
        <Row title={s.name} subtitle={line(s)} detail={end(s)} onclick={() => onnavigate?.(`sandbox:${s.id}`)}>
          {#snippet leading()}<span class="dot" class:on={s.phase === "running"}></span>{/snippet}
          {#snippet aside()}
            <span class="buttons">
              {#if s.phase === "running"}<Button disabled={busy.includes(s.id)} onclick={() => act(s.id, "stop")}>{t("sandbox-stop")}</Button>
              {:else if s.phase === "stopped"}<Button disabled={busy.includes(s.id)} onclick={() => act(s.id, "start")}>{t("sandbox-start")}</Button>{/if}
              <IconButton icon="trash-2" label={t("sandbox-delete-title", { name: s.name })} disabled={busy.includes(s.id)} onclick={() => { problem = ""; deleting = s; }} />
            </span>
          {/snippet}
        </Row>
      {/each}
    </Section>
  {:else if !overview.problem}
    <div class="hero">
      <span class="mark"><Icon name="box" size={28} /></span>
      <h2>{t("sandbox-none")}</h2>
      <p>{t("sandbox-none-hint")}</p>
    </div>
  {/if}
{/if}

{#if overview?.on}
  <NewSandbox bind:open={making} {overview} onmade={made} />
  <SandboxSettings bind:open={setting} {overview} onchanged={refresh} />
{/if}
{#if deleting}
  <Question bind:open={() => true, (shown) => { if (!shown) deleting = null; }} icon="trash-2" title={t("sandbox-delete-title", { name: deleting.name })} text={t("sandbox-delete-text")} confirm={t("sandbox-delete")} destructive busy={working} error={problem} onconfirm={remove} />
{/if}
<Question bind:open={deletingAll} icon="trash-2" title={t("sandbox-delete-all-title")} text={t("sandbox-delete-all-text")} confirm={t("sandbox-delete-all")} destructive busy={working} onconfirm={removeAll} />

<style>
  .loading { color: var(--enz-text-muted); }
  .hero { display: flex; flex-direction: column; align-items: center; gap: 12px; padding: 60px 24px; text-align: center; }
  .hero h2, .hero p { margin: 0; }
  .hero p { max-width: 46ch; color: var(--enz-text-muted); line-height: 1.5; }
  .hero small { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .hero .need { display: flex; align-items: center; gap: 10px; padding: 12px 16px; border-radius: 12px; background: var(--enz-warning-soft); color: var(--enz-text); text-align: start; }
  .need :global(svg) { flex: none; color: var(--enz-tone-warning-fg); }
  .mark { display: grid; place-items: center; width: 64px; height: 64px; border-radius: 18px; background: var(--enz-accent-soft); color: var(--enz-accent-ink-on-soft); }
  .use { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; }
  .use > div { display: grid; grid-template-columns: 1fr auto; gap: 8px; padding: 12px 16px; border: 1px solid var(--enz-border); border-radius: 12px; background: var(--enz-surface); }
  .use span { color: var(--enz-text-muted); }
  .use b { font-weight: var(--enz-weight-semibold); }
  .use :global(.meter) { grid-column: 1 / -1; }
  .dot { width: 9px; height: 9px; border-radius: 50%; background: var(--enz-border-strong); }
  .dot.on { background: var(--enz-success); }
  .buttons { display: flex; align-items: center; gap: var(--enz-space-3); }
  .progress { width: 140px; }
  @media (max-width: 640px) { .use { grid-template-columns: minmax(0, 1fr); } }
</style>
