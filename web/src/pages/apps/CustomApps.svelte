<script lang="ts">
  import { t } from "../../lib/i18n";
  import { homeLabel, type Home } from "../../lib/storage/WorkloadHomes.svelte";
  import { onMount } from "svelte";
  import { describe } from "../../lib/errors";
  import { Button, Badge, Section } from "../../lib/ui";
  import { parse, service, full, readOnlySystem, ImportError, type Remark, type Stack } from "./import";
  import { send, type Inventory, type Plan, type Task } from "./custom";
  let { homes = [], inventory, task, onclose }: {
    homes?: Home[];
    inventory: Inventory;
    task: Task;
    /** `id` is the app that was saved, if one was. */
    onclose: (id?: string) => void;
  } = $props();
  type Review={ticket:string;revision:string;plan:Plan;previous?:Plan};
  type ReviewRequest={read_only_system?:Record<string,boolean>;[key:string]:unknown};
  const empty=():Stack=>({version:1,name:"",pool:"",dataGib:10,registries:[],services:{web:service("")}});
  const example="docker run -d -p 8080:8080 busybox:1.37 httpd -f -p 8080 -h /tmp";
  const folderKinds={data:"ui-custom-apps-app-data",share:"ui-custom-apps-share",host:"ui-custom-apps-host-root"};
  let draft=$state<Stack>(empty());
  let raw=$state("");
  let variableNames=$state<Record<string,string>>({});
  let notes=$state<string[]>([]);
  let error=$state("");
  let busy=$state(false);
  let mode=$state<"form"|"import"|"looking"|"review">("form");
  const existing=$derived(task.kind==="add"?undefined:task.app);
  const updating=$derived(task.kind==="review");
  const reverting=$derived(task.kind==="review"&&!!task.prior);
  let review=$state<Review>();
  let request:ReviewRequest={};
  let secrets=$state<Record<string,Record<string,string>>>({});
  let code=$state("");
  let challenge=$state("");
  let accepted=$state(false);
  let approvedRegistry=$state(false);
  let pendingReuse=$state<string[]>([]);
  let confirmedReuse=$state(false);
  let root=$derived(Object.values(draft.services).some(full));
  let registries=$derived([...new Set(Object.values(draft.services).map(s=>s.image.includes("/")?s.image.split("/")[0]:"").filter(v=>v.includes(".")&&!["ghcr.io","docker.io","lscr.io"].includes(v)))]);
  onMount(()=>{
    if(task.kind==="review"){mode="looking";void run(inspect);return;}
    const saved=existing?.plan.stack;
    if(task.kind==="add"&&task.recovered){draft=task.recovered.stack;secrets=task.recovered.secrets;return;}
    draft.name=saved?.name??"";draft.pool=saved?.pool??inventory.pools[0]??"";draft.dataGib=saved?.dataGib??10;
    mode="import";
  });
  async function run(fn:()=>Promise<void>){
    if(busy)return;
    busy=true;error="";
    try{await fn();}catch(e){error=describe(e);}finally{busy=false;}
  }
  function convert(){
    try{
      const converted=parse(raw,draft.name,draft.pool,draft.dataGib,existing?.plan.stack);
      draft=converted.stack;notes=[...(converted.restarts?[t("ui-custom-apps-restarts-by-itself")]:[]),...converted.notes.map(remarkText)];
      secrets=Object.fromEntries(Object.keys(draft.services).map(k=>[k,{}]));
      raw=error="";mode="form";
    }catch(e){
      if(!(e instanceof ImportError))throw e;
      error=e.remarks.map(remarkText).join("\n");
    }
  }
  function remarkText({code,service,field,args}:Remark){
    const where=[service,field].filter(Boolean).join(" · ");
    return (where?where+": ":"")+t("ui-custom-import-"+code,args);
  }
  async function inspect(){
    const base=existing?{id:existing.id,revision:existing.revision}:{};
    const confirm_reuse=confirmedReuse?pendingReuse:[];
    const body:ReviewRequest=task.kind==="review"
      ?{...base,previous_definition:reverting,confirm_reuse,...(task.writable?{read_only_system:Object.fromEntries(task.writable.map(key=>[key,false]))}:{})}
      :{...base,previous_definition:false,stack:{...draft,registries:approvedRegistry?registries:[]},secrets,confirm_reuse};
    try{
      review=await send<Review>("review",body);
      request=body;
      pendingReuse=[];confirmedReuse=false;
      accepted=false;code=challenge="";mode="review";
    }catch(e){
      const msg=e instanceof Error?e.message:"";
      const prefix="Existing retained data folder requires explicit reuse confirmation: ";
      if(msg.includes(prefix)){
        pendingReuse=msg.slice(msg.indexOf(prefix)+prefix.length).split(",").map(s=>s.trim()).filter(Boolean);
        confirmedReuse=false;
      }
      throw e;
    }
  }
  async function setReadOnly(key:string,on:boolean){
    if(!review)return;
    const next={...request,confirm_reuse:review.plan.confirmed_reuse??[],read_only_system:{...request.read_only_system,[key]:on}};
    review=await send<Review>("review",next);
    request=next;
    if(!updating&&draft.services[key])draft.services[key].readOnlySystem=on;
    accepted=false;code=challenge="";
  }
  async function submit(){
    if(!review)return;
    const attempt={ticket:review.ticket,revision:review.revision,challenge,code};
    code=challenge="";
    const next=await send<{challenge?:string;id?:string}>("apply",attempt);
    if(next.challenge){challenge=next.challenge;return;}
    onclose(next.id??existing?.id);
  }
</script>

{#if error}<p role="alert">{error}</p>{/if}
{#if mode==="looking"}
  <div class="bar"><h2>{existing?.plan.stack.name}</h2><Button onclick={()=>onclose()}>{t("ui-certificate-cancel")}</Button></div>
  {#if busy}<p role="status">{t("ui-custom-apps-resolving-images")}</p>
  {:else if pendingReuse.length}
    <label class="line"><input type="checkbox" bind:checked={confirmedReuse}/> {t("ui-custom-apps-explicitly-reuse-existing-retained-data-folder")} {pendingReuse.join(", ")}.</label>
    <div class="line"><Button variant="primary" disabled={!confirmedReuse} onclick={()=>run(inspect)}>{t("ui-custom-apps-confirm-rollback-review")}</Button></div>
  {/if}
{:else if mode==="review"&&review}
  {@const plan=review.plan}
  <div class="bar"><h2>{t("ui-custom-apps-review")} {plan.stack.name}</h2><Badge tone={plan.full?"warning":"neutral"}>{plan.full?t("ui-automation-full-access-root"):t("ui-custom-apps-standard")}</Badge></div>
  {#if reverting}<p role="alert">{t("ui-custom-apps-this-restores-the-prior-image-digests")}</p>{/if}
  {#if plan.full}<p role="alert">{t("ui-custom-apps-this-stack-can-control-the-server")}</p>{/if}
  <p>{t("ui-custom-apps-public-images-linux-amd64-publisher-unverified")}</p>
  {#each Object.entries(plan.stack.services) as [key,s]}
    {@const image=plan.images[key]}
    {@const old=review.previous?.images[key]}
    {@const effEntrypoint=s.entrypoint??image.entrypoint}
    {@const effCommand=s.command??(s.entrypoint!==undefined?[]:image.command)}
    <Section title={key}><div class="card">
      <strong>{s.image} {t("ui-custom-apps-uid")} {plan.users[key]}</strong>
      {#if old}<span>{t("ui-custom-apps-previous-manifest")}</span><code>{old.manifest}</code>{/if}
      <span>{t("ui-custom-apps-reviewed-manifest")}</span><code>{image.manifest}</code>
      <p>{t("ui-custom-apps-starts")} {JSON.stringify([...effEntrypoint,...effCommand])}</p>
      <p>{s.memoryMib} {t("ui-custom-apps-mib-memory")} {s.cpus} {t("ui-custom-apps-cpu")} {s.pids} {t("ui-custom-apps-processes")} {s.scratchMib} {t("ui-custom-apps-mib-scratch-30-mib-logs")}</p>
      <label class="line"><input type="checkbox" checked={readOnlySystem(s)} disabled={busy} onchange={e=>{const on=e.currentTarget.checked;e.currentTarget.checked=!on;void run(()=>setReadOnly(key,on));}}/> {t("ui-custom-apps-keep-system-files-read-only")}</label>
      <p>{readOnlySystem(s)?t("ui-custom-apps-writes-only-to-folders"):t("ui-custom-apps-system-files-are-lost")}</p>
      {#each s.mounts as m}<div>{t(folderKinds[m.kind])} · {m.source} → {m.target} · {m.readOnly?t("ui-custom-apps-read-only"):t("ui-custom-apps-can-write")}</div>{/each}
      {#each s.ports as p}<div>{p.hostIp}:{p.published} → {p.target}/{p.protocol}</div>{/each}
      {#if s.secrets.length}<p>{t("ui-custom-apps-receives")} {s.secrets.join(", ")}{t("ui-custom-apps-the-container-can-read-and-log")}</p>{/if}
      {#if full(s)}<strong>{t("ui-custom-apps-full-access")} {[s.privileged&&t("ui-custom-apps-privileged-container"),s.rootUser&&t("ui-custom-apps-root-user"),s.hostNetwork&&t("ui-custom-apps-host-network"),s.hostPid&&t("ui-custom-apps-host-pid"),s.hostIpc&&t("ui-custom-apps-host-ipc"),s.mounts.some(m=>m.kind==="host")&&t("ui-custom-apps-host-path"),...s.devices].filter(Boolean).join(" · ")}</strong>{/if}
    </div></Section>
  {/each}
  {#if plan.stack.lan}<p role="alert">{t("ui-custom-apps-all-listeners-on")} {plan.stack.lan.address} {t("ui-custom-apps-may-be-reachable-from-the-lan")}</p>{/if}
  <p>{plan.stack.dataGib} {t("ui-custom-apps-gib-on")} {homeLabel(homes, plan.stack.pool)}{t("ui-custom-apps-a-pre-update-snapshot-covers-managed")}</p>
  {#if review.previous}<details><summary>{t("ui-custom-apps-previous-revision")}</summary><pre>{JSON.stringify(review.previous,null,2)}</pre></details>{/if}
  <details><summary>{t("ui-custom-apps-reviewed-plan-without-secret-values")}</summary><pre>{JSON.stringify(plan,null,2)}</pre></details>
  <label class="line"><input type="checkbox" bind:checked={accepted}/> {t("ui-custom-apps-i-approve-these-permissions-and-network")}</label>
  {#if challenge}<label>{t("ui-custom-apps-root-authenticator-code")}<input type="password" inputmode="numeric" autocomplete="one-time-code" maxlength="6" bind:value={code}/></label>{/if}
  <div class="line">
    <Button disabled={busy} onclick={()=>{if(updating)onclose();else mode="form";}}>{t("ui-custom-apps-back")}</Button>
    <Button variant="primary" disabled={!accepted||busy||!!challenge&&code.length!==6} onclick={()=>run(submit)}>{plan.full&&!challenge?t("ui-custom-apps-request-code"):t("ui-custom-apps-apply-reviewed-revision")}</Button>
  </div>
{:else}
  <div class="bar"><div><h2>{existing?existing.plan.stack.name:t("ui-custom-apps-custom-container")}</h2>{#if !existing}<p>{t("ui-custom-apps-install-an-image-or-bring-a")}</p>{/if}</div><Button onclick={()=>onclose()}>{t("ui-certificate-cancel")}</Button></div>
  <div class="line"><label>{t("ui-custom-apps-app-name")}<input bind:value={draft.name} maxlength="80"/></label>
    {#if !inventory.pools.length}<p>{t("apps-need-pool")} · {t("apps-need-pool-hint")}</p>{:else}
    <label>{t("ui-custom-apps-pool")}<select disabled={!!existing} bind:value={draft.pool}>{#each inventory.pools as p}<option value={p}>{homeLabel(homes,p)}</option>{/each}</select></label>{/if}
    <label>{t("ui-custom-apps-data-limit-gib")}<input type="number" min="1" max="4096" bind:value={draft.dataGib}/></label>
  </div>
  {#if !existing}<div class="line">
    <Button disabled={mode==="import"} onclick={()=>mode="import"}>{t("ui-custom-apps-paste-from-readme")}</Button>
    <Button disabled={mode==="form"} onclick={()=>mode="form"}>{t("custom-app-by-hand")}</Button>
  </div>{/if}
  {#if mode==="import"}
    <label>{t("ui-custom-apps-docker-run-or-compose")}<textarea spellcheck="false" rows="12" bind:value={raw} placeholder={example}></textarea></label>
    <p>{t("ui-custom-apps-paste-a-definition-without-passwords-no")}</p>
    <div class="line"><Button onclick={()=>raw=example}>{t("ui-custom-apps-use-example")}</Button><Button variant="primary" disabled={!raw} onclick={convert}>{t("ui-custom-apps-check-and-convert")}</Button></div>
  {:else}
    {#each notes as note}<p>{note}</p>{/each}
    {#each Object.entries(draft.services) as [key,s]}
      <Section title={key}><div class="card">
        <label>{t("ui-custom-apps-image-and-tag")}<input bind:value={s.image} placeholder={t("ui-custom-apps-busybox-1-37")} oninput={()=>approvedRegistry=false}/></label>
        <label>{t("ui-custom-apps-command-arguments-one-per-line")}<textarea rows="3" value={(s.command??[]).join("\n")} oninput={e=>{const lines=e.currentTarget.value.split("\n").filter(Boolean);s.command=lines.length?lines:undefined;}}></textarea></label>
        {#if s.command!==undefined&&s.command.length===0}<label class="line"><input type="checkbox" checked onchange={e=>{if(!e.currentTarget.checked)s.command=undefined;}}/> {t("ui-custom-apps-clear-image-default-command-explicit-empty")}</label>{/if}
        {#if s.entrypoint!==undefined}<label>{t("ui-custom-apps-entrypoint-override-one-per-line")}<textarea rows="2" value={s.entrypoint.join("\n")} oninput={e=>{s.entrypoint=e.currentTarget.value.split("\n").filter(Boolean);}}></textarea></label><label class="line"><input type="checkbox" checked onchange={e=>{if(!e.currentTarget.checked)s.entrypoint=undefined;}}/> {t("ui-custom-apps-override-image-entrypoint")}{s.entrypoint.length===0?" "+t("ui-custom-apps-explicit-empty-list"):""}</label>{/if}
        <div class="line">
          <label>{t("ui-custom-apps-memory-mib")}<input type="number" min="64" bind:value={s.memoryMib}/></label>
          <label>{t("ui-custom-apps-cpus")}<input type="number" min="1" bind:value={s.cpus}/></label>
          <label>{t("ui-custom-apps-processes-2")}<input type="number" min="16" bind:value={s.pids}/></label>
          <label>{t("ui-custom-apps-scratch-mib")}<input type="number" min="16" bind:value={s.scratchMib}/></label>
        </div>
        <p>{readOnlySystem(s)?t("ui-custom-apps-writes-only-to-folders"):t("ui-custom-apps-system-files-are-lost")}</p>
        {#each s.ports as p,i}
          <div class="line"><label>{t("ui-custom-apps-host-address")}<input bind:value={p.hostIp}/></label><label>{t("ui-custom-apps-host-port")}<input type="number" bind:value={p.published}/></label><label>{t("ui-custom-apps-container-port")}<input type="number" bind:value={p.target}/></label><select aria-label={t("ui-custom-apps-protocol")} bind:value={p.protocol}><option>tcp</option><option>udp</option></select><Button onclick={()=>s.ports.splice(i,1)}>{t("ui-custom-apps-remove-port")}</Button></div>
        {/each}
        <div class="line"><Button onclick={()=>s.ports.push({hostIp:"0.0.0.0",published:8080,target:8080,protocol:"tcp"})}>{t("ui-custom-apps-publish-a-port")}</Button>
        <Button onclick={()=>s.mounts.push({kind:"data",source:key+"-"+(s.mounts.length+1),target:"/data",readOnly:false})}>{t("ui-custom-apps-add-folder")}</Button></div>
        {#each s.mounts as m,i}
          <div class="line">
            <label>{t("ui-custom-apps-access")}<select bind:value={m.kind} onchange={()=>{m.source="";m.readOnly=true;}}><option value="data">{t("ui-custom-apps-app-data")}</option><option value="share">{t("ui-custom-apps-share")}</option><option value="host">{t("ui-custom-apps-host-root")}</option></select></label>
            {#if m.kind==="share"}<label>{t("ui-custom-apps-share")}<select bind:value={m.source}><option value="">{t("ui-custom-apps-select")}</option>{#each inventory.shares as share}<option>{share}</option>{/each}</select></label>{:else}<label>{t("ui-custom-apps-source")}<input bind:value={m.source}/></label>{/if}
            <label>{t("ui-custom-apps-destination")}<input bind:value={m.target}/></label><label class="line"><input type="checkbox" bind:checked={m.readOnly}/> {t("ui-custom-apps-read-only")}</label><Button onclick={()=>s.mounts.splice(i,1)}>{t("ui-custom-apps-remove-folder")}</Button>
          </div>
        {/each}
        <div class="line"><label>{t("ui-custom-apps-environment-variable-name")}<input bind:value={variableNames[key]}/></label>
          <Button onclick={()=>{
            const name=variableNames[key]??"";
            if(!/^[A-Za-z_][A-Za-z_0-9]*$/.test(name)||name in s.environment||s.secrets.includes(name)){error=t("ui-custom-apps-use-a-unique-variable-name");return;}
            error="";variableNames[key]="";
            if(/password|token|key|secret|credential/i.test(name)){s.secrets.push(name);secrets[key]??={};}
            else s.environment[name]="";
          }}>{t("ui-custom-apps-add-variable")}</Button>
        </div>
        {#each Object.entries(s.environment) as [k,v]}
          <div class="line"><label>{k}<input value={v} oninput={e=>s.environment[k]=e.currentTarget.value}/></label><Button onclick={()=>{delete s.environment[k];s.secrets.push(k);secrets[key]??={};}}>{t("ui-custom-apps-make-secret")}</Button></div>
        {/each}
        {#each s.secrets as k}<label>{t("ui-custom-apps-secret")} {k}<input type="password" autocomplete="new-password" bind:value={secrets[key][k]} /></label>{/each}
        <details><summary>{t("ui-automation-full-access-root")}</summary>
          <label>{t("ui-custom-apps-device-paths-one-per-line")}<textarea rows="2" value={s.devices.join("\n")} oninput={e=>s.devices=e.currentTarget.value.split("\n").filter(Boolean)}></textarea></label>
          <label class="line"><input type="checkbox" bind:checked={s.rootUser}/> {t("ui-custom-apps-run-as-root")}</label>
          <label class="line"><input type="checkbox" bind:checked={s.privileged}/> {t("ui-custom-apps-privileged-container")}</label>
          <label class="line"><input type="checkbox" bind:checked={s.hostNetwork}/> {t("ui-custom-apps-host-network-2")}</label>
          <label class="line"><input type="checkbox" bind:checked={s.hostPid}/> {t("ui-custom-apps-host-processes")}</label>
          <label class="line"><input type="checkbox" bind:checked={s.hostIpc}/> {t("ui-custom-apps-host-ipc-2")}</label>
        </details>
      </div></Section>
    {/each}
    <label class="line"><input type="checkbox" checked={!!draft.lan} onchange={e=>draft.lan=e.currentTarget.checked?{parent:"enzimos-lan",service:Object.keys(draft.services)[0],address:"",reserved:false,exposed:false}:undefined}/> {t("ui-custom-apps-give-one-service-its-own-lan")}</label>
    {#if draft.lan}
      <p>{t("ui-custom-apps-parent-enzimos-lan-remove-published-ports")}</p>
      <div class="line"><label>{t("ui-custom-apps-service")}<select bind:value={draft.lan.service}>{#each Object.keys(draft.services) as k}<option>{k}</option>{/each}</select></label><label>{t("ui-custom-apps-lan-ipv4")}<input bind:value={draft.lan.address}/></label></div>
      <label class="line"><input type="checkbox" bind:checked={draft.lan.reserved}/> {t("ui-custom-apps-i-reserved-this-address-outside-dhcp")}</label>
      <label class="line"><input type="checkbox" bind:checked={draft.lan.exposed}/> {t("ui-custom-apps-allow-lan-access-to-all-listening")}</label>
    {/if}
    {#if registries.length}<label class="line"><input type="checkbox" bind:checked={approvedRegistry}/> {t("ui-custom-apps-also-contact")} {registries.join(", ")} {t("ui-custom-apps-over-https-for-this-review")}</label>{/if}
    {#if pendingReuse.length}<label class="line"><input type="checkbox" bind:checked={confirmedReuse}/> {t("ui-custom-apps-explicitly-reuse-existing-retained-data-folder-2")} {pendingReuse.join(", ")}.</label>{/if}
    {#if root&&!inventory.enabled}<p role="alert">{t("ui-custom-apps-this-stack-needs-full-access-enroll")}</p>{/if}
    <div class="line"><Badge tone={root?"warning":"neutral"}>{root?t("ui-automation-full-access-root"):t("ui-custom-apps-standard")}</Badge><Button variant="primary" disabled={busy||!draft.pool||!draft.name||root&&!inventory.enabled||!!registries.length&&!approvedRegistry} onclick={()=>run(inspect)}>{busy?t("ui-custom-apps-resolving-images"):t("ui-custom-apps-contact-registries-and-review")}</Button></div>
  {/if}
{/if}
<style>
  .bar,.line{display:flex;flex-wrap:wrap;gap:var(--enz-space-3);align-items:center}
  .bar{justify-content:space-between;margin-block:var(--enz-space-5)}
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
