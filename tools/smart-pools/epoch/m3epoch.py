import subprocess as sp,json,secrets,time,pathlib
bus="dev.enzim.ServerSystem1"
def call(method,*args):
    out=sp.check_output(["busctl","--json=short","--timeout=90","call",bus,"/dev/enzim/ServerSystem1",bus,method,"s"*len(args),*args],text=True)
    return json.loads(json.loads(out)["data"][0])
def query(kind,**p):return call("Query",kind,json.dumps(p))
def op(kind,**params):
    print("PLAN",kind,params)
    rid=secrets.token_hex(16)
    plan=call("Plan",rid,kind,json.dumps(params),"owner")
    print("SUBMIT",plan["planSha256"])
    job=call("Submit",rid,plan["planSha256"])
    while job["state"] in ("running","queued"):
        time.sleep(.2)
        job=call("Status",rid)
    print("END",job["state"],job["result"],job.get("error"))
    assert job['state']=='completed',job
    return job["result"]
manifest=json.load(open("/run/spf-manifest.json"))
serials={d['name']:d['serial'] for d in manifest['disks']}
disks={d['disk']['serial']:d['disk']['id'] for d in query("storage")["disks"]}
print("inventory",disks)
assert all(serials[k] in disks for k in 'abcd')
import os,hashlib
p=op("smart-pool-create",name="pool",preset="safe",bytes=512<<20,disks=[disks[serials[k]] for k in 'ab'])['pool']
a=query("smart-pool-recovery-kit",pool=p)['areas'][0]['fs_uuid']
op("smart-folder-create",pool=p,area=a,name="docs")
f=query("smart-pool-recovery-kit",pool=p)['folders'][0]['id']
root=pathlib.Path('/run/enzimos-server/pools')/p/('a'+a)
out=pathlib.Path('out')
path=root/('f'+f)/'witness'
sp.run(['./writer_epoch',(out/'spec').read_text().strip(),p,a],check=True)
data=secrets.token_bytes(1<<20)
path.write_bytes(data)
sp.run(['sync','-f',str(path)],check=True)
digest=hashlib.sha256(data).hexdigest()
(out/'epoch').write_text(f'{root}\n{path}\n{digest}\n')
pathlib.Path('pause-writer-verify').touch()
if os.environ['CUT']=='failed':
 pathlib.Path('fail-loss-record').touch()
pathlib.Path('pause-'+os.environ['CUT']+'-loss-record').touch()
os.sync()
print('DURABLE',digest)
