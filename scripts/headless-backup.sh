#!/bin/sh
# `balam backup` sin interfaz ni llavero: respalda una base SQLite y devuelve el código correcto.
set -eu
app=$(realpath "$1")
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
config="$dir/config/io.github.hugorodriguezdev.balam"
mkdir -p "$config/backups" "$dir/copias"
python3 - "$dir" "$config" <<'PY'
import json, sqlite3, sys
dir, config = sys.argv[1:]
db = sqlite3.connect(f"{dir}/datos.db")
db.execute("CREATE TABLE t (id INTEGER)")
db.execute("INSERT INTO t VALUES (42)")
db.commit()
profile = {"id": "lite-1", "name": "Mis datos", "environment": "local", "target": {"engine": "sqlite", "path": f"{dir}/datos.db"}, "read_only": True, "critical": False}
json.dump({"version": 1, "profiles": [profile]}, open(f"{config}/profiles.json", "w"))
plan = {"profile": "lite-1", "dir": f"{dir}/copias", "hour": 3, "minute": 0, "keep": {"keep": "count", "n": 3}}
json.dump(plan, open(f"{config}/backups/lite-1.plan.json", "w"))
PY
run() { env -u DISPLAY -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS XDG_CONFIG_HOME="$dir/config" "$app" backup "$@"; }
file=$(run --profile "Mis datos")
python3 -c 'import sqlite3, sys; assert sqlite3.connect(sys.argv[1]).execute("SELECT id FROM t").fetchall() == [(42,)]' "$file"
grep -q '"ok":true' "$config/backups/lite-1.last.json"
code=0; run --profile nadie 2>/dev/null || code=$?; [ "$code" = 1 ]
code=0; run 2>/dev/null || code=$?; [ "$code" = 2 ]
rm "$dir/datos.db"
code=0; run --profile lite-1 2>/dev/null || code=$?; [ "$code" = 1 ]
grep -q '"ok":false' "$config/backups/lite-1.last.json"
[ "$(ls "$dir/copias" | wc -l)" = 1 ]
echo "Respaldo sin interfaz: correcto"
