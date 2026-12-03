//! A dónde apunta un perfil. Las sesiones SQL solo aceptan `Target`, así que ninguna función de
//! SQL puede llegar por error a un motor que no lo habla.

use serde::{Deserialize, Serialize};

use crate::{Engine, Error, Result, Server, Target};

/// Lo que MongoDB necesita además del servidor.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cluster {
    /// `host` es un nombre DNS con registros SRV, como en `mongodb+srv://`.
    pub srv: bool,
    /// Otros nodos del conjunto de réplicas, como `servidor:puerto`.
    pub others: Vec<String>,
    /// Vacío: la base del perfil o, sin ella, `admin`.
    pub auth_source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mongo {
    #[serde(flatten)]
    pub server: Server,
    #[serde(default)]
    pub cluster: Cluster,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "engine", rename_all = "lowercase")]
pub enum NoSql {
    /// `database` es el número de la base.
    Redis(Server),
    /// `database` puede ir vacía: se elige al explorar.
    Mongo(Mongo),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Place {
    Sql(Target),
    NoSql(NoSql),
}

/// El motor, para mostrarlo y guardarlo. Se escribe igual que `Engine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Postgres,
    Mysql,
    Mssql,
    Sqlite,
    Mongo,
    Redis,
}

impl From<Target> for Place {
    fn from(target: Target) -> Self {
        Self::Sql(target)
    }
}

impl Place {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Sql(t) => match t.engine() {
                Engine::Postgres => Kind::Postgres,
                Engine::Mysql => Kind::Mysql,
                Engine::Mssql => Kind::Mssql,
                Engine::Sqlite => Kind::Sqlite,
            },
            Self::NoSql(NoSql::Redis(_)) => Kind::Redis,
            Self::NoSql(NoSql::Mongo(_)) => Kind::Mongo,
        }
    }

    pub fn server(&self) -> Option<&Server> {
        match self {
            Self::Sql(t) => t.server(),
            Self::NoSql(NoSql::Redis(s)) => Some(s),
            Self::NoSql(NoSql::Mongo(m)) => Some(&m.server),
        }
    }

    pub fn cluster(&self) -> Option<&Cluster> {
        match self {
            Self::NoSql(NoSql::Mongo(m)) => Some(&m.cluster),
            _ => None,
        }
    }

    pub fn sql(&self) -> Result<&Target> {
        match self {
            Self::Sql(t) => Ok(t),
            Self::NoSql(_) => Err(Error::NotSql),
        }
    }
}
