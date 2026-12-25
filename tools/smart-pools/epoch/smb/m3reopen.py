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
import os,hashlib
def identity():
 sid=[x.split(':',1)[1].strip() for x in sp.check_output(['pdbedit','-Lv','-u','ben'],text=True).splitlines() if x.startswith('User SID:')]
 assert len(sid)==1
 return [int(sp.check_output(['id','-u','ben'])),sid[0]]
def smb(name,cmd,deny=False):
 r=sp.run(['smbclient','//127.0.0.1/docs','-U',name,'-m','SMB3','-c',cmd],capture_output=True,env=dict(os.environ,PASSWD=accounts[name]),timeout=2000)
 print(name,cmd,r.returncode,(r.stdout+r.stderr).decode(errors='replace')[-240:])
 if deny:assert b'NT_STATUS_ACCESS_DENIED' in r.stdout+r.stderr or b'NT_STATUS_MEDIA_WRITE_PROTECTED' in r.stdout+r.stderr
 else:assert r.returncode==0 and b'NT_STATUS_' not in r.stdout+r.stderr
p,f,accounts,uids,prior,digest,ino=json.loads(pathlib.Path("reopen-private").read_text())
import sys
assert identity()==prior and prior[0]==20001
def refresh():
 sp.run(["busctl","--timeout=90","call",bus,"/dev/enzim/ServerSystem1",bus,"RefreshSmartShares","s",json.dumps(uids)],check=True)
refresh()
path=pathlib.Path('out/epoch').read_text().splitlines()[1]
assert pathlib.Path(path).stat().st_ino==ino
print('REOPEN ID',identity(),ino)
def read(name,file):
 smb(name,'get witness '+file)
 assert hashlib.sha256(pathlib.Path(file).read_bytes()).hexdigest()==digest
if 'revoked' in sys.argv:
 smb('ben','get witness forbidden',True)
 assert not pathlib.Path('forbidden').exists()
 read('alice','postrestart')
 pathlib.Path("reopen-private").unlink()
 print("PASS revoked after restart with positive control")
 sys.exit(0)
if pathlib.Path('src0').exists():
 for i in range(4):
  smb('alice',f'get file{i} reply{i}')
  assert sp.check_output(['sha256sum',f'reply{i}']).split()[0]==sp.check_output(['sha256sum',f'src{i}']).split()[0]
  print('COLD HASH',i,sp.check_output(['sha256sum',f'reply{i}'],text=True).split()[0])
  pathlib.Path(f'reply{i}').unlink()
read('ben','same')
print('PASS same identity reopen',digest)
if os.getenv('REAUTH'):
 pathlib.Path('pause-writer-verify').unlink(missing_ok=True)
 smb('ben','put payload early')
 assert hashlib.sha256(pathlib.Path(path).with_name('early').read_bytes()).hexdigest()==hashlib.sha256(pathlib.Path('payload').read_bytes()).hexdigest()
 print('PASS an editor can save again by himself once the check has passed')
 target=pathlib.Path(path)
 rights=lambda: (target.stat().st_uid,os.getxattr(target,'system.posix_acl_access'))
 original=rights()
 result=op('smart-folder-share',pool=p,folder=f,users=list(uids.values()),principals=uids,editors=['alice','ben'])
 assert not result['readOnly'] and rights()==original and identity()==prior
 recovered=target.with_name('recovered')
 assert os.getxattr(recovered,'system.posix_acl_access')==pathlib.Path('original-acl').read_bytes()
 smb('cora','get recovered after-renewal')
 assert pathlib.Path('after-renewal').read_bytes()==pathlib.Path('restored').read_bytes()
 smb('ben','put payload renewed')
 smb('alice','get renewed checked')
 assert hashlib.sha256(pathlib.Path('checked').read_bytes()).hexdigest()==digest
 print('PASS explicitly renewed same-role writers with unchanged ACLs after verification')
held=sp.Popen(['smbclient','//127.0.0.1/docs','-U','ben','-m','SMB3'],stdin=sp.PIPE,stdout=sp.PIPE,stderr=sp.STDOUT,env=dict(os.environ,PASSWD=accounts['ben']))
held.stdin.write(b'get witness positive\n')
held.stdin.flush()
for _ in range(120):
 if pathlib.Path('positive').exists() and hashlib.sha256(pathlib.Path('positive').read_bytes()).hexdigest()==digest:break
 time.sleep(.1)
else:raise AssertionError('no live read control')
assert held.poll() is None
connections=json.loads(sp.check_output(['smbstatus','--json']))['tcons']
assert any(x['service']=='docs' for x in connections.values())
print('PASS positive live tree before revoke')
keep={k:v for k,v in uids.items() if v!='ben'}
op('smart-folder-share',pool=p,folder=f,users=list(keep.values()),principals=keep)
out,_=held.communicate(input=b'get witness revoked-live\nquit\n',timeout=25)
print('held control ended',held.returncode,out[-260:])
assert not pathlib.Path('revoked-live').exists()
assert b'NT_STATUS_CONNECTION_DISCONNECTED' in out or b'NT_STATUS_NETWORK_NAME_DELETED' in out or b'NT_STATUS_ACCESS_DENIED' in out
for i in range(2):
 if i:refresh()
 smb('ben','get witness forbidden',True)
 assert not pathlib.Path('forbidden').exists()
 read('alice','control'+str(i))
print('PASS revoked identity denied including stale refresh')

os.sync()
