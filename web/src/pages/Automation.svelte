<script lang="ts">
  import { dateLocale, t } from "../lib/i18n";
  import { onMount } from "svelte";
  import { api } from "../lib/api/client";
  import { validateCron } from "../lib/automation/cron";
  import { describe } from "../lib/errors";
  import { browserTimeZones, zoneLabel } from "../lib/timezones";
  import { Badge, Button, Dialog, PageHeader, Question, Row, Section, Select, SelectField, TextArea, TextField } from "../lib/ui";
  import Terminal from "./Terminal.svelte";
  import { pollVisible } from "../lib/poll";

  type Mode = "root" | "sandbox";
  type Draft = {name:string; mode:Mode; source:string; cron:string; zone:string};
  type Script = {next:string|null; id:string; generation:string; digest:string; armed:boolean; draft:Draft};
  type Library = {actor?:string;scripts:Script[]; enabled:boolean; zone:string};
  type Run = {id:string; mode:Mode; dry_run:boolean; actor:string; trigger:string; started:number; status:string; output:string; truncated:boolean};
  const report = `jq -r '.disks[] | select(.usedPercent >= 80) | "\\(.name) \\(.usedPercent)%"' /report.json
jq -r '.unavailable[] | "Unavailable: \\(.)"' /report.json`;
  const preview = `set -eu
source=/srv/pools/media
destination=/srv/pools/backup
mountpoint -q "$source"
mountpoint -q "$destination"
rsync -a --dry-run --itemize-changes -- "$source/" "$destination/"`;
  let library = $state<Library>({scripts:[],enabled:false,zone:"UTC"});
  let saved = $state<Script>();
  let draft = $state<Draft>({name:t("ui-automation-disk-check"),mode:"sandbox",source:report,cron:"",zone:"UTC"});
  let runs = $state<Run[]>([]);
  let busy = $state(false);
  let error = $state("");
  let terminalError = $state("");
  let code = $state("");
  let pending = $state("");
  let challenge = $state("");
  let terminal = $state<{id:string;root:boolean}>();
  let terminalMode = $state<Mode>("sandbox");
  let root = $derived(draft.mode === "root");
  let timeZones = $derived([...new Set([library.zone, draft.zone, ...browserTimeZones()].filter(Boolean))].sort((a, b) => a.localeCompare(b)));
  let changed = $derived(!saved || JSON.stringify(draft) !== JSON.stringify(saved.draft));
  const modes = $derived([
    { value: "sandbox", label: t("ui-automation-sandbox") },
    ...(library.enabled || draft.mode === "root" ? [{ value: "root", label: t("ui-automation-full-access-root") }] : []),
  ]);
  let cronError = $derived(validateCron(draft.cron));
  let needsCode = $derived(pending === "terminal-open" ? terminalMode === "root" : root && ["run","arm"].includes(pending));

  function triggerLabel(trigger: string): string {
    if (trigger === "manual") return t("ui-automation-trigger-manual");
    if (trigger === "cron") return t("ui-automation-trigger-scheduled");
    return trigger;
  }
  function statusLabel(status: string): string {
    if (status === "exit 0") return t("ui-automation-status-finished");
    if (status === "running") return t("ui-automation-status-running");
    if (status === "interrupted") return t("ui-automation-status-stopped");
    if (status === "launch failed") return t("ui-automation-status-not-started");
    const m = /^exit (-?\d+)$/.exec(status);
    if (m) return t("ui-automation-status-failed", { code: m[1] });
    return status;
  }
  let pendingSwitch = $state<(() => void) | null>(null);
  function hasUnsavedEdits(): boolean {
    if (saved) return changed;
    return Boolean(draft.name.trim() || draft.source.trim() || draft.cron.trim());
  }
  function guardedSwitch(apply: () => void) {
    if (hasUnsavedEdits()) {
      pendingSwitch = apply;
    } else {
      apply();
    }
  }
  function select(s?: Script) {
    saved = s;
    draft = s ? {...s.draft} : {name:"",mode:"sandbox",source:"",cron:"",zone:library.zone};
    runs = [];
    code = pending = error = "";
    void history();
  }
  async function history() {
    const id = saved?.id;
    if (!id) return;
    try {
      const result = await api.automation<Run[]>({action:"history",id});
      if (saved?.id === id) runs = result;
    } catch { error = t("ui-automation-could-not-read-the-run-history"); }
  }
  async function refresh(id?:string) {
    library = await api.automation<Library>({action:"list"});
    if (id) select(library.scripts.find(s => s.id === id));
  }
  onMount(() => {
    void refresh().then(() => {
      if (library.scripts.length) select(library.scripts[0]);
      else draft.zone = library.zone;
    }).catch(() => error = t("ui-automation-automation-is-unavailable"));
    return pollVisible(() => { if (runs.some(r => r.status === "running")) void history(); }, 2000);
  });
  async function act(action:string, runId?:string) {
    if (busy) return;
    busy = true;
    error = "";
    terminalError = "";
    try {
      const res = await api.automation<{id:string;selected?:string}>({
        action, id: runId ?? saved?.id ?? "", generation:saved?.generation ?? "",
        ...(action === "save" ? {draft} : {}), ...(action === "terminal-open" ? {mode:terminalMode} : {}),
        ...(needsCode ? {code,challenge} : {}),
      });
      pending = "";
      if (action === "terminal-open") terminal = {id:res.id,root:terminalMode === "root"};
      else if (action === "delete") {select(); await refresh();}
      else if (action === "run" || action === "stop") await history();
      else await refresh(res.selected);
    } catch (e) { pending = ""; const msg = describe(e) || t("ui-automation-request-failed"); if (action === "terminal-open") terminalError = msg; else error = msg; }
    finally { code = ""; busy = false; }
  }
  async function review(action:string) {
    code = error = terminalError = "";
    if (action === "terminal-open" && terminalMode === "root" && !library.enabled) {
      terminalError = t("ui-automation-full-access-is-off-press-alt");
      return;
    }
    pending = action;
    challenge = "";
    if (!needsCode) return;
    busy = true;
    try {
      const result = await api.automation<{challenge:string}>({action,id:saved?.id ?? "",generation:saved?.generation ?? "",...(action==="terminal-open"?{mode:terminalMode}:{})});
      challenge = result.challenge;
    } catch (e) {
      pending = "";
      const msg = describe(e) || t("ui-automation-cannot-request-approval");
      if (action === "terminal-open") terminalError = msg;
      else error = msg;
    } finally { busy = false; }
  }
</script>

<PageHeader title={t("ui-automation-access-automation")} description={t("ui-automation-run-bash-scripts-schedule-recurring-tasks")}>
  {#snippet actions()}<Button disabled={busy || !!pending} onclick={() => guardedSwitch(() => select())}>{t("ui-automation-new-script")}</Button>{/snippet}
</PageHeader>
{#if error}<p role="alert">{error}</p>{/if}
<Dialog
  bind:open={() => !!pending, (v) => { if (!v && !busy) pending = code = ""; }}
  dismissible={!busy}
  icon={pending === "terminal-open" ? "monitor" : pending === "delete" ? "trash-2" : pending === "arm" ? "calendar-clock" : "play"}
  facts={pending !== "terminal-open" && saved
    ? [
        { label: t("ui-automation-name"), value: saved.draft.name },
        { label: t("ui-automation-mode"), value: saved.draft.mode === "root" ? t("ui-automation-full-access-root") : t("ui-automation-sandbox") },
      ]
    : []}
  title={pending === "terminal-open" ? t("ui-automation-open-terminal") : pending === "delete" ? t("ui-automation-delete-script") : pending === "arm" ? t("ui-automation-arm-schedule") : t("ui-automation-run-once")}
>
  <div class="ask">
    {#if pending !== "terminal-open" && saved}
      <pre>{saved.draft.source}</pre>
      {#if pending === "arm"}<p>{t("ui-automation-approval-by")} {library.actor} · {saved.draft.cron} · {saved.draft.zone}{t("ui-automation-this-schedule-survives-sign-out-and")}</p>{/if}
    {/if}
    {#if needsCode}
      <strong>{t("ui-automation-full-access-root-can-erase-disks")}</strong>
      <TextField label={t("ui-automation-fresh-root-authenticator-code")} hint={t("ui-automation-each-code-works-once-wait-for")} type="password" inputmode="numeric" autocomplete="off" bind:value={code} />
    {/if}
  </div>
  {#snippet actions()}
    <Button disabled={busy} onclick={() => {pending = code = "";}}>{t("ui-certificate-cancel")}</Button>
    <Button variant={needsCode || pending === "delete" ? "destructive" : "primary"} disabled={busy || (needsCode && code.length !== 6)} onclick={() => act(pending)}>{pending === "terminal-open" ? t("ui-automation-open-terminal") : pending === "delete" ? t("ui-automation-delete") : pending === "arm" ? t("ui-automation-arm-schedule-2") : t("ui-automation-run-once-2")}</Button>
  {/snippet}
</Dialog>
<Question
  bind:open={() => !!pendingSwitch, (v) => { if (!v) pendingSwitch = null; }}
  icon="file-text"
  title={t("ui-automation-discard-title")}
  text={t("ui-automation-discard-body")}
  confirm={t("ui-automation-discard-confirm")}
  destructive
  onconfirm={() => { const fn = pendingSwitch; pendingSwitch = null; fn?.(); }}
/>
{#if terminal}
  <Terminal id={terminal.id} root={terminal.root} close={() => {terminal = undefined; terminalMode = "sandbox";}} />
{:else}
  <Section title={t("ui-automation-terminal")}>
    <Row icon="monitor" title={t("ui-automation-interactive-bash")} subtitle={t("ui-automation-no-transcripts-closes-after-10-minutes")}>
      {#snippet trailing()}
      <Select
        label={t("ui-automation-terminal-mode")}
        disabled={!!pending || busy}
        bind:value={() => terminalMode, (v) => { terminalMode = v as Mode; terminalError = ""; }}
        options={[{ value: "sandbox", label: t("ui-automation-sandbox") }, { value: "root", label: t("ui-automation-full-access-root") }]}
      />
      <Button disabled={busy || !!pending || (terminalMode === "root" && !library.enabled)} onclick={() => terminalMode === "root" ? review("terminal-open") : act("terminal-open")}>{t("ui-automation-open-terminal")}</Button>
      {/snippet}
    </Row>
    {#if terminalMode === "root" && !library.enabled}
      <p class="terminal-note" role="alert">{t("ui-automation-full-access-is-off-press-alt")}</p>
    {:else if terminalError}
      <p class="terminal-note" role="alert">{terminalError}</p>
    {/if}
  </Section>
{/if}
<Section title={t("ui-automation-scripts")} description={library.enabled ? t("ui-automation-full-access-is-available-new-scripts") : t("ui-automation-full-access-is-off-press-alt")}>
  <fieldset disabled={busy || !!pending} class="stack">
    <div class="buttons">
      {#each library.scripts as s}<Button variant={s.id === saved?.id ? "primary" : "default"} onclick={() => { if (s.id !== saved?.id) guardedSwitch(() => select(s)); }}>{s.draft.name}{s.armed ? " "+t("ui-automation-armed") : ""}</Button>{/each}
      <Button variant="ghost" icon="plus" onclick={() => guardedSwitch(() => {select();draft.name="Disk check";draft.source=report;})}>{t("ui-automation-disk-check-example")}</Button>
      <Button variant="ghost" icon="plus" disabled={!library.enabled} onclick={() => guardedSwitch(() => {select();draft.name="Nightly rsync preview";draft.mode="root";draft.source=preview;draft.cron="0 2 * * *";})}>{t("ui-automation-rsync-preview")}</Button>
    </div>
    <div class="fields">
      <TextField label={t("ui-automation-name")} maxlength={100} need={!draft.name.trim() && t("form-script")} bind:value={draft.name} />
      <SelectField label={t("ui-automation-mode")} bind:value={() => draft.mode, (v) => (draft.mode = v as Mode)} options={modes} />
    </div>
    {#if draft.source === report}<small>{t("ui-automation-example-output-media-87-no-output")}</small>{/if}
    {#if draft.source === preview}<strong>{t("ui-automation-preview-only-no-files-copied-set")}</strong>{/if}
    <TextArea label={t("ui-automation-bash-source")} rows={9} need={!draft.source.trim()} bind:value={draft.source} />
    <div class="fields">
      <TextField label={t("ui-automation-cron-schedule-optional")} placeholder="0 2 * * *" need={!!cronError} bind:value={draft.cron} error={cronError || undefined} />
      <SelectField label={t("ui-automation-time-zone")} bind:value={draft.zone} options={timeZones.map((z) => ({ value: z, label: zoneLabel(z) }))} />
    </div>
    {#if saved?.armed && !changed && draft.cron}
      <small>{saved.next ? t("ui-automation-next-run") + " · " + saved.next.replace("T"," ") + " " + draft.zone : t("ui-automation-no-matching-time-in-eight-years")}</small>
    {/if}
    <div class="buttons">
      {#if saved}<Badge tone={saved.armed ? "success" : "neutral"}>{saved.armed ? t("ui-automation-armed-2") : t("ui-automation-disarmed")}</Badge>{/if}
      <small>{t("ui-automation-minute-hour-day-of-month-month")}</small>
    </div>
    <div class="buttons">
      <Button variant="primary" disabled={!changed && !!draft.name.trim() && !!draft.source.trim()} invalid={!draft.name.trim() || !draft.source.trim() || !!cronError} onclick={() => act("save")}>{t("ui-automation-save")}</Button>
      <Button disabled={changed || (root && !library.enabled)} onclick={() => review("run")}>{t("ui-automation-run-once-2")}</Button>
      {#if saved?.armed}<Button onclick={() => act("disarm")}>{t("ui-automation-disarm")}</Button>{:else}<Button disabled={changed || !draft.cron || (root && !library.enabled)} onclick={() => review("arm")}>{t("ui-automation-arm-schedule-2")}</Button>{/if}
      {#if saved}<Button variant="ghost" onclick={() => review("delete")}>{t("ui-automation-delete")}</Button>{/if}
    </div>
  </fieldset>
</Section>
{#if saved}
  <Section title={t("ui-automation-run-history")}>
    {#snippet actions()}<Button onclick={history}>{t("ui-automation-access-refresh")}</Button>{/snippet}
    <div class="stack">
      {#each runs as run}
        <details open={run === runs[0]}>
          <summary>{new Date(run.started*1000).toLocaleString(dateLocale())} · {run.mode === "root" ? t("ui-automation-full-access-root") : t("ui-automation-sandbox")} · {run.dry_run ? t("ui-automation-preview-only-no-files-copied")+" " : ""}{run.actor} · {triggerLabel(run.trigger)} · {statusLabel(run.status)}</summary>
          {#if run.mode === "sandbox"}<small>{t("ui-automation-report-age-at-refresh")} {Math.max(0, Math.floor(Date.now()/1000)-run.started)} s</small>{/if}
          {#if run.status === "running"}<Button target={new Date(run.started*1000).toLocaleString(dateLocale())} onclick={() => act("stop",run.id)}>{t("ui-automation-stop")}</Button>{/if}
          <pre>{run.output}{run.truncated ? "\nOutput truncated." : ""}</pre>
        </details>
      {:else}<small>{t("ui-automation-no-runs-yet")}</small>{/each}
    </div>
  </Section>
{/if}
<style>
  .stack {display:flex;flex-direction:column;gap:var(--enz-space-4)}
  .ask {display:flex;flex-direction:column;gap:var(--enz-space-5)}
  .ask pre {margin:0;padding:var(--enz-space-4) var(--enz-space-5);border-radius:var(--enz-shape-row);background:var(--enz-surface-alt);color:var(--enz-text)}
  .ask p {margin:0}
  .stack {padding:var(--enz-space-7);border:0;min-width:0;margin:0}
  .buttons {display:flex;gap:var(--enz-space-4);align-items:center;flex-wrap:wrap}
  .fields {display:grid;grid-template-columns:repeat(auto-fit,minmax(min(220px,100%),1fr));gap:var(--enz-space-5);align-items:start}
  pre {font:14px/1.5 monospace;white-space:pre-wrap;overflow-wrap:anywhere;max-height:24rem;overflow:auto}
  small {color:var(--enz-text-muted)}
  [role=alert] {color:var(--enz-error)}
  .terminal-note {margin:0;padding:0 var(--enz-space-7) var(--enz-space-5)}
  summary {cursor:pointer}
</style>
