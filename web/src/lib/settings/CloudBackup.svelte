<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../api/client";
  import { Button, Row, Section, Select, TextField } from "../ui";

  import { restoreChoices, type Source } from "./cloudRestore";
  type Policy = { sources: string[]; limit: number; keep: number; hour: number | null };
  type Snapshot = { id: string; time: string; host: string };
  type Entry = { path: string; type: "file" | "dir"; size: number };
  type Job = { id: string; action: string; done: boolean; bytes: number; total: number;
    phase: string; error?: string; data?: Snapshot[] | Entry[] | {restored: string} };
  type Status = { plan?: {kind: string; endpoint: string; policy: Policy}; last?: number; due?: number; job?: Job };

  let status = $state<Status>({});
  let sources = $state<Source[]>([]);
  let open = $state(false), busy = $state(false), error = $state(""), notice = $state("");
  let kind = $state("s3"), endpoint = $state(""), region = $state(""), access = $state("");
  let confirmPassword = $state("");
  let secret = $state(""), hostKey = $state(""), password = $state(""), currentPassword = $state("");
  let selected = $state<string[]>(["config"]), keep = $state("14"), limit = $state("0"), hour = $state("off");
  let snapshots = $state<Snapshot[]>([]), entries = $state<Entry[]>([]);
  let snapshot = $state(""), folder = $state("/"), file = $state(""), destination = $state(""), name = $state("");
  let running = $derived(status.job && !status.job.done);
  let locked = $derived(busy || running);
  let disconnecting = $state(false);
  let lastJob = "";
  const time = (stamp: number) => new Date(stamp * 1000).toLocaleString();
  const leaf = (path: string) => path.slice(path.lastIndexOf("/") + 1);
  const bytes = (n: number) => n < 1024 ? n + " B" : n < 1048576 ? Math.round(n / 1024) + " KiB" : (n / 1048576).toFixed(1) + " MiB";
  let restoringFolder = $derived(!!file && file === folder);
  let choices = $derived(restoreChoices(file, sources, restoringFolder));
  let invalidFolder = $derived(restoringFolder && (!name.trim() || name.includes("/") || name === "." || name === ".."));
  let samePath = $derived(!restoringFolder && sources.some(s => s.id === destination && s.path + "/" + name === file));
  function policy(): Policy {
    return {sources:selected, keep:Number(keep), limit:Number(limit), hour:hour==="off" ? null : Number(hour)};
  }
  function apply(next: Status, reset: boolean) {
    status = next;
    const job = status.job;
    if (job?.done && lastJob !== job.id) {
      lastJob = job.id;
      if (!job.error) {
        if (job.action==="snapshots") snapshots = job.data as Snapshot[];
        if (job.action==="browse" && snapshot) entries = job.data as Entry[];
        if (job.action==="restore") notice = "Recovered to " + (job.data as {restored:string}).restored;
        if (job.action==="connect" || job.action==="init") reset = true;
      }
    }
    if (reset && status.plan) {
      const p=status.plan.policy;
      selected = [...p.sources]; keep = String(p.keep); limit = String(p.limit); hour = String(p.hour ?? "off");
    }
  }
  async function send(action: string, args: object = {}, reset = false) {
    if (busy) return;
    busy = true;
    error = "";
    if (action !== "status") notice = "";
    try {
      apply(await api.cloudBackup<Status>(action,args),reset);
      if (action==="policy") notice = "Backup plan saved.";
      if (action==="disconnect") {
        disconnecting=false; snapshots=[]; snapshot=file=""; entries=[]; selected=["config"]; hour="off";
      }
    } catch (e) { error = e instanceof Error ? e.message : "Could not reach the backup service."; }
    finally {
      if (["init","connect","disconnect"].includes(action)) currentPassword=secret=password=confirmPassword="";
      busy=false;
    }
  }
  async function toggle() {
    open=!open;
    currentPassword=secret=password=confirmPassword="";
    disconnecting=false;
    if (open) {
      await send("status",{},true);
      try { sources=await api.cloudBackup<Source[]>("sources"); }
      catch { error="Could not list mounted shares and apps."; }
    }
  }
  function setup(action:string) {
    void send(action,{currentPassword,plan:{kind,endpoint,region,access,secret,hostKey,password,...policy()}});
  }
  function browse(id:string,path:string) {
    snapshot=id;folder=path;file="";entries=[];
    void send("browse",{snapshot,path});
  }
  function choose(path:string) {
    file=path;
    name=choices.name;
    destination=choices.destination;
  }
  onMount(() => {
    void send("status",{},true);
    const timer=setInterval(()=>{if (running || open) void send("status");},2500);
    return ()=>clearInterval(timer);
  });
</script>

<Section title="Off-site backup" description="Keep an encrypted copy on another server or in object storage.">
  <Row icon="archive" title={status.plan?.endpoint || "Cloud repository"}
    subtitle={status.last ? "Last backup " + time(status.last) : status.plan ? "No successful backup yet" : "S3, Backblaze B2, Cloudflare R2, MinIO or SFTP"}>
    {#snippet trailing()}<Button disabled={busy} onclick={toggle}>{open ? "Close" : status.plan ? "Manage" : "Set up"}</Button>{/snippet}
  </Row>
  {#if running && status.job}
    <Row icon="refresh-cw" title={status.job.phase || status.job.action}
      subtitle={bytes(status.job.bytes || 0) + (status.job.total ? " of " + bytes(status.job.total) : "")}>
      {#snippet trailing()}<Button disabled={busy} onclick={()=>send("cancel")}>Cancel</Button>{/snippet}
    </Row>
  {/if}
  {#if error || status.job?.error}<p class="error" role="alert">{error || status.job?.error}</p>{/if}
  {#if open}
    <div class="panel">
      {#if notice}<p role="status">{notice}</p>
      {:else if status.job?.done && !status.job.error}<p role="status">Completed · {status.job.action}</p>{/if}
      {#if !status.plan}
        <p>Use a dedicated bucket prefix or folder. Save the repository password somewhere else. You’ll need it to recover your files and open the settings backup.</p>
        <div class="grid">
          <div>Storage · <Select label="Storage" onchange={()=>{secret=access=hostKey=endpoint=region="";}} bind:value={kind} options={[{value:"s3",label:"S3 compatible"},{value:"sftp",label:"SFTP"}]} /></div>
          <TextField label="Repository URL" bind:value={endpoint} placeholder={kind==="s3" ? "https://s3.example.com/bucket/server" : "sftp://host:22/absolute/path"} />
          {#if kind==="s3"}
            <TextField label="Region (optional)" bind:value={region} />
            <TextField label="Access key ID" bind:value={access} />
            <TextField label="Secret access key" type="password" bind:value={secret} autocomplete="off" />
          {:else}
            <TextField label="SSH username" bind:value={access} />
            <TextField label="Verified host public key" placeholder="ssh-ed25519 …" bind:value={hostKey} />
            <label>Dedicated private key without passphrase<textarea rows="4" bind:value={secret} spellcheck="false" autocomplete="off"></textarea></label>
          {/if}
          <TextField label="Repository password · 12 characters minimum" type="password" bind:value={password} autocomplete="new-password" />
          <TextField label="Repeat password for a new repository" type="password" bind:value={confirmPassword} autocomplete="new-password" />
          <TextField label="Current dashboard password" type="password" bind:value={currentPassword} autocomplete="current-password" />
        </div>
        <div class="actions">
          <Button disabled={locked || password.length<12 || !currentPassword} onclick={()=>setup("connect")}>Test and connect existing</Button>
          <Button variant="primary" disabled={locked || password.length<12 || !currentPassword || confirmPassword!==password} onclick={()=>setup("init")}>Create new repository</Button>
        </div>
      {:else}
        <div class="actions">
          <Button variant="primary" disabled={locked || !status.plan.policy.sources.length} onclick={()=>send("backup")}>Back up now</Button>
          <Button disabled={locked} onclick={()=>send("check")}>Verify all data</Button>
          <Button disabled={locked} onclick={()=>{snapshot=file=""; snapshots=[]; void send("snapshots");}}>Browse snapshots</Button>
        </div>
        {#if snapshots.length && !snapshot}
          <div class="list">
            {#each snapshots as point}
              <Button disabled={locked} onclick={()=>browse(point.id,"/")}>{new Date(point.time).toLocaleString()} · {point.id.slice(0,8)}</Button>
            {/each}
          </div>
        {:else if status.job?.action==="snapshots" && status.job.done && !status.job.error && !snapshots.length}
          <p>No snapshots yet.</p>
        {/if}
        {#if snapshot}
          <strong>{snapshot.slice(0,8)} · {folder}</strong>
          <div class="list">
            <Button disabled={locked} onclick={()=>{if(folder==="/"){snapshot=file="";}else browse(snapshot,folder.slice(0,folder.lastIndexOf("/"))||"/");}}>← Back</Button>
            {#if folder !== "/"}
              <Button disabled={locked} onclick={()=>choose(folder)}>Restore this folder…</Button>
            {/if}
            {#each entries as entry}
              <Button disabled={locked} onclick={()=>entry.type==="dir"? browse(snapshot,entry.path) : choose(entry.path)}>
                {leaf(entry.path)}{entry.type==="dir" ? " /" : " · "+bytes(entry.size||0)}
              </Button>
            {/each}
          </div>
          {#if file}
            {#if restoringFolder}
              <p>Recover {file} into a new folder at the top of a classic share. Existing folders are never merged or replaced. Folders containing links or special files cannot be restored as a group.</p>
            {:else}
            <p>{file} · Existing files are never replaced. Stop the app before recovering its live data. Smart shares require editor access and an existing folder. Use a classic share for files over 8 MiB.</p>
            {/if}
            {#if choices.options.length}
              <div>Restore to · <Select label="Restore to" bind:value={destination} options={choices.options} /></div>
              {#if destination && destination!=="original"}<TextField label={restoringFolder ? "New folder name" : "New relative path"} bind:value={name} error={invalidFolder ? "Enter a folder name without a path." : samePath ? "Choose Original location to use this path." : undefined} />{/if}
              <div><Button variant="primary" disabled={locked || !destination || invalidFolder || samePath || (destination!=="original" && !name)} onclick={()=>send("restore",{snapshot,path:file,destination,name,folder:restoringFolder})}>{restoringFolder ? "Restore folder" : "Restore file"}</Button></div>
            {:else}<p>{restoringFolder ? "Mount a writable classic share to recover this folder." : "Mount a writable share to recover this file."}</p>{/if}
          {/if}
        {/if}
        <strong>Backup plan</strong>
        <p>Live files can change during backup. Stop writers or make a database dump first. App data includes the installed app’s dataset. Select shared folders separately.</p>
        <div class="grid">
          <label><input type="checkbox" value="config" bind:group={selected} />Encrypted server settings</label>
          {#each sources as source}
            <label><input type="checkbox" value={source.id} bind:group={selected} />{source.id.startsWith("smart:") ? "Smart · "+source.path : source.id.replace("share:","Share · ").replace("app:","App · ")}</label>
          {/each}
          {#each selected.filter(id=>id!=="config" && !sources.some(s=>s.id===id)) as id}
            <label><input type="checkbox" value={id} bind:group={selected} />{id} · unavailable</label>
          {/each}
        </div>
        <div class="grid">
          <div>Daily backup (UTC) · <Select label="Daily backup (UTC)" bind:value={hour} options={[{label:"Manual only",value:"off"},...Array.from({length:24},(_,i)=>({label:String(i).padStart(2,"0")+":00",value:String(i)}))]} /></div>
          <TextField inputmode="numeric" label="Newest snapshots to keep (1–3650)" bind:value={keep} />
          <TextField inputmode="numeric" label="KiB/s each way · 0 for unlimited" bind:value={limit} />
        </div>
        <p>Retention applies separately to each selection of sources. Deselecting a source keeps its previous backups. {status.due ? "Next run "+time(status.due) : ""}</p>
        <div class="actions">
          <Button variant="primary" disabled={locked || !selected.length} onclick={()=>send("policy",{policy:policy()})}>Save plan</Button>
          <Button disabled={locked} onclick={()=>{disconnecting=!disconnecting;currentPassword="";}}>{disconnecting?"Cancel":"Disconnect…"}</Button>
        </div>
        {#if disconnecting}
          <TextField label="Current dashboard password" type="password" bind:value={currentPassword} autocomplete="current-password" hint="Remove the local plan and credentials. Remote snapshots stay in the repository." />
          <div><Button variant="destructive" disabled={locked || !currentPassword} onclick={()=>send("disconnect",{currentPassword})}>Disconnect repository</Button></div>
        {/if}
      {/if}
    </div>
  {/if}
</Section>
<style>
  .panel,.list,label{display:grid;gap:12px;min-width:0}
  .panel,.error{padding:16px;overflow-wrap:anywhere}
  .grid{display:grid;gap:14px;grid-template-columns:repeat(auto-fit,minmax(min(100%,240px),1fr))}
  .actions{display:flex;flex-wrap:wrap;gap:8px}
  .list{justify-items:start;max-height:260px;overflow:auto;gap:6px}
  label:has(input){display:flex;align-items:center;gap:7px}
  p,label{margin:0;color:var(--enz-text-muted);font-size:var(--enz-text-footnote);line-height:1.55}
  textarea{background:var(--enz-field);color:var(--enz-text);border:1px solid var(--enz-field-border);border-radius:var(--enz-shape-field);resize:vertical}
  .error{color:var(--enz-error)}
</style>
