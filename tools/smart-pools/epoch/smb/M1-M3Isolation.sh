source /var/tmp/smart-pools/bin/lib.sh
for cut in failed; do
 R=queued$cut
 vmup "$R" --cid 4307 --mem 4096 --cpus 4 --disk sys:768 --disk a:5120 --disk b:5120 --disk c:5120 --disk d:5120
 gsetup "$R" m1.sh m3wire.py m3wire.sh m3revoked.sh m3reopen.py m3reopen.sh m3epoch.sh dev.enzim.ServerSystem1.conf
 for f in discovery.tar enzimos-server-system enzimos-smart-vfs.pkg.tar.zst; do gpush "$R" "$ROOT/m3/wire/$f"; done
 gsh "$R" 'cat /proc/sys/kernel/random/boot_id' >"$RES/$cut.boot"
 grun "$R" m3wire.sh CLASSIC=1 ISOLATE=1 ESCALATE=${ESCALATE:-} >"$RES/$cut.start" 2>&1 &
 waitclient=$!
 for i in {1..120}; do
   grep -q '^STALLED ' "$RES/$cut.start" && break
   kill -0 "$waitclient" || { tail -12 "$RES/$cut.start"; exit 1; }
   sleep 1
 done
 grep '^STALLED ' "$RES/$cut.start"
 VM unplug "$R" a |jq -e 'all(.[];has("return"))'
 wait "$waitclient"
 tail -3 "$RES/$cut.start"
 gsh "$R" 'set -eu; cd /root/spf
 # Worker termination precedes export withdrawal and the area remount.
 isolated() {
  grep -q "isolated outstanding Samba worker" out/service.log || return 1
  test ! -e "/proc/$(cat out/stalled)" || return 1
  ! compgen -G "/run/enzimos-server-system/smart/*.closing" >/dev/null || return 1
  while read -r path; do
   if findmnt -rn --mountpoint "$path" >/dev/null; then
    findmnt -rn -o OPTIONS --mountpoint "$path" |grep -Eq "(^|,)ro(,|$)" || return 1
   fi
  done <out/roots
  systemctl is-active --quiet smb.service
 }
 for i in {1..60}; do
  if isolated; then break; fi
  sleep 1
 done
 isolated
 test ! -e "/proc/$(cat out/stalled)"
 test ! -e fail-folder-remount
 test ! -e fail-share-close
 if grep -q "quarantining pool" out/service.log; then
  grep "quarantining pool" out/service.log |head -1
  test ! -e fail-folder-remount-retry
  test ! -e fail-folder-unmount
  test ! -e fail-share-close-retry
  echo "PASS stop and detach fallback"
 fi
 grep -E "folder remount failed|isolated outstanding|share withdrawal failed" out/service.log |tail -6
 while read -r path; do
  if findmnt -rn --mountpoint "$path" >/dev/null; then
   findmnt -rn -o OPTIONS --mountpoint "$path" |grep -E "(^|,)ro(,|$)"
  else echo "detached $path"; fi
 done <out/roots
 ! compgen -G "/run/enzimos-server-system/smart/*.ready"
 ! compgen -G "/run/enzimos-server-system/smart/*.closing"
 systemctl is-active --quiet smb.service
 echo "PASS outstanding worker gone, exports protected and Classic active"' |tee "$RES/isolation"
 if [[ -n ${ESCALATE:-} ]]; then grep -q "PASS stop and detach fallback" "$RES/isolation"; fi
 vmdown "$R"
done
