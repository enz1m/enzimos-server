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
def identity():
 sid=[x.split(':',1)[1].strip() for x in sp.check_output(['pdbedit','-Lv','-u','ben'],text=True).splitlines() if x.startswith('User SID:')]
 assert len(sid)==1
 return [int(sp.check_output(['id','-u','ben'])),sid[0]]

p=op("smart-pool-create",name="pool",preset="safe",bytes=512<<20,disks=[disks[serials[k]] for k in 'ab'])['pool']
def kit():return query('smart-pool-recovery-kit',pool=p)
a=kit()['areas'][0]['fs_uuid']
op("smart-folder-create",pool=p,area=a,name="docs")
f=kit()['folders'][0]['id']
src=pathlib.Path('/run/enzimos-server/pools')/p/('a'+a)/('f'+f)
assert src.is_dir() and not list(src.iterdir())
users=['alice','ben','cora']
accounts={}
for i,name in enumerate(users):
 sp.run(['useradd','-u',str(20000+i),'-c','enzimOS Server account','-g','enzimos-shares','-M',name],check=True)
 pw=secrets.token_hex(18)
 sp.run(['smbpasswd','-s','-a',name],input=(pw+'\n')*2,text=True,check=True)
 accounts[name]=pw
uids={secrets.token_hex(16):name for name in users}
op("smart-folder-share",pool=p,folder=f,users=users,principals=uids,editors=users[:2])
def smb(name,cmd,deny=False):
 r=sp.run(['smbclient','//127.0.0.1/sp-'+f,'-U',name,'-m','SMB3','-c',cmd],capture_output=True,env=dict(os.environ,PASSWD=accounts[name]),timeout=95)
 print(name,cmd,r.returncode,(r.stdout+r.stderr).decode(errors='replace')[-240:])
 if deny:assert b'NT_STATUS_ACCESS_DENIED' in r.stdout+r.stderr or b'NT_STATUS_MEDIA_WRITE_PROTECTED' in r.stdout+r.stderr
 else:assert r.returncode==0 and b'NT_STATUS_' not in r.stdout+r.stderr
for name,n in [('alice',65536),('ben',10001)]:
 data=secrets.token_bytes(n)
 pathlib.Path('payload').write_bytes(data)
 smb(name,'put payload article')
 assert (src/'article').read_bytes()==data
 print('ACK',name,n,hashlib.sha256(data).hexdigest())
smb('cora','get article reply')
assert pathlib.Path('reply').read_bytes()==data
smb('cora','put payload denied',True)
assert not (src/'denied').exists()
smb('alice','rename article report')
assert (src/'report').read_bytes()==data
smb('ben','del report')
assert not (src/'report').exists()
print('PASS editable SMB guest smoke')
if os.getenv("CONCURRENT"):
 import concurrent.futures,threading
 start=threading.Barrier(4,timeout=10)
 def write(i):
  name='alice' if i%2==0 else 'ben'
  buf=secrets.token_bytes(131072+i)
  pathlib.Path(f'src{i}').write_bytes(buf)
  start.wait()
  smb(name,f'put src{i} file{i}')
  assert (src/f'file{i}').read_bytes()==buf
  print('CONCURRENT ACK',i,hashlib.sha256(buf).hexdigest())
 with concurrent.futures.ThreadPoolExecutor(4) as executor:
  list(executor.map(write,range(4)))
if os.getenv("CUT"):
 smb("ben","put payload witness")
 path=src/'witness'
 assert path.read_bytes()==data
 digest=hashlib.sha256(data).hexdigest()
 pathlib.Path('out/epoch').write_text(f'{src.parent}\n{path}\n{digest}\n')
 pathlib.Path('pause-writer-verify').touch()
 if os.environ['CUT']=='failed':pathlib.Path('fail-loss-record').touch()
 pathlib.Path('pause-'+os.environ['CUT']+'-loss-record').touch()
 if os.getenv("REOPEN"):
  with os.fdopen(os.open("reopen-private",os.O_CREAT|os.O_EXCL|os.O_WRONLY,0o600),"w") as private:
   json.dump([p,f,accounts,uids,identity(),digest,path.stat().st_ino],private)
  print("WRITER ID",identity(),path.stat().st_ino)
 os.sync()
 print('DURABLE',digest)
