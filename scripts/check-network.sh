#!/usr/bin/env bash
# Abre Balam sin perfiles y falla si intenta conectarse a cualquier red.
# Uso: xvfb-run dbus-run-session scripts/check-network.sh <binario>
set -euo pipefail
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
export XDG_CONFIG_HOME=$work/config XDG_DATA_HOME=$work/data XDG_CACHE_HOME=$work/cache
export WEBKIT_DISABLE_COMPOSITING_MODE=1
code=0
timeout -k 5 20 strace -f -qq -e trace=connect,sendto,sendmsg -o "$work/net" "$1" >"$work/log" 2>&1 || code=$?
# 124: seguía abierta al terminar el tiempo. Otro código es que se cerró sola y no probó nada.
if [ "$code" != 124 ]; then cat "$work/log"; echo "Balam se cerró antes de tiempo ($code)"; exit 1; fi
if ! grep -q AF_UNIX "$work/net"; then echo "strace no registró nada"; exit 1; fi
if grep -E 'AF_INET6?' "$work/net"; then echo "Balam intentó usar la red"; exit 1; fi
echo "Sin conexiones de red"
