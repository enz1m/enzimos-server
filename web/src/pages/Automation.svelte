<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/api/client";
  import { Badge, Button, PageHeader, Row, Section } from "../lib/ui";
  import Terminal from "./Terminal.svelte";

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
  let draft = $state<Draft>({name:"Disk check",mode:"sandbox",source:report,cron:"",zone:"UTC"});
  let runs = $state<Run[]>([]);
  let busy = $state(false);
  let error = $state("");
  let code = $state("");
  let pending = $state("");
  let challenge = $state("");
  let terminal = $state<{id:string;root:boolean}>();
  let terminalMode = $state<Mode>("sandbox");
  let root = $derived(draft.mode === "root");
  let changed = $derived(!saved || JSON.stringify(draft) !== JSON.stringify(saved.draft));
  let needsCode = $derived(pending === "terminal-open" ? terminalMode === "root" : root && ["run","arm"].includes(pending));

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
    } catch { error = "Could not read the run history."; }
  }
  async function refresh(id?:string) {
    library = await api.automation<Library>({action:"list"});
    if (id) select(library.scripts.find(s => s.id === id));
  }
  onMount(() => {
    void refresh().then(() => {
      if (library.scripts.length) select(library.scripts[0]);
      else draft.zone = library.zone;
    }).catch(() => error = "Automation is unavailable.");
    const timer = setInterval(() => { if (runs.some(r => r.status === "running")) void history(); }, 2000);
    return () => clearInterval(timer);
  });
  async function act(action:string, runId?:string) {
    if (busy) return;
    busy = true;
    error = "";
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
    } catch (e) { pending = ""; error = e instanceof Error ? e.message : "Request failed."; }
    finally { code = ""; busy = false; }
  }
  async function review(action:string) {
    code = error = "";
    pending = action;
    challenge = "";
    if (!needsCode) return;
    busy = true;
    try {
      const result = await api.automation<{challenge:string}>({action,id:saved?.id ?? "",generation:saved?.generation ?? "",...(action==="terminal-open"?{mode:terminalMode}:{})});
      challenge = result.challenge;
    } catch (e) {
      pending = "";
      error = e instanceof Error ? e.message : "Cannot request approval.";
    } finally { busy = false; }
  }
</script>

<PageHeader title="Automation" description="Run Bash scripts, schedule recurring tasks and open a terminal.">
  {#snippet actions()}<Button disabled={busy || !!pending} onclick={() => select()}>New script</Button>{/snippet}
</PageHeader>
{#if error}<p role="alert">{error}</p>{/if}
{#if pending}
  <Section title={pending === "terminal-open" ? "Open terminal" : pending === "delete" ? "Delete script?" : pending === "arm" ? "Arm schedule?" : "Run once?"}>
    <div class="stack">
      {#if pending !== "terminal-open" && saved}
        <strong>{saved.draft.name} · {saved.draft.mode === "root" ? "Full access (root)" : "Sandbox"}</strong>
        <pre>{saved.draft.source}</pre>
        {#if pending === "arm"}<p>Approval by {library.actor} · {saved.draft.cron} · {saved.draft.zone}. This schedule survives sign-out and account changes until disarmed or edited. Turning off full access or rotating the authenticator revokes root schedules.</p>{/if}
      {/if}
      {#if needsCode}
        <strong>Full access (root) can erase disks, read secrets and permanently change this server.</strong>
        <label>Fresh root authenticator code<input type="password" maxlength="6" inputmode="numeric" autocomplete="off" bind:value={code} /></label>
        <small>Each code works once. Wait for the next code if you just used one.</small>
      {/if}
      <div class="buttons"><Button disabled={busy} onclick={() => {pending = code = "";}}>Cancel</Button>
        <Button variant={needsCode || pending === "delete" ? "destructive" : "primary"} disabled={busy || (needsCode && code.length !== 6)} onclick={() => act(pending)}>Confirm</Button></div>
    </div>
  </Section>
{/if}
{#if terminal}
  <Terminal id={terminal.id} root={terminal.root} close={() => {terminal = undefined; terminalMode = "sandbox";}} />
{:else}
  <Section title="Terminal">
    <Row icon="monitor" title="Interactive Bash" subtitle="No transcripts. Closes after 10 minutes without input or one hour total.">
      {#snippet trailing()}
      <select aria-label="Terminal mode" disabled={!!pending || busy} bind:value={terminalMode}><option value="sandbox">Sandbox</option><option value="root" disabled={!library.enabled}>Full access (root)</option></select>
      <Button disabled={busy || !!pending} onclick={() => terminalMode === "root" ? review("terminal-open") : act("terminal-open")}>Open terminal</Button>
      {/snippet}
    </Row>
  </Section>
{/if}
<Section title="Scripts" description={library.enabled ? "Full access is available. New scripts use Sandbox." : "Full access is off. Press Alt+F2 on this server to enroll."}>
  <fieldset disabled={busy || !!pending} class="stack">
    {#if library.scripts.length}
      <div class="buttons">{#each library.scripts as s}<Button variant={s.id === saved?.id ? "primary" : "default"} onclick={() => select(s)}>{s.draft.name}{s.armed ? " · Armed" : ""}</Button>{/each}</div>
    {/if}
    <div class="buttons"><Button onclick={() => {select();draft.name="Disk check";draft.source=report;}}>Disk check example</Button>
      <Button disabled={!library.enabled} onclick={() => {select();draft.name="Nightly rsync preview";draft.mode="root";draft.source=preview;draft.cron="0 2 * * *";}}>Rsync preview</Button></div>
    <div class="buttons">
      <label>Name<input bind:value={draft.name} maxlength="100" /></label>
      <label>Mode<select bind:value={draft.mode}><option value="sandbox">Sandbox</option><option value="root" disabled={!library.enabled}>Full access (root)</option></select></label>
      <Badge tone={root ? "warning" : "neutral"}>{root ? "Full access (root)" : "Sandbox"}</Badge>
      {#if saved}<Badge tone={saved.armed ? "success" : "neutral"}>{saved.armed ? "Armed" : "Disarmed"}</Badge>{/if}
    </div>
    {#if draft.source === report}<small>Example output · media 87%. No output means no reported disk reached 80%. Each launch refreshes /report.json.</small>{/if}
    {#if draft.source === preview}<strong>Preview only — no files copied. Set both mount paths before running.</strong>{/if}
    <label>Bash source<textarea rows="9" spellcheck="false" bind:value={draft.source}></textarea></label>
    <div class="buttons">
      <label>Cron schedule (optional)<input placeholder="0 2 * * *" bind:value={draft.cron} /></label>
      <label>Time zone<input bind:value={draft.zone} /></label>
    </div>
    {#if saved && !changed && draft.cron}
      <small>{saved.next ? (saved.armed ? "Next run" : "Next if armed") + " · " + saved.next.replace("T"," ") + " " + draft.zone : "No matching time in eight years."}</small>
    {/if}
    <small>Minute, hour, day of month, month, weekday. Saving disarms this script. Run and Arm use the saved revision.</small>
    <div class="buttons">
      <Button variant="primary" disabled={!changed || !draft.name.trim() || !draft.source.trim()} onclick={() => act("save")}>Save</Button>
      <Button disabled={changed || (root && !library.enabled)} onclick={() => review("run")}>Run once</Button>
      {#if saved?.armed}<Button onclick={() => act("disarm")}>Disarm</Button>{:else}<Button disabled={changed || !draft.cron || (root && !library.enabled)} onclick={() => review("arm")}>Arm schedule</Button>{/if}
      {#if saved}<Button variant="ghost" onclick={() => review("delete")}>Delete</Button>{/if}
    </div>
  </fieldset>
</Section>
{#if saved}
  <Section title="Run history">
    {#snippet actions()}<Button onclick={history}>Refresh</Button>{/snippet}
    <div class="stack">
      {#each runs as run}
        <details open={run === runs[0]}>
          <summary>{new Date(run.started*1000).toLocaleString()} · {run.mode === "root" ? "Full access (root)" : "Sandbox"} · {run.dry_run ? "Preview only — no files copied · " : ""}{run.actor} · {run.trigger} · {run.status}</summary>
          {#if run.mode === "sandbox"}<small>Report age at refresh · {Math.max(0, Math.floor(Date.now()/1000)-run.started)} s</small>{/if}
          {#if run.status === "running"}<Button onclick={() => act("stop",run.id)}>Stop</Button>{/if}
          <pre>{run.output}{run.truncated ? "\nOutput truncated." : ""}</pre>
        </details>
      {:else}<small>No runs yet.</small>{/each}
    </div>
  </Section>
{/if}
<style>
  .stack,label {display:flex;flex-direction:column;gap:var(--enz-space-4)}
  .stack {padding:var(--enz-space-7);border:0;min-width:0;margin:0}
  .buttons {display:flex;gap:var(--enz-space-4);align-items:center;flex-wrap:wrap}
  label {gap:var(--enz-space-2);flex:1;min-width:150px}
  input,textarea,select {font:inherit;color:var(--enz-text);background:var(--enz-field);border:1px solid var(--enz-field-border);border-radius:var(--enz-shape-field);padding:8px}
  pre,textarea {font:14px/1.5 monospace;white-space:pre-wrap;overflow-wrap:anywhere;max-height:24rem;overflow:auto}
  small {color:var(--enz-text-muted)}
  [role=alert] {color:var(--enz-error)}
  summary {cursor:pointer}
</style>
