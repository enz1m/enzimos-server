<script lang="ts">
  import { homeLabel, homeOptions, type Home } from "../../lib/storage/WorkloadHomes.svelte";
  import { onMount } from "svelte";
  import { api } from "../../lib/api/client";
  import { describe } from "../../lib/errors";
  import { bytes } from "../../lib/format";
  import { dateLocale, t } from "../../lib/i18n";
  import { Badge, Button, Dialog, Row, Section, Switch, SelectField, TextField } from "../../lib/ui";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import AppKey from "../../lib/backups/AppKey.svelte";
  import { equivalent } from "../../lib/storage/homes";
  import { retention, targetOptions } from "../../lib/backups/targets";
  import type { Stack } from "./import";
  import { pollVisible } from "../../lib/poll";
  import { installedAppPools, type AppArchivePage, type AppBackupLast } from "../../lib/backups/model";

  type Schedule = { target: string; daily: number; weekly: number; hour: number };
  type Inventory = { keySaved?: boolean; customPools: Record<string,string>; customNames?: Record<string,string>; items: string[]; targets: string[]; shared?: Record<string,string[]>; pools: string[]; settings: {
    schedules: Record<string, Schedule>; last: Record<string, AppBackupLast>;
  }};
  type Point = { target: string; id: string; item: string; at: number; scheduled: boolean };
  type Job = { id: string; item: string; phase: string; bytes: number; done: boolean; warning?: string };
  type Definition = { stack: Stack; secrets: Record<string,Record<string,string>> };
  type Plan = { operation: string; params: Record<string, unknown> };
  let { homes = [], source, catalogue, onnavigate, onchanged, onreview }: {
    homes?: Home[];
    source?: string;
    catalogue: { id: string; name: string; dataset?: string; localCopies?: boolean }[];
    onnavigate?: (page: string) => void; onchanged: () => void; onreview: (definition: Definition) => void;
  } = $props();
  const send = api.appBackup;
  let inventory = $state<Inventory>();
  let item = $state("");
  let target = $state("");
  let pool = $state("");
  let custom = $state("");
  const installedPool = $derived(inventory?.customPools?.[custom.replace(/^custom:/, "")]);
  let scheduled = $state(false);
  let hour = $state("2");
  let daily = $state("7");
  let weekly = $state("4");
  const counts = $derived(retention(daily, weekly));
  let key = $state("");
  let points = $state<Point[]>([]);
  let unreadable = $state(0);
  let next = $state<Record<string, NonNullable<AppArchivePage["next"]>>>({});
  let selected = $state<Point>();
  const appPools = $derived(installedAppPools(catalogue));
  const appPool = $derived(selected && appPools[selected.item]);
  const restorePool = $derived(appPool ?? pool);
  const localCopies = $derived(catalogue.some(app => app.localCopies && selected?.item === "app:" + app.id));
  const mismatched = $derived(selected?.item.startsWith("custom:") && (!installedPool || installedPool !== pool));
  let show = $state(false);
  let reviewing = $state(false);
  let plan = $state<Plan>();
  let job = $state<Job | null>(null);
  let busy = $state(false);
  let error = $state("");
  let pollError = $state("");
  let notice = $state("");
  const active = $derived(!!job && !job.done);
  function label(item: string) {
    const [kind, id] = item.split(":");
    const gone = t("backups-app-removed");
    if (kind === "app") return catalogue.find(app => app.id === id)?.name ?? (catalogue.length ? gone : id);
    if (kind === "vm") return t("app-backup-vm-settings", { id });
    return t("app-backup-stack-name", { id: inventory?.customNames?.[id] ?? gone });
  }
  const sources = (values: string[]) => values.map(value => ({ value, label: label(value) }));
  const names = (values: string[]) => homeOptions(homes, values, appPool ? [appPool] : []);
  const time = (at: number) => new Date(at * 1000).toLocaleString(dateLocale());
  const phase = (value: string) => ["waiting", "copying", "stopping", "restoring", "activating", "restarting", "complete"].includes(value) ? t("app-backup-" + value) : value;
  const items = $derived([...new Set([...(inventory?.items ?? []), ...Object.keys(inventory?.settings.schedules ?? {})])]);
  const configured = $derived(inventory?.settings.schedules[item]);
  const last = $derived(inventory?.settings.last[item]);
  const hours = Array.from({length: 24}, (_, h) => ({ value: String(h), label: String(h).padStart(2, "0") + ":00" }));
  let request = 0;
  let previousItem = "";
  $effect(() => {
    if (!inventory || !item || item === previousItem) return;
    previousItem = item;
    target = configured?.target ?? target;
    scheduled = !!configured;
    hour = String(configured?.hour ?? 2);
    daily = String(configured?.daily ?? 7);
    weekly = String(configured?.weekly ?? 4);
  });
  async function load() {
    inventory = await send<Inventory>("list");
    item ||= source ?? items[0] ?? "";
    target ||= targetOptions(inventory, homes)[0]?.value ?? "";
    pool ||= homeOptions(homes, inventory.pools)[0]?.value ?? "";
  }
  async function browse(dataset: string, recovery: string, more = false) {
    const current = ++request;
    if (!more) { points = []; unreadable = 0; next = {}; }
    if (!dataset || (recovery && recovery.trim().length !== 64)) return;
    const targets = more ? Object.keys(next) : inventory?.targets.filter(t => equivalent(homes, dataset, t)) ?? [];
    const results = await Promise.allSettled(targets.map(target =>
      send<AppArchivePage>("archives", { target, key: recovery, after: more ? next[target] : undefined, item: source })
    ));
    if (current !== request) return;
    const loaded: Point[] = [];
    results.forEach((result, index) => {
      const target = targets[index];
      if (result.status === "rejected") {
        error = describe(result.reason);
        return;
      }
      const page = result.value;
      loaded.push(...page.points.map(point => ({ ...point, target })));
      unreadable += page.unreadable;
      if (page.next) next[target] = page.next;
      else delete next[target];
    });
    points = [...points, ...loaded].sort((a, b) => b.at - a.at);
  }
  $effect(() => { void browse(target, key); });
  async function run(work: () => Promise<void>) {
    if (busy) return;
    busy = true; error = notice = "";
    try { await work(); } catch (e) { error = describe(e); } finally { busy = false; }
  }
  async function poll() {
    const current = await send<Job | null>("status");
    if (current?.done && (current.id !== job?.id || !job?.done)) {
      job = current;
      await load();
      await browse(target, key);
      onchanged();
    } else job = current;
  }
  onMount(() => {
    void run(async () => { await load(); job = await send<Job | null>("status"); });
    let polling = false;
    return pollVisible(async () => {
      if (busy || polling) return;
      polling = true;
      try { await poll(); pollError = ""; } catch (e) { pollError = describe(e); } finally { polling = false; }
    }, 2000);
  });
  async function schedule(enable: boolean) {
    await send("schedule", {item, schedule: enable ? {target, daily: Number(daily), weekly: Number(weekly), hour: Number(hour)} : null});
    await load();
    notice = t(enable ? "app-backup-saved" : "app-backup-disabled");
  }
  function review(point: Point) {
    selected = point; custom = point.item;
    if (point.item.startsWith("custom:") && installedPool && inventory?.pools.includes(installedPool)) pool = installedPool;
    show = true; error = "";
  }
  async function restore(definition = false) {
    if (!selected || (!definition && mismatched)) return;
    const params = { item: selected.item, target: selected.target, key, pool: restorePool, id: selected.id, confirm: true };
    if (selected.item.startsWith("vm:")) {
      plan = await send<Plan>("definition", params);
      reviewing = true;
    } else if (definition) {
      const result = await send<Definition>("definition", params);
      result.stack.pool = pool;
      onreview(result);
    } else {
      job = await send<Job>("restore", { ...params, custom_id: custom.replace(/^custom:/, "") });
    }
    show = false;
  }
</script>

{#if (error || pollError) && !show}<p role="alert">{error || pollError}</p>{/if}
{#if notice}<p role="status">{notice}</p>{/if}
{#if inventory}
  <Section title={t("app-backup-title")} description={t("app-backup-description")}>
    <div class="form">
      <div class="grid">
        <SelectField label={t("app-backup-app")} bind:value={item} options={sources(source ? [source] : items)} />
        <SelectField label={t("app-backup-target")} bind:value={target} options={targetOptions(inventory, homes, [target])} hint={inventory.shared?.[target] ? t("backups-shared-warning") : ""} />
      </div>
      {#if !inventory.targets.length}<p>{t("app-backup-no-target")}</p>{/if}
      <div class="actions">
        <Button variant="primary" disabled={busy || active || !target || !inventory.keySaved || !inventory.items.includes(item)} onclick={() => run(async () => { job = await send<Job>("backup", {item, target}); })}>{t("app-backup-now")}</Button>
        {#if onnavigate}<Button variant="ghost" onclick={() => onnavigate?.("servers")}>{t("app-backup-link")}</Button>{/if}
      </div>
      <AppKey saved={!!inventory.keySaved} disabled={busy} onsaved={() => run(load)} onerror={(e) => (error = describe(e))} />
      <div class="actions">
        <p>{t("backups-vms-own")}</p>
        {#if onnavigate}<Button variant="ghost" onclick={() => onnavigate?.("vms")}>{t("backups-vms-open")}</Button>{/if}
      </div>
    </div>
    {#if job && (active || (job.item === item && (!last || job.phase !== last.status)))}
      <Row title={label(job.item)} subtitle={phase(job.phase) + " · " + bytes(job.bytes)}>
        {#snippet trailing()}
          {#if active}
            <Button disabled={busy || job?.phase === "activating"} onclick={() => run(async () => { await send("cancel", {id: job?.id}); })}>{t("cancel")}</Button>
          {:else}<Badge tone={job?.phase === "complete" ? "success" : "warning"}>{job?.phase === "complete" ? t("app-backup-complete") : t("app-backup-check")}</Badge>{/if}
        {/snippet}
      </Row>
    {:else if last}
      <Row title={t(last.action === "restore" ? "app-last-restore" : last.action === "backup" ? "app-last-backup" : "app-backup-check")}
        subtitle={[time(last.at), last.bytes != null ? bytes(last.bytes) : "", last.status === "complete" ? "" : phase(last.status)].filter(Boolean).join(" · ")}>
        {#snippet trailing()}<Badge tone={last.status === "complete" ? "success" : "warning"}>{t(last.status === "complete" ? "app-backup-complete" : "app-backup-check")}</Badge>{/snippet}
      </Row>
    {/if}
    {#if job?.warning && job.item === item}<p role="status">{job.warning}</p>{/if}
  </Section>
  {#if item}
    <Section title={t("app-backup-schedule")} description={configured ? (targetOptions(inventory, homes, [configured.target]).find(o => o.value === configured.target)?.label ?? homeLabel(homes, configured.target)) + " · " + hours[configured.hour].label : t("app-backup-off")}>
      <div class="form">
        <Row title={t("app-backup-schedule")}>
          {#snippet trailing()}<Switch label={t("app-backup-schedule")} bind:checked={scheduled} disabled={busy} />{/snippet}
        </Row>
        {#if scheduled}
          <div class="grid three">
            <SelectField label={t("app-backup-hour")} bind:value={hour} options={hours}/>
            <TextField label={t("app-backup-daily")} type="number" need={counts.daily && t("form-copies")} bind:value={daily}/>
            <TextField label={t("app-backup-weekly")} type="number" need={counts.weekly && t("form-copies")} bind:value={weekly}/>
          </div>
        {/if}
        <div class="actions">
          <Button invalid={scheduled && (counts.daily || counts.weekly)} disabled={busy || (scheduled ? !target || !inventory.keySaved || !inventory.items.includes(item) : !configured)} onclick={() => run(() => schedule(scheduled))}>{t(!scheduled && configured ? "app-backup-stop" : "app-backup-save")}</Button>
        </div>
      </div>
    </Section>
  {/if}
  <Section title={t("app-backup-archives")} description={t("app-backup-restore-help")}>
    <div class="form">
      <TextField label={t("app-backup-foreign-key")} bind:value={key} type="password" autocomplete="off" />
      {#if unreadable}<p>{t("app-backup-unreadable", {count: unreadable})}</p>{/if}
    </div>
    {#each points.filter(point => !source || point.item === source) as point (point.target + "/" + point.id)}
      <Row icon="archive" title={label(point.item)} subtitle={time(point.at) + " · " + t(point.scheduled ? "app-backup-automatic" : "app-backup-manual")}>
        {#snippet trailing()}<Button target={label(point.item) + " · " + time(point.at)} disabled={busy || active} onclick={() => review(point)}>{t("app-backup-restore")}</Button>{/snippet}
      </Row>
    {:else}<Row title={t("app-backup-empty")} />{/each}
    {#if Object.keys(next).length}<Button disabled={busy} onclick={() => run(() => browse(target, key, true))}>{t("files-load-more")}</Button>{/if}
  </Section>
{:else if !error && !pollError}<p>{t("loading")}</p>{/if}

<Dialog bind:open={show} icon="archive" facts={selected ? [{ label: t("app-backup-app"), value: label(selected.item) }, { label: t("vm-backup-from"), value: time(selected.at) }] : []} title={t("app-backup-review")}>
  {#if selected && inventory}
    <div class="restore">
      <p>{t(selected.item.startsWith("vm:") ? "app-backup-vm" : "app-backup-replace")}</p>
      {#if localCopies}<p>{t("app-backup-local-copies")}</p>{/if}
      <SelectField label={t("app-backup-pool")} disabled={!!appPool} hint={selected.item.startsWith("custom:") ? t("app-backup-pool-hint") : undefined} bind:value={() => restorePool, (value) => pool = value} options={names(inventory.pools)} />
      {#if selected.item.startsWith("custom:")}
        <p>{t("app-backup-custom")}</p>
        <SelectField label={t("app-backup-stack")} bind:value={custom} options={sources(inventory.items.filter(i => i.startsWith("custom:")))} />
        {#if installedPool}
          <p>{t("app-backup-bound", { home: homeLabel(homes,installedPool) })}</p>
        {/if}
        {#if mismatched}<p role="alert">{t("app-backup-mismatch")}</p>{/if}
        <Button disabled={busy || !pool} onclick={() => run(() => restore(true))}>{t("app-backup-review-stack")}</Button>
      {/if}
      {#if error}<p role="alert">{error}</p>{/if}
    </div>
  {/if}
  {#snippet actions()}
    <Button onclick={() => show = false}>{t("cancel")}</Button>
    <Button variant="destructive" disabled={busy || !restorePool || !!mismatched} onclick={() => run(() => restore())}>{t("app-backup-restore")}</Button>
  {/snippet}
</Dialog>
<ChangeDialog datasetName={name => homeLabel(homes, name)} bind:open={reviewing} icon="archive" title={t("app-backup-vm-review")} confirm={t("app-backup-restore")} done={t("app-backup-vm-done")} request={() => plan ?? null} ondone={onchanged}/>

<style>
  .form { padding: var(--enz-space-8); display: grid; gap: var(--enz-space-6); }
  .restore { display: flex; flex-direction: column; align-items: flex-start; gap: var(--enz-space-6); }
  .restore > :global(.field) { align-self: stretch; }
  .grid { display: grid; gap: var(--enz-space-6); grid-template-columns: repeat(auto-fit,minmax(min(100%, 220px),1fr)); }
  .actions { display: flex; flex-wrap: wrap; gap: var(--enz-space-4); align-items: center; }
  p { color: var(--enz-text-muted); margin: 0; font-size: var(--enz-text-footnote); }
  p[role="alert"] { color: var(--enz-error); }
</style>
