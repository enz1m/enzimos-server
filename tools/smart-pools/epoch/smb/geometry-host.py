"""One disposable VM under the shared KVM lock. Never attach a host disk."""
from pathlib import Path
import hashlib, json, os, secrets, shutil, signal, subprocess as sp, sys, time, uuid

root = Path('/srv/smart-pools')
assert Path.cwd().resolve() == root and root.stat().st_uid == os.getuid()
assert root.stat().st_mode & 0o077 == 0
assert os.environ.get('SMART_GEOMETRY_LOCKED') == '1'
os.umask(0o077)
G = 1 << 30
assert shutil.disk_usage(root).free >= 164 * G
assert int(next(x for x in Path('/proc/meminfo').read_text().splitlines()
                if x.startswith('MemAvailable:')).split()[1]) >= 14 * 1024**2
run = root / ('geometry-' + secrets.token_hex(6))
run.mkdir(mode=0o700)
vm = None

def stop(*args):
    raise SystemExit(124)

for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
    signal.signal(sig, stop)
try:
    archive = root / 'stock.zst'
    assert archive.is_file() and not archive.is_symlink()
    base = run / 'base.qcow2'
    with base.open('xb') as f:
        sp.run(['zstd','-dc',archive],stdout=f,check=True)
    with base.open('rb') as f:
        assert hashlib.file_digest(f,'sha256').hexdigest() == '4e0d8bd0ed69adb16cd80b58aa6a927e45df3fb99529896a3a5083f9733da23a'
    info = json.loads(sp.check_output(['qemu-img','info','--output=json',base]))
    assert 'backing-filename' not in info and info['virtual-size'] == 10 * G
    osdisk = run / 'guest.raw'
    sp.run(['qemu-img','convert','-f','qcow2','-O','raw',base,osdisk],check=True)
    token, uid, suffix = secrets.token_hex(16), str(uuid.uuid4()), secrets.token_hex(3)
    cid = 100000 + secrets.randbelow(900000)
    manifest = dict(token=token,uuid=uid,runid=suffix,disks=[])
    q = ['qemu-system-x86_64','-name',run.name,'-uuid',uid,'-machine','q35',
         '-accel','kvm','-cpu','host','-smp','4','-m','8192','-nodefaults',
         '-display','none','-nic','none','-serial','file:serial.log',
         '-drive','file=guest.raw,format=raw,if=none,id=os,cache=none',
         '-device','virtio-blk-pci,drive=os,bootindex=0',
         '-device',f'vhost-vsock-pci,guest-cid={cid}',
         '-smbios','type=11,value=io.systemd.credential:ssh.ephemeral-authorized_keys-all='+sys.argv[1],
         '-device','virtio-scsi-pci,id=scsi0',
         '-fw_cfg',f'name=opt/spf/token,string={token}',
         '-fw_cfg','name=opt/spf/manifest,file=manifest.json']
    for name, mib in [('sys',768),('a',49152),('b',49152),('c',5120),('d',5120)]:
        size = mib << 20
        with (run / (name+'.raw')).open('xb') as f:
            os.posix_fallocate(f.fileno(),0,size)
        serial = 'SPF'+suffix+name
        manifest['disks'].append(dict(name=name,bytes=size,serial=serial,kind='hdd',lbs=512))
        q.extend(['-drive',f'file={name}.raw,format=raw,if=none,id=d{name},cache=none',
                  '-device',f'scsi-hd,bus=scsi0.0,drive=d{name},serial={serial},rotation_rate=7200,logical_block_size=512,physical_block_size=4096,write-cache=on'])
    (run/'manifest.json').write_text(json.dumps(manifest))
    vm = sp.Popen(q,cwd=run,stdin=sp.DEVNULL,stdout=sp.DEVNULL)
    time.sleep(2)
    assert vm.poll() is None
    print('READY',cid,token,uid,flush=True)
    assert sys.stdin.readline().strip() == 'DONE' and vm.poll() is None
finally:
    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(sig, signal.SIG_IGN)
    if vm and vm.poll() is None:
        vm.terminate()
        try:
            vm.wait(timeout=15)
        except sp.TimeoutExpired:
            vm.kill()
            vm.wait()
    for name in ('base.qcow2','guest.raw','sys.raw','a.raw','b.raw','c.raw','d.raw','manifest.json','serial.log'):
        (run/name).unlink(missing_ok=True)
    run.rmdir()
    print('CLEAN guest stopped, disks removed, no TPM provisioned',flush=True)
