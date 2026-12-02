//! Conexión física: abre, ejecuta y cancela. Sin reglas de seguridad; esas están en `session`.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use sqlx::{
    AssertSqlSafe, Column, ConnectOptions, Connection, Either, Row, TypeInfo,
    mysql::{MySqlConnectOptions, MySqlSslMode},
    postgres::{PgConnectOptions, PgSslMode},
    sqlite::SqliteConnectOptions,
};

use crate::{Error, Result, Server, Target, TlsMode};

/// Máximo de filas que se devuelven a la interfaz por ejecución.
pub const MAX_ROWS: usize = 1000;

/// Filas del último conjunto de resultados. `None` representa `NULL`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct QueryResult {
    pub columns: Vec<String>,
    /// Tipo de cada columna según el servidor.
    #[serde(default)]
    pub kinds: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub rows_affected: u64,
    pub truncated: bool,
}

pub(crate) enum Conn {
    Postgres(sqlx::PgConnection),
    Mysql(sqlx::MySqlConnection),
    Sqlite(sqlx::SqliteConnection),
}

// `raw_sql` usa el protocolo de texto en PostgreSQL y MySQL, y SQLite convierte
// a texto por su cuenta; por eso cualquier tipo se puede leer como `String`.
macro_rules! cell {
    ($row:expr, $i:expr) => {
        match $row.try_get_unchecked::<Option<String>, _>($i) {
            Ok(text) => text,
            // No es UTF-8 válido: se muestra como binario.
            Err(_) => $row
                .try_get_unchecked::<Option<Vec<u8>>, _>($i)?
                .map(|bytes| crate::conn::hex(&bytes)),
        }
    };
}
pub(crate) use cell;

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
                        out.kinds = row
                            .columns()
                            .iter()
                            .map(|c| c.type_info().name().to_owned())
                            .collect();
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
                        cells.push(cell!(row, i));
                    }
                    out.rows.push(cells);
                }
            }
        }
        Ok(out)
    }};
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::from("0x"), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

impl Conn {
    /// Abre con el límite de tiempo del perfil.
    pub(crate) async fn connect(target: &Target, password: &str, read_only: bool) -> Result<Self> {
        let open = Self::open(target, password, read_only);
        match target.server() {
            Some(s) => tokio::time::timeout(Duration::from_secs(s.timeout_secs), open)
                .await
                .map_err(|_| Error::Timeout(s.timeout_secs))?,
            None => open.await,
        }
    }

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

    pub(crate) async fn close(self) -> Result<()> {
        match self {
            Self::Postgres(c) => c.close().await?,
            Self::Mysql(c) => c.close().await?,
            Self::Sqlite(c) => c.close().await?,
        }
        Ok(())
    }

    /// Lo necesario para cancelar desde fuera lo que esta conexión ejecute.
    pub(crate) async fn canceller(&mut self, target: &Target, password: &str) -> Result<Canceller> {
        let how = match self {
            Self::Sqlite(c) => {
                let flag = Arc::new(AtomicBool::new(false));
                let seen = Arc::clone(&flag);
                c.lock_handle()
                    .await?
                    .set_progress_handler(1000, move || !seen.load(Ordering::Relaxed));
                How::Flag(flag)
            }
            Self::Postgres(_) => How::Sql(format!(
                "SELECT pg_cancel_backend({})",
                self.number("SELECT pg_backend_pid()").await?
            )),
            Self::Mysql(_) => How::Sql(format!(
                "KILL QUERY {}",
                self.number("SELECT CONNECTION_ID()").await?
            )),
        };
        Ok(Canceller {
            how,
            target: target.clone(),
            password: password.to_owned(),
            running: AtomicBool::new(false),
        })
    }

    async fn number(&mut self, sql: &str) -> Result<u64> {
        let r = self.run(sql).await?;
        r.rows
            .first()
            .and_then(|r| r[0].as_deref()?.parse().ok())
            .ok_or_else(|| Error::Other("El servidor no identificó la conexión.".into()))
    }

    pub(crate) async fn run(&mut self, sql: &str) -> Result<QueryResult> {
        self.fetch(sql, MAX_ROWS).await
    }

    pub(crate) async fn fetch(&mut self, sql: &str, limit: usize) -> Result<QueryResult> {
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

enum How {
    /// SQL que se manda por otra conexión.
    Sql(String),
    Flag(Arc<AtomicBool>),
}

/// Cancela la consulta en curso de una sesión, sin esperar a que termine.
pub struct Canceller {
    how: How,
    target: Target,
    password: String,
    running: AtomicBool,
}

/// Marca la consulta como en curso; al soltarse, deja de poder cancelarse.
pub(crate) struct Running<'a>(&'a Canceller);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.running.store(false, Ordering::SeqCst);
        if let How::Flag(flag) = &self.0.how {
            flag.store(false, Ordering::SeqCst);
        }
    }
}

impl Canceller {
    pub(crate) fn start(&self) -> Running<'_> {
        self.running.store(true, Ordering::SeqCst);
        Running(self)
    }

    /// `false` si no había nada que cancelar.
    pub async fn cancel(&self) -> Result<bool> {
        if !self.running.load(Ordering::SeqCst) {
            return Ok(false);
        }
        match &self.how {
            How::Flag(flag) => flag.store(true, Ordering::SeqCst),
            How::Sql(sql) => {
                let mut conn = Conn::connect(&self.target, &self.password, false).await?;
                // La consulta pudo terminar mientras se abría la conexión.
                if !self.running.load(Ordering::SeqCst) {
                    return Ok(false);
                }
                conn.run(sql).await?;
                let _ = conn.close().await;
            }
        }
        Ok(true)
    }
}
