//! A dónde apunta un perfil. Las sesiones SQL solo aceptan `Target`, así que ninguna función de
//! SQL puede llegar por error a un motor que no lo habla.

use serde::{Deserialize, Serialize};

use crate::{Engine, Error, Result, Server, Target};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "engine", rename_all = "lowercase")]
pub enum NoSql {
    /// `database` es el número de la base.
    Redis(Server),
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
        }
    }

    pub fn server(&self) -> Option<&Server> {
        match self {
            Self::Sql(t) => t.server(),
            Self::NoSql(NoSql::Redis(s)) => Some(s),
        }
    }

    pub fn sql(&self) -> Result<&Target> {
        match self {
            Self::Sql(t) => Ok(t),
            Self::NoSql(_) => Err(Error::NotSql),
        }
    }
}
