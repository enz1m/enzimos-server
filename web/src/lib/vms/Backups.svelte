<script lang="ts">
  import { wholeNumberError } from "../ui/validation";
  import { homeOptions, homeLabel, type Home } from "../storage/homes";
  import { untrack } from "svelte";
  import type { VmBackup } from "../api/generated/VmBackup";
  import type { VmDetails } from "../api/generated/VmDetails";
  import type { VmHost } from "../api/generated/VmHost";
  import type { VmJobSummary } from "../api/generated/VmJobSummary";
  import { binaryBytes, relativeTime } from "../format";
  import { dateLocale, t } from "../i18n";
  import { vmFacts } from "./labels";
  import ChangeDialog from "../storage/ChangeDialog.svelte";
  import { Badge, Button, Meter, Row, Section, SelectField, Switch, TextField } from "../ui";
  import "./vms.css";

  let { homes, details, host, jobs, onchanged }: { homes: Home[]; details: VmDetails; host: VmHost; jobs: VmJobSummary[]; onchanged: () => void } = $props();
  const name = $derived(details.config.name);
  const schedule = $derived(details.config.backupSchedule);
  const pools = $derived(homeOptions(homes, host.pools));
  const samePool = (p: string) => homeLabel(homes, p) === homeLabel(homes, details.config.pool);
  const otherPool = () => pools.find(p => !samePool(p.value))?.value ?? pools[0]?.value ?? "";
  const NAME = /^[a-z](?:[a-z0-9-]{0,30}[a-z0-9])?$/;
  const DAYS = [0, 1, 2, 3, 4, 5, 6];
  const running = $derived(jobs.filter((j) => j.vm === name && (j.state === "running" || j.state === "queued")));

  let nowOpen = $state(false);
  let pool = $state(untrack(otherPool));
  let scheduleOpen = $state(false);
  let s = $state({ on: true, frequency: "daily", hour: "3", weekday: "6", pool: "", keep: "7" });
  let restoreOpen = $state(false);
  let deleteOpen = $state(false);
  let chosen = $state<VmBackup | null>(null);
  let restoreName = $state("");
  let restorePool = $state("");

  function editSchedule() {
    s = schedule
      ? { on: true, frequency: schedule.frequency, hour: String(schedule.hour), weekday: String(schedule.weekday), pool: schedule.pool, keep: String(schedule.keep) }
      : { on: true, frequency: "daily", hour: "3", weekday: "6", pool: otherPool(), keep: "7" };
    scheduleOpen = true;
  }
  const keepError = $derived(wholeNumberError(Number(s.keep), 1, 100));
  function scheduleRequest() {
    const config = structuredClone($state.snapshot(details.config));
    if (s.on) {
      const keep = Number(s.keep);
      if (keepError || !s.pool) return null;
      config.backupSchedule = { frequency: s.frequency as "daily" | "weekly", hour: Number(s.hour), weekday: Number(s.weekday), pool: s.pool, keep };
    } else {
      delete config.backupSchedule;
    }
    return { operation: "vm-update", params: { name, config } };
  }
  function describeSchedule() {
    if (!schedule) return t("vm-backup-schedule-off");
    const hour = `${String(schedule.hour).padStart(2, "0")}:00`;
    return schedule.frequency === "weekly"
      ? t("vm-backup-schedule-weekly", { day: t(`weekday-${schedule.weekday}`), hour, pool: homeLabel(homes, schedule.pool), keep: schedule.keep })
      : t("vm-backup-schedule-daily", { hour, pool: homeLabel(homes, schedule.pool), keep: schedule.keep });
  }
  const when = (b: VmBackup) => new Date(b.createdAt * 1000).toLocaleString(dateLocale(), { dateStyle: "medium", timeStyle: "short" });
  const sorted = $derived([...details.backups].sort((a, b) => b.createdAt - a.createdAt));
</script>

<Section title={t("vm-backup-title")} description={t("vm-backup-description")}>
  <Row icon="calendar-clock" title={describeSchedule()} subtitle={t("vm-backup-schedule-hint")}>
    {#snippet trailing()}
      {#if details.backupHealth?.failedAt}<Badge tone="error">{t("vm-backup-failed")}</Badge>
      {:else if details.backupHealth?.overdue}<Badge tone="warning">{t("vm-backup-overdue")}</Badge>{/if}
      <Button onclick={editSchedule}>{t("vm-change")}</Button>
    {/snippet}
  </Row>
  {#each running as job (job.id)}
    <Row icon="refresh-cw" title={t(`vm-job-${job.kind}`, { vm: job.vm })} subtitle={job.detail}>
      {#snippet trailing()}<span class="meter"><Meter label={t(`vm-job-${job.kind}`, { vm: job.vm })} value={job.permille} max={1000} /></span>{/snippet}
    </Row>
  {/each}
  {#if sorted.length === 0}
    <Row icon="archive" title={t("vm-backup-none")} subtitle={t("vm-copy-hint")}>
      {#snippet trailing()}<Button variant="primary" disabled={host.pools.length === 0} onclick={() => { pool = otherPool(); nowOpen = true; }}>{t("vm-backup-now")}…</Button>{/snippet}
    </Row>
  {:else}
  <div class="vm-footer"><Button variant="ghost" icon="archive" disabled={host.pools.length === 0} onclick={() => { pool = otherPool(); nowOpen = true; }}>{t("vm-backup-now")}</Button></div>
  {/if}
</Section>

{#if sorted.length}
<Section title={t("vm-backup-list", { count: sorted.length })}>
  {#each sorted as b (b.id)}
    <div class="backup">
      <Row icon="archive" title={when(b)} subtitle={t("vm-backup-where", { pool: homeLabel(homes, b.pool), size: binaryBytes(b.sizeBytes) }) + " · " + t(b.scheduled ? "vm-backup-scheduled" : "vm-backup-kept")}>
        {#snippet trailing()}
          <span class="vm-when">{relativeTime(b.createdAt)}</span>
          {#if !b.complete}<Badge tone="warning">{t("vm-backup-incomplete")}</Badge>{/if}
          <Button disabled={!b.complete} onclick={() => { chosen = b; restoreName = `${name}-restored`.slice(0, 32); restorePool = homeOptions(homes, [details.config.pool, ...host.pools])[0].value; restoreOpen = true; }}>{t("vm-backup-restore")}</Button>
          <Button variant="ghost" icon="trash-2" onclick={() => { chosen = b; deleteOpen = true; }}>{t("vm-remove")}</Button>
        {/snippet}
      </Row>
      {#if b.files.length}
        <details>
          <summary>{t("vm-backup-files", { count: b.files.length })}</summary>
          <ul>
            {#each b.files as file (file.name)}
              <li><span>{file.name} · {binaryBytes(file.sizeBytes)}</span><span class="vm-mono">{file.sha256}</span></li>
            {/each}
          </ul>
        </details>
      {/if}
    </div>
  {/each}
</Section>
{/if}

<ChangeDialog datasetName={name => homeLabel(homes, name)}
  bind:open={nowOpen}
  icon="archive"
  title={t("vm-backup-now-title", { name })}
  confirm={t("vm-backup-now")}
  done={t("vm-backup-started", { name })}
  request={() => (pool ? { operation: "vm-backup", params: { name, pool } } : null)}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="vm-form">
      <SelectField label={t("vm-backup-pool")} bind:value={pool} options={pools} hint={samePool(pool) ? t("vm-backup-same-pool") : t("vm-backup-pool-hint")} />
      {#if details.config.disks.some((d) => d.source.kind === "physical")}<p class="vm-hint">{t("vm-backup-physical")}</p>{/if}
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog datasetName={name => homeLabel(homes, name)} bind:open={scheduleOpen} icon="calendar-clock" facts={vmFacts(details.config)} title={t("vm-backup-schedule-title", { name })} confirm={t("vm-save")} done={t("vm-backup-schedule-saved")} request={scheduleRequest} ondone={onchanged}>
  {#snippet form()}
    <div class="vm-form">
      <div class="vm-line"><span>{t("vm-backup-schedule-on")}</span><Switch label={t("vm-backup-schedule-on")} bind:checked={s.on} /></div>
      {#if s.on}
        <div class="vm-grid">
          <SelectField label={t("vm-backup-frequency")} bind:value={s.frequency} options={[{ value: "daily", label: t("vm-backup-daily") }, { value: "weekly", label: t("vm-backup-weekly") }]} />
          {#if s.frequency === "weekly"}
            <SelectField label={t("vm-backup-weekday")} bind:value={s.weekday} options={DAYS.map((d) => ({ value: String(d), label: t(`weekday-${d}`) }))} />
          {/if}
          <SelectField label={t("vm-backup-hour")} bind:value={s.hour} options={Array.from({ length: 24 }, (_, h) => ({ value: String(h), label: `${String(h).padStart(2, "0")}:00` }))} />
        </div>
        <div class="vm-grid">
          <SelectField label={t("vm-backup-pool")} bind:value={s.pool} options={homeOptions(homes, host.pools, schedule ? [schedule.pool] : [])} />
          <TextField type="number" label={t("vm-backup-keep")} need={keepError} bind:value={s.keep} />
        </div>
        {#if samePool(s.pool)}<p class="vm-hint">{t("vm-backup-same-pool")}</p>{/if}
      {/if}
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog datasetName={name => homeLabel(homes, name)}
  bind:open={restoreOpen}
  icon="history"
  facts={chosen ? [{ label: t("vm-plan-vm"), value: name }, { label: t("vm-backup-from"), value: when(chosen) }, { label: t("vm-backup-pool"), value: pools.find((p) => p.value === chosen!.pool)?.label ?? homeLabel(homes, chosen.pool) }] : []}
  title={t("vm-backup-restore-title")}
  confirm={t("vm-backup-restore")}
  done={t("vm-backup-restore-started", { name: restoreName })}
  request={() => (chosen && NAME.test(restoreName) && restorePool ? { operation: "vm-backup-restore", params: { backup: chosen.id, name: restoreName, pool: restorePool } } : null)}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="vm-form">
      <p class="vm-hint">{t("vm-backup-restore-hint", { when: chosen ? when(chosen) : "" })}</p>
      <TextField label={t("vm-name")} bind:value={restoreName} hint={t("vm-backup-restore-name-hint")} error={restoreName && !NAME.test(restoreName) ? t("vm-name-invalid") : undefined} />
      {#if chosen && restoreName && restoreName !== chosen.vm && chosen.files.some((f) => f.name === "tpm.tar" || f.name === "nvram.fd")}
        <p>{t("vm-backup-restore-identity")}</p>
      {/if}
      <SelectField label={t("vm-pool")} bind:value={restorePool} options={pools} />
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog datasetName={name => homeLabel(homes, name)}
  icon="trash-2"
  bind:open={deleteOpen}
  title={t("vm-backup-delete-title")}
  confirm={t("vm-remove")}
  destructive
  done={t("vm-backup-deleted")}
  request={() => (chosen ? { operation: "vm-backup-delete", params: { backup: chosen.id } } : null)}
  ondone={onchanged}
/>

<style>
  .meter { width: 120px; }
  .backup details { padding: 0 var(--enz-space-5) var(--enz-space-3) calc(var(--enz-space-5) + 24px + var(--enz-space-5)); font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .backup summary { cursor: pointer; width: fit-content; }
  .backup ul { margin: var(--enz-space-2) 0 0; padding: 0; list-style: none; display: flex; flex-direction: column; gap: var(--enz-space-2); }
  .backup li { display: flex; flex-direction: column; }
</style>
