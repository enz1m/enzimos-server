<script lang="ts">
  import { t } from "../lib/i18n";
  import {onMount} from "svelte";
  import {api} from "../lib/api/client";
  import type {Peer} from "../lib/api/generated/Peer";
  import {Button,Section,Badge} from "../lib/ui";
  let {peers}:{peers:Peer[]}=$props();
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
  let error=$state("");
  let message=$state("");
  let agreed=$state(false);
  const title=(key:string)=>peers.find(p=>p.id===key)?.name??"Unlinked server";
  const date=(n:number)=>new Date(n*1000).toLocaleString();
  async function refresh(){data=await send<Inventory>({action:"list"});}
  onMount(()=>{
    void refresh().catch(()=>error="Replication status is unavailable.");
    const interval=setInterval(()=>{if(!busy&&mode==="list")void refresh().catch(()=>error="Replication status is unavailable.");},10000);
    return ()=>clearInterval(interval);
  });
  async function run(fn:()=>Promise<void>){
    if(busy)return;
    busy=true;error=message="";
    try{await fn();}catch(e){error=e instanceof Error?e.message:"Replication request failed.";}finally{busy=false;}
  }
  function edit(next:typeof mode){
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
  async function action(a:string,r:Ref,p?:Point){
    if(a==="prune"&&!confirm("Permanently remove recovery point "+p?.guid+" on this server?"))return;
    if(a==="retire"&&!confirm("Stop replication and release the temporary source snapshots? A new target will be required."))return;
    const out=await send<{clone?:string}|null>({action:a,id:r.id,peer:r.peer,point:p?.id,guid:p?.guid,confirmed:a==="prune"});
    if(out?.clone)message="Created isolated, unmounted clone "+out.clone+". Review its keys, accounts and ACLs locally before exporting any data.";
    await refresh();
  }
</script>

<Section title="ZFS replication">
 <div class="panel">
  {#if error}<p role="alert">{error}</p>{/if}
  {#if message}<p role="status">{message}</p>{/if}
  {#if mode==="list"}
    <p>Send snapshots of one dedicated ZFS filesystem to a linked server. The receiving owner chooses which recovery points to keep.</p>
    <p>{t("workload-replication")}</p>
    <div class="line"><Button disabled={!peers.length||busy} onclick={()=>edit("source")}>Schedule a send</Button><Button disabled={!peers.length||busy} onclick={()=>edit("accept")}>Receive snapshots</Button></div>
    {#each data.jobs as j (j.id)}
      <article>
        <h3>{j.source.dataset} → {title(j.peer)}</h3>
        <Badge>{j.source.raw?"Encrypted raw send":"TLS transfer"}</Badge>
        <p>{j.status}{j.fencePending?" · Awaiting receiver confirmation":""}</p>
        <p>{j.cron} · {j.zone} · {j.pinned} held · {j.retiring} pending cleanup</p>
        {#if j.enabled}<p>Next run · {date(j.nextRun)}</p>{/if}
        {#if j.missed}<p>Skipped scheduled run · {date(j.missed)}. Missed runs are not replayed.</p>{/if}
        <p>Last success · {j.lastSuccess?date(j.lastSuccess):"Never"}{j.lastSuccess?" · "+Math.max(0,Math.floor((Date.now()/1000-j.lastSuccess)/60))+" min ago":""}</p>
        {#if j.enabled}<div class="line"><Button disabled={busy} onclick={()=>run(()=>action("run",j))}>Run now</Button><Button disabled={busy} onclick={()=>run(()=>action("retire",j))}>Retire job</Button></div>{/if}
      </article>
    {/each}
    {#each data.targets as r (r.id)}
      <article>
        <h3>{title(r.peer)} · {r.dataset} → {r.pool}</h3>
        <p>{r.raw?"Source encryption preserved":"TLS transfer"} · {r.quota/2**30} GiB limit · {r.points.length} verified</p>
        <p>{r.cleanup?"Cleanup pending":r.partial?"Uncommitted transfer":r.enabled?"Receiving enabled":"Revoked"}</p>
        {#if r.expires}<p>Uncommitted transfer expires {date(r.expires)}</p>{/if}
        {#if r.enabled}<Button disabled={busy} onclick={()=>run(()=>action("revoke",r))}>Revoke access</Button>{/if}
        <details><summary>Recovery points</summary>
          {#each r.points as p,i (p.id)}
            <div class="line"><span>{date(p.created)} · {p.guid}</span>
            <Button disabled={busy} onclick={()=>run(()=>action("clone",r,p))}>Create isolated clone</Button>
            {#if i+2<r.points.length}<Button disabled={busy||r.partial} onclick={()=>run(()=>action("prune",r,p))}>Prune</Button>{/if}</div>
          {/each}
          <p>Keep at least two verified points. Clones and holds can prevent pruning.</p>
        </details>
      </article>
    {/each}
  {:else}
    <label>Linked server<select bind:value={peer} onchange={()=>{pin=choice="";offers=[];agreed=false;}}>{#each peers as p}<option value={p.id}>{p.name}</option>{/each}</select></label>
    {#if mode==="source"}
      <label>Dedicated filesystem<input bind:value={dataset} placeholder="tank/photos"/></label>
      <div class="line"><label>Five-field cron<input bind:value={cron}/></label><label>Time zone<input bind:value={zone}/></label></div>
      <p>Choose a managed leaf filesystem with a finite ZFS quota. Set the quota when creating a dataset in Storage. All contents travel over mutual TLS. Encrypted datasets use raw sends. Keep your own recovery key.</p>
      <p>The destination owner must accept this offer. At most two temporary snapshots are held for seven days, subject to a 10 GiB snapshot budget, 85% pool fullness and at least 10 GiB free. A safety stop may require a new full send.</p>
    {:else}
      <Button disabled={busy} onclick={()=>run(async()=>{offers=await send<Offer[]>({action:"offers",peer});choice=offers[0]?.generation??"";if(!choice)message="No pending offers.";})}>Load offers</Button>
      {#if selected}
        <label>Source<select bind:value={choice}>{#each offers as o}<option value={o.generation}>{o.dataset} · {o.datasetGuid}</option>{/each}</select></label>
        <p>{selected.raw?"Encrypted raw stream. Recovery needs the independent source key.":"TLS protects transfer. The receiving pool determines encryption at rest."}</p>
        <div class="line"><label>Destination ZFS pool<input bind:value={pool}/></label><label>Quota including snapshots (GiB)<input type="number" min="1" bind:value={quotaGiB}/></label></div>
        <p>Incoming data stays unmounted and unshared. Deleting source files changes future snapshots. Previously verified points remain until you prune them here.</p>
      {/if}
    {/if}
    <label>Remote console SHA-256 fingerprint<input autocomplete="off" bind:value={pin}/></label>
    <label class="line"><input type="checkbox" bind:checked={agreed}/> I checked the fingerprint at {title(peer)} and approve this data transfer.</label>
    <div class="line"><Button disabled={busy} onclick={()=>edit("list")}>Cancel</Button><Button variant="primary" disabled={busy||!agreed||!pin||!peer||(mode==="accept"?!selected||!pool:!dataset)} onclick={()=>run(save)}>{mode==="source"?"Offer replication":"Approve receive"}</Button></div>
  {/if}
 </div>
</Section>
<style>
 .panel{padding:var(--enz-space-4);display:grid;gap:var(--enz-space-3)}
 .line{display:flex;align-items:center;gap:var(--enz-space-3);flex-wrap:wrap}
 article{border-top:1px solid var(--enz-border,ButtonBorder);padding-block:var(--enz-space-3);overflow-wrap:anywhere}
 p,h3{margin:.45rem 0;line-height:1.45}
 label{display:grid;gap:.45rem}
 input,select{font:inherit;color:inherit;background:transparent;border:1px solid currentColor;border-radius:.5rem;padding:.55rem;min-width:0}
</style>
