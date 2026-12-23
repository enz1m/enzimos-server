<script lang="ts">
  import { onMount } from "svelte";
  import { t } from "../i18n";
  import { api } from "../api/client";
  import type { Share } from "../api/generated/Share";
  import SourceList from "../backups/SourceList.svelte";
  import { defaultSources, missedNames, unsharedFolders, type CloudHistoryEntry } from "../backups/model";
  import { Button, Row, Section, Select, TextField } from "../ui";

  import { restoreChoices, type Source } from "./cloudRestore";
  import { pollVisible } from "../poll";
  import { status as parseSmartPools } from "../storage/smart";
  type Policy = { sources: string[]; limit: number; keep: number; hour: number | null };
  type Snapshot = { id: string; time: string; host: string };
  type Entry = { path: string; type: "file" | "dir"; size: number };
  type Job = { id: string; action: string; done: boolean; bytes: number; total: number;
    phase: string; error?: string; data?: Snapshot[] | Entry[] | {restored: string} };
  type DestinationView = {
    id: string;
    label?: string;
    plan?: { kind: string; endpoint: string; region?: string; policy: Policy };
    last?: number;
    due?: number;
    history?: CloudHistoryEntry[];
    job?: Job;
  };
  type Status = DestinationView & { destinations?: DestinationView[] };
  type OAuthStart = {
    sessionId: string;
    flow: "device" | "code";
    authUrl: string;
    userCode?: string;
    interval?: number;
    expiresIn?: number;
  };

  let status = $state<Status>({ id: "default" });
  let destinations = $derived(status.destinations ?? []);
  let activeDest = $state("default");
  let adding = $state(false);
  let sources = $state<Source[]>([]), sourcesFailed = $state(false), customApps = $state<string[]>([]), unshared = $state<string[]>([]);
  let shares: Share[] = [];
  let open = $state(false), busy = $state(false), error = $state(""), notice = $state("");
  let kind = $state("s3"), endpoint = $state(""), region = $state(""), access = $state(""), destLabel = $state("");
  let confirmPassword = $state("");
  let secret = $state(""), hostKey = $state(""), password = $state(""), currentPassword = $state("");
  let oauth = $state<OAuthStart | null>(null);
  let oauthCode = $state(""), oauthTokenId = $state(""), oauthBusy = $state(false);
  let selected = $state<string[]>(["config"]), keep = $state("14"), limit = $state("0"), hour = $state("off");
  let snapshots = $state<Snapshot[]>([]), entries = $state<Entry[]>([]);
  let snapshot = $state(""), folder = $state("/"), file = $state(""), destination = $state(""), name = $state("");
  let activeJob = $derived(
    (status.job && !status.job.done ? status.job : null)
    ?? destinations.find((d) => d.job && !d.job.done)?.job
    ?? null,
  );
  let running = $derived(activeJob !== null);
  let locked = $derived(busy || running);
  const missed = $derived(status.job?.error ? [] : missedNames(status.history?.find((h) => h.result !== "cancelled")));
  let disconnecting = $state(false);
  let lastJob = "";
  const isOAuth = $derived(kind === "gdrive" || kind === "onedrive" || kind === "dropbox");
  const storageOptions = $derived([
    { value: "s3", label: t("ui-cloud-kind-s3") },
    { value: "sftp", label: t("ui-cloud-kind-sftp") },
    { value: "gdrive", label: t("ui-cloud-kind-gdrive") },
    { value: "onedrive", label: t("ui-cloud-kind-onedrive") },
    { value: "dropbox", label: t("ui-cloud-kind-dropbox") },
    { value: "local", label: t("ui-cloud-kind-local") },
  ]);
  const time = (stamp: number) => new Date(stamp * 1000).toLocaleString();
  const leaf = (path: string) => path.slice(path.lastIndexOf("/") + 1);
  const bytes = (n: number) => n < 1024 ? n + " B" : n < 1048576 ? Math.round(n / 1024) + " KiB" : (n / 1048576).toFixed(1) + " MiB";
  let restoringFolder = $derived(!!file && file === folder);
  let choices = $derived(restoreChoices(file, sources, restoringFolder, {
    original: t("ui-cloud-original-location"),
    choose: t("ui-cloud-choose-location"),
    shared: (folder) => t("backups-shared-folder", { folder }),
  }));
  let invalidFolder = $derived(restoringFolder && (!name.trim() || name.includes("/") || name === "." || name === ".."));
  let samePath = $derived(!restoringFolder && sources.some(s => s.id === destination && s.path + "/" + name === file));
  const destTitle = (d: DestinationView) => d.label || d.plan?.endpoint || t("ui-cloud-repository");

  function policy(): Policy {
    return {sources:selected, keep:Number(keep), limit:Number(limit), hour:hour==="off" ? null : Number(hour)};
  }
  function clearForm() {
    secret = access = hostKey = endpoint = region = destLabel = "";
    password = confirmPassword = currentPassword = "";
    oauth = null;
    oauthCode = "";
    oauthTokenId = "";
  }
  function apply(next: Status, reset: boolean, action = "status") {
    status = next;
    if (next.id && (!adding || action === "init" || action === "connect" || action === "disconnect")) {
      activeDest = next.id;
    }
    const job = status.job;
    if (job?.done && lastJob !== job.id) {
      lastJob = job.id;
      if (job.error) {
        error = job.error;
        if (adding && next.id) activeDest = next.id;
      } else {
        if (job.action==="snapshots") snapshots = job.data as Snapshot[];
        if (job.action==="browse" && snapshot) entries = job.data as Entry[];
        if (job.action==="restore") notice = t("ui-cloud-recovered-to", { path: (job.data as {restored:string}).restored });
        if (job.action==="connect" || job.action==="init") {
          adding = false;
          if (next.id) activeDest = next.id;
          reset = true;
        }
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
    if (action !== "status") {
      error = "";
      notice = "";
    }
    try {
      const payload = { destinationId: activeDest, ...args };
      apply(await api.cloudBackup<Status>(action, payload), reset || action === "disconnect", action);
      if (action==="policy") notice = t("ui-cloud-plan-saved");
      if (action==="disconnect") {
        disconnecting=false; adding=false; snapshots=[]; snapshot=file=""; entries=[];
        if (!status.plan) {
          selected=defaultSources(sources, shares); keep="14"; limit="0"; hour="off";
        }
      }
    } catch (e) { error = e instanceof Error ? e.message : t("ui-cloud-unreachable"); }
    finally {
      if (["init","connect","disconnect"].includes(action)) {
        currentPassword=secret=password=confirmPassword="";
        oauth=null; oauthCode=""; oauthTokenId="";
      }
      busy=false;
    }
  }
  async function startOAuth() {
    if (oauthBusy || !access.trim()) return;
    oauthBusy = true;
    error = "";
    try {
      oauth = await api.cloudBackup<OAuthStart>("oauth-start", {
        provider: kind,
        clientId: access.trim(),
        clientSecret: hostKey.trim(),
      });
      oauthTokenId = "";
      oauthCode = "";
    } catch (e) {
      error = e instanceof Error ? e.message : t("ui-cloud-oauth-failed");
    } finally {
      oauthBusy = false;
    }
  }
  async function completeOAuth() {
    if (oauthBusy || !oauth) return;
    oauthBusy = true;
    error = "";
    try {
      const res = await api.cloudBackup<{ status: string; tokenId?: string }>("oauth-complete", {
        sessionId: oauth.sessionId,
        code: oauth.flow === "code" ? oauthCode.trim() : undefined,
      });
      if (res.status === "authorized" && res.tokenId) {
        oauthTokenId = res.tokenId;
        oauth = null;
        oauthCode = "";
        notice = t("ui-cloud-oauth-authorized");
      } else {
        notice = t("ui-cloud-oauth-pending");
      }
    } catch (e) {
      error = e instanceof Error ? e.message : t("ui-cloud-oauth-failed");
    } finally {
      oauthBusy = false;
    }
  }
  async function toggle() {
    open=!open;
    currentPassword=secret=password=confirmPassword="";
    disconnecting=false;
    adding=false;
    if (open) {
      await send("status",{},true);
      const apps = await api.appBackup<{ customNames?: Record<string, string> }>("list").catch(() => null);
      customApps = Object.values(apps?.customNames ?? {});
      unshared = await api.smartPools()
        .then((raw) => unsharedFolders(parseSmartPools(raw).pools.flatMap((p) => p.inventory?.folders ?? [])))
        .catch(() => []);
      try {
        [sources, { shares }] = await Promise.all([api.cloudBackup<Source[]>("sources"), api.storage()]);
        sourcesFailed = false;
        if (!status.plan) selected = defaultSources(sources, shares);
      } catch { sourcesFailed = true; }
    }
  }
  function selectDestination(id: string) {
    adding = false;
    disconnecting = false;
    snapshots = [];
    snapshot = file = "";
    entries = [];
    activeDest = id;
    void send("status", { destinationId: id }, true);
  }
  function startAddDestination() {
    adding = true;
    disconnecting = false;
    clearForm();
    selected = defaultSources(sources, shares);
    keep = "14";
    limit = "0";
    hour = "off";
  }
  function setup(action:string) {
    void send(action, {
      destinationId: adding ? "new" : activeDest,
      addDestination: adding,
      label: destLabel.trim(),
      currentPassword,
      oauthTokenId: isOAuth ? oauthTokenId : undefined,
      plan: { kind, endpoint: endpoint.trim(), region: region.trim(), access: access.trim(), secret, hostKey: hostKey.trim(), password, ...policy() },
    });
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
    return pollVisible(()=>{if (running || open) void send("status");},2500);
  });
</script>

<Section title={t("ui-cloud-title")} description={t("ui-cloud-description")}>
  <Row icon="archive" title={destTitle(status)}
    subtitle={status.last ? t("ui-cloud-last-backup", { when: time(status.last) }) : status.plan ? t("ui-cloud-no-backup-yet") : t("ui-cloud-providers-hint")}>
    {#snippet trailing()}<Button disabled={busy} onclick={toggle}>{open ? t("ui-cloud-close") : status.plan ? t("ui-cloud-manage") : t("ui-cloud-set-up")}</Button>{/snippet}
  </Row>
  {#if activeJob}
    <Row icon="refresh-cw" title={activeJob.phase || activeJob.action}
      subtitle={bytes(activeJob.bytes || 0) + (activeJob.total ? " " + t("ui-cloud-of") + " " + bytes(activeJob.total) : "")}>
      {#snippet trailing()}<Button disabled={busy} onclick={()=>send("cancel")}>{t("ui-cloud-cancel")}</Button>{/snippet}
    </Row>
  {/if}
  {#if error || status.job?.error}<p class="error" role="alert">{error || status.job?.error}</p>{/if}
  {#if missed.length}<p class="error" role="status">{t("backups-missed", { names: missed.join(", ") })}</p>{/if}
  {#if open}
    <div class="panel">
      {#if destinations.length > 0}
        <div class="actions">
          {#each destinations as dest (dest.id)}
            <Button
              variant={!adding && activeDest === dest.id ? "primary" : "ghost"}
              disabled={busy}
              onclick={() => selectDestination(dest.id)}
            >
              {destTitle(dest)}
            </Button>
          {/each}
          {#if destinations.length < 8}
            <Button variant={adding ? "primary" : "ghost"} disabled={locked} onclick={startAddDestination}>
              + {t("ui-cloud-add-destination")}
            </Button>
          {/if}
        </div>
      {/if}
      {#if notice}<p role="status">{notice}</p>
      {:else if status.job?.done && !status.job.error && !adding}<p role="status">{t("ui-cloud-completed", { action: status.job.action })}</p>{/if}
      {#if !status.plan || adding}
        <p>{t("ui-cloud-setup-intro")}</p>
        <div class="grid">
          <div>{t("ui-cloud-storage")} · <Select label={t("ui-cloud-storage")} onchange={clearForm} bind:value={kind} options={storageOptions} /></div>
          <TextField label={t("ui-cloud-dest-label")} bind:value={destLabel} placeholder={t("ui-cloud-dest-label-placeholder")} />
          <TextField
            label={isOAuth ? t("ui-cloud-remote-folder") : kind === "local" ? t("ui-cloud-local-path") : t("ui-cloud-repo-url")}
            bind:value={endpoint}
            placeholder={kind==="s3" ? "https://s3.example.com/bucket/server" : kind==="sftp" ? "sftp://host:22/absolute/path" : kind==="local" ? "/srv/enzimos-mounts/backup-disk/server" : "enzimos-backup"}
          />
          {#if kind==="s3"}
            <TextField label={t("ui-cloud-region")} bind:value={region} />
            <TextField label={t("ui-cloud-access-key")} bind:value={access} />
            <TextField label={t("ui-cloud-secret-key")} type="password" bind:value={secret} autocomplete="off" />
          {:else if kind==="sftp"}
            <TextField label={t("ui-cloud-ssh-user")} bind:value={access} />
            <TextField label={t("ui-cloud-host-key")} placeholder="ssh-ed25519 …" bind:value={hostKey} />
            <label>{t("ui-cloud-private-key")}<textarea rows="4" bind:value={secret} spellcheck="false" autocomplete="off"></textarea></label>
          {:else if isOAuth}
            <TextField label={t("ui-cloud-oauth-client-id")} bind:value={access} />
            <TextField label={t("ui-cloud-oauth-client-secret")} type="password" bind:value={hostKey} autocomplete="off" />
            <div class="oauth-box">
              <Button disabled={oauthBusy || !access.trim()} onclick={startOAuth}>
                {oauthTokenId ? t("ui-cloud-oauth-reauthorize") : t("ui-cloud-oauth-authorize")}
              </Button>
              {#if oauth}
                <p>
                  {t("ui-cloud-oauth-open")}
                  <a href={oauth.authUrl} target="_blank" rel="noreferrer">{oauth.authUrl}</a>
                </p>
                {#if oauth.userCode}
                  <p><strong>{t("ui-cloud-oauth-user-code")}: {oauth.userCode}</strong></p>
                {/if}
                {#if oauth.flow === "code"}
                  <TextField label={t("ui-cloud-oauth-code-input")} bind:value={oauthCode} autocomplete="off" />
                {/if}
                <Button variant="primary" disabled={oauthBusy || (oauth.flow === "code" && !oauthCode.trim())} onclick={completeOAuth}>
                  {t("ui-cloud-oauth-complete")}
                </Button>
              {/if}
              {#if oauthTokenId}
                <p role="status">{t("ui-cloud-oauth-ready")}</p>
              {/if}
            </div>
          {/if}
          <TextField label={t("ui-cloud-repo-password")} type="password" bind:value={password} autocomplete="new-password" />
          <TextField label={t("ui-cloud-repeat-password")} type="password" bind:value={confirmPassword} autocomplete="new-password" />
          <TextField label={t("ui-cloud-current-password")} type="password" bind:value={currentPassword} autocomplete="current-password" />
        </div>
        <SourceList bind:selected {sources} {customApps} {unshared} failed={sourcesFailed} />
        <div class="actions">
          {#if adding}
            <Button disabled={busy} onclick={() => { adding = false; activeDest = status.id || "default"; }}>{t("ui-cloud-cancel")}</Button>
          {/if}
          <Button disabled={locked || !selected.length || password.length<12 || !currentPassword || (isOAuth && !oauthTokenId && !secret.trim())} onclick={()=>setup("connect")}>{t("ui-cloud-connect-existing")}</Button>
          <Button variant="primary" disabled={locked || !selected.length || password.length<12 || !currentPassword || confirmPassword!==password || (isOAuth && !oauthTokenId && !secret.trim())} onclick={()=>setup("init")}>{t("ui-cloud-create-new")}</Button>
        </div>
      {:else}
        <div class="actions">
          <Button variant="primary" disabled={locked || !status.plan.policy.sources.length} onclick={()=>send("backup")}>{t("ui-cloud-backup-now")}</Button>
          <Button disabled={locked} onclick={()=>send("check")}>{t("ui-cloud-verify-all")}</Button>
          <Button disabled={locked} onclick={()=>{snapshot=file=""; snapshots=[]; void send("snapshots");}}>{t("ui-cloud-browse-snapshots")}</Button>
        </div>
        {#if snapshots.length && !snapshot}
          <div class="list">
            {#each snapshots as point}
              <Button disabled={locked} onclick={()=>browse(point.id,"/")}>{new Date(point.time).toLocaleString()} · {point.id.slice(0,8)}</Button>
            {/each}
          </div>
        {:else if status.job?.action==="snapshots" && status.job.done && !status.job.error && !snapshots.length}
          <p>{t("ui-cloud-no-snapshots")}</p>
        {/if}
        {#if snapshot}
          <strong>{snapshot.slice(0,8)} · {folder}</strong>
          <div class="list">
            <Button disabled={locked} onclick={()=>{if(folder==="/"){snapshot=file="";}else browse(snapshot,folder.slice(0,folder.lastIndexOf("/"))||"/");}}>← {t("ui-cloud-back")}</Button>
            {#if folder !== "/"}
              <Button disabled={locked} onclick={()=>choose(folder)}>{t("ui-cloud-restore-folder-action")}</Button>
            {/if}
            {#each entries as entry}
              <Button disabled={locked} onclick={()=>entry.type==="dir"? browse(snapshot,entry.path) : choose(entry.path)}>
                {leaf(entry.path)}{entry.type==="dir" ? " /" : " · "+bytes(entry.size||0)}
              </Button>
            {/each}
          </div>
          {#if file}
            {#if restoringFolder}
              <p>{t("ui-cloud-recover-folder-hint", { path: file })}</p>
            {:else}
              <p>{t("ui-cloud-recover-file-hint", { path: file })}</p>
            {/if}
            {#if choices.options.length}
              <div>{t("ui-cloud-restore-to")} · <Select label={t("ui-cloud-restore-to")} bind:value={destination} options={choices.options} /></div>
              {#if destination && destination!=="original"}<TextField label={restoringFolder ? t("ui-cloud-new-folder-name") : t("ui-cloud-new-relative-path")} bind:value={name} error={invalidFolder ? t("ui-cloud-invalid-folder") : samePath ? t("ui-cloud-same-path") : undefined} />{/if}
              <div><Button variant="primary" disabled={locked || !destination || invalidFolder || samePath || (destination!=="original" && !name)} onclick={()=>send("restore",{snapshot,path:file,destination,name,folder:restoringFolder})}>{restoringFolder ? t("ui-cloud-restore-folder") : t("ui-cloud-restore-file")}</Button></div>
            {:else}<p>{restoringFolder ? t("ui-cloud-mount-share-folder") : t("ui-cloud-mount-share-file")}</p>{/if}
          {/if}
        {/if}
        <strong>{t("ui-cloud-plan-heading")}</strong>
        <p>{t("ui-cloud-live-files-hint")}</p>
        <SourceList bind:selected {sources} {customApps} {unshared} failed={sourcesFailed} />
        <div class="grid">
          <div>{t("ui-cloud-daily-utc")} · <Select label={t("ui-cloud-daily-utc")} bind:value={hour} options={[{label:t("ui-cloud-manual-only"),value:"off"},...Array.from({length:24},(_,i)=>({label:String(i).padStart(2,"0")+":00",value:String(i)}))]} /></div>
          <TextField inputmode="numeric" label={t("ui-cloud-keep-snapshots")} bind:value={keep} />
          <TextField inputmode="numeric" label={t("ui-cloud-bandwidth-limit")} bind:value={limit} />
        </div>
        <p>{t("ui-cloud-retention-hint")} {status.due ? t("ui-cloud-next-run", { when: time(status.due) }) : ""}</p>
        <div class="actions">
          <Button variant="primary" disabled={locked || !selected.length} onclick={()=>send("policy",{policy:policy()})}>{t("ui-cloud-save-plan")}</Button>
          <Button disabled={locked} onclick={()=>{disconnecting=!disconnecting;currentPassword="";}}>{disconnecting ? t("ui-cloud-cancel") : t("ui-cloud-disconnect-ellipsis")}</Button>
        </div>
        {#if disconnecting}
          <TextField label={t("ui-cloud-current-password")} type="password" bind:value={currentPassword} autocomplete="current-password" hint={t("ui-cloud-disconnect-hint")} />
          <div><Button variant="destructive" disabled={locked || !currentPassword} onclick={()=>send("disconnect",{currentPassword})}>{t("ui-cloud-disconnect-confirm")}</Button></div>
        {/if}
      {/if}
    </div>
  {/if}
</Section>
<style>
  .panel,.list,.oauth-box,label{display:grid;gap:12px;min-width:0}
  .panel,.error{padding:16px;overflow-wrap:anywhere}
  .grid{display:grid;gap:14px;grid-template-columns:repeat(auto-fit,minmax(min(100%,240px),1fr))}
  .actions{display:flex;flex-wrap:wrap;gap:8px}
  .list{justify-items:start;max-height:260px;overflow:auto;gap:6px}
  p,label{margin:0;color:var(--enz-text-muted);font-size:var(--enz-text-footnote);line-height:1.55}
  textarea{background:var(--enz-field);color:var(--enz-text);border:1px solid var(--enz-field-border);border-radius:var(--enz-shape-field);resize:vertical}
  .error{color:var(--enz-error)}
</style>
