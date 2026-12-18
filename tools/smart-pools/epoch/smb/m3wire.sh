source /root/spf/fx.sh
fx_init
test "$(cat /sys/class/dmi/id/product_uuid)" = "$(jq -r .uuid /run/spf-manifest.json)"
cd /root/spf
smbd --version
test "$(smbd --version)" = "Version 4.25.3"
test -f /usr/lib/samba/libsmbd-base-private-samba.so
test ! -d /work
install -m755 -o root -g root libsmbd-base-private-samba.so /usr/lib/samba/libsmbd-base-private-samba.so
sha256sum /usr/lib/samba/libsmbd-base-private-samba.so
smbd --version
test -x /usr/bin/setfacl
mkdir -m700 extras
tar -C extras -xf discovery.tar
for pkg in extras/*.zst; do bsdtar -C extras -xf "$pkg" usr; done
install -m644 extras/usr/lib/systemd/system/wsdd.service /run/systemd/system/wsdd.service
for f in extras/usr/bin/nft extras/usr/bin/wsdd extras/usr/lib/*.so.*; do
 test -e "/${f#extras/}" || install -m755 "$f" "/${f#extras/}"
done
systemctl daemon-reload
nft --version
ip link set lo up
if [[ ${CLASSIC:-} == 1 ]]; then
 disk=$(fx_disk c)
 test -b "$disk"
 test -z "$(wipefs -n --noheadings "$disk")"
 mkfs.btrfs -q "$disk"
 mkdir -m750 /srv/classic
 mount -o nodev,nosuid,noexec "$disk" /srv/classic
fi
touch smart-hook-verified
exec env DRIVER=m3wire.py bash /root/spf/m1.sh
