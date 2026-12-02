#!/usr/bin/env bash
# Servidores desechables para la prueba `tls`: certificado bueno, vencido y de otro servidor.
# Uso: scripts/tls-servers.sh start <carpeta> | stop
set -euo pipefail
names=(balam-tls-pg-{0,1,2} balam-tls-my-{0,1,2})
if [ "$1" = stop ]; then
  docker rm -f "${names[@]}" >/dev/null 2>&1 || true
  exit
fi
mkdir -p "$2"; cd "$2"
for ca in ca other; do
  openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj "/CN=Balam test $ca" \
    -addext basicConstraints=critical,CA:TRUE -keyout $ca.key -out $ca.crt 2>/dev/null
done
leaf() { # nombre host desde hasta
  openssl req -newkey rsa:2048 -nodes -subj "/CN=$2" -keyout "$1.key" -out "$1.csr" 2>/dev/null
  printf 'subjectAltName=DNS:%s\nbasicConstraints=CA:FALSE\n' "$2" > "$1.ext"
  rm -rf ca.db; mkdir ca.db; touch ca.db/index
  printf '[a]\ndatabase=ca.db/index\nnew_certs_dir=ca.db\nrand_serial=yes\ndefault_md=sha256\npolicy=p\n[p]\ncommonName=supplied\n' > ca.cnf
  openssl ca -batch -config ca.cnf -name a -cert ca.crt -keyfile ca.key -in "$1.csr" -out "$1.crt" \
    -extfile "$1.ext" -startdate "$3" -enddate "$4" -notext 2>/dev/null
}
now=$(date -u +%Y%m%d%H%M%SZ); later=$(date -u -d '+30 days' +%Y%m%d%H%M%SZ)
leaf 0 localhost "$now" "$later"
leaf 1 localhost 20200101000000Z 20210101000000Z
leaf 2 otro.example.com "$now" "$later"
leaf client cliente "$now" "$later"
echo "CREATE USER cert IDENTIFIED BY 'balam' REQUIRE X509; GRANT ALL ON balam.* TO cert;" > init.sql
chmod 644 ./*.key # llaves desechables; el contenedor las copia con su dueño
for i in 0 1 2; do
  docker run -d --rm --name balam-tls-pg-$i -p 127.0.0.1:$((55440 + i)):5432 -v "$PWD:/tls:ro" \
    -e POSTGRES_USER=balam -e POSTGRES_PASSWORD=balam --entrypoint sh postgres:17 -c \
    "install -o postgres -m 600 /tls/$i.key /var/lib/s.key && install -o postgres /tls/$i.crt /var/lib/s.crt &&
     exec docker-entrypoint.sh postgres -c ssl=on -c ssl_cert_file=/var/lib/s.crt -c ssl_key_file=/var/lib/s.key" >/dev/null
  docker run -d --rm --name balam-tls-my-$i -p 127.0.0.1:$((53340 + i)):3306 -v "$PWD:/tls:ro" \
    -v "$PWD/init.sql:/docker-entrypoint-initdb.d/init.sql:ro" -e MARIADB_USER=balam -e MARIADB_PASSWORD=balam -e MARIADB_DATABASE=balam -e MARIADB_RANDOM_ROOT_PASSWORD=1 \
    mariadb:11 --ssl-ca=/tls/ca.crt --ssl-cert=/tls/$i.crt --ssl-key=/tls/$i.key >/dev/null
done
for i in 0 1 2; do
  for _ in $(seq 60); do docker exec balam-tls-pg-$i pg_isready -qh 127.0.0.1 -U balam && break; sleep 1; done
  for _ in $(seq 60); do docker exec balam-tls-my-$i healthcheck.sh --connect >/dev/null 2>&1 && break; sleep 1; done
done
