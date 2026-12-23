# The server is this namespace. `world` holds everything behind its uplink.
mount -t tmpfs tmpfs /run
mkdir /run/heard /run/serving
peer() { # NAMESPACE INTERFACE SERVER_ADDRESS PEER_ADDRESS PREFIX
    ip netns add "$1"
    ip link add "$2" type veth peer name eth0 netns "$1"
    ip addr add "$3/$5" dev "$2"
    ip link set "$2" up
    ip -n "$1" addr add "$4/$5" dev eth0
    ip -n "$1" link set eth0 up
    ip -n "$1" link set lo up
    ip -n "$1" route add default via "$3" 2>/dev/null
}
serve() { # NAME PORT..., in the namespace NAME or the server's own
    local inside=()
    [[ $1 == server ]] || inside=(ip netns exec "$1")
    "${inside[@]}" python3 -c '
import pathlib, selectors, socket, sys
chosen = selectors.DefaultSelector()
for port in sys.argv[2:]:
    listener = socket.create_server(("::", int(port)), family=socket.AF_INET6, dualstack_ipv6=True)
    chosen.register(listener, selectors.EVENT_READ)
pathlib.Path("/run/serving", sys.argv[1]).touch()
while True:
    for key, _ in chosen.select():
        connection, peer = key.fileobj.accept()
        connection.sendall(b"ok\n")
        connection.close()
' "$@" &
}
ip link set lo up
echo 1 >/proc/sys/net/ipv4/ip_forward
peer world lan0 192.168.1.5 192.168.1.10 24
for address in 8.8.8.8 5.5.5.5 9.9.9.9 169.254.169.254; do
    ip -n world addr add "$address/32" dev lo
done
ip route add default via 192.168.1.10
peer app docker0 172.17.0.1 172.17.0.2 16
peer vm virbr0 192.168.123.1 192.168.123.2 24
peer aaaa sbx-aaaa 10.213.0.1 10.213.0.2 30
peer bbbb sbx-bbbb 10.213.0.5 10.213.0.6 30
peer cccc sbx-cccc 10.213.0.9 10.213.0.10 30
peer dddd sbx-dddd 10.213.0.13 10.213.0.14 30
ip addr add fd00::1/64 dev sbx-aaaa nodad
ip -n aaaa addr add fd00::2/64 dev eth0 nodad
# Docker's port forwarding, and the way back for the check without rules.
nft -f - <<'N'
table ip docker {
  counter forged {}
  chain watch { type filter hook forward priority filter; iifname "sbx-aaaa" ip saddr 10.213.0.6 counter name forged; }
  chain in { type nat hook prerouting priority dstnat; fib daddr type local tcp dport 8080 dnat to 172.17.0.2:80; }
  chain out { type nat hook postrouting priority srcnat + 5; oifname "lan0" ip saddr 10.213.0.0/22 masquerade; }
}
N
serve server 81
serve world 25 80
for namespace in app vm aaaa bbbb cccc dddd; do serve "$namespace" 22 80; done
ip netns exec aaaa python3 -c '
import pathlib, selectors, socket
v4 = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
v4.bind(("", 5353))
v4.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, socket.inet_aton("224.0.0.251") + socket.inet_aton("10.213.0.2"))
v6 = socket.socket(socket.AF_INET6, socket.SOCK_DGRAM)
v6.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
v6.bind(("::", 5353))
index = socket.if_nametoindex("eth0").to_bytes(4, "little")
v6.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_JOIN_GROUP, socket.inet_pton(socket.AF_INET6, "ff02::fb") + index)
stream = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
stream.connect(("8.8.8.8", 5000))
stream.settimeout(0.1)
while True:
    try:
        stream.send(b"open")
        stream.recv(16)
        break
    except OSError:
        pass
chosen = selectors.DefaultSelector()
for listener in v4, v6, stream:
    chosen.register(listener, selectors.EVENT_READ)
while True:
    for key, _ in chosen.select():
        pathlib.Path("/run/heard", key.fileobj.recv(16).decode()).touch()
' &
ip netns exec world python3 -c '
import socket, time
stream = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
stream.bind(("8.8.8.8", 5000))
_, peer = stream.recvfrom(16)
while True:
    stream.sendto(b"stream", peer)
    time.sleep(0.02)
' &

try() { # NAMESPACE ADDRESS PORT
    ip netns exec "$1" timeout 0.4 bash -c "exec 3<>/dev/tcp/$2/$3" 2>/dev/null
}
reached() { # NAMESPACE
    local found name address port tries=()
    found=$(mktemp -d -p /run)
    while read -r name address port; do
        { try "$1" "$address" "$port" && touch "$found/$name"; } &
        tries+=($!)
    done <<'T'
internet 8.8.8.8 80
server 192.168.1.5 81
server-docker 192.168.1.5 8080
app 172.17.0.2 80
vm 192.168.123.2 80
home 192.168.1.10 80
metadata 169.254.169.254 80
vpn 9.9.9.9 80
public 5.5.5.5 80
other-sandbox 10.213.0.14 80
mail 8.8.8.8 25
T
    wait "${tries[@]}" || true
    ls "$found" | sed 's/^/ /' | tr -d '\n'
}
for _ in $(seq 300); do
    [[ $(ls /run/serving | wc -l) == 8 && -e /run/heard/stream ]] && ready=1 && break
    sleep 0.1
done
[[ -n ${ready:-} ]] || { echo "after 30 seconds only these are ready:" $(ls /run/serving /run/heard) >&2; exit 1; }

forged() {
    ip -n aaaa addr add 10.213.0.6/32 dev eth0
    ip -n aaaa route replace default via 10.213.0.1 src 10.213.0.6
    nft reset counter ip docker forged >/dev/null
    try aaaa 8.8.8.8 80 || true
    [[ $(nft list counter ip docker forged) == *'packets 0 '* ]] || echo ' passes'
    ip -n aaaa route replace default via 10.213.0.1
    ip -n aaaa addr del 10.213.0.6/32 dev eth0
}
announce() {
    python3 -c '
import socket
v4 = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
v4.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
v4.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton("10.213.0.1"))
v6 = socket.socket(socket.AF_INET6, socket.SOCK_DGRAM)
for sender, name, target in (
    (v4, b"multicast", ("224.0.0.251", 5353)),
    (v4, b"broadcast", ("10.213.0.3", 5353)),
    (v6, b"ipv6", ("ff02::fb", 5353, 0, socket.if_nametoindex("sbx-aaaa"))),
):
    try:
        sender.sendto(name, target)
    except PermissionError:
        pass
'
}
check() {
    echo "internet:$(reached aaaa)"
    echo "home:$(reached bbbb)"
    echo "nothing:$(reached cccc)"
    echo "forged:$(forged)"
    echo "ipv6:$(if try aaaa fd00::1 81; then echo ' server'; fi)"
    echo "server to sandbox:$(if timeout 0.4 bash -c 'exec 3<>/dev/tcp/10.213.0.2/22' 2>/dev/null; then echo ' yes'; fi)"
    echo "home to sandbox:$(if try world 10.213.0.2 22; then echo ' yes'; fi)"
    rm -f /run/heard/*
    announce
    sleep 0.3
    echo "announcements:$(cd /run/heard && ls | sed '/^stream$/d; s/^/ /' | tr -d '\n')"
    echo "open connection:$(if [[ -e /run/heard/stream ]]; then echo ' receives'; fi)"
}
echo 'without rules'
check
nft -f - <<<"$RULES"
# Loading it again must replace the table, not add to it.
nft -f - <<<"$RULES"
echo 'with rules'
check
nft -f - <<<"$RULES_UNKNOWN_ADDRESS"
echo 'public address unknown'
check
