//! Núcleo de Balam, independiente de la interfaz.

use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use sqlx::{
    AssertSqlSafe, Column, ConnectOptions, Connection, Either, Row, mysql::MySqlConnectOptions,
    postgres::PgConnectOptions, sqlite::SqliteConnectOptions,
};

/// Máximo de filas que se devuelven a la interfaz por ejecución.
pub const MAX_ROWS: usize = 1000;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}", describe(.0))]
    Database(#[from] sqlx::Error),
}

/// Solo el mensaje del servidor: el texto de `sqlx` agrega la línea del código
/// fuente de PostgreSQL, que se confunde con una línea de la consulta.
fn describe(error: &sqlx::Error) -> String {
    match error {
        sqlx::Error::Database(e) => e.message().to_owned(),
        other => other.to_string(),
    }
}

pub type Result<T> = std::result::Result<T, Error>;

// Sin `Debug`, para que la contraseña no acabe en un log.
#[derive(Clone, Deserialize)]
#[serde(tag = "engine", rename_all = "lowercase")]
pub enum ConnectionConfig {
    Postgres(ServerConfig),
    Mysql(ServerConfig),
    Sqlite { path: String },
}

#[derive(Clone, Deserialize)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub database: String,
}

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

/// Una sola conexión por sesión: así `BEGIN`, `SET` y las tablas temporales
/// siguen vigentes entre una ejecución y la siguiente.
pub enum Session {
    Postgres(sqlx::PgConnection),
    Mysql(sqlx::MySqlConnection),
    Sqlite(sqlx::SqliteConnection),
}

// `raw_sql` usa el protocolo de texto en PostgreSQL y MySQL, y SQLite convierte
// a texto por su cuenta; por eso cualquier tipo se puede leer como `String`.
macro_rules! run {
    ($conn:expr, $sql:expr) => {{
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
                    if out.rows.len() == MAX_ROWS {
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
    pub async fn connect(config: &ConnectionConfig) -> Result<Self> {
        Ok(match config {
            ConnectionConfig::Postgres(c) => Self::Postgres(
                PgConnectOptions::new()
                    .host(&c.host)
                    .port(c.port)
                    .username(&c.user)
                    .password(&c.password)
                    .database(&c.database)
                    .connect()
                    .await?,
            ),
            ConnectionConfig::Mysql(c) => Self::Mysql(
                MySqlConnectOptions::new()
                    .host(&c.host)
                    .port(c.port)
                    .username(&c.user)
                    .password(&c.password)
                    .database(&c.database)
                    .connect()
                    .await?,
            ),
            // No crea el archivo: una ruta mal escrita debe dar error.
            ConnectionConfig::Sqlite { path } => {
                Self::Sqlite(SqliteConnectOptions::new().filename(path).connect().await?)
            }
        })
    }

    /// Ejecuta una o varias sentencias y devuelve el último conjunto de filas.
    pub async fn execute(&mut self, sql: &str) -> Result<QueryResult> {
        match self {
            Self::Postgres(c) => run!(c, sql),
            Self::Mysql(c) => run!(c, sql),
            Self::Sqlite(c) => run!(c, sql),
        }
    }

    pub async fn tables(&mut self) -> Result<Vec<Table>> {
        let sql = match self {
            Self::Postgres(_) => {
                "SELECT table_schema, table_name FROM information_schema.tables \
                 WHERE table_schema NOT IN ('pg_catalog', 'information_schema') ORDER BY 1, 2"
            }
            Self::Mysql(_) => {
                "SELECT table_schema, table_name FROM information_schema.tables \
                 WHERE table_schema = DATABASE() ORDER BY 1, 2"
            }
            Self::Sqlite(_) => {
                "SELECT 'main', name FROM sqlite_master WHERE type IN ('table', 'view') \
                 AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY 2"
            }
        };
        let mut tables = Vec::new();
        macro_rules! collect {
            ($conn:expr) => {{
                let mut rows = sqlx::raw_sql(sql).fetch($conn);
                while let Some(row) = rows.try_next().await? {
                    tables.push(Table {
                        schema: row.try_get_unchecked(0)?,
                        name: row.try_get_unchecked(1)?,
                    });
                }
            }};
        }
        match self {
            Self::Postgres(c) => collect!(c),
            Self::Mysql(c) => collect!(c),
            Self::Sqlite(c) => collect!(c),
        }
        Ok(tables)
    }

    pub async fn close(self) -> Result<()> {
        match self {
            Self::Postgres(c) => c.close().await?,
            Self::Mysql(c) => c.close().await?,
            Self::Sqlite(c) => c.close().await?,
        }
        Ok(())
    }
}
