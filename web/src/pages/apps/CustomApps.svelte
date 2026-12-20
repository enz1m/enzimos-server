<script lang="ts">
  import { homeLabel, type Home } from "../../lib/storage/WorkloadHomes.svelte";
  import { onMount } from "svelte";
  import { api } from "../../lib/api/client";
  import { Button, Badge, Section } from "../../lib/ui";
  import { parse, service, full, type Stack } from "./import";
  let { homes = [], recovered, onconsume }: {
    homes?: Home[];
    recovered?: { stack: Stack; secrets: Record<string,Record<string,string>> };
    onconsume?: () => void;
  } = $props();
  type Image={registry:string;repository:string;reference:string;config:string;manifest:string;index:string;entrypoint:string[];command:string[];health:boolean};
  type Plan={id:string;stack:Stack;images:Record<string,Image>;users:Record<string,number>;full:boolean;secret_versions:Record<string,Record<string,string>>};
  type RecordView={id:string;revision:string;plan:Plan;desired:boolean;previousDefinition:boolean;status:string;snapshot?:string};
  type Inventory={apps:RecordView[];pools:string[];shares:string[];enabled:boolean};
  type Review={ticket:string;revision:string;plan:Plan;previous?:Plan};
  const empty=():Stack=>({version:1,name:"",pool:"",dataGib:10,registries:[],services:{web:service("")}});
  const example="docker run -d -p 8080:8080 busybox:1.37 httpd -f -p 8080 -h /tmp";
  let inventory=$state<Inventory>({apps:[],pools:[],shares:[],enabled:false});
  let draft=$state<Stack>(empty());
  let raw=$state("");
  let variableNames=$state<Record<string,string>>({});
  let updating=$state(false);
  let reverting=$state(false);
  let notes=$state<string[]>([]);
  let error=$state("");
  let busy=$state(false);
  let mode=$state<"list"|"form"|"import"|"review"|"remove">("list");
  let existing=$state<RecordView>();
  let review=$state<Review>();
  let secrets=$state<Record<string,Record<string,string>>>({});
  let code=$state("");
  let challenge=$state("");
  let accepted=$state(false);
  let deleteData=$state(false);
  let approvedRegistry=$state(false);
  let pendingReuse=$state<string[]>([]);
  let confirmedReuse=$state(false);
  let rollbackReuse=$state<{id:string;revision:string;folders:string[]}|null>(null);
  let rollbackConfirmed=$state(false);
  let root=$derived(Object.values(draft.services).some(full));
  let registries=$derived([...new Set(Object.values(draft.services).map(s=>s.image.includes("/")?s.image.split("/")[0]:"").filter(v=>v.includes(".")&&!["ghcr.io","docker.io","lscr.io"].includes(v)))]);
  const send=<T,>(action:string,body={})=>api.automation<T>({action:"custom-"+action,...body});
  async function refresh(){inventory=await send<Inventory>("list");}
  onMount(()=>{
    if (recovered) {
      draft = recovered.stack;
      secrets = recovered.secrets;
      mode = "form";
      onconsume?.();
    }
    void refresh().catch(()=>error="Custom apps are unavailable.");
    const interval=setInterval(()=>{if(mode==="list"&&!busy)void refresh().catch(()=>{});},5000);
    return ()=>clearInterval(interval);
  });
  async function run(fn:()=>Promise<void>){
    if(busy)return;
    busy=true;error="";
    try{await fn();}catch(e){error=e instanceof Error?e.message:"The app change failed.";}finally{busy=false;}
  }
  function edit(next:"form"|"import"|"list",item?:RecordView){
    existing=item;
    draft=empty();draft.pool=inventory.pools[0]??"";
    if(item){draft.name=item.plan.stack.name;draft.pool=item.plan.stack.pool;draft.dataGib=item.plan.stack.dataGib;}
    variableNames={};secrets={};notes=[];raw=code=challenge=error="";accepted=approvedRegistry=deleteData=confirmedReuse=rollbackConfirmed=false;pendingReuse=[];rollbackReuse=null;review=undefined;mode=next;
  }
  function convert(){
    try{
      const converted=parse(raw,draft.name,draft.pool,draft.dataGib,existing?.plan.stack);
      draft=converted.stack;notes=converted.notes;
      secrets=Object.fromEntries(Object.keys(draft.services).map(k=>[k,{}]));
      raw=error="";mode="form";
    }catch(e){error=(e as Error).message;}
  }
  async function inspect(item?:RecordView,prior=false){
    reverting=prior;
    updating=!!item;
    const target=item??existing;
    const base=target?{id:target.id,revision:target.revision}:{};
    existing=target;
    const rollbackMatches=prior&&!!item&&rollbackReuse?.id===item.id&&rollbackReuse?.revision===item.revision&&rollbackConfirmed;
    const body=item
      ?{...base,previous_definition:prior,...(rollbackMatches?{confirm_reuse:rollbackReuse!.folders}:{})}
      :{...base,previous_definition:prior,stack:{...draft,registries:approvedRegistry?registries:[]},secrets,confirm_reuse:confirmedReuse?pendingReuse:[]};
    try{
      review=await send<Review>("review",body);
      pendingReuse=[];confirmedReuse=false;rollbackReuse=null;rollbackConfirmed=false;
      accepted=false;code=challenge="";mode="review";
    }catch(e){
      const msg=e instanceof Error?e.message:"";
      const prefix="Existing retained data folder requires explicit reuse confirmation: ";
      if(msg.includes(prefix)){
        const folders=msg.slice(msg.indexOf(prefix)+prefix.length).split(",").map(s=>s.trim()).filter(Boolean);
        if(prior&&item){
          rollbackReuse={id:item.id,revision:item.revision,folders};
          rollbackConfirmed=false;
        }else{
          pendingReuse=folders;
          confirmedReuse=false;
        }
      }
      throw e;
    }
  }
  async function submit(){
    if(!review)return;
    const attempt={ticket:review.ticket,revision:review.revision,challenge,code};
    code=challenge="";
    const next=await send<{challenge?:string}>("apply",attempt);
    if(next.challenge){challenge=next.challenge;return;}
    edit("list");await refresh();
  }
  async function change(action:string,item:RecordView){
    await send(action,{id:item.id,revision:item.revision,delete_data:deleteData});
    edit("list");await refresh();
  }
</script>

{#if error}<p role="alert">{error}</p>{/if}
{#if mode==="list"}
  <div class="bar"><div><h2>Custom apps</h2><p>Install an image or bring a Compose stack. You choose the publisher and permissions.</p></div>
    <Button onclick={()=>edit("import")}>Paste from README</Button>
    <Button variant="primary" onclick={()=>edit("form")}>Add container</Button>
  </div>
  {#each inventory.apps as item (item.id)}
    <Section title={item.plan.stack.name}>
      <div class="card">
        <div class="line"><Badge>Custom · supplied by you</Badge><Badge tone={item.plan.full?"warning":"neutral"}>{item.plan.full?"Full access (root)":"Standard"}</Badge><span>{item.status}</span></div>
        {#each Object.entries(item.plan.images) as [key,image]}
          <details><summary>{key} · {image.registry}/{image.repository}</summary><code>{image.manifest}</code></details>
        {/each}
        <p>{item.plan.stack.pool} · {item.plan.stack.dataGib} GiB data limit{item.snapshot?" · "+item.snapshot:""}</p>
        <div class="line">
          <Button disabled={busy} onclick={()=>run(()=>inspect(item))}>{item.desired?"Review update":"Review and start"}</Button>
          {#if item.previousDefinition}<Button disabled={busy} onclick={()=>run(()=>inspect(item,true))}>Review previous definition</Button>{/if}
          <Button disabled={busy} onclick={()=>edit("import",item)}>Replace definition</Button>
          {#if item.desired}<Button disabled={busy} onclick={()=>run(()=>change("stop",item))}>Stop</Button>{/if}
          <Button disabled={busy} onclick={()=>{existing=item;deleteData=false;mode="remove";}}>Remove</Button>
        </div>
        {#if rollbackReuse&&rollbackReuse.id===item.id&&rollbackReuse.revision===item.revision}
          <div class="line">
            <label class="line"><input type="checkbox" bind:checked={rollbackConfirmed}/> Explicitly reuse existing retained data folder(s) for rollback: {rollbackReuse.folders.join(", ")}.</label>
            <Button variant="primary" disabled={busy||!rollbackConfirmed} onclick={()=>run(()=>inspect(item,true))}>Confirm rollback review</Button>
          </div>
        {/if}
      </div>
    </Section>
  {:else}
    <Section><div class="card"><strong>No custom apps yet</strong><p>Start with a single image, or paste a docker run command or Compose file. Imports stay in your browser until you request a review.</p></div></Section>
  {/each}
{:else if mode==="remove"&&existing}
  {@const target=existing}
  <Section title={"Remove "+target.plan.stack.name+"?"}><div class="card">
    <p>Stop and remove the containers and their stored secrets. Shared folders are kept.</p>
    {#if !target.plan.full}<label class="line"><input type="checkbox" bind:checked={deleteData}/> Permanently delete the active app dataset. Separate snapshots remain. ZFS blocks deletion while snapshots exist.</label>{:else}<p>Full-access data stays on the pool for local inspection.</p>{/if}
    <div class="line"><Button onclick={()=>edit("list")}>Cancel</Button><Button disabled={busy} onclick={()=>run(()=>change("remove",target))}>Remove app</Button></div>
  </div></Section>
{:else if mode==="review"&&review}
  {@const plan=review.plan}
  <div class="bar"><h2>Review {plan.stack.name}</h2><Badge tone={plan.full?"warning":"neutral"}>{plan.full?"Full access (root)":"Standard"}</Badge></div>
  {#if reverting}<p role="alert">This restores the prior image digests, service settings and secrets. Active app data stays in place. Check compatibility before continuing.</p>{/if}
  {#if plan.full}<p role="alert">This stack can control the server permanently. Your code approves this exact revision for supervised restarts until stopped or revoked. Disabling access stops managed root containers. It cannot undo their changes.</p>{/if}
  <p>Public images · linux/amd64 · publisher unverified. These digests pin the reviewed bytes. Services can contact their project peers, the host, your LAN and the internet where routing allows.</p>
  {#each Object.entries(plan.stack.services) as [key,s]}
    {@const image=plan.images[key]}
    {@const old=review.previous?.images[key]}
    {@const effEntrypoint=s.entrypoint??image.entrypoint}
    {@const effCommand=s.command??(s.entrypoint!==undefined?[]:image.command)}
    <Section title={key}><div class="card">
      <strong>{s.image} · UID {plan.users[key]}</strong>
      {#if old}<span>Previous manifest</span><code>{old.manifest}</code>{/if}
      <span>Reviewed manifest</span><code>{image.manifest}</code>
      <p>Starts {JSON.stringify([...effEntrypoint,...effCommand])}</p>
      <p>{s.memoryMib} MiB memory · {s.cpus} CPU · {s.pids} processes · {s.scratchMib} MiB scratch · 30 MiB logs</p>
      {#each s.mounts as m}<div>{m.kind} · {m.source} → {m.target} · {m.readOnly?"Read only":"Can write"}</div>{/each}
      {#each s.ports as p}<div>{p.hostIp}:{p.published} → {p.target}/{p.protocol}</div>{/each}
      {#if s.secrets.length}<p>Receives {s.secrets.join(", ")}. The container can read and log these values.</p>{/if}
      {#if full(s)}<strong>Full access · {[s.privileged&&"privileged",s.rootUser&&"root user",s.hostNetwork&&"host network",s.hostPid&&"host PID",s.hostIpc&&"host IPC",s.mounts.some(m=>m.kind==="host")&&"host path",...s.devices].filter(Boolean).join(" · ")}</strong>{/if}
    </div></Section>
  {/each}
  {#if plan.stack.lan}<p role="alert">All listeners on {plan.stack.lan.address} may be reachable from the LAN, including UDP. The host cannot directly reach that macvlan address through its parent.</p>{/if}
  <p>{plan.stack.dataGib} GiB on {plan.stack.pool}. A pre-update snapshot covers managed app data only. Share writes and host changes are outside rollback.</p>
  {#if review.previous}<details><summary>Previous revision</summary><pre>{JSON.stringify(review.previous,null,2)}</pre></details>{/if}
  <details><summary>Reviewed plan without secret values</summary><pre>{JSON.stringify(plan,null,2)}</pre></details>
  <label class="line"><input type="checkbox" bind:checked={accepted}/> I approve these permissions and network exposure.</label>
  {#if challenge}<label>Root authenticator code<input type="password" inputmode="numeric" autocomplete="one-time-code" maxlength="6" bind:value={code}/></label>{/if}
  <div class="line">
    <Button disabled={busy} onclick={()=>{if(updating)edit("list");else mode="form";}}>Back</Button>
    <Button variant="primary" disabled={!accepted||busy||!!challenge&&code.length!==6} onclick={()=>run(submit)}>{plan.full&&!challenge?"Request code":"Apply reviewed revision"}</Button>
  </div>
{:else}
  <div class="bar"><h2>{mode==="import"?"Import from a README":"Custom container"}</h2><Button onclick={()=>edit("list")}>Cancel</Button></div>
  <div class="line"><label>App name<input bind:value={draft.name} maxlength="80"/></label>
    <label>Pool<select disabled={!!existing} bind:value={draft.pool}>{#each inventory.pools as p}<option value={p}>{homeLabel(homes,p)}</option>{/each}</select></label>
    <label>Data limit (GiB)<input type="number" min="1" max="4096" bind:value={draft.dataGib}/></label>
  </div>
  {#if mode==="import"}
    <label>docker run or Compose<textarea spellcheck="false" rows="12" bind:value={raw} placeholder={example}></textarea></label>
    <p>Paste a definition without passwords. No commands run and no referenced files are opened.</p>
    <div class="line"><Button onclick={()=>raw=example}>Use example</Button><Button variant="primary" disabled={!raw} onclick={convert}>Check and convert</Button></div>
  {:else}
    {#each notes as note}<p>{note}</p>{/each}
    {#each Object.entries(draft.services) as [key,s]}
      <Section title={key}><div class="card">
        <label>Image and tag<input bind:value={s.image} placeholder="busybox:1.37" oninput={()=>approvedRegistry=false}/></label>
        <label>Command arguments, one per line<textarea rows="3" value={(s.command??[]).join("\n")} oninput={e=>{const lines=e.currentTarget.value.split("\n").filter(Boolean);s.command=lines.length?lines:undefined;}}></textarea></label>
        {#if s.command!==undefined&&s.command.length===0}<label class="line"><input type="checkbox" checked onchange={e=>{if(!e.currentTarget.checked)s.command=undefined;}}/> Clear image default command (explicit empty list)</label>{/if}
        {#if s.entrypoint!==undefined}<label>Entrypoint override, one per line<textarea rows="2" value={s.entrypoint.join("\n")} oninput={e=>{s.entrypoint=e.currentTarget.value.split("\n").filter(Boolean);}}></textarea></label><label class="line"><input type="checkbox" checked onchange={e=>{if(!e.currentTarget.checked)s.entrypoint=undefined;}}/> Override image entrypoint{s.entrypoint.length===0?" (explicit empty list)":""}</label>{/if}
        <div class="line">
          <label>Memory (MiB)<input type="number" min="64" bind:value={s.memoryMib}/></label>
          <label>CPUs<input type="number" min="1" bind:value={s.cpus}/></label>
          <label>Processes<input type="number" min="16" bind:value={s.pids}/></label>
          <label>Scratch (MiB)<input type="number" min="16" bind:value={s.scratchMib}/></label>
        </div>
        <p>The container image is read-only. Temporary writes go to bounded /tmp within the memory limit.</p>
        {#each s.ports as p,i}
          <div class="line"><label>Host address<input bind:value={p.hostIp}/></label><label>Host port<input type="number" bind:value={p.published}/></label><label>Container port<input type="number" bind:value={p.target}/></label><select aria-label="Protocol" bind:value={p.protocol}><option>tcp</option><option>udp</option></select><Button onclick={()=>s.ports.splice(i,1)}>Remove port</Button></div>
        {/each}
        <div class="line"><Button onclick={()=>s.ports.push({hostIp:"0.0.0.0",published:8080,target:8080,protocol:"tcp"})}>Publish a port</Button>
        <Button onclick={()=>s.mounts.push({kind:"data",source:key+"-"+(s.mounts.length+1),target:"/data",readOnly:false})}>Add folder</Button></div>
        {#each s.mounts as m,i}
          <div class="line">
            <label>Access<select bind:value={m.kind} onchange={()=>{m.source="";m.readOnly=true;}}><option value="data">App data</option><option value="share">Share</option><option value="host">Host · root</option></select></label>
            {#if m.kind==="share"}<label>Share<select bind:value={m.source}><option value="">Select</option>{#each inventory.shares as share}<option>{share}</option>{/each}</select></label>{:else}<label>Source<input bind:value={m.source}/></label>{/if}
            <label>Destination<input bind:value={m.target}/></label><label class="line"><input type="checkbox" bind:checked={m.readOnly}/> Read only</label><Button onclick={()=>s.mounts.splice(i,1)}>Remove folder</Button>
          </div>
        {/each}
        <div class="line"><label>Environment variable name<input bind:value={variableNames[key]}/></label>
          <Button onclick={()=>{
            const name=variableNames[key]??"";
            if(!/^[A-Za-z_][A-Za-z_0-9]*$/.test(name)||name in s.environment||s.secrets.includes(name)){error="Use a unique variable name.";return;}
            error="";variableNames[key]="";
            if(/password|token|key|secret|credential/i.test(name)){s.secrets.push(name);secrets[key]??={};}
            else s.environment[name]="";
          }}>Add variable</Button>
        </div>
        {#each Object.entries(s.environment) as [k,v]}
          <div class="line"><label>{k}<input value={v} oninput={e=>s.environment[k]=e.currentTarget.value}/></label><Button onclick={()=>{delete s.environment[k];s.secrets.push(k);secrets[key]??={};}}>Make secret</Button></div>
        {/each}
        {#each s.secrets as k}<label>Secret · {k}<input type="password" autocomplete="new-password" bind:value={secrets[key][k]} /></label>{/each}
        <details><summary>Full access (root)</summary>
          <label>Device paths, one per line<textarea rows="2" value={s.devices.join("\n")} oninput={e=>s.devices=e.currentTarget.value.split("\n").filter(Boolean)}></textarea></label>
          <label class="line"><input type="checkbox" bind:checked={s.rootUser}/> Run as root</label>
          <label class="line"><input type="checkbox" bind:checked={s.privileged}/> Privileged container</label>
          <label class="line"><input type="checkbox" bind:checked={s.hostNetwork}/> Host network</label>
          <label class="line"><input type="checkbox" bind:checked={s.hostPid}/> Host processes</label>
          <label class="line"><input type="checkbox" bind:checked={s.hostIpc}/> Host IPC</label>
        </details>
      </div></Section>
    {/each}
    <label class="line"><input type="checkbox" checked={!!draft.lan} onchange={e=>draft.lan=e.currentTarget.checked?{parent:"enzimos-lan",service:Object.keys(draft.services)[0],address:"",reserved:false,exposed:false}:undefined}/> Give one service its own LAN address</label>
    {#if draft.lan}
      <p>Parent · enzimos-lan. Remove published ports first. Your switch must allow multiple MAC addresses. No host shim is added. Direct host access on this parent is unavailable.</p>
      <div class="line"><label>Service<select bind:value={draft.lan.service}>{#each Object.keys(draft.services) as k}<option>{k}</option>{/each}</select></label><label>LAN IPv4<input bind:value={draft.lan.address}/></label></div>
      <label class="line"><input type="checkbox" bind:checked={draft.lan.reserved}/> I reserved this address outside DHCP. Offline devices may not respond to checks.</label>
      <label class="line"><input type="checkbox" bind:checked={draft.lan.exposed}/> Allow LAN access to all listening ports, including UDP.</label>
    {/if}
    {#if registries.length}<label class="line"><input type="checkbox" bind:checked={approvedRegistry}/> Also contact {registries.join(", ")} over HTTPS for this review.</label>{/if}
    {#if pendingReuse.length}<label class="line"><input type="checkbox" bind:checked={confirmedReuse}/> Explicitly reuse existing retained data folder(s): {pendingReuse.join(", ")}.</label>{/if}
    {#if root&&!inventory.enabled}<p role="alert">This stack needs full access. Enroll at the server with Alt+F2.</p>{/if}
    <div class="line"><Badge tone={root?"warning":"neutral"}>{root?"Full access (root)":"Standard"}</Badge><Button variant="primary" disabled={busy||!draft.pool||!draft.name||root&&!inventory.enabled||!!registries.length&&!approvedRegistry} onclick={()=>run(()=>inspect())}>{busy?"Resolving images…":"Contact registries and review"}</Button></div>
  {/if}
{/if}
<style>
  .bar,.line{display:flex;flex-wrap:wrap;gap:var(--enz-space-3);align-items:center}
  .bar{justify-content:space-between;margin-block:var(--enz-space-5)}
  .bar>div{flex:1;min-width:16rem}
  .card{padding:var(--enz-space-4);display:grid;gap:var(--enz-space-3)}
  label{display:grid;gap:.4rem;margin-block:.6rem;min-width:0}
  input,select,textarea,pre{font:inherit;color:inherit;background:transparent;border:1px solid currentColor;border-radius:.55rem;padding:.55rem;min-width:0;max-width:100%;box-sizing:border-box}
  input[type="number"]{width:7rem}
  textarea,pre,code{font: .85rem/1.5 monospace;white-space:pre-wrap;overflow-wrap:anywhere}
  textarea{width:100%;resize:vertical}
  p{margin-block:.5rem;line-height:1.45}
  p[role="alert"]{white-space:pre-line;color:var(--enz-text-danger,currentColor);font-weight:550}
  summary{cursor:pointer;overflow-wrap:anywhere}
</style>
