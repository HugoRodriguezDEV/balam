#!/usr/bin/env bash
# Falla si un binario o instalador contiene rutas de la carpeta personal de alguien.
set -euo pipefail
[ $# -gt 0 ] || { echo "Falta el archivo"; exit 1; }
found=$(LC_ALL=C grep -aohE '(/home/|/Users/|[A-Z]:\\Users\\)[A-Za-z0-9._-]+' "$@" | sort -u |
  grep -viE '[/\\](runner|runneradmin|Shared|user|username)$' || true)
if [ -n "$found" ]; then echo "Rutas personales:"; echo "$found"; exit 1; fi
echo "Sin rutas personales"
