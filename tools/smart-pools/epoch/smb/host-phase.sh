#!/usr/bin/env bash
# Dell only. The unprivileged user owns a single preallocated guest.
set -euo pipefail
cd /var/tmp/smart-pools
test "$(pwd -P)" = /var/tmp/smart-pools
test "$(cat /sys/class/dmi/id/product_name)" = 'Latitude 7410'
exec 9>.lock
flock -n 9
export PROBE=M3Host ATTEMPT=$2
[[ $ATTEMPT =~ ^host[bo][0-9a-f]{12}$ ]]
source bin/lib.sh
R=$ATTEMPT
test ! -s results/INVALID
systemctl --user is-active --quiet spf-watch || systemd-run --user --quiet --unit=spf-watch --collect python3 "$ROOT/bin/vm.py" watch
fingerprint() {
 sha256sum "runs/$R"/{guest-manifest.json,manifest.json,qemu-args.json} | sha256sum | cut -d' ' -f1
}
case "$1" in
 prepare)
  test -z "$(ls -A runs | grep -v '^build.log$' || true)"
  trap 'VM stop "$R" || true; VM cleanup "$R" || true' EXIT
  vmup "$R" --cid 4307 --mem 4096 --cpus 4 --disk sys:768 --disk a:5120 --disk b:5120 --disk c:5120 --disk d:5120
  gsetup "$R" m1.sh m3wire.py m3wire.sh m3reopen.py m3reopen.sh m3epoch.sh dev.enzim.ServerSystem1.conf
  for f in discovery.tar enzimos-server-system enzimos-smart-vfs.pkg.tar.zst; do gpush "$R" "$ROOT/m3/wire/$f"; done
  echo "MANIFEST $(fingerprint)"
  grun "$R" m3wire.sh HOSTCUT=1
  exit 1 ;;
 recover)
  test "$(ls -A runs | grep -v '^build.log$')" = "$R"
  test "$(fingerprint)" = "$3"
  test "$4" != "$(cat /proc/sys/kernel/random/boot_id)"
  python3 - "$R" <<'PY'
import os,sys,json,subprocess as sp
sys.path.insert(0,'bin')
import vm
r=sys.argv[1]
rd=vm.run_dir(r)
assert os.path.realpath(rd)==rd and not vm.active(r)
assert vm.store_used()<=vm.STORE_CAP and vm.free_bytes()>=vm.HOST_FLOOR+vm.STOP_MARGIN
assert vm.mem_available()>=vm.RAM_RESERVE+vm.HELPER_RAM+4*vm.GiB
m=vm.manifest(r)
assert m['run']==r and m['mem_bytes']==4*vm.GiB and m['cid']==4307
for name,size in [('os.raw',10*vm.GiB)]+[('disks/'+d['name']+'.raw',d['bytes']) for d in m['disks']]:
 path=rd+'/'+name
 assert os.path.realpath(path)==path and os.path.isfile(path) and os.stat(path).st_size==size
q=json.load(open(rd+'/qemu-args.json'))
assert q[0]==vm.QEMU
vm.ensure_slice()
sp.run(['systemd-run','--user','--quiet','--unit='+vm.unit(r),'--slice='+vm.SLICE,'--collect',
        '-p','MemoryMax='+str(4*vm.GiB+vm.HELPER_RAM),'-p','MemorySwapMax=0','-p','WorkingDirectory='+rd,*q],check=True)
PY
  trap 'VM stop "$R" || true' EXIT
  VM waitssh "$R" 300 >/dev/null
  grun "$R" m3reopen.sh |tee "$RES/recover"
  grep -Fx "PASS same identity reopen $5" "$RES/recover"
  grep -Fx "PASS recovery blocked writes during verification" "$RES/recover"
  grep -F 'PASS revoked identity denied' "$RES/recover"
  test ! -s results/INVALID
  vmdown "$R"
  trap - EXIT
  test ! -e "runs/$R" ;;
 *) exit 64 ;;
esac
