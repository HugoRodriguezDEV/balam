#!/usr/bin/env bash
# PostgreSQL de Supabase desechable (pg_cron, pg_net y Vault) en 127.0.0.1:55433.
# En la red del equipo, para que pg_net llegue al servidor HTTP de las pruebas.
# Uso: scripts/supabase-db.sh start | stop
set -euo pipefail
name=balam-supa
docker rm -f -v $name >/dev/null 2>&1 || true
[ "$1" = stop ] && exit
docker run -d --name $name --network host -e POSTGRES_PASSWORD=balam -e PGPORT=55433 -e POSTGRES_PORT=55433 supabase/postgres:17.6.1.178 \
  postgres -D /etc/postgresql -c port=55433 -c listen_addresses=127.0.0.1 >/dev/null
sql() { docker exec -e PGPASSWORD=balam $name psql -h 127.0.0.1 -p 55433 -U postgres -qc "$1"; }
for _ in $(seq 60); do sql 'SELECT 1' >/dev/null 2>&1 && sleep 2 && sql 'SELECT 1' >/dev/null 2>&1 && break; sleep 2; done
sql 'CREATE EXTENSION pg_cron' && sql 'CREATE EXTENSION pg_net' || { docker logs $name | tail -20; exit 1; }
