#!/usr/bin/env bash
# Redis desechable: 56379 sin cifrar, 56380 con TLS y 56381 con certificado de otro servidor.
# Uso: scripts/redis-server.sh start <carpeta de tls-servers.sh> | stop
set -euo pipefail
docker rm -f balam-redis-0 balam-redis-2 >/dev/null 2>&1 || true
[ "$1" = stop ] && exit
dir=$(cd "$2" && pwd)
run() { # certificado puerto-tls opciones
  docker run -d --rm --name "balam-redis-$1" --user root -v "$dir:/tls:ro" -p "127.0.0.1:$2:6380" "${@:3}" redis:7.4 \
    redis-server --port 6379 --tls-port 6380 --tls-ca-cert-file /tls/ca.crt --tls-cert-file "/tls/$1.crt" --tls-key-file "/tls/$1.key" \
    --tls-auth-clients no --requirepass balam --user ana on '>balam' '~*' '+@all' >/dev/null
}
run 0 56380 -p 127.0.0.1:56379:6379
run 2 56381
for i in 0 2; do
  for _ in $(seq 30); do docker exec -e REDISCLI_AUTH=balam "balam-redis-$i" redis-cli ping 2>/dev/null | grep -q PONG && continue 2; sleep 1; done
  docker logs "balam-redis-$i"; exit 1
done
