#!/usr/bin/env bash
# Envoltorios de las herramientas oficiales, que corren en contenedores: no hay que instalarlas.
# Uso: scripts/db-tools.sh <carpeta> [imagen de PostgreSQL] [imagen de MySQL o MariaDB]
set -euo pipefail
dir=$1 pg=${2:-postgres:17} my=${3:-mariadb:11}
mkdir -p "$dir"
wrap() { # nombre, imagen, orden
  printf '#!/bin/sh\nexec docker run --rm -i --network host -e PGHOST -e PGHOSTADDR -e PGPORT -e PGUSER -e PGDATABASE -e PGPASSWORD -e PGSSLMODE -e MYSQL_PWD --entrypoint %s %s "$@"\n' "$3" "$2" >"$dir/$1"
  chmod +x "$dir/$1"
}
wrap pg_dump "$pg" pg_dump
wrap pg_restore "$pg" pg_restore
wrap psql "$pg" psql
case $my in
  mysql:*) wrap mysqldump "$my" mysqldump; wrap mysql "$my" mysql ;;
  *) wrap mysqldump "$my" mariadb-dump; wrap mysql "$my" mariadb ;;
esac
