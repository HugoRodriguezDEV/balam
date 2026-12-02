<h1><img src="src/assets/brand/app-icon.svg" alt="" width="48" valign="middle" /> Balam</h1>

**Un IDE de bases de datos de código abierto, con núcleo en Rust.**

> _Balam_ es "jaguar" en maya: ve en la oscuridad y caza tus datos. Es hermano de [Zotz](https://github.com/HugoRodriguezDEV/zotz), el murciélago.

![Balam mostrando el resultado de una consulta](docs/captura.png)

> [!WARNING]
> Balam está empezando (v0.1). Úsalo con cuidado en bases de producción: ejecuta lo que escribas, sin pedir confirmación.

## Qué hace hoy

- Conecta a **PostgreSQL**, **MySQL / MariaDB** y **SQLite**.
- Lista tablas y vistas.
- Editor SQL con resaltado y autocompletado de tablas; `Ctrl/Cmd + Enter` ejecuta todo el editor.
- Muestra hasta 1000 filas por consulta.
- Mantiene una sola conexión por sesión, así que las transacciones siguen abiertas entre ejecuciones.
- No guarda contraseñas ni manda telemetría.

## Lo que sigue

El plan está dividido en seis fases, con criterios de aceptación para cada requisito: [specs de Balam](docs/specs/README.md).

## Desarrollo

Necesitas [Rust](https://rustup.rs), Node 22 o superior y los [requisitos de Tauri](https://v2.tauri.app/start/prerequisites/) de tu sistema.

```bash
npm install
npm run tauri dev     # abre la app
npm run tauri build   # genera los instaladores
cargo test            # prueba el núcleo; no necesita los requisitos de Tauri
```

Sin más configuración, `cargo test` prueba solo SQLite. Para probar los servidores, define `BALAM_TEST_PG_PORT` y `BALAM_TEST_MYSQL_PORT` con usuario, contraseña y base `balam`. Las pruebas crean y borran la tabla `jaguares`.

| Carpeta | Contenido |
|---|---|
| `crates/balam-core` | Conexiones, consultas y esquema; no depende de la interfaz |
| `src-tauri` | App de escritorio |
| `src` | Interfaz en React |

## Diseño

Reglas, colores, iconos y marca: [DESIGN.md](DESIGN.md).

## Licencia

[MIT](LICENSE). Los iconos son de [Lucide](src/assets/icons/LICENSE) (ISC) y las fuentes IBM Plex Sans y JetBrains Mono usan la OFL 1.1.
