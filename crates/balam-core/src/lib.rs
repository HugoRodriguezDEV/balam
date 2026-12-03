//! Núcleo de Balam, independiente de la interfaz.

pub mod auto;
pub mod backup;
pub mod catalog;
pub mod compare;
mod conn;
pub mod copy;
pub mod data;
pub mod ddl;
pub mod edge;
pub mod explain;
pub mod export;
pub mod grid;
pub mod import;
pub mod jobs;
pub mod library;
pub mod mongo_db;
pub mod mongo_policy;
pub mod mongo_text;
pub mod monitor;
mod mssql;
mod place;
pub mod policy;
pub mod profiles;
pub mod redis_db;
pub mod redis_policy;
pub mod schema;
pub mod session;
pub mod sharing;
pub mod ssh;
pub mod supabase;
mod tls;
pub mod users;

use serde::{Deserialize, Serialize};

pub use conn::{Canceller, Link, MAX_ROWS, QueryResult};
pub use place::{Cluster, Kind, Mongo, NoSql, Place};
pub use policy::Risk;
pub use session::{Confirmation, Execution, Guard, Session, Transaction, TxState};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}", describe(.0))]
    Database(#[from] sqlx::Error),
    #[error(
        "No hubo respuesta en {0} segundos. Revisa el servidor, el puerto y, si hace falta, tu VPN."
    )]
    Timeout(u64),
    #[error(
        "Se perdió la conexión. No se sabe si lo último que ejecutaste se aplicó; nada se reintentó. \
         Desconecta y vuelve a conectar, y revisa tu red o tu VPN."
    )]
    Lost,
    #[error("Esta conexión es de solo lectura y la consulta no se reconoce como lectura.")]
    ReadOnly,
    #[error(
        "Consulta cancelada. Con SQL Server eso obliga a reconectar: si había una transacción abierta se revirtió, \
         y se perdieron las tablas temporales y los SET de la sesión."
    )]
    CancelledWithReset,
    #[error("Este perfil no es de una base SQL.")]
    NotSql,
    #[error("El nombre de la base no coincide.")]
    WrongName,
    #[error("{0}")]
    Other(String),
    /// SQL Server eligió esta sesión para romper un bloqueo mutuo (error 1205).
    #[error("{0}")]
    Deadlock(String),
    #[error("No se pudo leer o guardar el archivo: {0}")]
    Io(#[from] std::io::Error),
    #[error("El archivo no tiene el formato esperado: {0}")]
    Format(#[from] serde_json::Error),
}

impl Error {
    /// Código SQLSTATE del servidor, si lo hay.
    pub(crate) fn code(&self) -> Option<String> {
        match self {
            Self::Database(sqlx::Error::Database(e)) => e.code().map(|c| c.into_owned()),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

fn describe(error: &sqlx::Error) -> String {
    match error {
        // Solo el mensaje del servidor: el texto de `sqlx` agrega la línea del código
        // fuente de PostgreSQL, que se confunde con una línea de la consulta.
        sqlx::Error::Database(e) => e.message().to_owned(),
        sqlx::Error::Tls(e) => describe_tls(&e.to_string()),
        sqlx::Error::Io(e) if e.to_string().contains("certificate") => describe_tls(&e.to_string()),
        sqlx::Error::Io(e) => format!(
            "Se perdió o no se pudo abrir la conexión: {e}. Revisa la red o tu VPN. Nada se reintenta automáticamente."
        ),
        other => other.to_string(),
    }
}

fn describe_tls(detail: &str) -> String {
    let reason = if detail.contains("expired") {
        "el certificado del servidor está vencido"
    } else if detail.contains("not valid for name") || detail.contains("NotValidForName") {
        "el certificado pertenece a otro servidor"
    } else if detail.contains("UnknownIssuer") || detail.contains("BadSignature") {
        "el certificado no está firmado por una CA de confianza"
    } else {
        detail
    };
    format!("No se abrió una conexión cifrada y verificada: {reason}.")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Postgres,
    Mysql,
    Mssql,
    Sqlite,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TlsMode {
    Disabled,
    #[default]
    Preferred,
    Required,
    VerifyCa,
    VerifyFull,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tls {
    pub mode: TlsMode,
    pub ca: Option<String>,
    pub cert: Option<String>,
    pub key: Option<String>,
}

/// A dónde conectar. No incluye la contraseña, así que se puede guardar en disco.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "engine", rename_all = "lowercase")]
pub enum Target {
    Postgres(Server),
    Mysql(Server),
    Mssql(Server),
    Sqlite { path: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub database: String,
    #[serde(default)]
    pub tls: Tls,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub ssh: Option<ssh::Ssh>,
}

pub fn default_timeout() -> u64 {
    10
}

impl Target {
    pub fn engine(&self) -> Engine {
        match self {
            Self::Postgres(_) => Engine::Postgres,
            Self::Mysql(_) => Engine::Mysql,
            Self::Mssql(_) => Engine::Mssql,
            Self::Sqlite { .. } => Engine::Sqlite,
        }
    }

    pub fn server(&self) -> Option<&Server> {
        match self {
            Self::Postgres(s) | Self::Mysql(s) | Self::Mssql(s) => Some(s),
            Self::Sqlite { .. } => None,
        }
    }

    /// Lo que hay que escribir para confirmar una acción destructiva.
    pub fn database_name(&self) -> String {
        match self {
            Self::Postgres(s) | Self::Mysql(s) | Self::Mssql(s) => s.database.clone(),
            Self::Sqlite { path } => std::path::Path::new(path)
                .file_name()
                .map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned()),
        }
    }
}
