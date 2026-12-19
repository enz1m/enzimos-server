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
systemctl daemon-reload
ip link set lo up
systemctl mask --runtime systemd-networkd-wait-online.service
systemd-run --quiet --unit=spf-m1 --collect \
  --property=StandardOutput=append:/root/spf/out/service-${MODE}.log \
  --property=StandardError=append:/root/spf/out/service-${MODE}.log \
  /usr/lib/enzimos-server/enzimos-server-system --smart-pools "$spec"
for i in {1..100}; do
  if busctl --quiet status dev.enzim.ServerSystem1 >/dev/null 2>&1; then break; fi
  sleep .1
done
python3 -u m3restart.py "$MODE"
