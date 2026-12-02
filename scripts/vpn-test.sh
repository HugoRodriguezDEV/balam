#!/usr/bin/env bash
# Prueba real con WireGuard: la base solo se alcanza por 10.99.0.1, y a los 5 s la VPN deja de
# entregar paquetes sin cerrar nada. Uso: scripts/vpn-test.sh <binario de la prueba ssh>
set -euo pipefail
clean() { docker rm -f balam-vpn-db balam-vpn-app >/dev/null 2>&1 || true; docker network rm balam-vpn >/dev/null 2>&1 || true; }
trap clean EXIT; clean
docker network create balam-vpn >/dev/null
docker run -d --name balam-vpn-db --network balam-vpn --cap-add NET_ADMIN \
  -e POSTGRES_USER=balam -e POSTGRES_PASSWORD=balam -e POSTGRES_DB=balam postgres:17 >/dev/null
# La misma glibc que compiló la prueba.
image="ubuntu:$(. /etc/os-release; echo "$VERSION_ID")"
docker run -d --name balam-vpn-app --network balam-vpn --cap-add NET_ADMIN -v "$(realpath "$1"):/prueba:ro" "$image" sleep infinity >/dev/null
for c in balam-vpn-db balam-vpn-app; do
  docker exec -u 0 $c sh -c 'apt-get update -qq && apt-get install -qqy wireguard-tools iproute2 iptables >/dev/null 2>&1; wg genkey > /k; wg pubkey < /k > /p'
done
up() { # contenedor ip otro ip-otro
  docker exec -u 0 "$1" sh -ec "ip link add wg0 type wireguard; ip addr add $2/24 dev wg0
    echo '$(docker exec -u 0 "$3" cat /p)' > /peer
    wg set wg0 private-key /k listen-port 51820 peer \$(cat /peer) allowed-ips $4/32 endpoint $3:51820; ip link set wg0 up"
}
up balam-vpn-db 10.99.0.1 balam-vpn-app 10.99.0.2
up balam-vpn-app 10.99.0.2 balam-vpn-db 10.99.0.1
# Fuera de la VPN la base no existe.
docker exec -u 0 balam-vpn-db iptables -A INPUT ! -i wg0 -p tcp --dport 5432 ! -s 127.0.0.1 -j DROP
app() { docker exec balam-vpn-app "$@"; }
if app timeout 3 bash -c '</dev/tcp/balam-vpn-db/5432' 2>/dev/null; then echo "la base se alcanza sin VPN"; exit 1; fi
(sleep 5; docker exec -u 0 balam-vpn-db iptables -I INPUT -p udp --dport 51820 -j DROP
 docker exec -u 0 balam-vpn-db iptables -I OUTPUT -p udp -j DROP; echo "VPN cortada") &
docker exec -e BALAM_TEST_VPN_HOST=10.99.0.1 balam-vpn-app /prueba --exact vpn --nocapture
