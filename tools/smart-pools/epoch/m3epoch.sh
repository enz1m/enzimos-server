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
test -z "$(find "$D" -name loss-epoch)"
test -e pause-writer-verify
systemd-run --quiet --unit=spf-m1 --collect /usr/lib/enzimos-server/enzimos-server-system --smart-pools "$spec"
has_mode() { findmnt -rn -o OPTIONS --mountpoint "$root"|tr ',' '\n'|grep -qx "$1"; }
for i in {1..300}; do
 if has_mode rw; then echo 'PREMATURE WRITE ACCESS'; exit 2; fi
 test ! -e out/wait-writer-verify || break
 sleep .1
done
test -e out/wait-writer-verify
for i in {1..10}; do
 has_mode ro
 test ! -s /run/enzimos-server-system/smart/smb-smart.conf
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
echo 'PASS healthy after verification'
