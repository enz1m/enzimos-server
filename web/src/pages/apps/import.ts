import { parseDocument, visit, isAlias, isMap, isSeq } from "yaml";

export type Mount = {kind:"data"|"share"|"host"; source:string; target:string; readOnly:boolean};
export type Port = {hostIp:string; published:number; target:number; protocol:"tcp"|"udp"};
export type Service = {
  image:string; entrypoint?:string[]; command?:string[]; environment:Record<string,string>; secrets:string[];
  mounts:Mount[]; ports:Port[]; dependsOn:string[]; devices:string[];
  privileged:boolean; hostNetwork:boolean; hostPid:boolean; hostIpc:boolean; rootUser:boolean;
  memoryMib:number; pids:number; cpus:number; scratchMib:number;
};
export type Stack = {version:1; name:string; pool:string; dataGib:number; services:Record<string,Service>;
  lan?:{parent:string; address:string; service:string; reserved:boolean; exposed:boolean}; registries:string[]};
export function service(image:string):Service{
  return {image,environment:{},secrets:[],mounts:[],ports:[],devices:[],dependsOn:[],
    privileged:false,hostNetwork:false,hostPid:false,hostIpc:false,rootUser:false,
    memoryMib:512,pids:128,cpus:1,scratchMib:256};
}
export function full(s:Service){
  return s.privileged||s.hostNetwork||s.hostPid||s.hostIpc||s.rootUser||s.devices.length>0||s.mounts.some(m=>m.kind==="host");
}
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
    else if(";|&<>$()\u0060\\".includes(ch)) throw Error("Remove shell operators or expansions. Enter literal values instead.");
    else {text+=ch;started=true;}
  }
  if(quote)throw Error("Close the quoted argument.");
  if(started)out.push(text);
  return out;
}
function docker(raw:string,notes:string[]):Fields{
  const args=tokens(raw).slice(2);
  const app:Fields={ports:[],volumes:[],environment:[],devices:[]};
  const multi:Record<string,string>={"-p":"ports","--publish":"ports","-e":"environment","--env":"environment","-v":"volumes","--volume":"volumes","--device":"devices"};
  let key="app";
  while(args[0]?.startsWith("-")){
    const arg=args.shift()!;
    const option=arg.split("=")[0];
    const value=()=>arg.includes("=")?arg.slice(option.length+1):args.shift()??"";
    if(option==="--")break;
    if(arg==="-d"||arg==="--detach"){notes.push("The supervisor runs services in the background.");continue;}
    if(arg==="--privileged"){app.privileged=true;continue;}
    if(option==="--name"){key=value();continue;}
    if(Object.hasOwn(multi,option)){(app[multi[option]] as string[]).push(value());continue;}
    if(["--network","--pid","--ipc","--restart","--user","-u"].includes(option)){
      app[option==="--network"?"network_mode":option==="-u"?"user":option.slice(2)]=value();continue;
    }
    throw Error(option+" is unsupported. Remove it and use the explicit service fields.");
  }
  app.image=args.shift();
  if(args.length)app.command=args;
  return {services:{[key]:app}};
}
function compose(raw:string):Fields{
  const doc=parseDocument(raw,{schema:"core",uniqueKeys:true,strict:true,prettyErrors:false});
  if(doc.errors.length||doc.warnings.length)throw Error("Check YAML syntax, duplicate keys and unsupported tags.");
  visit(doc,(_,node,path)=>{
    if(path.length>24||isAlias(node)||node&&typeof node==="object"&&("tag" in node&&node.tag||"anchor" in node&&node.anchor))throw Error("Remove tags, anchors, aliases and deep nesting.");
    if(isMap(node)&&node.items.some(p=>String(p.key)==="<<"))throw Error("YAML merges are not supported.");
    if(isSeq(node)&&node.items.length>128)throw Error("Use at most 128 entries per list.");
  });
  const result=doc.toJS({maxAliasCount:0});
  if(!map(result))throw Error("Paste one Compose document.");
  return result;
}
function port(v:unknown):Port{
  if(typeof v==="string"){
    const [main,proto,...tail]=v.split("/");
    const parts=main.split(":");
    if(tail.length||![2,3].includes(parts.length))throw Error("Specify a published port and container port.");
    v={target:parts.pop(),published:parts.pop(),host_ip:parts.pop(),protocol:proto};
  }
  if(!map(v)||Object.keys(v).some(k=>!["target","published","protocol","host_ip"].includes(k)))throw Error("Use target, published, protocol and host_ip only.");
  const {published,target,protocol="tcp",host_ip="0.0.0.0"}=v;
  if(!/^\d+$/.test(String(published))||!/^\d+$/.test(String(target))||typeof host_ip!=="string"||(protocol!=="tcp"&&protocol!=="udp"))throw Error("Use one numeric port per TCP or UDP mapping.");
  return {published:Number(published),target:Number(target),protocol,hostIp:host_ip};
}
function normalizeRelative(source:string){
  const parts=source.split("/").filter(p=>p&&p!==".");
  if(parts.some(p=>p===".."))throw Error("Use an explicit folder name without parent traversal.");
  return parts.join("/");
}
function folderSlug(rel:string){
  const slug=rel.toLowerCase().replace(/[^a-z0-9_-]+/g,"-").replace(/^-+|-+$/g,"").slice(0,48);
  return /^[a-z0-9][a-z0-9_-]{0,47}$/.test(slug)?slug:"";
}
function volumeSource(item:unknown):string|null{
  if(typeof item==="string")return item.split(":")[0]??null;
  if(map(item)&&typeof item.source==="string")return item.source;
  return null;
}
export function parse(raw:string,name:string,pool:string,dataGib=10,previous?:Stack){
  if(new TextEncoder().encode(raw).length>131072)throw Error("Limit imports to 128 KiB.");
  const notes:string[]=[],errors:string[]=[];
  const data=/^docker\s+run\s/.test(raw.trim())?docker(raw.trim(),notes):compose(raw);
  const services = new Map<string, Service>();
  const stack:Stack={version:1,name,pool,dataGib,services:{},registries:[]};
  for(const k of Object.keys(data))if(!["services","volumes"].includes(k))errors.push(k+" is unsupported. Use only services and named volumes.");
  if(data.volumes!==undefined){
    if(!map(data.volumes))errors.push("Declare volumes by name.");
    else for(const [k,v] of Object.entries(data.volumes))if(v!==null&&(!map(v)||Object.keys(v).length))errors.push(k+" needs a managed folder without external options.");
  }
  if(!map(data.services))throw Error("Define services with an image.");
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
    if(!map(body)||typeof body.image!=="string"){errors.push(key+" needs an image.");continue;}
    if(!/^[a-z0-9][a-z0-9_-]{0,47}$/.test(key)||["constructor","prototype"].includes(key)){errors.push("Use simple lowercase service names.");continue;}
    const s=service(body.image);
    services.set(key,s);
    for(const [field,v] of Object.entries(body)){
      const expect=(condition:boolean,hint:string)=>{if(!condition)throw Error(hint);};
      try{
        switch(field){
          case "image": break;
          case "command":case "entrypoint":case "devices":case "depends_on":{
            if(!Array.isArray(v)||v.some(x=>typeof x!=="string"))throw Error("Use a list of strings.");
            s[field==="depends_on"?"dependsOn":field]=v;break;
          }
          case "restart":{
            expect(typeof v==="string"&&["no","always","unless-stopped","on-failure"].includes(v),"Select a supported restart policy.");
            const detail=v==="no"
              ?'Unlike "no", the supervisor relaunches the service after a reboot or clean exit until you stop it.'
              :v==="on-failure"
                ?'Unlike "on-failure", the supervisor relaunches the service after a clean exit as well as after a reboot until you stop it.'
                :"The supervisor relaunches the service after a reboot or exit until you stop it.";
            notes.push(key+" · restart: "+v+" becomes supervisor-managed (Docker restart is disabled). "+detail);
            break;
          }
          case "user":expect(["root","0","0:0",0].includes(v as string),"Use the allocated non-root user or explicitly request root.");s.rootUser=true;break;
          case "privileged":expect(typeof v==="boolean","Use true or false.");s.privileged=v===true;break;
          case "network_mode":case "pid":case "ipc":expect(v==="host","Use the private project network and namespaces, or request host access.");s[field==="pid"?"hostPid":field==="ipc"?"hostIpc":"hostNetwork"]=true;break;
          case "ports":if(!Array.isArray(v))throw Error("Use a port list.");s.ports=v.map(port);break;
          case "volumes":{
            if(!Array.isArray(v))throw Error("Use a list of explicit mounts.");
            const prior=previous?.services[key]?.mounts??[];
            let showedPrior=false;
            for(let item of v){
              if(typeof item==="string"){
                const [source,target,access,...tail]=item.split(":");
                expect(!tail.length&&(!access||access==="ro"||access==="rw"),"Use source:target[:ro].");
                item={source,target,read_only:access==="ro"};
              }
              if(!map(item)||Object.keys(item).some(k=>!["type","source","target","read_only"].includes(k)))throw Error("Use source, target, type and read_only only.");
              const {type,source,target,read_only=false}=item;
              if(typeof source!=="string"||typeof target!=="string"||typeof read_only!=="boolean"||!(type===undefined||type==="bind"||type==="volume"))throw Error("Choose an explicit bind or managed volume.");
              if(type==="volume"&&source.startsWith("/"))throw Error("Use a named folder.");
              const host=source.startsWith("/");
              const relative=(source.includes("/")||source===".")&&!host;
              if(!relative){
                s.mounts.push({kind:host?"host":"data",source,target,readOnly:read_only});
                continue;
              }
              if(prior.length&&!showedPrior){
                showedPrior=true;
                notes.push("Prior "+key+" mappings: "+prior.map(m=>m.kind+" · "+m.source+" → "+m.target).join(", ")+".");
              }
              const rel=normalizeRelative(source);
              if((relCounts.get(rel)??0)>1){
                notes.push(key+" · "+source+" is shared across multiple mounts. Select a Share explicitly so data is not split.");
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
                notes.push(key+" · "+source+" needs an explicit managed folder name. No local files are read.");
              }else if(owner&&owner.service!==key){
                folder="";
                notes.push(key+" · "+source+" would reuse managed folder "+slug+" previously owned by "+owner.service+" ("+owner.target+"). Enter the folder name explicitly to confirm reuse or choose a new name.");
              }else if(owner&&owner.target!==target){
                folder="";
                notes.push(key+" · "+source+" → "+target+" conflicts with managed folder "+slug+" previously owned by "+owner.service+" ("+owner.target+"). Enter the folder name explicitly.");
              }else if(owner&&ambiguousSlug){
                folder="";
                notes.push(key+" · "+source+" maps to "+slug+", which is ambiguous with existing managed folder "+slug+" previously owned by "+owner.service+" ("+owner.target+"). Enter the folder name explicitly to confirm reuse or choose a new name.");
              }else if(previous&&priorTarget&&!(priorTarget.kind==="data"&&priorTarget.source===slug)){
                folder="";
                notes.push(key+" · "+source+" → "+target+" differs from prior mapping ("+priorTarget.kind+" · "+priorTarget.source+"). Enter the managed folder name explicitly.");
              }else{
                notes.push(key+" · "+source+" maps to managed folder "+folder+". No local files are read.");
              }
              s.mounts.push({kind:"data",source:folder,target,readOnly:read_only});
            } break;
          }
          case "environment":{
            const entries=Array.isArray(v)?v.map(x=>{
              if(typeof x!=="string"||!x.includes("="))throw Error("Specify NAME=value without inheritance.");
              return [x.slice(0,x.indexOf("=")),x.slice(x.indexOf("=")+1)];
            }):map(v)?Object.entries(v):null;
            if(!entries)throw Error("Use explicit environment values.");
            for(const [k,value] of entries){
              if(typeof value!=="string"||!/^[A-Za-z_][A-Za-z_0-9]*$/.test(k)||k in s.environment||s.secrets.includes(k))throw Error("Quote values and remove duplicate names.");
              if(/password|token|key|secret|credential/i.test(k)||/^\$\{[a-zA-Z0-9_]+\}$/.test(value)){s.secrets.push(k);notes.push(key+" · Enter "+k+" separately.");}
              else s.environment[k]=value;
            }break;
          }
          default:throw Error(field==="env_file"?"Enter variables separately. Files are never read.":field==="build"?"Publish an image first.":"Unsupported option. Use the reviewed service controls.");
        }
      }catch(e){errors.push(key+" · "+field+" · "+(e as Error).message);}
    }
    if(full(s))notes.push(key+" needs Full access (root).");
  }
  if(errors.length)throw Error(errors.join("\n"));
  stack.services=Object.fromEntries(services);
  return {stack,notes};
}
