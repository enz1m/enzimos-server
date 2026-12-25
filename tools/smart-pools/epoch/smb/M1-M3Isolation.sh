source /var/tmp/smart-pools/bin/lib.sh
for cut in failed; do
 R=queued$cut
 vmup "$R" --cid 4307 --mem 4096 --cpus 4 --disk sys:768 --disk a:5120 --disk b:5120 --disk c:1024 --disk d:1024
 gsetup "$R" m1.sh m3wire.py m3wire.sh m3revoked.sh m3reopen.py m3reopen.sh m3epoch.sh dev.enzim.ServerSystem1.conf
 for f in discovery.tar enzimos-server-system enzimos-smart-vfs.pkg.tar.zst; do gpush "$R" "$ROOT/m3/wire/$f"; done
 gsh "$R" 'cat /proc/sys/kernel/random/boot_id' >"$RES/$cut.boot"
 grun "$R" m3wire.sh CLASSIC=1 ISOLATE=1 ESCALATE=${ESCALATE:-} LOSSFAIL=${LOSSFAIL:-} >"$RES/$cut.start" 2>&1 &
 waitclient=$!
 for i in {1..120}; do
   grep -q '^STALLED ' "$RES/$cut.start" && break
   kill -0 "$waitclient" || { tail -12 "$RES/$cut.start"; exit 1; }
   sleep 1
 done
 grep '^STALLED ' "$RES/$cut.start"
 samba=$(gsh "$R" 'systemctl show -P InvocationID smb.service')
 [[ -n $samba ]]
 VM unplug "$R" a |jq -e 'all(.[];has("return"))'
 wait "$waitclient"
 tail -3 "$RES/$cut.start"
 gsh "$R" "ESCALATE='${ESCALATE:-}' SAMBA='$samba'"'; set -eu; cd /root/spf
 # Worker termination precedes export withdrawal and the area remount.
 isolated() {
  if test -n "$ESCALATE"; then grep -q "quarantining pool" out/service.log || return 1
  else grep -Eq "isolated outstanding Samba worker|folders not closed, stopping their worker" out/service.log || return 1; fi
  test ! -e "/proc/$(cat out/stalled)" || return 1
  ! compgen -G "/run/enzimos-server-system/smart/*.closing" >/dev/null || return 1
  while read -r path; do
   if findmnt -rn --mountpoint "$path" >/dev/null; then
    findmnt -rn -o OPTIONS --mountpoint "$path" |grep -Eq "(^|,)ro(,|$)" || return 1
   fi
  done <out/roots
  test -n "$ESCALATE" || systemctl is-active --quiet smb.service
 }
 for i in {1..60}; do
  if isolated; then break; fi
  sleep 1
 done
 if ! isolated; then
  echo "NOT ISOLATED: worker $(test -e "/proc/$(cat out/stalled)" && echo there || echo gone), closing $(compgen -G "/run/enzimos-server-system/smart/*.closing" || echo none), smb $(systemctl is-active smb.service)"
  while read -r path; do echo "$path $(findmnt -rn -o OPTIONS --mountpoint "$path" | cut -c1-30)"; done <out/roots
  grep -vE "standby|admission sample" out/service.log | tail -40 | cut -c1-330
 fi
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
 grep -E "folder remount failed|isolated outstanding|stopping their worker|share withdrawal failed" out/service.log |tail -6
 while read -r path; do
  if findmnt -rn --mountpoint "$path" >/dev/null; then
   findmnt -rn -o OPTIONS --mountpoint "$path" |grep -E "(^|,)ro(,|$)"
  else echo "detached $path"; fi
 done <out/roots
 ! compgen -G "/run/enzimos-server-system/smart/*.ready" || exit 1
 ! compgen -G "/run/enzimos-server-system/smart/*.closing" || exit 1
 echo "PASS outstanding worker gone and exports protected"
 # Samba also serves the ordinary shares.
 serving() { systemctl is-active --quiet smb.service && PASSWD=$(python3 -c "import json;print(json.load(open(\"isolate-private\"))[1])") timeout 20 smbclient //127.0.0.1/classic -U alice -m SMB3 -c ls >/dev/null 2>&1; }
 if test -z "$ESCALATE"; then
  for i in {1..20}; do systemctl is-active --quiet smb.service; serving; sleep .5; done
  test "$(systemctl show -P InvocationID smb.service)" = "$SAMBA"
  ! grep "quarantining pool" out/service.log || exit 1
  echo "PASS Samba never stopped and the ordinary share works"
  exit 0
 fi
 # The last resort stops Samba, so it has to come back.
 back= start=$SECONDS
 while test $((SECONDS-start)) -lt 45; do if serving; then back="by itself after $((SECONDS-start)) s"; break; fi; sleep 1; done
 if test -z "$back"; then
  echo "SAMBA $(systemctl is-active smb.service) for 45 s without the dashboard"
  people=$(python3 -c "import json;print(json.dumps(json.load(open(\"isolate-private\"))[0]))"); start=$SECONDS
  while test $((SECONDS-start)) -lt 120; do
   busctl --timeout=100 call dev.enzim.ServerSystem1 /dev/enzim/ServerSystem1 dev.enzim.ServerSystem1 RefreshSmartShares s "$people" 2>&1 | cut -c1-200 | sort -u
   if serving; then back="with the dashboard after $((SECONDS-start)) s"; break; fi; sleep 5
  done
 fi
 while read -r path; do echo "$path $(findmnt -rn -o OPTIONS --mountpoint "$path" | cut -c1-30)"; done <out/roots
 if test -z "$back"; then
  echo "ORDINARY SHARES STAY OFF, smb $(systemctl is-active smb.service)"; ls /run/enzimos-server-system/smart
  grep -vE "standby|admission sample" out/service.log | tail -25 | cut -c1-330; exit 1
 fi
 echo "PASS ordinary share works $back"' |tee "$RES/isolation"
 if [[ -n ${ESCALATE:-} ]]; then grep -q "PASS stop and detach fallback" "$RES/isolation"; fi
 vmdown "$R"
done
