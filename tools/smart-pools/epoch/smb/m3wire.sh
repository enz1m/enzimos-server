source /root/spf/fx.sh
fx_init
test "$(cat /sys/class/dmi/id/product_uuid)" = "$(jq -r .uuid /run/spf-manifest.json)"
cd /root/spf
smbd --version
test "$(smbd --version)" = "Version 4.25.4"
test -f /usr/lib/samba/libsmbd-base-private-samba.so
test ! -d /work
lib=/usr/lib/samba/libsmbd-base-private-samba.so
pacman -Qo "$lib"
pacman -Q samba smbclient | grep -Fx 'samba 2:4.25.4-1'
pacman -Q smbclient | grep -Fx 'smbclient 2:4.25.4-1'
echo "45dedbc151a7fbe053eb2d193d078b2ec189d5051a5fa30def3ce7a7012e9ce2  $lib" | sha256sum -c -
# Every share loads enzim_list from this package. STOCK only leaves Smart Pools without the filter.
pacman -U --noconfirm ./enzimos-smart-vfs.pkg.tar.zst
pacman -Qo /usr/lib/samba/vfs/enzim_smart.so
sha256sum /usr/lib/samba/libsmbd-base-private-samba.so
smbd --version
test -x /usr/bin/setfacl
mkdir -m700 extras
tar -C extras -xf discovery.tar
pacman -U --needed --noconfirm extras/*.zst
systemctl daemon-reload
nft --version
ip link set lo up
if [[ ${CLASSIC:-} == 1 ]]; then
 disk=$(fx_disk c)
 test -b "$disk"
 test -z "$(wipefs -n --noheadings "$disk")"
 mkfs.btrfs -q "$disk"
 mkdir -p /srv/pools/control
 mount -o nodev,nosuid,noexec "$disk" /srv/pools/control
fi
if [[ ${STOCK:-} != 1 && ${PRODUCTION:-} != 1 ]]; then touch smart-vfs-verified; fi
exec env DRIVER=m3wire.py bash /root/spf/m1.sh
