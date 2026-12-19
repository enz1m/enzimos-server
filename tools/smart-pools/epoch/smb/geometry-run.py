"""Workstation driver. Use a private ssh-agent holding only the guest fixture identity."""
import os, re, shlex, subprocess as sp, sys, time
from pathlib import Path

directory = Path(__file__).resolve().parent
host = shlex.split(os.environ['SMART_GEOMETRY_SSH'])
guest = Path(sys.argv[1]).resolve()
artifacts = Path(sys.argv[2]).resolve()
pub = sp.check_output(['ssh-add','-L'],text=True).strip().splitlines()
assert len(pub)==1 and re.fullmatch(r'ssh-ed25519 [0-9A-Za-z+/=]+ .*',pub[0])
key = ' '.join(pub[0].split()[:2])
with (directory/'geometry-host.py').open('rb') as program:
    sp.run(host+['cd /srv/smart-pools && test "$(pwd -P)" = /srv/smart-pools && umask 077 && cat >geometry-host.py'],stdin=program,check=True)
command = """set -eu
cd /srv/smart-pools
test "$(pwd -P)" = /srv/smart-pools
exec 8<>/srv/.kvm-lock
flock -w 5400 8
echo LOCKED
trap 'unlink stock.zst' EXIT
export SMART_GEOMETRY_LOCKED=1
timeout --foreground --kill-after=45s 1800 python3 geometry-host.py "$PUBLIC" 8>&-
"""
command = 'PUBLIC='+shlex.quote(key)+'\n'+command
proc = sp.Popen(host+['-T',command],stdin=sp.PIPE,stdout=sp.PIPE,text=True)
try:
    assert proc.stdout.readline().strip() == 'LOCKED', 'lock unavailable'
    print('KVM lock acquired',time.asctime(),flush=True)
    ready = proc.stdout.readline().split()
    assert len(ready)==4 and ready[0]=='READY' and ready[1].isdigit()
    _,cid,token,uuid = ready
    assert re.fullmatch('[a-f0-9]{32}',token) and re.fullmatch('[a-f0-9-]{36}',uuid)
    proxy = shlex.join(host+['socat','STDIO',f'VSOCK-CONNECT:{cid}:22'])
    ssh = ['ssh','-q','-F','/dev/null','-o','BatchMode=yes','-o','ConnectTimeout=6',
           '-o','StrictHostKeyChecking=accept-new','-o','UserKnownHostsFile='+str(artifacts/('known-'+uuid)),
           '-o','ProxyCommand='+proxy,'root@spf-'+uuid]
    for _ in range(50):
        if sp.run(ssh+[f'test "$(cat /sys/class/dmi/id/product_uuid)" = {uuid}'],stderr=sp.DEVNULL).returncode == 0:
            break
        time.sleep(2)
    else:
        raise RuntimeError('guest UUID verification timed out')
    print('Guarded guest',uuid,flush=True)
    tar = sp.Popen(['tar','-cf','-','-C',guest,'fx.sh','m1.sh','dev.enzim.ServerSystem1.conf',
                    '-C',directory,'m3wire.sh','m3wire.py','-C',artifacts,'enzimos-server-system',
                    '-C',artifacts.parent/'wire','enzimos-smart-vfs.pkg.tar.zst','discovery.tar'],stdout=sp.PIPE)
    sp.run(ssh+['mkdir -pm700 /root/spf && tar -C /root/spf --no-same-owner -xf -'],stdin=tar.stdout,check=True)
    assert tar.wait()==0
    run = f'SPF_TOKEN={token} PRODUCTION=1 RETIRE=1 LOAD=600 bash /root/spf/m3wire.sh'
    result = sp.run(ssh+[run],timeout=1400)
    sp.run(ssh+['cd /root/spf; cat out/binary; tail -15 out/service.log; lsblk -bo NAME,SIZE,SERIAL'],check=True)
    assert result.returncode == 0, 'production workload failed'
finally:
    if proc.poll() is None:
        try:
            proc.stdin.write('DONE\n')
            proc.stdin.close()
        except BrokenPipeError:
            pass
    clean = proc.stdout.read()
    print(clean,flush=True)
    assert proc.wait()==0 and 'CLEAN guest stopped' in clean
