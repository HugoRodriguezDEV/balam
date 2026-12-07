<h1><img src="src/assets/brand/app-icon.svg" alt="" width="48" valign="middle" /> Balam</h1>

**Un IDE de bases de datos de código abierto, con núcleo en Rust.**

> _Balam_ es "jaguar" en maya: ve en la oscuridad y caza tus datos. Es hermano de [Zotz](https://github.com/HugoRodriguezDEV/zotz), el murciélago.

![Balam mostrando el resultado de una consulta](docs/captura.png)

> [!WARNING]
> Balam está empezando (v0.1). Sus protecciones evitan descuidos, pero no sustituyen un usuario con permisos limitados ni un respaldo.

## Qué hace hoy

- Conecta a **PostgreSQL**, **MySQL / MariaDB**, **SQL Server** y **SQLite**, con TLS verificable, CA propia y certificado de cliente.
- Entra por **túneles SSH** con agente, llave o contraseña, y pide el código si el servidor usa segundo factor. Si la red o la VPN se cae sin avisar, lo detecta en menos de un minuto y no reintenta nada.
- Guarda conexiones por entorno: local, pruebas y producción. Producción lleva un borde rojo en toda la ventana.
- **Solo lectura** en dos capas: Balam analiza el SQL y el servidor abre la sesión en solo lectura. SQL Server no permite la segunda: usa ahí un usuario con solo `db_datareader`. Activado por omisión en producción.
- **Confirma** antes de `DROP`, `TRUNCATE` y `UPDATE` o `DELETE` sin `WHERE`; en producción, antes de cualquier escritura.
- Comparte conexiones con tu equipo en un archivo sin usuarios ni contraseñas.
- **Explora** bases, tablas, vistas, columnas, funciones, procedimientos y triggers.
- **Cuadrícula editable**: filtra y ordena en el servidor; los cambios se revisan como SQL y se aplican todos o ninguno. Si otra persona cambió la fila, no la pisa.
- **Navegar datos**: sigue llaves foráneas a la fila relacionada, edita JSON con resaltado, elige varias filas, oculta columnas y lleva cualquier vista filtrada al editor con «Abrir en SQL».
- **Editor SQL** con autocompletado de tablas, columnas y alias, formato, historial por entorno y favoritos. `Ctrl/Cmd + Enter` ejecuta, `Esc` cancela.
- **Transacciones** automáticas o manuales, con aviso de la que sigue abierta.
- **Diagrama entidad-relación** con búsqueda, posiciones guardadas y exportación a SVG y PNG. La lista equivalente se usa con teclado.
- **Diseña tablas**, llaves e índices sin escribir SQL: los cambios se acumulan, se revisan como SQL con sus riesgos y se aplican juntos. MySQL no puede deshacerlos y Balam lo avisa antes.
- **Plan de ejecución** en árbol: resalta el paso más costoso y los recorridos completos. El plan real avisa que ejecuta la consulta.
- **Exporta e importa** SQL, CSV, JSON y Excel. Un millón de filas CSV no se cargan en memoria; importar es todo o nada y dice qué filas rechazó el servidor.
- **Respalda y restaura** con `pg_dump`, `mysqldump` o `mariadb-dump` (deben estar instalados), con una copia verificada en SQLite, o en el disco del servidor con SQL Server. Restaurar exige una base vacía o nueva.
- **Copia datos entre entornos** del mismo motor. De producción hacia afuera, enmascara u omite por omisión las columnas que parecen personales, y lista todas antes de copiar.
- **Compara y migra** estructura o datos entre dos bases del mismo motor. Eliges cada diferencia, ves el script y lo guardas o lo aplicas; lo destructivo viene sin marcar y un posible renombrado se pregunta. No compara permisos. Los datos se comparan por llave, con resúmenes que calcula cada servidor (en SQLite, Balam).
- **Tareas en el servidor** con `pg_cron`, eventos de MySQL y SQL Server Agent: próximas ejecuciones, historial, pausar y eliminar. Corren con Balam cerrado.
- **Respaldo diario automático** con el programador del sistema (systemd, launchd o Task Scheduler), o a mano con `balam backup --profile <nombre>`. Guarda los últimos por cantidad o días, nunca borra el más nuevo, y un fallo se ve al abrir Balam. Solo se ha probado en Linux.
- **Usuarios y permisos** en PostgreSQL, MySQL/MariaDB y SQL Server: crear usuarios y roles, dar y quitar lectura, escritura o administración viendo el SQL, y ver qué puede hacer cada quien y de dónde le viene. Quitarte permisos a ti mismo exige escribir tu nombre.
- **Llama Edge Functions de Supabase con horario** usando `pg_cron` y `pg_net`; la llave va a Vault y no aparece en la vista previa.
- **Administra Edge Functions de Supabase**: lista, código publicado, nombres de secretos, publicar desde una carpeta viendo las diferencias, y eliminar. Es opcional y por perfil. Todavía no se ha probado contra un proyecto real.
- **MongoDB** en su propia vista: colecciones, índices y documentos en árbol o tabla, que se editan sin perder los tipos BSON. La consola lee la sintaxis común de `mongosh`. Acepta URI normal y `mongodb+srv`. Usa un usuario con el rol `read` cuando solo vayas a leer.
- **Redis** (6 o posterior) en su propia vista: busca llaves con `SCAN`, ve y edita cada tipo sin perder el vencimiento, y una consola que clasifica cada comando. Redis no tiene sesión de solo lectura: además del bloqueo de Balam, usa un usuario con permisos de lectura.
- **Desde la terminal y para asistentes de IA**: `balam-cli` usa las conexiones de la app abierta sin volver a escribir contraseñas. Ver [abajo](#desde-la-terminal).
- **Actividad del servidor**: conexiones, quién bloquea a quién y memoria, con lo que cada motor informa. Detener otra sesión siempre se confirma y comprueba que siga siendo la misma. SQL Server solo permite cerrar la conexión.

## Desde la terminal

`balam-cli` habla con la app de Balam abierta: lista tus conexiones y consulta con las sesiones y contraseñas que la app ya tiene. Sirve para scripts y para que un asistente de IA (Claude Code, Cursor…) explore una base sin que le des la contraseña.

1. En Balam, activa **Configuración › Terminal**. Viene apagada.
2. Instala el CLI: descárgalo de los [releases](https://github.com/HugoRodriguezDEV/balam/releases) o compílalo con `cargo install --path crates/balam-cli`.

```bash
balam-cli list                                   # conexiones guardadas
balam-cli tables "Mi base"                       # tablas, vistas y filas aproximadas
balam-cli columns "Mi base" public.clientes      # columnas
balam-cli query "Mi base" "select * from clientes limit 5"
balam-cli --json query "Mi base" - < consulta.sql   # JSON, para scripts e IA
```

- La contraseña sale del llavero o de la que escribiste en la ventana mientras Balam siga abierto. Nunca pasa por la terminal.
- Usar una conexión de **producción** se aprueba en la ventana, una vez por ejecución de Balam. Lo que pide confirmación (escrituras en producción, `DROP`, `DELETE` sin `WHERE`…) se confirma en la ventana; la terminal no puede confirmar sola. Una conexión de solo lectura rechaza cualquier escritura.
- Cada llamada es completa: lo aprobado se aplica, y una transacción que no se cierra en la misma llamada se revierte.
- Lo que ejecuta la terminal queda en el historial, para ver qué hizo una IA.
- El canal es un socket local que solo tu usuario puede abrir (`$XDG_RUNTIME_DIR/balam/terminal.sock`; en Windows, una tubería con nombre que rechaza clientes remotos). Por ahora solo bases SQL; MongoDB y Redis siguen en la ventana.
- Salida: `0` bien, `1` error, `2` Balam cerrado o terminal apagada, `3` rechazado en la ventana.

## Tus datos

Balam no tiene servidor, cuentas ni telemetría. Solo se conecta a las bases que configuras y, si agregas un proyecto de Supabase a un perfil, a `api.supabase.com` solo al usar los botones de esa sección; CI comprueba que, al abrir sin perfiles, no usa la red.

| Qué | Dónde |
|---|---|
| Perfiles (servidor, usuario, opciones; nunca contraseñas) | Linux: `~/.config/io.github.hugorodriguezdev.balam/profiles.json`<br>macOS: `~/Library/Application Support/io.github.hugorodriguezdev.balam/`<br>Windows: `%APPDATA%\io.github.hugorodriguezdev.balam\` |
| Contraseñas, también las de SSH, y tokens de Supabase | Llavero del sistema, servicio `balam`. Sin llavero, Balam pide las contraseñas cada vez y no guarda tokens |
| Historial (90 días por omisión) y favoritos | `library.db`, en la misma carpeta. Incluye el SQL tal como lo escribes; se puede borrar, limitar o desactivar por perfil |
| Huellas de servidores SSH que aceptas | `~/.ssh/known_hosts`, el mismo de `ssh` |
| Paleta elegida y posición de las tablas en los diagramas | Almacenamiento local de la ventana |
| Si la terminal está activada | `terminal.json`, en la carpeta de los perfiles |

Balam no escribe logs ni resultados en disco, salvo lo que exportas. Las sentencias que fijan contraseñas no entran al historial. Para borrar todo, elimina cada perfil desde Balam (eso quita también su contraseña) y después borra la carpeta. Los archivos de equipo incluyen nombres de servidores: guárdalos en un lugar privado.

## Lo que sigue

El plan está dividido en diez fases, con criterios de aceptación para cada requisito: [specs de Balam](docs/specs/README.md).

## Desarrollo

Necesitas [Rust](https://rustup.rs), Node 22 o superior y los [requisitos de Tauri](https://v2.tauri.app/start/prerequisites/) de tu sistema.

```bash
npm install
npm run tauri dev     # abre la app
npm run tauri build   # genera los instaladores
cargo test            # prueba el núcleo; no necesita los requisitos de Tauri
```

Sin más configuración, `cargo test` prueba solo SQLite. Para probar los servidores, define `BALAM_TEST_PG_PORT` y `BALAM_TEST_MYSQL_PORT` con usuario, contraseña y base `balam`. Las pruebas crean y borran sus propias tablas. Para TLS, usa `scripts/tls-servers.sh start <carpeta>` y define `BALAM_TEST_TLS_DIR` con esa carpeta. `scripts/ssh-server.sh`, `scripts/sqlserver.sh`, `scripts/redis-server.sh`, `scripts/mongo-server.sh` y `scripts/vpn-test.sh` preparan lo necesario para SSH, SQL Server, Redis, MongoDB y VPN; cada uno explica su uso. Las variables están en el [flujo de CI](.github/workflows/ci.yml).

| Carpeta | Contenido |
|---|---|
| `crates/balam-core` | Conexiones, consultas y esquema; no depende de la interfaz |
| `crates/balam-terminal` | El canal entre `balam-cli` y la app |
| `crates/balam-cli` | `balam-cli` |
| `src-tauri` | App de escritorio |
| `src` | Interfaz en React |

## Diseño

Reglas, colores, iconos y marca: [DESIGN.md](DESIGN.md).

## Licencia

[MIT](LICENSE). Los iconos son de [Lucide](src/assets/icons/LICENSE) (ISC) y las fuentes IBM Plex Sans y JetBrains Mono usan la OFL 1.1.
