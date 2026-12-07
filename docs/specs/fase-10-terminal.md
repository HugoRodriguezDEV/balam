# Fase 10 — Terminal e IA

## Problema
Para que un script o un asistente de IA consulte una base, había que darle la contraseña o copiar resultados a mano desde la ventana. Balam ya tiene las conexiones y las protecciones, pero solo se podían usar desde la interfaz.

## Objetivos
- Usar las conexiones guardadas desde la terminal sin volver a escribir contraseñas.
- Que una IA pueda explorar y consultar con las mismas protecciones que una persona en la ventana.

## Fuera de alcance
- **Un servidor de red o un API remoto:** el canal es local y de tu usuario.
- **Confirmar desde la terminal:** lo que pide confirmación siempre lo decide una persona en la ventana.
- **MongoDB y Redis:** por ahora solo bases SQL.
- **Un servidor MCP:** el CLI con `--json` basta para los asistentes que usan la terminal.

## Requisitos
- [x] Apagado por omisión; se activa en Configuración › Terminal. Apagarlo cierra las sesiones de la terminal.
- [x] Canal local: socket `0600` en una carpeta `0700` (tubería con nombre sin clientes remotos en Windows). Si otra ventana ya atiende, no se le quita.
- [x] `list`, `tables`, `columns`, `query` y `close`; salida en tabla o `--json`, y códigos de salida distintos para error, Balam cerrado o rechazo.
- [x] La contraseña sale del llavero o de la escrita en la ventana durante esta ejecución; nunca viaja por el canal.
- [x] Sesiones aparte de las de la ventana: no tocan su transacción ni su pestaña.
- [x] Producción se aprueba en la ventana, una vez por ejecución. Las confirmaciones del núcleo se muestran en la ventana con el SQL exacto.
- [x] Cada llamada es completa: autocommit, y una transacción sin cerrar en la misma llamada se revierte.
- [x] Lo ejecutado entra al historial del perfil.

## Pruebas
- `balam-terminal`: ida y vuelta por el socket con avisos, permisos `0600`/`0700`, y que una segunda app no robe el socket.
- `balam-cli`: lectura de comandos y formato de resultados.
- En la app real con datos inventados: terminal apagada, sin contraseña, consulta, JSON, permiso de producción aceptado y rechazado, escritura confirmada y rechazada, `BEGIN` sin cerrar.
- Windows: compila la tubería con nombre (`x86_64-pc-windows-gnu`); falta probarla en un equipo Windows.
