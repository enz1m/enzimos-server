<script lang="ts">
  import type { Sandbox } from "../api/generated/Sandbox";
  import type { SandboxDoor } from "../api/generated/SandboxDoor";
  import type { SandboxLimits } from "../api/generated/SandboxLimits";
  import type { SandboxLoads } from "../api/generated/SandboxLoads";
  import type { SandboxPort } from "../api/generated/SandboxPort";
  import { bytes, day, relativeTime, untilTime } from "../format";
  import { dateLocale, t } from "../i18n";
  import { pollVisible } from "../poll";
  import { Button, Icon, IconButton, PageHeader, Row, Section, Sparkline } from "../ui";
  import ChangeSandbox from "./ChangeSandbox.svelte";
  import { imageDay } from "./choices";
  import { source } from "./source";
  import SshDialog from "./SshDialog.svelte";
  import Terminals from "./Terminals.svelte";
  import { days, doing, explain, inGb, maker, sizeName } from "./texts";

  type Action = "start" | "stop" | "restart";
  let {
    sandbox: s,
    limits,
    door,
    busy,
    onback,
    onact,
    ondelete,
    onchanged,
  }: {
    sandbox: Sandbox;
    limits: SandboxLimits;
    door: SandboxDoor;
    busy: boolean;
    onback: () => void;
    onact: (action: Action) => void;
    ondelete: () => void;
    onchanged: () => void;
  } = $props();

  let changing = $state(false);
  let loads = $state<SandboxLoads | null>(null);
  const id = $derived(s.id);
  const on = $derived(s.startedAt !== null);
  $effect(() => {
    const asked = id;
    loads = null;
    if (!on) return;
    const read = async () => {
      const now = await source.loads(asked).catch(() => null);
      if (now && asked === id) loads = now;
    };
    void read();
    return pollVisible(read, 5000);
  });

  // Opened by a name that also works elsewhere.
  const away = !location.hostname.endsWith(".local");
  let ports = $state<SandboxPort[]>([]);
  const running = $derived(s.phase === "running");
  $effect(() => {
    const asked = id;
    ports = [];
    if (!running) return;
    const read = async () => {
      const now = await source.ports(asked).catch(() => null);
      if (now && asked === id) ports = now;
    };
    void read();
    // Each time costs the sandbox a sign-in, which mustn't look like work.
    return pollVisible(read, 15_000);
  });

  let pageProblem = $state("");
  async function openPage(port: number) {
    pageProblem = "";
    // Later than the click, the browser would block it. It gets no way back
    // here before anything of the sandbox is in it.
    const tab = window.open("about:blank", "_blank");
    if (!tab) {
      pageProblem = t("sandbox-page-blocked");
      return;
    }
    tab.opener = null;
    try {
      const { url } = await source.page(id, port);
      tab.location.replace(url);
    } catch (e) {
      tab.close();
      pageProblem = explain(e);
    }
  }

  let connecting = $state(false);
  let adding = $state(false);
  let keyProblem = $state("");
  function connect(add: boolean) {
    adding = add;
    connecting = true;
  }
  async function removeKey(fingerprint: string) {
    keyProblem = "";
    try {
      await source.removeKey(id, fingerprint);
    } catch (e) {
      keyProblem = explain(e);
    }
    onchanged();
  }

  const samples = $derived(loads?.samples ?? []);
  const last = $derived(samples.at(-1));
  const graphs = $derived.by(() => {
    const network = samples.map((l) => l.networkBytesPerSecond);
    return [
      { name: t("sandbox-cpu"), value: `${Math.round(last?.cpuPercent ?? 0)}%`, detail: t("sandbox-cpu-of", { count: s.cpus }), values: samples.map((l) => l.cpuPercent), max: 100 },
      { name: t("sandbox-memory"), value: t("sandbox-gb", { gb: inGb(last?.memoryMib ?? 0) }), detail: t("sandbox-gb-of", { gb: inGb(s.memoryMib) }), values: samples.map((l) => l.memoryMib), max: s.memoryMib },
      { name: t("sandbox-storage"), value: t("sandbox-gb", { gb: inGb(s.storageMib) }), detail: t("sandbox-gb-of", { gb: s.diskGib }), values: samples.map((l) => l.storageMib), max: s.diskGib * 1024 },
      { name: t("sandbox-network"), value: `${bytes(last?.networkBytesPerSecond ?? 0)}/s`, detail: t("sandbox-network-total", { amount: bytes(loads?.networkBytes ?? 0) }), values: network, max: Math.max(1_000_000, ...network) },
    ];
  });
  // The first lookup takes a moment, so a sandbox that just started says nothing.
  const offline = $derived(s.waitsForInternet && s.startedAt !== null && Date.now() / 1000 - s.startedAt > 60);
  const made = $derived(imageDay(s.image));
  const date = (at: number) => new Intl.DateTimeFormat(dateLocale(), { weekday: "long", day: "numeric", month: "long", hour: "numeric", minute: "2-digit" }).format(at * 1000);
</script>

<div class="page">
  <button type="button" class="back" onclick={onback}><Icon name="chevron-left" size={16} />{t("nav-developer")}</button>
  <PageHeader title={s.name} description={[maker(s), doing(s), s.startedAt ? t("sandbox-started", { when: relativeTime(s.startedAt) }) : s.createdAt ? t("sandbox-made", { when: relativeTime(s.createdAt) }) : ""].filter(Boolean).join(" · ")}>
    {#snippet actions()}
      {#if s.phase === "running"}
        <Button size="lg" icon="circle-stop" disabled={busy} onclick={() => onact("stop")}>{t("sandbox-stop")}</Button>
        <Button size="lg" icon="refresh-cw" disabled={busy} onclick={() => onact("restart")}>{t("sandbox-restart")}</Button>
      {:else if s.phase === "stopped"}
        <Button size="lg" variant="primary" icon="play" disabled={busy} onclick={() => onact("start")}>{t("sandbox-start")}</Button>
      {/if}
      <Button size="lg" variant="destructive" icon="trash-2" disabled={busy} onclick={ondelete}>{t("sandbox-delete")}</Button>
    {/snippet}
  </PageHeader>

  {#if s.phase === "damaged"}
    <div class="note warn"><Icon name="triangle-alert" size={18} /><span><b>{t("sandbox-state-damaged")}</b><small>{t("sandbox-damaged-hint")}</small></span></div>
  {:else}
    {#if s.stopsAt}
      <div class="note"><Icon name="clock" size={18} /><span><b>{t("sandbox-stops", { when: untilTime(s.stopsAt) })}</b><small>{t("sandbox-stops-hint", { time: days(s.keepDays) })}</small></span><Button onclick={() => (changing = true)}>{t("sandbox-keep-longer")}</Button></div>
    {:else if s.deletedAt}
      <div class="note"><Icon name="clock" size={18} /><span><b>{t("sandbox-deleted-on", { date: date(s.deletedAt) })}</b><small>{t("sandbox-deleted-hint")}</small></span><Button onclick={() => (changing = true)}>{t("sandbox-keep-longer")}</Button></div>
    {/if}
    {#if offline}
      <div class="note warn" role="status"><Icon name="triangle-alert" size={18} /><span><b>{t("sandbox-offline")}</b><small>{t("sandbox-offline-hint")}</small></span></div>
    {/if}
    {#if on}
      <div class="loads">
        {#each graphs as g (g.name)}
          <div class="load"><span>{g.name}</span><p><b>{g.value}</b> <small>{g.detail}</small></p><Sparkline values={g.values} max={g.max} label={t("sandbox-last-minutes", { what: g.name })} /></div>
        {/each}
      </div>
    {/if}
    <div class="parts" class:two={s.phase === "running"}>
      {#if s.phase === "running"}
        <div class="inside">
          <Section title={t("sandbox-terminal")}>{#key s.id}<Terminals id={s.id} name={s.name} />{/key}</Section>
          {#if ports.length}
            <Section title={t("sandbox-ports")} description={away ? `${t("sandbox-ports-hint")} ${t("sandbox-ports-home")}` : t("sandbox-ports-hint")}>
              {#each ports as p (p.port)}<Row icon="network" title={String(p.port)} subtitle={p.program}>{#snippet aside()}<Button icon="external-link" onclick={() => openPage(p.port)}>{t("apps-open")}</Button>{/snippet}</Row>{/each}
              {#if pageProblem}<p class="problem" role="alert">{pageProblem}</p>{/if}
            </Section>
          {/if}
        </div>
      {/if}
      <div class="inside">
        <Section title={t("sandbox-settings")}>
          {#snippet actions()}<Button onclick={() => (changing = true)}>{t("sandbox-change")}</Button>{/snippet}
          <Row icon="network" title={t(`sandbox-reach-${s.reach}`)} subtitle={t(`sandbox-reach-${s.reach}-hint`)} />
          <Row icon="cpu" title={sizeName(s)} subtitle={t("sandbox-size-full", { cpus: s.cpus, gb: inGb(s.memoryMib), disk: s.diskGib })} />
          <Row icon="box" title="Ubuntu 26.04" subtitle={made ? t("sandbox-image-from", { date: day(made) }) : undefined} />
        </Section>
        <Section title="SSH">
          {#snippet actions()}<Button onclick={() => connect(true)}>{t("sandbox-ssh-add")}</Button>{/snippet}
          {#if door.closed && s.keys.length}<Row icon="triangle-alert" title={t("sandbox-ssh-closed", { port: door.port })} subtitle={t("sandbox-ssh-closed-hint")} />{/if}
          {#each s.keys as key (key.fingerprint)}
            {@const name = key.name || t("sandbox-ssh-key")}
            <Row icon="key-round" title={name} subtitle={key.account === null ? t("sandbox-ssh-agent") : key.person ? t("sandbox-ssh-person", { name: key.person }) : key.fingerprint} onclick={() => connect(false)}>{#snippet aside()}<IconButton icon="trash-2" label={t("sandbox-ssh-remove", { name })} onclick={() => removeKey(key.fingerprint)} />{/snippet}</Row>
          {:else}
            <Row icon="key-round" title={t("sandbox-ssh-none")} subtitle={t("sandbox-ssh-none-hint")} />
          {/each}
          {#if keyProblem}<p class="problem" role="alert">{keyProblem}</p>{/if}
        </Section>
      </div>
    </div>
  {/if}
</div>

<SshDialog bind:open={connecting} sandbox={s} {adding} {onchanged} />
<ChangeSandbox bind:open={changing} sandbox={s} {limits} {onchanged} />

<style>
  .page { display: flex; flex-direction: column; gap: var(--enz-space-10); width: 100%; max-width: 1120px; margin-inline: auto; }
  .back { display: inline-flex; align-items: center; align-self: flex-start; gap: 4px; margin: 0 0 calc(-1 * var(--enz-space-6)) -4px; padding: 0; border: 0; background: none; color: var(--enz-text-muted); font: inherit; cursor: pointer; }
  .back:hover { color: var(--enz-text); }
  .note { display: flex; flex-wrap: wrap; align-items: center; gap: 12px; padding: 12px 16px; border-radius: 12px; background: var(--enz-accent-soft); }
  .note > :global(svg) { flex: none; color: var(--enz-accent); }
  .note > span { flex: 1; min-width: 180px; }
  .note b { display: block; font-weight: var(--enz-weight-semibold); }
  .note.warn { background: var(--enz-warning-soft); }
  .note.warn > :global(svg) { color: var(--enz-tone-warning-fg); }
  .problem { margin: 0; padding: var(--enz-space-3) var(--enz-space-4); color: var(--enz-tone-error-fg); }
  small, .load > span { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .loads { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 12px; }
  .load { padding: 12px 14px; border: 1px solid var(--enz-border); border-radius: 12px; background: var(--enz-surface); }
  .load p { margin: 0 0 6px; }
  .load b { font-size: var(--enz-text-title3); font-weight: var(--enz-weight-semibold); }
  .load small { white-space: nowrap; }
  .parts { display: grid; gap: var(--enz-space-10); align-items: start; }
  .inside { display: flex; flex-direction: column; gap: var(--enz-space-10); min-width: 0; }
  .parts.two { grid-template-columns: minmax(0, 7fr) minmax(0, 4fr); }
  @media (max-width: 1100px) { .parts.two { grid-template-columns: minmax(0, 1fr); } }
  @media (max-width: 720px) { .loads { grid-template-columns: repeat(2, minmax(0, 1fr)); } }
</style>
