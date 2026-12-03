#!/usr/bin/env bash
# MongoDB desechable, en un contenedor: 57017 sin cifrar, 57018 con TLS, 57019 con certificado de
# otro servidor, y 57021 y 57022 como conjunto de réplicas sin contraseña.
# Uso: scripts/mongo-server.sh start <carpeta de tls-servers.sh> | stop
set -euo pipefail
docker rm -f balam-mongo >/dev/null 2>&1 || true
[ "$1" = stop ] && exit
dir=$(cd "$2" && pwd)
docker run -d --rm --name balam-mongo --user root -v "$dir:/tls:ro" \
  -p 127.0.0.1:57017-57019:57017-57019 -p 127.0.0.1:57021-57022:57021-57022 \
  --entrypoint sleep mongo:8.0 infinity >/dev/null
docker exec -i balam-mongo bash -es <<'IN'
serve() { # puerto opciones
  mkdir -p "/data/$1"
  mongod --port "$1" --dbpath "/data/$1" --bind_ip_all --fork --logpath "/data/$1.log" --wiredTigerCacheSizeGB 0.25 "${@:2}" >/dev/null
}
for i in 0 2; do cat "/tls/$i.crt" "/tls/$i.key" > "/$i.pem"; done
tls() { echo --tlsMode requireTLS --tlsCertificateKeyFile "/$1.pem" --tlsCAFile /tls/ca.crt --tlsAllowConnectionsWithoutCertificates; }
serve 57017 --auth
serve 57018 --auth $(tls 0)
serve 57019 --auth $(tls 2)
user='db.getSiblingDB("admin").createUser({ user: "ana", pwd: "balam", roles: ["root"] })'
mongosh --quiet --port 57017 --eval "$user" >/dev/null
for p in 57018 57019; do mongosh --quiet --port $p --tls --tlsAllowInvalidCertificates --eval "$user" >/dev/null; done
for p in 57021 57022; do serve $p --replSet balam; done
mongosh --quiet --port 57021 --eval 'rs.initiate({ _id: "balam", members: [{ _id: 0, host: "127.0.0.1:57021", priority: 2 }, { _id: 1, host: "127.0.0.1:57022" }] })
  for (let i = 0; i < 60; i++) { const s = rs.status().members.map((m) => m.stateStr).join(); if (s === "PRIMARY,SECONDARY") quit(0); sleep(1000) }
  quit(1)' >/dev/null
IN
