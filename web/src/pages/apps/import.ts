import { parseDocument, visit, isAlias, isMap, isSeq } from "yaml";

export type Mount = {kind:"data"|"share"|"host"; source:string; target:string; readOnly:boolean};
export type Port = {hostIp:string; published:number; target:number; protocol:"tcp"|"udp"};
export type Service = {
  image:string; entrypoint?:string[]; command?:string[]; environment:Record<string,string>; secrets:string[];
  mounts:Mount[]; ports:Port[]; dependsOn:string[]; devices:string[];
  privileged:boolean; hostNetwork:boolean; hostPid:boolean; hostIpc:boolean; rootUser:boolean;
  memoryMib:number; pids:number; cpus:number; scratchMib:number; readOnlySystem?:boolean;
};
export type Stack = {version:1; name:string; pool:string; dataGib:number; services:Record<string,Service>;
  lan?:{parent:string; address:string; service:string; reserved:boolean; exposed:boolean}; registries:string[]};
export function service(image:string):Service{
  return {image,environment:{},secrets:[],mounts:[],ports:[],devices:[],dependsOn:[],
    privileged:false,hostNetwork:false,hostPid:false,hostIpc:false,rootUser:false,
    memoryMib:512,pids:128,cpus:1,scratchMib:256,readOnlySystem:false};
}
/** Left out by the server when on. */
export function readOnlySystem(s:Service){return s.readOnlySystem!==false;}
export function full(s:Service){
  return s.privileged||s.hostNetwork||s.hostPid||s.hostIpc||s.rootUser||s.devices.length>0||s.mounts.some(m=>m.kind==="host");
}
/** One thing to tell about the pasted text: `ui-custom-import-<code>` with these arguments. */
export type Remark = {code:string; service?:string; field?:string; args?:Record<string,string>};
export class ImportError extends Error{
  readonly remarks:Remark[];
  constructor(remarks:Remark[]){super(remarks.map(r=>r.code).join(", "));this.remarks=remarks;}
}
/** Common Compose lines that change nothing here. */
const UNUSED=["container_name","expose","healthcheck","labels","logging","stdin_open","tty"];
const refuse=(code:string,args?:Record<string,string>)=>new ImportError([{code,args}]);
type Fields=Record<string,unknown>;
function map(v:unknown):v is Fields{return !!v&&typeof v==="object"&&!Array.isArray(v);}
function tokens(raw:string){
  const out:string[]=[];
  let text="",quote="",started=false;
  for(const ch of raw.replace(/\\\r?\n/g," ")){
    if(quote){
      if(ch===quote) quote="";
      else text+=ch;
    }else if(ch==="'"||ch==='"'){quote=ch;started=true;}
    else if(/\s/.test(ch)){if(started)out.push(text);started=false;text="";}
    else if(";|&<>$()\u0060\\".includes(ch)) throw refuse("shell");
    else {text+=ch;started=true;}
  }
  if(quote)throw refuse("quote");
  if(started)out.push(text);
  return out;
}
function docker(raw:string):Fields{
  const args=tokens(raw).slice(2);
  const app:Fields={ports:[],volumes:[],environment:[],devices:[]};
  const multi:Record<string,string>={"-p":"ports","--publish":"ports","-e":"environment","--env":"environment","-v":"volumes","--volume":"volumes","--device":"devices"};
  let key="app";
  while(args[0]?.startsWith("-")){
    const arg=args.shift()!;
    const option=arg.split("=")[0];
    const value=()=>arg.includes("=")?arg.slice(option.length+1):args.shift()??"";
    if(option==="--")break;
    if(arg==="-d"||arg==="--detach")continue;
    if(arg==="--privileged"){app.privileged=true;continue;}
    if(arg==="--read-only"){app.read_only=true;continue;}
    if(option==="--name"){key=value();continue;}
    if(Object.hasOwn(multi,option)){(app[multi[option]] as string[]).push(value());continue;}
    if(["--network","--pid","--ipc","--restart","--user","-u"].includes(option)){
      app[option==="--network"?"network_mode":option==="-u"?"user":option.slice(2)]=value();continue;
    }
    throw refuse("option",{name:option});
  }
  app.image=args.shift();
  if(args.length)app.command=args;
  return {services:{[key]:app}};
}
function compose(raw:string):Fields{
  const doc=parseDocument(raw,{schema:"core",uniqueKeys:true,strict:true,prettyErrors:false});
  if(doc.errors.length||doc.warnings.length)throw refuse("yaml");
  visit(doc,(_,node,path)=>{
    if(path.length>24||isAlias(node)||node&&typeof node==="object"&&("tag" in node&&node.tag||"anchor" in node&&node.anchor))throw refuse("yaml-tags");
    if(isMap(node)&&node.items.some(p=>String(p.key)==="<<"))throw refuse("yaml-tags");
    if(isSeq(node)&&node.items.length>128)throw refuse("list-long");
  });
  const result=doc.toJS({maxAliasCount:0});
  if(!map(result))throw refuse("no-services");
  return result;
}
function port(v:unknown):Port{
  if(typeof v==="string"){
    const [main,proto,...tail]=v.split("/");
    const parts=main.split(":");
    if(tail.length||![2,3].includes(parts.length))throw refuse("port");
    v={target:parts.pop(),published:parts.pop(),host_ip:parts.pop(),protocol:proto};
  }
  if(!map(v)||Object.keys(v).some(k=>!["target","published","protocol","host_ip"].includes(k)))throw refuse("port");
  const {published,target,protocol="tcp",host_ip="0.0.0.0"}=v;
  if(!/^\d+$/.test(String(published))||!/^\d+$/.test(String(target))||typeof host_ip!=="string"||(protocol!=="tcp"&&protocol!=="udp"))throw refuse("port");
  return {published:Number(published),target:Number(target),protocol,hostIp:host_ip};
}
function normalizeRelative(source:string){
  const parts=source.split("/").filter(p=>p&&p!==".");
  if(parts.some(p=>p===".."))throw refuse("folder-parent");
  return parts.join("/");
}
function folderSlug(rel:string){
  const slug=rel.toLowerCase().replace(/[^a-z0-9_-]+/g,"-").replace(/^-+|-+$/g,"").slice(0,48);
  return /^[a-z0-9][a-z0-9_-]{0,47}$/.test(slug)?slug:"";
}
/** READMEs write `/path/to/` for a folder that the reader picks. */
function chosenFolder(source:string){return source.replace(/^\/path\/to\/+(?=[^/])/,"./");}
function volumeSource(item:unknown):string|null{
  if(typeof item==="string")return chosenFolder(item.split(":")[0]);
  if(map(item)&&typeof item.source==="string")return chosenFolder(item.source);
  return null;
}
export function parse(raw:string,name:string,pool:string,dataGib=10,previous?:Stack){
  if(new TextEncoder().encode(raw).length>131072)throw refuse("too-long");
  const notes:Remark[]=[],errors:Remark[]=[];
  let restarts=false;
  const data=/^docker\s+run\s/.test(raw.trim())?docker(raw.trim()):compose(raw);
  const services = new Map<string, Service>();
  const stack:Stack={version:1,name,pool,dataGib,services:{},registries:[]};
  for(const k of Object.keys(data))if(!["name","services","version","volumes"].includes(k))errors.push({code:"line",field:k});
  if(data.volumes!==undefined){
    if(!map(data.volumes))errors.push({code:"volume-options",field:"volumes"});
    else for(const [k,v] of Object.entries(data.volumes))if(v!==null&&(!map(v)||Object.entries(v).some(([o,x])=>o!=="driver"||x!=="local")))errors.push({code:"volume-options",field:"volumes · "+k});
  }
  if(!map(data.services))throw refuse("no-services");
  const priorOwners=new Map<string,{service:string;target:string}>();
  if(previous){
    for(const [svc,body] of Object.entries(previous.services)){
      for(const m of body.mounts){
        if(m.kind==="data"&&m.source)priorOwners.set(m.source,{service:svc,target:m.target});
      }
    }
  }
  const relCounts=new Map<string,number>();
  const slugSources=new Map<string,Set<string>>();
  const namedSources=new Set<string>();
  for(const body of Object.values(data.services)){
    if(!map(body)||!Array.isArray(body.volumes))continue;
    for(const item of body.volumes){
      const src=volumeSource(item);
      if(!src||src.startsWith("/"))continue;
      if(src.includes("/")||src==="."){
        try{
          const rel=normalizeRelative(src);
          relCounts.set(rel,(relCounts.get(rel)??0)+1);
          const slug=folderSlug(rel);
          if(slug){
            if(!slugSources.has(slug))slugSources.set(slug,new Set());
            slugSources.get(slug)!.add(rel);
          }
        }catch{ /* reported per-service below */ }
      }else{
        namedSources.add(src);
      }
    }
  }
  for(const [key,body] of Object.entries(data.services)){
    if(!map(body)||typeof body.image!=="string"){errors.push({code:"image",service:key});continue;}
    if(!/^[a-z0-9][a-z0-9_-]{0,47}$/.test(key)||["constructor","prototype"].includes(key)){errors.push({code:"service-name",service:key});continue;}
    const s=service(body.image);
    const before=previous?.services[key];
    if(before)s.readOnlySystem=readOnlySystem(before);
    services.set(key,s);
    const unused=Object.keys(body).filter(k=>UNUSED.includes(k));
    if(unused.length)notes.push({code:"unused",service:key,args:{lines:unused.join(", ")}});
    for(const [field,v] of Object.entries(body)){
      if(UNUSED.includes(field))continue;
      const expect=(condition:boolean,code:string)=>{if(!condition)throw refuse(code);};
      try{
        switch(field){
          case "image": break;
          case "command":case "entrypoint":case "devices":{
            if(!Array.isArray(v)||v.some(x=>typeof x!=="string"))throw refuse("list");
            s[field]=v;break;
          }
          case "depends_on":{
            const waits=(x:unknown)=>x===null||map(x)&&x.condition!=="service_completed_successfully";
            const names=map(v)&&Object.values(v).every(waits)?Object.keys(v):v;
            if(!Array.isArray(names)||names.some(x=>typeof x!=="string"))throw refuse("list");
            s.dependsOn=names;break;
          }
          case "restart":{
            expect(typeof v==="string"&&["no","always","unless-stopped","on-failure"].includes(v),"restart");
            restarts=true;
            break;
          }
          case "user":expect(["root","0","0:0",0].includes(v as string),"user");s.rootUser=true;break;
          case "privileged":expect(typeof v==="boolean","yes-no");s.privileged=v===true;break;
          case "read_only":expect(typeof v==="boolean","yes-no");s.readOnlySystem=v===true;break;
          case "network_mode":case "pid":case "ipc":expect(v==="host","host-only");s[field==="pid"?"hostPid":field==="ipc"?"hostIpc":"hostNetwork"]=true;break;
          case "ports":if(!Array.isArray(v))throw refuse("list");s.ports=v.map(port);break;
          case "volumes":{
            if(!Array.isArray(v))throw refuse("list");
            const prior=previous?.services[key]?.mounts??[];
            let showedPrior=false;
            for(let item of v){
              if(typeof item==="string"){
                const [source,target,access,...tail]=item.split(":");
                expect(!tail.length&&(!access||access==="ro"||access==="rw"),"folder");
                item={source,target,read_only:access==="ro"};
              }
              if(!map(item)||Object.keys(item).some(k=>!["type","source","target","read_only"].includes(k)))throw refuse("folder");
              const {type,read_only=false}=item;
              if(typeof item.source!=="string"||typeof item.target!=="string"||typeof read_only!=="boolean"||!(type===undefined||type==="bind"||type==="volume"))throw refuse("folder");
              const source=chosenFolder(item.source),target=item.target.replace(/(?<=.)\/+$/,"");
              if(type==="volume"&&source.startsWith("/"))throw refuse("folder");
              const host=source.startsWith("/");
              const relative=(source.includes("/")||source===".")&&!host;
              if(!relative){
                s.mounts.push({kind:host?"host":"data",source,target,readOnly:read_only});
                continue;
              }
              if(prior.length&&!showedPrior){
                showedPrior=true;
                notes.push({code:"earlier-folders",service:key,args:{folders:prior.map(m=>m.source+" → "+m.target).join(", ")}});
              }
              const rel=normalizeRelative(source);
              if((relCounts.get(rel)??0)>1){
                notes.push({code:"folder-shared",service:key,args:{folder:source}});
                s.mounts.push({kind:"share",source:"",target,readOnly:read_only});
                continue;
              }
              const slug=folderSlug(rel);
              const collides=!slug||(slugSources.get(slug)?.size??0)>1||namedSources.has(slug);
              const priorTarget=prior.find(m=>m.target===target);
              const owner=slug?priorOwners.get(slug):undefined;
              const ambiguousSlug=rel!==slug||slug.includes("-");
              let folder=slug;
              if(collides){
                folder="";
                notes.push({code:"folder-unnamed",service:key,args:{folder:source}});
              }else if(owner&&(owner.service!==key||owner.target!==target||ambiguousSlug)){
                folder="";
                notes.push({code:"folder-taken",service:key,args:{folder:source,name:slug,owner:owner.service,path:owner.target}});
              }else if(previous&&priorTarget&&!(priorTarget.kind==="data"&&priorTarget.source===slug)){
                folder="";
                notes.push({code:"folder-changed",service:key,args:{folder:source,path:target,old:priorTarget.source}});
              }else{
                notes.push({code:"folder-new",service:key,args:{folder:source,name:folder}});
              }
              s.mounts.push({kind:"data",source:folder,target,readOnly:read_only});
            } break;
          }
          case "environment":{
            const entries=Array.isArray(v)?v.map(x=>{
              if(typeof x!=="string"||!x.includes("="))throw refuse("setting-value");
              return [x.slice(0,x.indexOf("=")),x.slice(x.indexOf("=")+1)];
            }):map(v)?Object.entries(v):null;
            if(!entries)throw refuse("setting-value");
            for(const [k,value] of entries){
              if(typeof value!=="string"||!/^[A-Za-z_][A-Za-z_0-9]*$/.test(k)||k in s.environment||s.secrets.includes(k))throw refuse("setting-name");
              if(/password|token|key|secret|credential/i.test(k)&&!/^(0|1|true|false|yes|no|on|off)$/i.test(value)||/^\$\{[a-zA-Z0-9_]+\}$/.test(value)){s.secrets.push(k);notes.push({code:"password",service:key,args:{name:k}});}
              else s.environment[k]=value;
            }break;
          }
          default:throw refuse(field==="env_file"?"env-file":field==="build"?"build":"line");
        }
      }catch(e){
        if(!(e instanceof ImportError))throw e;
        errors.push({...e.remarks[0],service:key,field});
      }
    }
    if(full(s))notes.push({code:"full-access",service:key});
  }
  if(errors.length)throw new ImportError(errors);
  stack.services=Object.fromEntries(services);
  return {stack,notes,restarts};
}
