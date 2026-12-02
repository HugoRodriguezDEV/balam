//! Respaldos con las herramientas oficiales de PostgreSQL y MySQL/MariaDB.
//! Las contraseñas van por el entorno del proceso, nunca en sus argumentos.

use std::{
    ffi::OsString,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

use crate::{
    Engine, Error, Link, Result, Server, TlsMode,
    conn::{client_identity, file},
    export::Output,
    grid::TableRef,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Content {
    #[default]
    All,
    Schema,
    Data,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Options {
    pub content: Content,
    /// Vacío: toda la base.
    #[serde(default)]
    pub tables: Vec<TableRef>,
    /// Carpeta de las herramientas, si no están en el `PATH`.
    #[serde(default)]
    pub tools: Option<PathBuf>,
}

/// Marca con la que `mysqldump` termina un archivo completo.
const MYSQL_END: &[u8] = b"-- Dump completed";

struct Tool {
    program: PathBuf,
    mariadb: bool,
    major: u32,
}

fn other(text: impl Into<String>) -> Error {
    Error::Other(text.into())
}

async fn find(names: &[&str], tools: Option<&Path>) -> Result<Tool> {
    for name in names {
        let program = tools.map_or_else(|| PathBuf::from(name), |dir| dir.join(name));
        let Ok(out) = Command::new(&program).arg("--version").output().await else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        return Ok(Tool {
            mariadb: text.contains("MariaDB"),
            major: major(&text).unwrap_or(0),
            program,
        });
    }
    Err(other(format!(
        "No se encontró {}. Instala las herramientas de cliente de tu motor o indica su carpeta.",
        names[0]
    )))
}

/// El primer número con punto: `pg_dump (PostgreSQL) 17.12`, `mysqldump  Ver 8.4.13 …`.
/// MariaDB antigua escribe antes la versión de la herramienta: `Ver 10.19 Distrib 10.5.29-MariaDB`.
fn major(text: &str) -> Option<u32> {
    let text = text.split_once("Distrib ").map_or(text, |(_, t)| t);
    text.split([' ', ','])
        .filter(|w| w.contains('.') || w.chars().all(|c| c.is_ascii_digit()))
        .find_map(|w| w.split('.').next()?.parse().ok())
}

fn server(link: &Link) -> Result<&Server> {
    link.target
        .server()
        .ok_or_else(|| other("SQLite no usa herramientas externas."))
}

/// Conexión de las herramientas de PostgreSQL, con el mismo TLS que el perfil.
fn postgres(program: &Path, link: &Link) -> Result<Command> {
    let s = server(link)?;
    let mut c = Command::new(program);
    // Nada del entorno del usuario debe desviar el respaldo a otro servidor.
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("PG") {
            c.env_remove(name);
        }
    }
    c.env("PGHOST", &s.host)
        .env("PGPORT", link.tunnel_port().unwrap_or(s.port).to_string())
        .env("PGUSER", &s.user)
        .env("PGDATABASE", &s.database)
        .env("PGPASSWORD", link.password())
        .env("PGCONNECT_TIMEOUT", s.timeout_secs.to_string())
        .env("PGAPPNAME", "Balam")
        .env(
            "PGSSLMODE",
            match s.tls.mode {
                TlsMode::Disabled => "disable",
                TlsMode::Preferred => "prefer",
                TlsMode::Required => "require",
                TlsMode::VerifyCa => "verify-ca",
                TlsMode::VerifyFull => "verify-full",
            },
        );
    if link.tunnel_port().is_some() {
        // El certificado se sigue comprobando contra `PGHOST`.
        c.env("PGHOSTADDR", "127.0.0.1");
    }
    match file(&s.tls.ca) {
        Some(ca) => {
            c.env("PGSSLROOTCERT", ca);
        }
        None if s.tls.mode == TlsMode::VerifyFull => {
            c.env("PGSSLROOTCERT", "system");
        }
        None => {}
    }
    if let Some((cert, key)) = client_identity(s)? {
        c.env("PGSSLCERT", cert).env("PGSSLKEY", key);
    }
    Ok(c)
}

fn mysql(tool: &Tool, link: &Link) -> Result<Command> {
    let s = server(link)?;
    let verify = s.tls.mode >= TlsMode::VerifyCa;
    if verify && link.tunnel_port().is_some() && (tool.mariadb || s.tls.mode == TlsMode::VerifyFull)
    {
        return Err(other(
            "Por un túnel, esta herramienta no puede comprobar el nombre del servidor en su certificado. Balam no baja esa protección por su cuenta: usa «Verificar CA» en un perfil aparte, o una conexión directa.",
        ));
    }
    let mut c = Command::new(&tool.program);
    // Debe ir primero: `~/.my.cnf` podría cambiar el servidor o el contenido.
    c.arg("--no-defaults")
        .arg("--protocol=TCP")
        .arg(format!(
            "--host={}",
            link.tunnel_port().map_or(s.host.as_str(), |_| "127.0.0.1")
        ))
        .arg(format!("--port={}", link.tunnel_port().unwrap_or(s.port)))
        .arg(format!("--user={}", s.user))
        .arg("--default-character-set=utf8mb4")
        .env("MYSQL_PWD", link.password());
    if tool.mariadb {
        match s.tls.mode {
            TlsMode::Disabled => c.arg("--skip-ssl"),
            TlsMode::Preferred => c.arg("--skip-ssl-verify-server-cert"),
            TlsMode::Required => c.args(["--ssl", "--skip-ssl-verify-server-cert"]),
            // No distingue entre comprobar la CA y el nombre: se queda con lo más estricto.
            TlsMode::VerifyCa | TlsMode::VerifyFull => {
                c.args(["--ssl", "--ssl-verify-server-cert"])
            }
        };
    } else {
        c.arg(match s.tls.mode {
            TlsMode::Disabled => "--ssl-mode=DISABLED",
            TlsMode::Preferred => "--ssl-mode=PREFERRED",
            TlsMode::Required => "--ssl-mode=REQUIRED",
            TlsMode::VerifyCa => "--ssl-mode=VERIFY_CA",
            TlsMode::VerifyFull => "--ssl-mode=VERIFY_IDENTITY",
        });
    }
    if let Some(ca) = file(&s.tls.ca) {
        c.arg(format!("--ssl-ca={ca}"));
    }
    if let Some((cert, key)) = client_identity(s)? {
        c.arg(format!("--ssl-cert={cert}"))
            .arg(format!("--ssl-key={key}"));
    }
    Ok(c)
}

/// Patrón de `pg_dump -t` que solo coincide con esa tabla.
fn pattern(t: &TableRef) -> String {
    let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    format!("{}.{}", q(&t.schema), q(&t.name))
}

/// Respalda en `path`. Si algo falla o se cancela, no queda ningún archivo.
/// `server_version` es la del servidor, para no usar una herramienta más antigua.
pub async fn dump(
    link: &Link,
    options: &Options,
    server_version: &str,
    path: &Path,
) -> Result<u64> {
    let tools = options.tools.as_deref();
    let mut command = match link.target.engine() {
        Engine::Postgres => {
            let tool = find(&["pg_dump"], tools).await?;
            let server = major(server_version).unwrap_or(0);
            if tool.major < server {
                return Err(other(format!(
                    "pg_dump es de la versión {} y el servidor de la {server}. Instala el cliente de PostgreSQL {server} o posterior.",
                    tool.major
                )));
            }
            let mut c = postgres(&tool.program, link)?;
            c.args([
                "--format=custom",
                "--no-password",
                "--lock-wait-timeout=10s",
            ]);
            match options.content {
                Content::All => {}
                Content::Schema => {
                    c.arg("--schema-only");
                }
                Content::Data => {
                    c.arg("--data-only");
                }
            }
            for t in &options.tables {
                c.arg(format!("--table={}", pattern(t)));
            }
            c
        }
        Engine::Mysql => {
            let tool = find(&["mysqldump", "mariadb-dump"], tools).await?;
            let mut c = mysql(&tool, link)?;
            // Sin `DROP`: restaurar nunca debe borrar algo por sorpresa.
            c.args([
                "--single-transaction",
                "--quick",
                "--hex-blob",
                "--no-tablespaces",
                "--skip-add-drop-table",
                "--skip-add-locks",
            ]);
            if !tool.mariadb {
                c.arg("--set-gtid-purged=OFF");
                if tool.major >= 8 {
                    c.arg("--column-statistics=0");
                }
            }
            match options.content {
                Content::Data => {
                    c.args(["--no-create-info", "--skip-triggers"]);
                }
                content => {
                    if content == Content::Schema {
                        c.arg("--no-data");
                    }
                    c.arg("--triggers");
                    if options.tables.is_empty() {
                        c.args(["--routines", "--events"]);
                    }
                }
            }
            c.arg("--").arg(&server(link)?.database);
            c.args(options.tables.iter().map(|t| &t.name));
            c
        }
        _ => return Err(other("Este motor no usa herramientas externas.")),
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let (output, mut out) = Output::create(path)?;
    let mut child = command.spawn()?;
    let mut stdout = child.stdout.take().expect("se pidió");
    let mut stderr = child.stderr.take().expect("se pidió");
    let mut total = 0u64;
    let mut tail: Vec<u8> = Vec::new();
    let copy = async {
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let n = stdout.read(&mut buffer).await?;
            if n == 0 {
                return out.flush();
            }
            out.write_all(&buffer[..n])?;
            total += n as u64;
            tail.extend_from_slice(&buffer[..n]);
            let extra = tail.len().saturating_sub(200);
            tail.drain(..extra);
        }
    };
    // Los dos a la vez: si uno se llena, la herramienta se detiene.
    let mut errors = Vec::new();
    let (copied, _) = tokio::join!(copy, stderr.read_to_end(&mut errors));
    copied?;
    let status = child.wait().await?;
    if !status.success() {
        return Err(failure(&errors));
    }
    let complete = match link.target.engine() {
        Engine::Mysql => tail.windows(MYSQL_END.len()).any(|w| w == MYSQL_END),
        _ => total > 0,
    };
    if !complete {
        return Err(other("El respaldo quedó incompleto y se descartó."));
    }
    out.get_ref().sync_all()?;
    drop(out);
    output.commit(path)?;
    Ok(total)
}

fn failure(stderr: &[u8]) -> Error {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    // Lo último suele ser la causa; un respaldo grande puede avisar miles de veces.
    let start = text.char_indices().rev().nth(1500).map_or(0, |(i, _)| i);
    other(if text.is_empty() {
        "La herramienta falló sin explicar por qué.".to_owned()
    } else {
        text[start..].to_owned()
    })
}

/// Restaura un archivo de `dump` en la base del enlace. Quien llama ya confirmó y
/// comprobó que está vacía. PostgreSQL es todo o nada; MySQL no puede serlo.
pub async fn load(link: &Link, path: &Path, tools: Option<&Path>) -> Result<()> {
    let mut input = tokio::fs::File::open(path).await?;
    let mut command = match link.target.engine() {
        Engine::Postgres => {
            let tool = find(&["pg_restore"], tools).await?;
            let mut c = postgres(&tool.program, link)?;
            c.args([
                "--no-password",
                "--single-transaction",
                "--exit-on-error",
                "--no-owner",
                "--no-privileges",
            ])
            .arg({
                let mut arg = OsString::from("--dbname=");
                // Entre comillas: un nombre con `=` se leería como cadena de conexión.
                let name = server(link)?
                    .database
                    .replace('\\', "\\\\")
                    .replace('\'', "\\'");
                arg.push(format!("dbname='{name}'"));
                arg
            });
            c
        }
        Engine::Mysql => {
            let tool = find(&["mysql", "mariadb"], tools).await?;
            let mut c = mysql(&tool, link)?;
            // `--binary-mode` evita que el cliente interprete órdenes suyas dentro del archivo.
            c.args(["--batch", "--binary-mode"])
                .arg(format!("--database={}", server(link)?.database));
            c
        }
        _ => return Err(other("Este motor no usa herramientas externas.")),
    };
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn()?;
    let mut stdin = child.stdin.take().expect("se pidió");
    let mut stderr = child.stderr.take().expect("se pidió");
    let mut errors = Vec::new();
    let feed = async {
        // Si la herramienta termina antes, su mensaje explica más que la tubería rota.
        let sent = tokio::io::copy(&mut input, &mut stdin).await;
        let _ = stdin.shutdown().await;
        drop(stdin);
        sent
    };
    let (sent, _) = tokio::join!(feed, stderr.read_to_end(&mut errors));
    if !child.wait().await?.success() {
        return Err(failure(&errors));
    }
    sent?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        for (text, expected) in [
            ("pg_dump (PostgreSQL) 17.12 (Debian 17.12-1.pgdg13+1)", 17),
            ("pg_dump (PostgreSQL) 18", 18),
            (
                "mysqldump  Ver 8.4.13 for Linux on x86_64 (MySQL Community Server - GPL)",
                8,
            ),
            (
                "mysqldump  Ver 10.19 Distrib 10.5.29-MariaDB, for debian-linux-gnu (x86_64)",
                10,
            ),
            (
                "mariadb-dump from 11.8.2-MariaDB, client 10.19 for Linux",
                11,
            ),
            ("PostgreSQL 17.12 on x86_64", 17),
        ] {
            assert_eq!(major(text), Some(expected), "{text}");
        }
    }
}
