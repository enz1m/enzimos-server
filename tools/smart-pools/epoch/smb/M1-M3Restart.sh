source /var/tmp/smart-pools/bin/lib.sh
R=restart
vmup "$R" --cid 4312 --mem 4096 --cpus 4 --disk sys:768 --disk a:5120 --disk b:5120 --disk c:5120 --disk d:5120
gsetup "$R" m1.sh m3wire.py m3wire.sh m3restart.py m3restart.sh dev.enzim.ServerSystem1.conf
for f in discovery.tar enzimos-server-system enzimos-smart-vfs.pkg.tar.zst; do gpush "$R" "$ROOT/m3/wire/$f"; done
gsh "$R" 'cat /proc/sys/kernel/random/boot_id' >"$RES/boot1"
grun "$R" m3wire.sh RESTART=1 |tee "$RES/start" || { gsh "$R" 'tail -20 /root/spf/out/service.log 2>/dev/null || true'; exit 1; }
grep -q '^PASS editable SMB guest smoke' "$RES/start"
# Clean shutdown: stop the system service cleanly via SIGTERM, sync, and reboot.
gsh "$R" 'set -eu; systemctl stop spf-m1; sync; nohup systemctl reboot >/dev/null 2>&1 &'
sleep 5
VM waitssh "$R" 300 >/dev/null
gsh "$R" 'cat /proc/sys/kernel/random/boot_id' >"$RES/boot2"
! cmp -s "$RES/boot1" "$RES/boot2" || exit 4
grun "$R" m3restart.sh MODE=clean |tee "$RES/clean" || { gsh "$R" 'tail -30 /root/spf/out/service-clean.log 2>/dev/null || true'; exit 5; }
grep -q '^PASS clean restart resumed editing automatically$' "$RES/clean"
# Hard reset while the writer epoch is open: no SIGTERM, no clean close.
VM qmp "$R" '{"execute":"system_reset"}' |jq -e 'all(.[];has("return"))'
sleep 3
VM waitssh "$R" 300 >/dev/null
gsh "$R" 'cat /proc/sys/kernel/random/boot_id' >"$RES/boot3"
! cmp -s "$RES/boot2" "$RES/boot3" || exit 6
grun "$R" m3restart.sh MODE=crash |tee "$RES/crash" || { gsh "$R" 'tail -30 /root/spf/out/service-crash.log 2>/dev/null || true'; exit 7; }
grep -q '^PASS open-epoch crash required explicit renewal with uncleanRestart reason$' "$RES/crash"
vmdown "$R"
