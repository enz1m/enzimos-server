<script lang="ts">
  import { dateLocale, t } from "../lib/i18n";
  import {onMount} from "svelte";
  import {api} from "../lib/api/client";
  import type {Peer} from "../lib/api/generated/Peer";
  import { Badge, Button, Question, Section, SelectField } from "../lib/ui";
  import { pollVisible } from "../lib/poll";
  let {peers, onopenservers}:{peers:Peer[]; onopenservers?: () => void}=$props();
  type Ref={id:string;peer:string};
  type Job=Ref&{source:{dataset:string;raw:boolean};enabled:boolean;status:string;cron:string;zone:string;lastSuccess:number|null;nextRun:number;missed:number|null;pinned:number;retiring:number;fencePending:boolean};
  type Point={id:string;created:number;guid:string};
  type Target=Ref&{pool:string;dataset:string;quota:number;points:Point[];enabled:boolean;raw:boolean;partial:boolean;expires:number|null;cleanup:boolean};
  type Offer={dataset:string;poolGuid:string;datasetGuid:string;generation:string;raw:boolean};
  type Inventory={jobs:Job[];targets:Target[]};
  const send=api.replication;
  let data=$state<Inventory>({jobs:[],targets:[]});
  let peer=$state("");
  let pin=$state("");
  let dataset=$state("");
  let pool=$state("");
  let quotaGiB=$state(32);
  let cron=$state("0 2 * * *");
  let zone=$state("UTC");
  let mode=$state<"list"|"source"|"accept">("list");
  let offers=$state<Offer[]>([]);
  let choice=$state("");
  let selected=$derived(offers.find(o=>o.generation===choice));
  let busy=$state(false);
  let zfs=$state<Awaited<ReturnType<typeof api.storage>>["pools"]>([]);
  let asking=$state(false);
  let pending=$state<{a:string;r:Ref;p?:Point}>();
  const options=(xs:string[])=>[{label:t("ops-choose"),value:""},...xs.map(value=>({value,label:value}))];
  const sources=$derived(zfs.flatMap(p=>p.datasets.filter(d=>!d.folder).map(d=>d.name)));
  async function choices(){
    try{zfs=(await api.storage()).pools.filter(p=>p.kind==="zfs"&&!p.lockReason)}
    catch{zfs=[];error=t("ops-storage-unavailable")}
  }
  let error=$state("");
  let message=$state("");
  let agreed=$state(false);
  const title=(key:string)=>peers.find(p=>p.id===key)?.name??t("ui-replication-unlinked-server");
  const date=(n:number)=>new Date(n*1000).toLocaleString(dateLocale());
  async function refresh(){data=await send<Inventory>({action:"list"});}
  onMount(()=>{
    void refresh().catch(()=>error=t("ui-replication-replication-status-is-unavailable"));
    return pollVisible(()=>{if(!busy&&mode==="list")void refresh().catch(()=>error=t("ui-replication-replication-status-is-unavailable"));},10000);
  });
  async function run(fn:()=>Promise<void>){
    if(busy)return;
    busy=true;error=message="";
    try{await fn();}catch(e){error=e instanceof Error?e.message:t("ui-replication-replication-request-failed");}finally{busy=false;}
  }
  function edit(next:typeof mode){
    if(next!=="list")void choices();
    agreed=false;pin=choice=dataset=pool=error=message="";
    peer=peers[0]?.id??"";offers=[];mode=next;
  }
  async function save(){
    if(!agreed||!peer||!pin)return;
    if(mode==="source")await send({action:"source",peer,pin,dataset,cron,zone});
    else if(selected)await send({action:"accept",peer,pin,pool,quotaGiB,dataset:selected.dataset,datasetGuid:selected.datasetGuid,poolGuid:selected.poolGuid,generation:selected.generation,raw:selected.raw});
    else return;
    edit("list");await refresh();
  }
  async function action(a:string,r:Ref,p?:Point,approved=false){
    if(!approved && ["prune","retire","revoke"].includes(a)){pending={a,r,p};asking=true;return}
    const out=await send<{clone?:string}|null>({action:a,id:r.id,peer:r.peer,point:p?.id,guid:p?.guid,confirmed:a==="prune"});
    if(out?.clone)message=t("ui-replication-created-isolated-unmounted-clone-name-review-its",{name:out.clone});
    await refresh();
  }
</script>

<Section title={t("ui-replication-zfs-replication")}>
 <div class="panel" data-form>
  {#if error}<p role="alert">{error}</p>{/if}
  {#if message}<p role="status">{message}</p>{/if}
  {#if mode==="list"}
    <p>{t("ui-replication-send-snapshots-of-one-dedicated-zfs")}</p>
    <p>{t("workload-replication")}</p>
    {#if !peers.length}
      <div class="line empty-peers" role="status">
        <span>Link a second server on the Servers page before scheduling a send or receiving snapshots.</span>
        {#if onopenservers}<Button variant="ghost" onclick={onopenservers}>Open Servers</Button>{/if}
      </div>
    {/if}
    <div class="line"><Button disabled={!peers.length||busy} onclick={()=>edit("source")}>{t("ui-replication-schedule-a-send")}</Button><Button disabled={!peers.length||busy} onclick={()=>edit("accept")}>{t("ui-replication-receive-snapshots")}</Button></div>
    {#each data.jobs as j (j.id)}
      <article>
        <h3>{j.source.dataset} → {title(j.peer)}</h3>
        <Badge>{j.source.raw?t("ui-replication-encrypted-raw-send"):t("ui-replication-tls-transfer")}</Badge>
        <p>{j.status}{j.fencePending?" "+t("ui-replication-awaiting-receiver-confirmation"):""}</p>
        <p>{j.cron} · {j.zone} · {j.pinned} {t("ui-replication-held")} {j.retiring} {t("ui-replication-pending-cleanup")}</p>
        {#if j.enabled}<p>{t("ui-replication-next-run")} {date(j.nextRun)}</p>{/if}
        {#if j.missed}<p>{t("ui-replication-skipped-scheduled-run")} {date(j.missed)}{t("ui-replication-missed-runs-are-not-replayed")}</p>{/if}
        <p>{t("ui-replication-last-success")} {j.lastSuccess?date(j.lastSuccess):t("ui-replication-never")}{j.lastSuccess?" · "+Math.max(0,Math.floor((Date.now()/1000-j.lastSuccess)/60))+" "+t("ui-replication-min-ago"):""}</p>
        {#if j.enabled}<div class="line"><Button target={j.source.dataset + " → " + title(j.peer)} disabled={busy} onclick={()=>run(()=>action("run",j))}>{t("ui-replication-run-now")}</Button><Button target={j.source.dataset + " → " + title(j.peer)} disabled={busy} onclick={()=>run(()=>action("retire",j))}>{t("ui-replication-retire-job")}</Button></div>{/if}
      </article>
    {/each}
    {#each data.targets as r (r.id)}
      <article>
        <h3>{title(r.peer)} · {r.dataset} → {r.pool}</h3>
        <p>{r.raw?t("ui-replication-source-encryption-preserved"):t("ui-replication-tls-transfer")} · {r.quota/2**30} {t("ui-replication-gib-limit")} {r.points.length} {t("ui-replication-verified")}</p>
        <p>{r.cleanup?t("ui-replication-cleanup-pending"):r.partial?t("ui-replication-uncommitted-transfer"):r.enabled?t("ui-replication-receiving-enabled"):t("ui-replication-revoked")}</p>
        {#if r.expires}<p>{t("ui-replication-uncommitted-transfer-expires")} {date(r.expires)}</p>{/if}
        {#if r.enabled}<Button target={title(r.peer) + " · " + r.dataset + " → " + r.pool} disabled={busy} onclick={()=>run(()=>action("revoke",r))}>{t("ui-replication-revoke-access")}</Button>{/if}
        <details><summary>{t("ui-replication-recovery-points")}</summary>
          {#each r.points as p,i (p.id)}
            <div class="line"><span>{date(p.created)} · {p.guid}</span>
            <Button target={title(r.peer) + " · " + r.dataset + " · " + date(p.created) + " · " + p.guid} disabled={busy} onclick={()=>run(()=>action("clone",r,p))}>{t("ui-replication-create-isolated-clone")}</Button>
            {#if i+2<r.points.length}<Button target={title(r.peer) + " · " + r.dataset + " · " + date(p.created) + " · " + p.guid} disabled={busy||r.partial} onclick={()=>run(()=>action("prune",r,p))}>{t("ui-replication-prune")}</Button>{/if}</div>
          {/each}
          <p>{t("ui-replication-keep-at-least-two-verified-points")}</p>
        </details>
      </article>
    {/each}
  {:else}
    <label>{t("ui-replication-linked-server")}<select bind:value={peer} onchange={()=>{pin=choice="";offers=[];agreed=false;}}>{#each peers as p}<option value={p.id}>{p.name}</option>{/each}</select></label>
    {#if mode==="source"}
      <SelectField label={t("ops-source")} bind:value={dataset} options={options(sources)} hint={sources.length?"":t("ops-no-zfs")} />
      <div class="line"><label>{t("ui-replication-five-field-cron")}<input bind:value={cron}/></label><label>{t("ui-automation-time-zone")}<input bind:value={zone}/></label></div>
      <p>{t("ui-replication-choose-a-managed-leaf-filesystem-with")}</p>
      <p>{t("ui-replication-the-destination-owner-must-accept-this")}</p>
    {:else}
      <Button disabled={busy} onclick={()=>run(async()=>{offers=await send<Offer[]>({action:"offers",peer});choice=offers[0]?.generation??"";if(!choice)message="No pending offers.";})}>{t("ui-replication-load-offers")}</Button>
      {#if selected}
        <label>{t("ui-custom-apps-source")}<select bind:value={choice}>{#each offers as o}<option value={o.generation}>{o.dataset} · {o.datasetGuid}</option>{/each}</select></label>
        <p>{selected.raw?t("ui-replication-encrypted-raw-stream-recovery-needs-the"):t("ui-replication-tls-protects-transfer-the-receiving-pool")}</p>
        <div class="line"><SelectField label={t("ops-target")} bind:value={pool} options={options(zfs.map(p=>p.name))} hint={zfs.length?"":t("ops-no-zfs")} /><label>{t("ui-replication-quota-including-snapshots-gib")}<input type="number" min="1" bind:value={quotaGiB}/></label></div>
        <p>{t("ui-replication-incoming-data-stays-unmounted-and-unshared")}</p>
      {/if}
    {/if}
    <label>{t("ui-replication-remote-console-sha-256-fingerprint")}<input autocomplete="off" data-need={!pin.trim() ? t("ui-replication-remote-console-sha-256-fingerprint") : undefined} bind:value={pin}/></label>
    <label class="line"><input type="checkbox" data-need={!agreed ? t("ui-replication-i-checked-the-fingerprint-at") + " " + title(peer) : undefined} bind:checked={agreed}/> {t("ui-replication-i-checked-the-fingerprint-at")} {title(peer)} {t("ui-replication-and-approve-this-data-transfer")}</label>
    <div class="line"><Button disabled={busy} onclick={()=>edit("list")}>{t("ui-certificate-cancel")}</Button><Button variant="primary" disabled={busy} invalid={!agreed || !pin.trim() || !peer || (mode === "accept" ? !selected || !pool : !dataset || !cron.trim() || !zone.trim())} onclick={()=>run(save)}>{mode==="source"?t("ui-replication-offer-replication"):t("ui-replication-approve-receive")}</Button></div>
  {/if}
 </div>
</Section>
<Question
  bind:open={asking}
  icon="copy"
  title={t("ops-review")}
  text={pending ? t("ops-" + pending.a, { point: pending.p?.guid ?? "" }) : ""}
  confirm={t("ops-confirm")}
  destructive
  {busy}
  onconfirm={() => {
    const choice = pending;
    asking = false;
    if (choice) void run(() => action(choice.a, choice.r, choice.p, true));
  }}
/>
<style>
 .panel{padding:var(--enz-space-4);display:grid;gap:var(--enz-space-3)}
 .line{display:flex;align-items:center;gap:var(--enz-space-3);flex-wrap:wrap}
 article{border-top:1px solid var(--enz-border,ButtonBorder);padding-block:var(--enz-space-3);overflow-wrap:anywhere}
 p,h3{margin:.45rem 0;line-height:1.45}
 label{display:grid;gap:.45rem}
 input,select{font:inherit;color:inherit;background:transparent;border:1px solid currentColor;border-radius:.5rem;padding:.55rem;min-width:0}
</style>
