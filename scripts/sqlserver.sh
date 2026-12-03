#!/usr/bin/env bash
# SQL Server desechable en 127.0.0.1:51433, con el certificado `localhost` de tls-servers.sh.
# Uso: scripts/sqlserver.sh start <carpeta de tls-servers.sh> | stop
set -euo pipefail
name=balam-mssql
docker rm -f $name >/dev/null 2>&1 || true
[ "$1" = stop ] && exit
pass='Inventada-12345' # solo para este contenedor
docker run -d --name $name -p 127.0.0.1:51433:1433 -v "$(realpath "$2"):/tls:ro" -e ACCEPT_EULA=Y -e MSSQL_PID=Developer \
  -e MSSQL_MEMORY_LIMIT_MB=1500 -e MSSQL_AGENT_ENABLED=true -e MSSQL_SA_PASSWORD="$pass" -u 0 --entrypoint bash mcr.microsoft.com/mssql/server:2022-latest -c '
  install -m 600 -o mssql /tls/0.key /var/opt/mssql/s.key; install -o mssql /tls/0.crt /var/opt/mssql/s.crt
  printf "[network]\ntlscert=/var/opt/mssql/s.crt\ntlskey=/var/opt/mssql/s.key\ntlsprotocols=1.2\n" > /var/opt/mssql/mssql.conf
  chown -R mssql /var/opt/mssql; exec su mssql -s /bin/bash -p -c /opt/mssql/bin/sqlservr' >/dev/null
sql() { docker exec $name /opt/mssql-tools18/bin/sqlcmd -C -b -S localhost -U sa -P "$pass" -Q "$1"; }
for _ in $(seq 90); do sql 'SELECT 1' >/dev/null 2>&1 && break; sleep 2; done
sql "CREATE DATABASE balam" || { docker logs $name | tail -20; exit 1; }
sql "CREATE LOGIN balam WITH PASSWORD = 'balam', CHECK_POLICY = OFF, DEFAULT_DATABASE = balam"
sql "USE balam; CREATE USER balam FOR LOGIN balam; ALTER ROLE db_owner ADD MEMBER balam"
sql "ALTER SERVER ROLE dbcreator ADD MEMBER balam" # para probar la restauración
sql "GRANT VIEW SERVER STATE TO balam; GRANT ALTER ANY CONNECTION TO balam" # para probar el monitoreo
sql "USE msdb; CREATE USER balam FOR LOGIN balam; ALTER ROLE SQLAgentUserRole ADD MEMBER balam" # para probar las tareas
sql "GRANT ALTER ANY LOGIN TO balam" # para probar los usuarios
