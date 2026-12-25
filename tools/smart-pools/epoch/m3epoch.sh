source /root/spf/fx.sh
fx_init
cd /root/spf
test "$(cat /sys/class/dmi/id/product_uuid)" = "$(jq -r .uuid /run/spf-manifest.json)"
for d in sys a b c d; do fx_disk "$d"; done
fx_lvmconf spfm1
D=/var/lib/enzimos-server-storage
mount -o subvol=@storage-intents "$(fx_disk sys)" "$D"
spec=$(findmnt -rn -o UUID --mountpoint "$D")/$(btrfs inspect-internal rootid "$D")
test "$spec" = "$(cat out/spec)"
sha256sum --check out/binary
mapfile -t record <out/epoch
root=${record[0]}
losses=$(find "$D" -name loss-epoch | wc -l)
echo "LOSS RECORDS $losses"
# A cut alone must not record a lost disk. After a disk was pulled there may be
# a record, but only of that disk.
case ${LOSS:-none} in none) test "$losses" = 0;; must) test "$losses" = 1;; may) ;; *) exit 7;; esac
if test "$losses" != 0; then
 pulled=$(lsblk -rno PARTUUID "$(fx_disk a)" | grep .)
 named=$(find "$D" -name loss-epoch -exec cat {} + | grep -oE '[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}' | sort -u)
 test "$(wc -l <<<"$named")" = 1; grep -qFx "$named" <<<"$pulled"
fi
test -e pause-writer-verify
# Left over from before the cut, this would hold up the growth that is finished now.
rm -f pause-extend out/wait-extend
systemd-run --quiet --unit=spf-m1 --collect /usr/lib/enzimos-server/enzimos-server-system --smart-pools "$spec"
started=$SECONDS; refresher=
if test "$losses" != 0; then
 # The dashboard service asks for the shares all the time, this does the same.
 ip link set lo up; systemctl mask --runtime systemd-networkd-wait-online.service
 people='{}'; if test -e reopen-private; then people=$(python3 -c 'import json;print(json.dumps(json.load(open("reopen-private"))[3]))'); fi
 (set +e; while :; do busctl --timeout=600 call dev.enzim.ServerSystem1 /dev/enzim/ServerSystem1 dev.enzim.ServerSystem1 RefreshSmartShares s "$people" >/dev/null 2>&1; sleep 5; done) &
 refresher=$!
fi
has_mode() { findmnt -rn -o OPTIONS --mountpoint "$root"|tr ',' '\n'|grep -qx "$1"; }
lines() { journalctl -u spf-m1 -b --no-pager -o short-monotonic | grep -v standby | cut -c1-330 | tail -40 || true; }
# A disk whose loss was noted before the cut counts as returned: its files are
# compared first, which takes longer. Nothing may be written before that.
limit=30; test "$losses" = 0 || limit=600
start=$SECONDS; said=
while test $((SECONDS-start)) -lt $limit; do
 test ! -e out/wait-writer-verify || break
 if has_mode rw; then
  if test -e out/wait-writer-verify; then break; fi
  echo "PREMATURE WRITE ACCESS after $((SECONDS-start)) s"; lines; exit 2
 fi
 now=$(findmnt -rn -o OPTIONS --mountpoint "$root" | cut -c1-20 || true)
 test "$now" = "$said" || { echo "MOUNT $((SECONDS-start)) s: ${now:-none}"; said=$now; }
 sleep .1
done
echo "CHECK REACHED: $(test -e out/wait-writer-verify && echo yes || echo no) after $((SECONDS-start)) s"
test "$losses" = 0 || lines
test -e out/wait-writer-verify
for i in {1..10}; do
 has_mode ro
 if test "$losses" = 0; then test ! -s /run/enzimos-server-system/smart/smb-smart.conf
 elif grep -s "write list" /run/enzimos-server-system/smart/smb-smart.conf; then echo "EDITORS BEFORE THE CHECK"; exit 6; fi
 if touch "$root/probe" 2>why; then exit 3; fi
 grep -q 'Read-only file system' why
 sleep .1
done
echo 'PASS recovery blocked writes during verification'
rm out/wait-writer-verify
# A full load must finish scrubbing both replicas before writes resume.
for i in {1..1800}; do
 if has_mode rw; then break; fi
 sleep .1
done
has_mode rw
btrfs scrub status "$root" |tee out/scrub
grep -q 'no errors found' out/scrub
echo "${record[2]}  ${record[1]}" |sha256sum -c -
echo "WRITABLE AFTER $((SECONDS-started)) s"
test "$losses" = 0 || lines
if test -n "$refresher"; then kill "$refresher"; fi
echo 'PASS healthy after verification'
