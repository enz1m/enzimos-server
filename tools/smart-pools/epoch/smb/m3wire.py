import subprocess as sp,json,secrets,time,pathlib,tarfile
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
if os.getenv('CLASSIC'):
 pool_root=pathlib.Path('/srv/pools/control')
 assert pool_root.is_mount() and sp.check_output(['findmnt','-rn','-o','FSTYPE','--mountpoint',str(pool_root)],text=True).strip()=='btrfs'
 classic=pool_root/'classic'
 classic.mkdir()
 os.chown(classic,20000,-1)
 classic.chmod(0o770)
 state=pathlib.Path('/var/lib/enzimos-server-system/storage.json')
 state.parent.mkdir(exist_ok=True)
 with state.open('x') as out:
  json.dump({'shares':[dict(name='classic',path=str(classic),source='control/classic',readOnly=False,access=[dict(user='alice',level='write')])]},out)
if os.getenv('STOCK'):
 assert not pathlib.Path('smart-vfs-verified').exists()
 op('smart-folder-share',pool=p,folder=f,users=users,principals=uids)
 assert 'enzimos:folder' not in pathlib.Path('/run/enzimos-server-system/smart/smb-smart.conf').read_text()
 limited=classic/'limited'
 limited.mkdir()
 sp.run(['mount','-t','tmpfs','-o','size=32M,nodev,nosuid,noexec,uid=20000,mode=0700','tmpfs',str(limited)],check=True)
 sp.run(["busctl","--timeout=90","call",bus,"/dev/enzim/ServerSystem1",bus,"RefreshSmartShares","s",json.dumps(uids)],check=True)
 for _ in range(20):
  r=sp.run(['smbclient','//127.0.0.1/classic','-U','alice','-m','SMB3','-c','ls'],capture_output=True,env=dict(os.environ,PASSWD=accounts['alice']),timeout=60)
  if r.returncode==0:break
  time.sleep(1)
 else:
  print(r,sp.run('testparm -s 2>&1 | grep -E "^\\[|include|path"; ls -la /run/enzimos-server-system/smart /etc/samba',shell=True,capture_output=True,text=True).stdout)
  raise AssertionError('no classic share')
 with open('test-input','xb') as datafile:
  for _ in range(96):datafile.write(os.urandom(1048576))
 for window in ([],['-b','8388608']):
  r=sp.run(['smbclient','//127.0.0.1/classic','-U','alice','-m','SMB3','-t','150',*window,'-c','put test-input limited/fill'],env=dict(os.environ,PASSWD=accounts['alice']),capture_output=True,timeout=170)
  print('STOCK WINDOW',window,r.returncode,(r.stdout+r.stderr)[-300:])
  assert r.returncode!=0 and b'NT_STATUS_DISK_FULL' in r.stdout+r.stderr
  assert (limited/'fill').stat().st_size>0
  (limited/'fill').unlink()
 print('PASS stock window control')
 raise SystemExit(0)
def refused(kind,**params):
 r=sp.run(["busctl","--timeout=90","call",bus,"/dev/enzim/ServerSystem1",bus,"Plan","ssss",secrets.token_hex(16),kind,json.dumps(params),"owner"],capture_output=True)
 print("REFUSED",r.returncode,r.stderr[-300:])
 assert r.returncode!=0 and b"smart-folder-people" in r.stderr,r.stderr
if os.getenv('ACLFAIL'):
 # Unmanaged content requires reconciliation and cannot be overwritten.
 (src/'existing').write_bytes(b'preserve')
 refused("smart-folder-share",pool=p,folder=f,users=users,principals=uids,editors=users[:2])
 sp.run(["busctl","--timeout=90","call",bus,"/dev/enzim/ServerSystem1",bus,"RefreshSmartShares","s",json.dumps(uids)],check=True)
 config=pathlib.Path('/run/enzimos-server-system/smart/smb-smart.conf')
 assert not config.exists() or '[docs]' not in config.read_text()
 # Somebody who may use another folder of the same pool gets no further either.
 op("smart-folder-create",pool=p,area=a,name="other")
 g=next(x['id'] for x in kit()['folders'] if x['id']!=f)
 one={k:v for k,v in uids.items() if v=='alice'}
 op("smart-folder-share",pool=p,folder=g,users=['alice'],principals=one,editors=['alice'])
 pathlib.Path('payload').write_bytes(b'mine')
 r=sp.run(['smbclient','//127.0.0.1/other','-U','alice','-m','SMB3','-c','put payload mine; ls'],capture_output=True,env=dict(os.environ,PASSWD=accounts['alice']),timeout=60)
 print('OTHER',r.returncode,(r.stdout+r.stderr)[-200:])
 assert r.returncode==0 and (src.parent/('f'+g)/'mine').read_bytes()==b'mine'
 r=sp.run(['smbclient','//127.0.0.1/other','-U','ben','-m','SMB3','-c','ls'],capture_output=True,env=dict(os.environ,PASSWD=accounts['ben']),timeout=60)
 assert b'NT_STATUS_ACCESS_DENIED' in r.stdout+r.stderr,(r.stdout,r.stderr)
 assert '[other]' in config.read_text() and '[docs]' not in config.read_text()
 for name in users:
  r=sp.run(['smbclient','//127.0.0.1/docs','-U',name,'-m','SMB3','-c','get existing leaked'],capture_output=True,env=dict(os.environ,PASSWD=accounts[name]),timeout=60)
  print(name,r.returncode,(r.stdout+r.stderr)[-160:])
  assert r.returncode!=0 and not pathlib.Path('leaked').exists()
 assert (src/'existing').read_bytes()==b'preserve'
 print('PASS refused unverified permissions even after explicit refresh')
 raise SystemExit(0)
def legs():
 report=sp.check_output(["btrfs","filesystem","show","--raw",str(src.parent)],text=True)
 return sorted(int(x.split()[3]) for x in report.splitlines() if x.strip().startswith("devid"))
if os.getenv('PRODUCTION'):
 assert not pathlib.Path('smart-vfs-verified').exists()
 assert legs()==[16<<30]*2, legs()
 print('PRODUCTION initial legs',legs())
op("smart-folder-share",pool=p,folder=f,users=users,principals=uids,editors=users[:2])
if os.getenv('PRODUCTION'):
 assert legs()==[32<<30]*2, legs()
 print('PRODUCTION after reservation',legs())
if os.getenv('EXHAUST'):
 def remaining():
  report=sp.check_output(['pvs','--devicesfile','enzimos-pools.devices','--noheadings','-o','vg_free_count'],text=True)
  free=[int(x) for x in report.split()]
  assert len(free)==2
  print('LEGS',legs(),'FREE EXTENTS',free)
  return min(free)
 start=remaining()
if os.getenv('LOAD'):
 print(sp.check_output(['btrfs','filesystem','show','--raw',str(src.parent)],text=True))
def smb(name,cmd,deny=False):
 r=sp.run(['smbclient','//127.0.0.1/docs','-U',name,'-m','SMB3',*(['-t','90'] if os.getenv('GROW') else []),'-c',cmd],capture_output=True,env=dict(os.environ,PASSWD=accounts[name]),timeout=95)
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
# Restoring timestamps and DOS attributes must preserve the named reader's mask.
with tarfile.open('album.tar','w') as archive:
 archive.add('payload',arcname='recovered')
sp.run(['smbclient','//127.0.0.1/docs','-U','alice','-m','SMB3','-Tx','album.tar'],
       check=True,env=dict(os.environ,PASSWD=accounts['alice']),timeout=95)
assert (src/'recovered').stat().st_mode & 0o777 == 0o660
smb('cora','get recovered restored')
assert pathlib.Path('restored').read_bytes()==data
if os.getenv('REAUTH'):
 enabled=sp.check_output(['testparm','-s','--section-name=docs','--parameter-name=smb3 unix extensions'],text=True)
 assert enabled.strip().lower()=='no',enabled
 target=src/'recovered'
 before=os.getxattr(target,'system.posix_acl_access')
 for mode in ('0620','0600','0777'):
  r=sp.run(['smbclient','//127.0.0.1/docs','-U','alice','-m','SMB3','-c','posix;chmod '+mode+' recovered'],
           capture_output=True,env=dict(os.environ,PASSWD=accounts['alice']),timeout=95)
  assert r.returncode!=0 and b'posix' in (r.stdout+r.stderr).lower(),(r.stdout,r.stderr)
  assert target.stat().st_mode & 0o777 == 0o660 and os.getxattr(target,'system.posix_acl_access')==before
  smb('cora','get recovered read'+mode)
  assert pathlib.Path('read'+mode).read_bytes()==data
 pathlib.Path('original-acl').write_bytes(before)
 print('PASS explicit permission changes refused and reader retained')
else:
 smb('alice','del recovered')
smb('cora','put payload denied',True)
assert not (src/'denied').exists()
smb('alice','rename article report')
assert (src/'report').read_bytes()==data
smb('ben','del report')
assert not (src/'report').exists()
print('PASS editable SMB guest smoke')
if os.getenv('REVIEW'):
 # Seed 127 levels locally. Test the two boundary creates and move via SMB.
 deep=src
 for _ in range(127):
  deep=deep/'d'
  deep.mkdir()
 root='/'.join(['d']*127)
 smb('alice','mkdir '+root+'/end')
 def rejected(cmd):
  r=sp.run(['smbclient','//127.0.0.1/docs','-U','alice','-m','SMB3','-c',cmd],capture_output=True,env=dict(os.environ,PASSWD=accounts['alice']),timeout=45)
  print('REJECT',r.returncode,(r.stdout+r.stderr)[-100:])
  assert b'NT_STATUS_' in r.stdout+r.stderr
 rejected('mkdir '+root+'/end/extra')
 smb('alice','mkdir tree; mkdir tree/child')
 rejected('rename tree '+root+'/tree')
 assert (src/'tree/child').is_dir() and not (deep/'end/extra').exists()
 smb('alice','put payload outside')
 smb('alice','rmdir '+root+'/end')
 assert not (deep/'end').exists() and (src/'outside').read_bytes()==data
 print('PASS directory boundary and subtree move, unrelated edit and removal')
 sp.run(['useradd','-u','20003','-c','enzimOS Server account','-g','enzimos-shares','-M','dana'],check=True)
 sp.run(['smbpasswd','-s','-a','dana'],input=(secrets.token_hex(18)+'\n')*2,text=True,check=True)
 roles={**uids,secrets.token_hex(16):'dana'}
 acl=os.getxattr(src,'system.posix_acl_access')
 refused('smart-folder-share',pool=p,folder=f,users=list(roles.values()),principals=roles)
 assert os.getxattr(src,'system.posix_acl_access')==acl
 smb('alice','put payload after_acl')
 print('PASS new reader refused without changing existing permissions')
 r=sp.run(['busctl','--timeout=30','call',bus,'/dev/enzim/ServerSystem1',bus,'Plan','ssss',secrets.token_hex(16),'smart-pool-scrub',json.dumps({'pool':p}),'owner'],capture_output=True)
 assert r.returncode==0 and b'planSha256' in r.stdout and b'\\"error\\":null' in r.stdout,r.stdout+r.stderr
 smb('alice','put payload after_scrub')
 assert (src/'after_scrub').read_bytes()==data
 print('PASS an editor can save after a check was asked for')
 import signal
 with open('big','wb') as out:
  for _ in range(400):out.write(os.urandom(1<<20))
 client=sp.Popen(['smbclient','//127.0.0.1/docs','-U','ben','-m','SMB3','-c','put big active'],env=dict(os.environ,PASSWD=accounts['ben']),stdout=sp.PIPE,stderr=sp.STDOUT)
 for _ in range(6000):
  if (src/'active').exists() and (src/'active').stat().st_blocks*512>=8<<20:break
  assert client.poll() is None,client.stdout.read()
  time.sleep(.005)
 else:raise AssertionError('no save under way')
 client.send_signal(signal.SIGSTOP)
 time.sleep(.5)
 before=(src/'active').stat().st_size
 assert client.poll() is None and before<400<<20,before
 started=time.time()
 sp.run(['busctl','--timeout=60','call',bus,'/dev/enzim/ServerSystem1',bus,'RevokeSmartAccount','s',next(k for k,v in uids.items() if v=='ben')],check=True,timeout=65)
 print('REVOKED DURING A SAVE',before,'bytes in,',round(time.time()-started,1),'s')
 client.send_signal(signal.SIGCONT)
 said,_=client.communicate(timeout=60)
 print('CLIENT',client.returncode,said[-200:])
 assert client.returncode!=0 or b'NT_STATUS_' in said
 after=(src/'active').stat().st_size if (src/'active').exists() else 0
 assert after<400<<20,after
 smb('ben','put payload later',True)
 assert not (src/'later').exists()
 assert not list(pathlib.Path('/run/enzimos-server-system/smart').glob('*.closing'))
 smb('alice','put payload others')
 print('PASS account withdrawal during a save, others go on')
 raise SystemExit(0)

if os.getenv('ISOLATE'):
 smb('alice','put payload before')
 pathlib.Path('fail-folder-remount').touch()
 pathlib.Path('fail-share-close').touch()
 if os.getenv('ESCALATE'):
  for point in ['share-close-retry','folder-remount-retry','folder-unmount']+['loss-record']*(os.getenv('LOSSFAIL')=='1'):
   pathlib.Path('fail-'+point).touch()
 pathlib.Path('stall-worker').touch()
 worker=sp.Popen(['smbclient','//127.0.0.1/docs','-U','alice','-m','SMB3','-c','put payload stalled'],env=dict(os.environ,PASSWD=accounts['alice']),stdout=sp.DEVNULL,stderr=sp.DEVNULL)
 for _ in range(140):
  if pathlib.Path('out/stalled').exists():break
  time.sleep(.1)
 else:raise AssertionError('no stalled smbd')
 pid=int(pathlib.Path('out/stalled').read_text())
 assert 'State:\tT' in pathlib.Path(f'/proc/{pid}/status').read_text()
 pathlib.Path('out/roots').write_text(str(src.parent)+'\n/srv/pools/pool/docs\n')
 with open('isolate-private','x') as out:json.dump([uids,accounts['alice']],out)
 print('STALLED',pid)
 assert worker.wait(timeout=120)!=0
 print('PASS outstanding client stopped')
 raise SystemExit(0)

if os.getenv("CONCURRENT"):
 if os.getenv("GROW"):
  pathlib.Path('pause-extend').touch()
  before=legs()
  print("BEFORE",before)
  assert len(before)==2 and before[0]==before[1]>=1<<30
  pathlib.Path('grow-on-write').touch()
 import concurrent.futures,threading
 start=threading.Barrier(4,timeout=90)
 def write(i):
  name='alice' if i%2==0 else 'ben'
  # Saves get room ahead, and the storage grows once about 1 GiB of it is left.
  with open(f'src{i}','xb') as out:
   if os.getenv('GROW'):
    for _ in range(450):out.write(os.urandom(1<<20))
   out.write(secrets.token_bytes(131072+i))
  with open(f'src{i}','rb') as f:digest=hashlib.file_digest(f,'sha256').hexdigest()
  start.wait()
  smb(name,f'put src{i} file{i}')
  sp.run(['cmp',f'src{i}',str(src/f'file{i}')],check=True)
  print('CONCURRENT ACK',i,digest)
 with concurrent.futures.ThreadPoolExecutor(4) as executor:
  writes=[executor.submit(write,i) for i in range(4)]
  if os.getenv("GROW"):
   # Force one extension only. Later queued clients use the normal watermark.
   waiting=pathlib.Path('out/wait-extend')
   for _ in range(1200):
    if waiting.exists():break
    time.sleep(.1)
   else:raise AssertionError('no active resize')
   pathlib.Path('grow-on-write').unlink()
   waiting.unlink()
  for task in writes:task.result()
 if os.getenv("GROW"):
  print("AFTER",legs())
  after=legs()
  assert after[0]==after[1]>before[0] and (after[0]-before[0])%(512<<20)==0,after
  print("PASS whole steps on both legs with four active clients")
if os.getenv("HOSTCUT"):
 # Persist the test oracle before writing the last value. Nothing in the
 # guest issues a global sync after the final SMB acknowledgement.
 smb("ben","put payload witness")
 path=src/'witness'
 final=secrets.token_bytes(1<<20)
 digest=hashlib.sha256(final).hexdigest()
 pathlib.Path('last').write_bytes(final)
 pathlib.Path('out/epoch').write_text(f'{src.parent}\n{path}\n{digest}\n')
 pathlib.Path('pause-writer-verify').touch()
 with os.fdopen(os.open("reopen-private",os.O_CREAT|os.O_EXCL|os.O_WRONLY,0o600),"w") as private:
  json.dump([p,f,accounts,uids,identity(),digest,path.stat().st_ino],private)
 os.sync()
 print('HOSTREADY',digest,flush=True)
 assert input()=='COMMIT'
 smb("ben","put last witness")
 print("HOSTACK",digest,flush=True)
 time.sleep(120)
 raise AssertionError('host did not stop')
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
if os.getenv("RESTART"):
 smb("ben","put payload witness")
 path=src/'witness'
 assert path.read_bytes()==data
 digest=hashlib.sha256(data).hexdigest()
 pathlib.Path('out/epoch').write_text(f'{src.parent}\n{path}\n{digest}\n')
 with os.fdopen(os.open("reopen-private",os.O_CREAT|os.O_EXCL|os.O_WRONLY,0o600),"w") as private:
  json.dump([p,f,accounts,uids,identity(),digest,path.stat().st_ino],private)
 os.sync()
 print('DURABLE',digest)
if os.getenv('GROWCUT'):
 before=legs()
 assert len(before)==2 and before[0]==before[1]>=1<<30
 print("PRIOR_LEG",before[0])
 pathlib.Path('grow-on-write').touch()
 pathlib.Path('pause-extend').touch()
 # Saves get room ahead, so only a large one makes the storage grow.
 with open('bulk','xb') as out:
  for _ in range(2200):out.write(os.urandom(1<<20))
 with os.fdopen(os.open("one-use",os.O_CREAT|os.O_EXCL|os.O_WRONLY,0o600),"w") as private:
  private.write("username = alice\npassword = "+accounts['alice']+"\n")
 sp.run(['systemd-run','--quiet','--unit=spf-resize','--working-directory=/root/spf','/usr/bin/smbclient','//127.0.0.1/docs','-A','/root/spf/one-use','-m','SMB3','-t','150','-c','put bulk pending'],check=True)
 for _ in range(900):
  if pathlib.Path('out/wait-extend').exists():break
  time.sleep(.1)
 else:raise AssertionError('no active resize')
 pathlib.Path('one-use').unlink()
 time.sleep(5)
 saved=(src/'pending').stat().st_size if (src/'pending').exists() else 0
 print('SAVED WHILE GROWING',saved)
 assert saved<2200<<20 and sp.run(['systemctl','is-active','--quiet','spf-resize.service']).returncode==0
 print("PASS stopped before write permit after first lvextend")
if os.getenv('LOAD'):
 import concurrent.futures,threading
 n=int(os.environ['LOAD'])
 assert 1<=n<=600
 import shutil
 print("GUEST AVAILABLE",shutil.disk_usage(".").free)
 assert shutil.disk_usage(".").free >= ((5*n+512)<<20)
 def digest_of(path):
  with open(path,'rb') as file:return hashlib.file_digest(file,'sha256').hexdigest()
 print('DIRTY',pathlib.Path('/proc/sys/vm/dirty_bytes').read_text().strip())
 starts=threading.Barrier(4,timeout=60)
 def load(i):
  name=['alice','ben'][i%2]
  path=pathlib.Path(f'src{i}')
  with path.open('xb') as payload:
   for _ in range(n):payload.write(os.urandom(1048576))
  expected=digest_of(path)
  starts.wait()
  begin=time.monotonic()
  r=sp.run(['smbclient','//127.0.0.1/docs','-U',name,'-m','SMB3','-t','150','-b','1048576','-c',f'put src{i} file{i}'],capture_output=True,env=dict(os.environ,PASSWD=accounts[name]),timeout=4600)
  seconds=time.monotonic()-begin
  print('LOAD',i,r.returncode,round(seconds,3),(r.stdout+r.stderr).decode(errors='replace')[-280:])
  assert r.returncode==0 and b'NT_STATUS_' not in r.stdout+r.stderr
  assert digest_of(src/f'file{i}')==expected
  print('CONCURRENT ACK',i,expected)
 with concurrent.futures.ThreadPoolExecutor(4) as executor:
  list(executor.map(load,range(4)))
 print(sp.check_output(['btrfs','filesystem','show','--raw',str(src.parent)],text=True))
 os.sync()
 if os.getenv('EDIT'):
  original=digest_of('src0')
  smb('ben','rename file0 backup')
  assert digest_of(src/'backup')==original and not (src/'file0').exists()
  piece=pathlib.Path('piece')
  piece.write_bytes(pathlib.Path('src0').read_bytes()[:8<<20])
  smb('alice','put piece file0')
  assert digest_of(src/'file0')==digest_of(piece)
  # Use an explicit remote offset. The pinned smbclient reput command
  # seeks its local source but passes zero as the remote start offset.
  import ctypes as c
  lib=c.CDLL('libsmbclient.so.0',use_errno=True)
  auth=c.CFUNCTYPE(None,c.c_char_p,c.c_char_p,*([c.c_void_p,c.c_int]*3))
  @auth
  def login(server,share,domain,nd,user,nu,password,np):
   for ptr,size,value in [(domain,nd,'WORKGROUP'),(user,nu,'ben'),(password,np,accounts['ben'])]:
    raw=value.encode()+bytes(1)
    if len(raw)<=size:c.memmove(ptr,raw,len(raw))
  assert lib.smbc_init(login,0)==0
  lib.smbc_lseek.restype=c.c_longlong
  lib.smbc_write.restype=c.c_ssize_t
  fd=lib.smbc_open(('smb://127.0.0.1/docs/file0').encode(),os.O_RDWR,0)
  assert fd>=0,c.get_errno()
  expected=piece.read_bytes()
  for pos,block in [(len(expected),b'editor append'),(17,b'in-place edit')]:
   assert lib.smbc_lseek(fd,c.c_longlong(pos),os.SEEK_SET)==pos
   assert lib.smbc_write(fd,block,c.c_size_t(len(block)))==len(block),c.get_errno()
   expected=expected[:pos]+block+expected[pos+len(block):]
  assert lib.smbc_close(fd)==0
  assert (src/'file0').read_bytes()==expected
  smb('ben','put payload file0')
  assert (src/'file0').read_bytes()==data
  smb('alice','del file0')
  assert not (src/'file0').exists()
  smb('alice','rename backup file0')
  assert digest_of(src/'file0')==original and not (src/'backup').exists()
  os.sync()
  print('PASS cross-account rename, append, truncate, delete and restore',original)
if os.getenv('RETIRE'):
 smb('ben','put payload saved')
 keep={k:v for k,v in uids.items() if v!='ben'}
 result=op('smart-folder-share',pool=p,folder=f,users=list(keep.values()),principals=keep)
 assert result['readOnly']
 smb('ben','get saved forbidden',True)
 smb('alice','get saved copy')
 smb('alice','put payload overwrite',True)
 assert pathlib.Path('copy').read_bytes()==data
 assert not pathlib.Path('forbidden').exists() and not (src/'overwrite').exists()
 print('PASS retired active writer, revoked editor denied, remaining editor read-only')

if os.getenv('CLASSIC'):
 def classic_write(label):
  result=sp.run(['smbclient','//127.0.0.1/classic','-U','alice','-m','SMB3','-c','put payload '+label],env=dict(os.environ,PASSWD=accounts['alice']),capture_output=True,timeout=25)
  assert result.returncode==0 and (classic/label).read_bytes()==data,result
  print('Classic verified',label)
 classic_write('before')
 smb('alice','put payload known')
 assert (src/'known').read_bytes()==data
 sp.run(['systemctl','kill','--signal=KILL','spf-m1.service'],check=True)
 for _ in range(50):
  if sp.run(['systemctl','is-active','--quiet','spf-m1.service']).returncode!=0:break
  time.sleep(.1)
 else:raise AssertionError('broker still active')
 r=sp.run(['smbclient','//127.0.0.1/docs','-U','alice','-m','SMB3','-c','put payload unconfirmed'],env=dict(os.environ,PASSWD=accounts['alice']),timeout=25,capture_output=True)
 print('Smart stopped',r.returncode,(r.stdout+r.stderr)[-180:])
 assert r.returncode!=0 and not (src/'unconfirmed').exists() and (src/'known').read_bytes()==data
 classic_write('after')
 print('PASS Classic independent during Smart broker loss')
if os.getenv('EXHAUST'):
 import shutil
 assert shutil.disk_usage('.').free>(3500<<20)
 smb('ben','put payload preserved')
 with open('random-input','xb') as datafile:
  for _ in range(2600):datafile.write(os.urandom(1048576))
 window=['-b','8388608'] if os.getenv('SINGLE') else []
 r=sp.run(['smbclient','//127.0.0.1/docs','-U','alice','-m','SMB3','-t','150',*window,'-c','put random-input fill'],env=dict(os.environ,PASSWD=accounts['alice']),capture_output=True,timeout=4300)
 print('FILL',r.returncode,(r.stdout+r.stderr)[-260:])
 left=remaining()
 assert r.returncode!=0 and b'NT_STATUS_DISK_FULL' in r.stdout+r.stderr
 # 4 MiB extents. The 512 MiB recovery floor and a 512 MiB
 # extension need 256 free extents per member.
 if window:assert b'closing remote file' not in r.stdout+r.stderr
 assert 128<=left<256 and (start-left)%128==0 and start>left
 assert (src/'fill').stat().st_size>0
 smb('ben','get preserved prior')
 assert pathlib.Path('prior').read_bytes()==data
 if os.getenv('SINGLE'):
  import ctypes as c
  lib=c.CDLL('libsmbclient.so.0',use_errno=True)
  auth=c.CFUNCTYPE(None,c.c_char_p,c.c_char_p,*([c.c_void_p,c.c_int]*3))
  @auth
  def login(server,share,domain,nd,user,nu,password,np):
   for ptr,size,value in [(domain,nd,'WORKGROUP'),(user,nu,'ben'),(password,np,accounts['ben'])]:
    raw=value.encode()+bytes(1)
    if len(raw)<=size:c.memmove(ptr,raw,len(raw))
  assert lib.smbc_init(login,0)==0
  size=(src/'fill').stat().st_size
  assert size>4096
  end=(size & ~4095)-1
  def content(length):
   digest=hashlib.sha256()
   with (src/'fill').open('rb') as f:
    while length and (part:=f.read(min(length,1<<20))):digest.update(part);length-=len(part)
   assert not length
   return digest.hexdigest()
  whole,short=content(size),content(end)
  # The library answers EINVAL for every refusal by the server.
  fd=lib.smbc_open(('smb://127.0.0.1/docs/fill').encode(),os.O_RDWR,0)
  assert fd>=0,c.get_errno()
  reason=c.get_errno() if lib.smbc_ftruncate(fd,c.c_longlong(end)) else None
  assert lib.smbc_close(fd)==0
  print('UNALIGNED',size,end,reason)
  # A full copy-on-write pool may refuse this; the file must stay whole.
  now=size if reason else end
  assert (src/'fill').stat().st_size==now and content(now)==(whole if reason else short)
  print('PASS file whole after the',('refused' if reason else 'accepted'),'shrink')
 smb('alice','del fill')
 assert not (src/'fill').exists()
 smb('ben','put payload resumed')
 assert (src/'resumed').read_bytes()==data
 if os.getenv('SINGLE'):
  print('PASS deletion and fresh write after the shrink')
 print('PASS exhaustion after last paired quantum, preserved witness, deletion and fresh write')
