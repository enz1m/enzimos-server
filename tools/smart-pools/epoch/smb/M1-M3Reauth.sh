source /var/tmp/smart-pools/bin/lib.sh
for cut in failed; do
 R=queued$cut
 vmup "$R" --cid 4307 --mem 4096 --cpus 4 --disk sys:768 --disk a:5120 --disk b:5120 --disk c:5120 --disk d:5120
 gsetup "$R" m1.sh m3wire.py m3wire.sh m3revoked.sh m3reopen.py m3reopen.sh m3epoch.sh dev.enzim.ServerSystem1.conf
 for f in discovery.tar enzimos-server-system enzimos-smart-vfs.pkg.tar.zst; do gpush "$R" "$ROOT/m3/wire/$f"; done
 gsh "$R" 'cat /proc/sys/kernel/random/boot_id' >"$RES/$cut.boot"
 grun "$R" m3wire.sh REAUTH=1 REOPEN=1 LOAD=32 EDIT=1 CUT="$cut" |tee "$RES/$cut.start" || { gsh "$R" 'tail -15 out/service.log 2>/dev/null || tail -15 /root/spf/out/service.log'; exit 1; }
 grep -q '^DURABLE ' "$RES/$cut.start"
 VM unplug "$R" a |jq -e 'all(.[];has("return"))'
 gsh "$R" "for i in {1..150}; do test ! -e /root/spf/out/wait-$cut-loss-record || exit 0; sleep .1; done; exit 1"
 log "cut $cut loss record"
 VM qmp "$R" '{"execute":"stop"}' |jq -e 'all(.[];has("return"))'
 serial=$(jq -er '.disks[]|select(.name=="a")|.serial' "$ROOT/runs/$R/manifest.json")
 [[ $serial =~ ^SPF[0-9a-f]{6}a$ ]]
 VM qmp "$R" "$(jq -cn --arg serial "$serial" '{execute:"device_add",arguments:{driver:"scsi-hd",bus:"scsi0.0",drive:"da",id:"deva",serial:$serial,rotation_rate:7200,logical_block_size:512,physical_block_size:4096,"write-cache":"on"}}')" |tee "$RES/$cut.plug"|jq -e 'all(.[];has("return"))'
 VM qmp "$R" '{"execute":"system_reset"}' '{"execute":"cont"}'|jq -e 'all(.[];has("return"))'
 sleep 3
 VM waitssh "$R" 300 >/dev/null
 gsh "$R" 'cat /proc/sys/kernel/random/boot_id' >"$RES/$cut.restart"
 ! cmp -s "$RES/$cut.boot" "$RES/$cut.restart" || exit 4
 grun "$R" m3reopen.sh LOSS=may REAUTH=1 |tee "$RES/$cut.reopen"
 grep -q "^PASS explicitly renewed" "$RES/$cut.reopen"
 VM qmp "$R" '{"execute":"system_reset"}'|jq -e 'all(.[];has("return"))'
 sleep 3
 VM waitssh "$R" 300 >/dev/null
 gsh "$R" 'cat /proc/sys/kernel/random/boot_id' >"$RES/$cut.revboot"
 ! cmp -s "$RES/$cut.restart" "$RES/$cut.revboot" || exit 5
 grun "$R" m3revoked.sh LOSS=may |tee "$RES/$cut.revoked"
 vmdown "$R"
done
