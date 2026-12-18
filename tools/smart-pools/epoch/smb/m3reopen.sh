source /root/spf/m3epoch.sh
install -m644 extras/usr/lib/systemd/system/wsdd.service /run/systemd/system/wsdd.service
systemctl daemon-reload
ip link set lo up
systemctl mask --runtime systemd-networkd-wait-online.service
for i in {1..100}; do if busctl --quiet status dev.enzim.ServerSystem1 >/dev/null 2>&1; then break; fi; sleep .1; done
python3 -u m3reopen.py
