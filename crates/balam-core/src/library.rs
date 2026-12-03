//! Historial y favoritos, en un SQLite local que solo el usuario puede leer.
//! Nunca se guardan filas ni sentencias que fijan contraseñas.

use std::{fs, path::Path, str::FromStr};

use serde::{Deserialize, Serialize};
use sqlx::{
    ConnectOptions, Row,
    sqlite::{SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqliteRow},
};

use crate::{Engine, Kind, Result, Risk, policy, profiles::Environment};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Ok,
    Error,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub id: i64,
    pub sql: String,
    pub profile: String,
    pub environment: String,
    /// Segundos desde 1970, en UTC.
    pub at: i64,
    pub ms: i64,
    pub outcome: String,
}

pub struct NewEntry<'a> {
    pub sql: &'a str,
    pub kind: Kind,
    pub profile_id: &'a str,
    pub profile: &'a str,
    pub environment: Environment,
    pub ms: i64,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Favorite {
    /// 0 al crear.
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub folder: String,
    pub sql: String,
    /// `None`: sirve para todos los perfiles.
    pub profile_id: Option<String>,
}

pub struct Library {
    conn: SqliteConnection,
}

const DEFAULT_DAYS: i64 = 90;

/// Escrituras que mencionan una contraseña, como `CREATE USER … PASSWORD`.
fn sets_secret(sql: &str, kind: Kind) -> bool {
    let engine = match kind {
        Kind::Redis => return crate::redis_policy::sets_secret(sql),
        Kind::Mongo => return crate::mongo_policy::sets_secret(sql),
        Kind::Postgres => Engine::Postgres,
        Kind::Mysql => Engine::Mysql,
        Kind::Mssql => Engine::Mssql,
        Kind::Sqlite => Engine::Sqlite,
    };
    let lower = sql.to_lowercase();
    ["password", "identified", "secret", "passwd"]
        .iter()
        .any(|w| lower.contains(w))
        && policy::classify(sql, engine) != Risk::Read
}

fn name(value: impl Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

impl Library {
    pub async fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        // Se crea vacío y con permisos antes de que SQLite escriba; sus archivos auxiliares los heredan.
        let mut options = fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(path)?;
        let mut conn = SqliteConnectOptions::from_str("sqlite://")?
            .filename(path)
            .journal_mode(SqliteJournalMode::Delete)
            // Lo borrado se sobrescribe, no solo se marca como libre.
            .pragma("secure_delete", "ON")
            .connect()
            .await?;
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS history (id INTEGER PRIMARY KEY, sql TEXT NOT NULL, profile_id TEXT NOT NULL, \
               profile TEXT NOT NULL, environment TEXT NOT NULL, at INTEGER NOT NULL, ms INTEGER NOT NULL, outcome TEXT NOT NULL); \
             CREATE INDEX IF NOT EXISTS history_env ON history (environment, at); \
             CREATE TABLE IF NOT EXISTS favorites (id INTEGER PRIMARY KEY, name TEXT NOT NULL, folder TEXT NOT NULL, \
               sql TEXT NOT NULL, profile_id TEXT); \
             CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value INTEGER NOT NULL)",
        )
        .execute(&mut conn)
        .await?;
        let mut library = Self { conn };
        library.expire().await?;
        Ok(library)
    }

    pub async fn days(&mut self) -> Result<i64> {
        let days = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'days'")
            .fetch_optional(&mut self.conn)
            .await?;
        Ok(days.unwrap_or(DEFAULT_DAYS))
    }

    /// Días que se conserva el historial. Aplica de inmediato.
    pub async fn set_days(&mut self, days: i64) -> Result<()> {
        sqlx::query("INSERT INTO settings VALUES ('days', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
            .bind(days.clamp(1, 3650))
            .execute(&mut self.conn)
            .await?;
        self.expire().await
    }

    async fn expire(&mut self) -> Result<()> {
        let days = self.days().await?;
        sqlx::query("DELETE FROM history WHERE at < unixepoch() - ? * 86400")
            .bind(days)
            .execute(&mut self.conn)
            .await?;
        Ok(())
    }

    /// Devuelve `false` si no se guardó por contener una contraseña.
    pub async fn record(&mut self, e: NewEntry<'_>) -> Result<bool> {
        if sets_secret(e.sql, e.kind) {
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO history (sql, profile_id, profile, environment, at, ms, outcome) \
             VALUES (?, ?, ?, ?, unixepoch(), ?, ?)",
        )
        .bind(e.sql)
        .bind(e.profile_id)
        .bind(e.profile)
        .bind(name(e.environment))
        .bind(e.ms)
        .bind(name(e.outcome))
        .execute(&mut self.conn)
        .await?;
        Ok(true)
    }

    /// `environment: None` muestra todos.
    pub async fn history(
        &mut self,
        environment: Option<Environment>,
        search: &str,
    ) -> Result<Vec<Entry>> {
        let rows = sqlx::query(
            "SELECT id, sql, profile, environment, at, ms, outcome FROM history \
             WHERE (?1 IS NULL OR environment = ?1) AND (?2 = '' OR instr(lower(sql), lower(?2)) > 0) \
             ORDER BY id DESC LIMIT 500",
        )
        .bind(environment.map(name))
        .bind(search)
        .fetch_all(&mut self.conn)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(Entry {
                    id: r.try_get(0)?,
                    sql: r.try_get(1)?,
                    profile: r.try_get(2)?,
                    environment: r.try_get(3)?,
                    at: r.try_get(4)?,
                    ms: r.try_get(5)?,
                    outcome: r.try_get(6)?,
                })
            })
            .collect()
    }

    /// Borra una entrada, o todas las de un entorno, o todo.
    pub async fn forget(
        &mut self,
        id: Option<i64>,
        environment: Option<Environment>,
    ) -> Result<()> {
        sqlx::query("DELETE FROM history WHERE (?1 IS NULL OR id = ?1) AND (?2 IS NULL OR environment = ?2)")
            .bind(id)
            .bind(environment.map(name))
            .execute(&mut self.conn)
            .await?;
        Ok(())
    }

    /// Favoritos generales y los del perfil.
    pub async fn favorites(&mut self, profile_id: &str) -> Result<Vec<Favorite>> {
        let rows = sqlx::query(
            "SELECT id, name, folder, sql, profile_id FROM favorites \
             WHERE profile_id IS NULL OR profile_id = ? ORDER BY folder, name",
        )
        .bind(profile_id)
        .fetch_all(&mut self.conn)
        .await?;
        rows.iter().map(favorite).collect()
    }

    pub async fn save_favorite(&mut self, f: &Favorite) -> Result<()> {
        sqlx::query(
            "INSERT INTO favorites (id, name, folder, sql, profile_id) VALUES (NULLIF(?, 0), ?, ?, ?, ?) \
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, folder = excluded.folder, \
             sql = excluded.sql, profile_id = excluded.profile_id",
        )
        .bind(f.id)
        .bind(&f.name)
        .bind(&f.folder)
        .bind(&f.sql)
        .bind(&f.profile_id)
        .execute(&mut self.conn)
        .await?;
        Ok(())
    }

    pub async fn delete_favorite(&mut self, id: i64) -> Result<()> {
        sqlx::query("DELETE FROM favorites WHERE id = ?")
            .bind(id)
            .execute(&mut self.conn)
            .await?;
        Ok(())
    }

    /// Al eliminar un perfil se van también su historial y sus favoritos.
    pub async fn forget_profile(&mut self, profile_id: &str) -> Result<()> {
        for sql in [
            "DELETE FROM history WHERE profile_id = ?",
            "DELETE FROM favorites WHERE profile_id = ?",
        ] {
            sqlx::query(sql)
                .bind(profile_id)
                .execute(&mut self.conn)
                .await?;
        }
        Ok(())
    }
}

fn favorite(r: &SqliteRow) -> Result<Favorite> {
    Ok(Favorite {
        id: r.try_get(0)?,
        name: r.try_get(1)?,
        folder: r.try_get(2)?,
        sql: r.try_get(3)?,
        profile_id: r.try_get(4)?,
    })
}
