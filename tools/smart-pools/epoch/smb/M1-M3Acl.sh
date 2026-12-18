source /var/tmp/smart-pools/bin/lib.sh
for cut in failed; do
 R=queued$cut
 vmup "$R" --cid 4307 --mem 4096 --cpus 4 --disk sys:768 --disk a:5120 --disk b:5120 --disk c:5120 --disk d:5120
 gsetup "$R" m1.sh m3wire.py m3wire.sh m3revoked.sh m3reopen.py m3reopen.sh m3epoch.sh dev.enzim.ServerSystem1.conf
 for f in discovery.tar enzimos-server-system libsmbd-base-private-samba.so; do gpush "$R" "$ROOT/m3/wire/$f"; done
 gsh "$R" 'cat /proc/sys/kernel/random/boot_id' >"$RES/$cut.boot"
 grun "$R" m3wire.sh ACLFAIL=1 |tee "$RES/$cut.start" || { gsh "$R" 'tail -15 out/service.log 2>/dev/null || tail -15 /root/spf/out/service.log'; exit 1; }
 grep -q '^PASS refused unverified permissions' "$RES/$cut.start"
 vmdown "$R"
done
