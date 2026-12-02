//! Una conexión abierta y sus protecciones.

use std::time::Duration;

use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use sqlx::{
    AssertSqlSafe, Column, ConnectOptions, Connection, Either, Row,
    mysql::{MySqlConnectOptions, MySqlSslMode},
    postgres::{PgConnectOptions, PgSslMode},
    sqlite::SqliteConnectOptions,
};

use crate::{Engine, Error, Result, Risk, Server, Target, TlsMode, policy};

/// Máximo de filas que se devuelven a la interfaz por ejecución.
pub const MAX_ROWS: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Table {
    pub schema: String,
    pub name: String,
}

/// Filas del último conjunto de resultados. `None` representa `NULL`.
#[derive(Debug, Default, Serialize)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub rows_affected: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Guard {
    pub read_only: bool,
    /// Toda escritura pide confirmación.
    pub critical: bool,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum Execution {
    Done(QueryResult),
    NeedsConfirmation {
        token: u64,
        risk: Risk,
        /// Si viene, hay que escribir este nombre para confirmar.
        type_name: Option<String>,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub struct Confirmation {
    pub token: u64,
    #[serde(default)]
    pub typed: String,
}

/// Una sola conexión por sesión: así `BEGIN`, `SET` y las tablas temporales
/// siguen vigentes entre una ejecución y la siguiente.
enum Conn {
    Postgres(sqlx::PgConnection),
    Mysql(sqlx::MySqlConnection),
    Sqlite(sqlx::SqliteConnection),
}

pub struct Session {
    conn: Conn,
    target: Target,
    password: String,
    guard: Guard,
    pending: Option<(u64, String)>,
    next_token: u64,
}

// `raw_sql` usa el protocolo de texto en PostgreSQL y MySQL, y SQLite convierte
// a texto por su cuenta; por eso cualquier tipo se puede leer como `String`.
macro_rules! run {
    ($conn:expr, $sql:expr, $limit:expr) => {{
        let mut out = QueryResult::default();
        let mut stream = sqlx::raw_sql(AssertSqlSafe($sql.to_owned())).fetch_many($conn);
        let mut new_set = true;
        while let Some(item) = stream.try_next().await? {
            match item {
                Either::Left(done) => {
                    out.rows_affected += done.rows_affected();
                    new_set = true;
                }
                Either::Right(row) => {
                    if new_set {
                        out.columns = row.columns().iter().map(|c| c.name().to_owned()).collect();
                        out.rows.clear();
                        out.truncated = false;
                        new_set = false;
                    }
                    // Se sigue leyendo aunque se llegue al tope: abandonar el
                    // stream dejaría sin ejecutar las sentencias siguientes.
                    if out.rows.len() == $limit {
                        out.truncated = true;
                        continue;
                    }
                    let mut cells = Vec::with_capacity(row.len());
                    for i in 0..row.len() {
                        cells.push(match row.try_get_unchecked::<Option<String>, _>(i) {
                            Ok(text) => text,
                            // No es UTF-8 válido: se muestra como binario.
                            Err(_) => row
                                .try_get_unchecked::<Option<Vec<u8>>, _>(i)?
                                .map(|bytes| hex(&bytes)),
                        });
                    }
                    out.rows.push(cells);
                }
            }
        }
        Ok(out)
    }};
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::from("0x"), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

impl Session {
    pub async fn connect(target: &Target, password: &str, guard: Guard) -> Result<Self> {
        let open = Conn::open(target, password, guard.read_only);
        let conn = match target.server() {
            Some(server) => tokio::time::timeout(Duration::from_secs(server.timeout_secs), open)
                .await
                .map_err(|_| Error::Timeout(server.timeout_secs))??,
            None => open.await?,
        };
        Ok(Self {
            conn,
            target: target.clone(),
            password: password.to_owned(),
            guard,
            pending: None,
            next_token: 1,
        })
    }

    pub fn guard(&self) -> Guard {
        self.guard
    }

    /// Única puerta de entrada para el SQL del usuario.
    pub async fn execute(
        &mut self,
        sql: &str,
        confirmation: Option<&Confirmation>,
    ) -> Result<Execution> {
        let risk = policy::classify(sql, self.target.engine());
        if self.guard.read_only && risk != Risk::Read {
            return Err(Error::ReadOnly);
        }
        let needs = risk >= Risk::Destructive || (self.guard.critical && risk != Risk::Read);
        if needs {
            let type_name = (self.guard.critical && risk >= Risk::Destructive)
                .then(|| self.target.database_name());
            // `take`: cada confirmación vale una sola vez y solo para este SQL.
            let pending = self.pending.take();
            match confirmation {
                Some(c)
                    if pending
                        .as_ref()
                        .is_some_and(|(t, s)| *t == c.token && s == sql) =>
                {
                    if type_name.is_some_and(|name| name != c.typed) {
                        return Err(Error::WrongName);
                    }
                }
                _ => {
                    let token = self.next_token;
                    self.next_token += 1;
                    self.pending = Some((token, sql.to_owned()));
                    return Ok(Execution::NeedsConfirmation {
                        token,
                        risk,
                        type_name,
                    });
                }
            }
        }
        Ok(Execution::Done(self.conn.run(sql).await?))
    }

    /// Sale de solo lectura hasta desconectar. El perfil guardado no cambia.
    pub async fn allow_writes(&mut self, typed: &str) -> Result<()> {
        if self.guard.critical && typed != self.target.database_name() {
            return Err(Error::WrongName);
        }
        let guard = Guard {
            read_only: false,
            ..self.guard
        };
        // Conexión nueva: la actual se abrió en solo lectura también en el servidor.
        let fresh = Self::connect(&self.target, &self.password, guard).await?;
        let old = std::mem::replace(self, fresh);
        let _ = old.close().await;
        Ok(())
    }

    /// `None` si no aplica (SQLite es un archivo local).
    pub async fn encrypted(&mut self) -> Result<Option<bool>> {
        Ok(match self.target.engine() {
            Engine::Sqlite => None,
            Engine::Postgres => {
                let r = self
                    .conn
                    .run("SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()")
                    .await?;
                Some(r.rows.first().and_then(|r| r[0].as_deref()) == Some("t"))
            }
            Engine::Mysql => {
                let r = self
                    .conn
                    .run("SHOW SESSION STATUS LIKE 'Ssl_cipher'")
                    .await?;
                Some(
                    r.rows
                        .first()
                        .and_then(|r| r[1].as_deref())
                        .is_some_and(|c| !c.is_empty()),
                )
            }
        })
    }

    pub async fn tables(&mut self) -> Result<Vec<Table>> {
        let sql = match self.target.engine() {
            Engine::Postgres => {
                "SELECT table_schema, table_name FROM information_schema.tables \
                 WHERE table_schema NOT IN ('pg_catalog', 'information_schema') ORDER BY 1, 2"
            }
            Engine::Mysql => {
                "SELECT table_schema, table_name FROM information_schema.tables \
                 WHERE table_schema = DATABASE() ORDER BY 1, 2"
            }
            Engine::Sqlite => {
                "SELECT 'main', name FROM sqlite_master WHERE type IN ('table', 'view') \
                 AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY 2"
            }
        };
        let rows = self.conn.fetch(sql, usize::MAX).await?.rows;
        Ok(rows
            .into_iter()
            .map(|mut r| Table {
                name: r.pop().flatten().unwrap_or_default(),
                schema: r.pop().flatten().unwrap_or_default(),
            })
            .collect())
    }

    pub async fn close(self) -> Result<()> {
        match self.conn {
            Conn::Postgres(c) => c.close().await?,
            Conn::Mysql(c) => c.close().await?,
            Conn::Sqlite(c) => c.close().await?,
        }
        Ok(())
    }

    /// Salta la primera capa. Solo para comprobar que el servidor también rechaza escrituras.
    #[doc(hidden)]
    pub async fn execute_without_policy(&mut self, sql: &str) -> Result<QueryResult> {
        self.conn.run(sql).await
    }
}

impl Conn {
    async fn open(target: &Target, password: &str, read_only: bool) -> Result<Self> {
        Ok(match target {
            Target::Postgres(s) => {
                let mut options = PgConnectOptions::new()
                    .host(&s.host)
                    .port(s.port)
                    .username(&s.user)
                    .password(password)
                    .database(&s.database)
                    .application_name("Balam")
                    .ssl_mode(match s.tls.mode {
                        TlsMode::Disabled => PgSslMode::Disable,
                        TlsMode::Preferred => PgSslMode::Prefer,
                        TlsMode::Required => PgSslMode::Require,
                        TlsMode::VerifyCa => PgSslMode::VerifyCa,
                        TlsMode::VerifyFull => PgSslMode::VerifyFull,
                    });
                if let Some(ca) = file(&s.tls.ca) {
                    options = options.ssl_root_cert(ca);
                }
                if let Some((cert, key)) = client_identity(s)? {
                    options = options.ssl_client_cert(cert).ssl_client_key(key);
                }
                if read_only {
                    options = options.options([("default_transaction_read_only", "on")]);
                }
                Self::Postgres(options.connect().await?)
            }
            Target::Mysql(s) => {
                let mut options = MySqlConnectOptions::new()
                    .host(&s.host)
                    .port(s.port)
                    .username(&s.user)
                    .password(password)
                    .database(&s.database)
                    .ssl_mode(match s.tls.mode {
                        TlsMode::Disabled => MySqlSslMode::Disabled,
                        TlsMode::Preferred => MySqlSslMode::Preferred,
                        TlsMode::Required => MySqlSslMode::Required,
                        TlsMode::VerifyCa => MySqlSslMode::VerifyCa,
                        TlsMode::VerifyFull => MySqlSslMode::VerifyIdentity,
                    });
                if let Some(ca) = file(&s.tls.ca) {
                    options = options.ssl_ca(ca);
                }
                if let Some((cert, key)) = client_identity(s)? {
                    options = options.ssl_client_cert(cert).ssl_client_key(key);
                }
                let mut conn = Self::Mysql(options.connect().await?);
                if read_only {
                    conn.run("SET SESSION TRANSACTION READ ONLY").await?;
                }
                conn
            }
            // No crea el archivo: una ruta mal escrita debe dar error.
            Target::Sqlite { path } => Self::Sqlite(
                SqliteConnectOptions::new()
                    .filename(path)
                    .read_only(read_only)
                    .connect()
                    .await?,
            ),
        })
    }

    async fn run(&mut self, sql: &str) -> Result<QueryResult> {
        self.fetch(sql, MAX_ROWS).await
    }

    async fn fetch(&mut self, sql: &str, limit: usize) -> Result<QueryResult> {
        match self {
            Self::Postgres(c) => run!(c, sql, limit),
            Self::Mysql(c) => run!(c, sql, limit),
            Self::Sqlite(c) => run!(c, sql, limit),
        }
    }
}

fn file(path: &Option<String>) -> Option<&str> {
    path.as_deref().filter(|p| !p.trim().is_empty())
}

fn client_identity(s: &Server) -> Result<Option<(&str, &str)>> {
    match (file(&s.tls.cert), file(&s.tls.key)) {
        (Some(cert), Some(key)) => Ok(Some((cert, key))),
        (None, None) => Ok(None),
        _ => Err(Error::Other(
            "El certificado de cliente y su llave van juntos.".into(),
        )),
    }
}
