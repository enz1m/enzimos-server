source /var/tmp/smart-pools/bin/lib.sh
for cut in resize; do
 R=wg$cut
 vmup "$R" --cid 4307 --mem 4096 --cpus 4 --disk sys:768 --disk a:5120 --disk b:5120 --disk c:1024 --disk d:1024
 gsetup "$R" m1.sh m3wire.py m3wire.sh m3reopen.py m3reopen.sh m3epoch.sh dev.enzim.ServerSystem1.conf
 for f in discovery.tar enzimos-server-system enzimos-smart-vfs.pkg.tar.zst; do gpush "$R" "$ROOT/m3/wire/$f"; done
 gsh "$R" 'cat /proc/sys/kernel/random/boot_id' >"$RES/$cut.boot"
 grun "$R" m3wire.sh REOPEN=1 GROWCUT=1 CUT="$cut" |tee "$RES/$cut.start" || { gsh "$R" 'journalctl -u spf-resize --no-pager|tail -10; tail -10 /root/spf/out/service.log'; exit 1; }
 grep -q '^DURABLE ' "$RES/$cut.start"
 grep -q '^PASS stopped before write permit' "$RES/$cut.start"
 VM qmp "$R" '{"execute":"stop"}' |jq -e 'all(.[];has("return"))'
 VM qmp "$R" '{"execute":"system_reset"}' '{"execute":"cont"}'|jq -e 'all(.[];has("return"))'
 sleep 3
 VM waitssh "$R" 300 >/dev/null
 gsh "$R" 'cat /proc/sys/kernel/random/boot_id' >"$RES/$cut.restart"
 ! cmp -s "$RES/$cut.boot" "$RES/$cut.restart" || exit 4
 grun "$R" m3reopen.sh |tee "$RES/$cut.reopen" || { gsh "$R" 'journalctl -u spf-m1 --no-pager|tail -12; findmnt -t btrfs; lsblk'; exit 1; }
 gsh "$R" 'btrfs filesystem show --raw "$(head -1 /root/spf/out/epoch)"' |tee "$RES/legs"
 prior=$(awk '$1=="PRIOR_LEG"{print $2}' "$RES/$cut.start")
 [[ $prior =~ ^[0-9]+$ ]]
 # Whole steps, the same on both disks. A large save can ask for more than one.
 awk -v prior="$prior" '$1=="devid" && $3=="size" {n++; if ($4<=prior || ($4-prior)%536870912 || (n>1 && $4!=size)) bad=1; size=$4} END{exit !(n==2 && !bad)}' "$RES/legs"
 echo "PASS both disks grew alike, by whole steps, across the power cut"
 vmdown "$R"
done
