//! Explorador: bases, tablas, columnas y rutinas.
//! Usa su propia conexión de solo lectura, para no esperar consultas ni tocar transacciones.

use serde::{Deserialize, Serialize};

use crate::{
    Engine, Error, Result,
    conn::{Conn, Link, QueryResult},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Table {
    pub schema: String,
    pub name: String,
    pub view: bool,
    /// Filas según las estadísticas del servidor: aproximado y gratis. `None` si no las hay.
    pub rows: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Column {
    pub schema: String,
    pub table: String,
    pub name: String,
    pub kind: String,
    pub nullable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoutineKind {
    Function,
    Procedure,
    Trigger,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Routine {
    /// Identificador para pedir la definición: el OID en PostgreSQL, el nombre en los demás.
    pub id: String,
    pub schema: String,
    pub name: String,
    /// Distingue funciones sobrecargadas. En un trigger, la tabla.
    pub signature: String,
    pub kind: RoutineKind,
}

pub struct Catalog {
    conn: Conn,
    engine: Engine,
}

/// Tipo con su longitud, como se escribe en un `CREATE TABLE`. `c` es la columna e `y`, su tipo.
pub(crate) const MSSQL_TYPE: &str = "CASE \
    WHEN y.name IN ('char', 'varchar', 'binary', 'varbinary') \
      THEN y.name + '(' + IIF(c.max_length = -1, 'max', CAST(c.max_length AS varchar(9))) + ')' \
    WHEN y.name IN ('nchar', 'nvarchar') \
      THEN y.name + '(' + IIF(c.max_length = -1, 'max', CAST(c.max_length / 2 AS varchar(9))) + ')' \
    WHEN y.name IN ('decimal', 'numeric') THEN CONCAT(y.name, '(', c.precision, ',', c.scale, ')') \
    WHEN y.name IN ('datetime2', 'datetimeoffset', 'time') THEN CONCAT(y.name, '(', c.scale, ')') \
    ELSE y.name END";

type Rows = Vec<Vec<Option<String>>>;

fn text(row: &mut [Option<String>], i: usize) -> String {
    row[i].take().unwrap_or_default()
}

pub(crate) fn literal(s: &str, engine: Engine) -> String {
    let s = s.replace('\'', "''");
    match engine {
        Engine::Mysql => format!("'{}'", s.replace('\\', "\\\\")),
        Engine::Mssql => format!("N'{s}'"),
        _ => format!("'{s}'"),
    }
}

pub(crate) fn quote(id: &str, engine: Engine) -> String {
    match engine {
        Engine::Mysql => format!("`{}`", id.replace('`', "``")),
        Engine::Mssql => format!("[{}]", id.replace(']', "]]")),
        _ => format!("\"{}\"", id.replace('"', "\"\"")),
    }
}

impl Catalog {
    pub async fn connect(link: &Link) -> Result<Self> {
        Ok(Self {
            conn: Conn::connect(link, true).await?,
            engine: link.target.engine(),
        })
    }

    /// Lo que hay que escribir para confirmar algo destructivo.
    pub fn database(&self) -> String {
        self.conn.link.target.database_name()
    }

    pub(crate) fn engine(&self) -> Engine {
        self.engine
    }

    pub(crate) async fn rows(&mut self, sql: &str) -> Result<Rows> {
        Ok(self.table(sql).await?.rows)
    }

    pub(crate) async fn table(&mut self, sql: &str) -> Result<QueryResult> {
        match self.conn.fetch(sql, usize::MAX).await {
            // El servidor pudo cerrar esta conexión por inactividad. Solo hace lecturas, así que
            // abrir otra y repetir es seguro; la conexión del usuario nunca hace esto.
            Err(Error::Lost) => {
                self.conn = Conn::connect(&self.conn.link, true).await?;
                self.conn.fetch(sql, usize::MAX).await
            }
            other => other,
        }
    }

    pub async fn databases(&mut self) -> Result<Vec<String>> {
        let sql = match self.engine {
            Engine::Postgres => {
                "SELECT datname FROM pg_database WHERE datallowconn AND NOT datistemplate \
                 AND has_database_privilege(datname, 'CONNECT') ORDER BY 1"
            }
            Engine::Mysql => "SELECT schema_name FROM information_schema.schemata ORDER BY 1",
            Engine::Mssql => {
                "SELECT name FROM sys.databases WHERE HAS_DBACCESS(name) = 1 ORDER BY 1"
            }
            Engine::Sqlite => return Ok(Vec::new()),
        };
        Ok(self
            .rows(sql)
            .await?
            .iter_mut()
            .map(|r| text(r, 0))
            .collect())
    }

    pub async fn tables(&mut self) -> Result<Vec<Table>> {
        let sql = match self.engine {
            Engine::Postgres => {
                // `reltuples` es -1 (o 0 antes de la 14) si la tabla nunca se analizó.
                "SELECT n.nspname, c.relname, c.relkind IN ('v', 'm'), \
                 CASE WHEN c.relkind IN ('r', 'm') AND c.reltuples >= 0 THEN c.reltuples::bigint END FROM pg_class c \
                 JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f') AND n.nspname <> 'information_schema' \
                 AND n.nspname !~ '^pg_' ORDER BY 1, 2"
            }
            Engine::Mysql => {
                "SELECT table_schema, table_name, table_type = 'VIEW', IF(table_type = 'VIEW', NULL, table_rows) \
                 FROM information_schema.tables \
                 WHERE table_schema = DATABASE() ORDER BY 1, 2"
            }
            Engine::Mssql => {
                "SELECT SCHEMA_NAME(o.schema_id), o.name, IIF(o.type = 'V', 1, 0), \
                 (SELECT SUM(p.rows) FROM sys.partitions p WHERE p.object_id = o.object_id AND p.index_id IN (0, 1) AND o.type = 'U') \
                 FROM sys.objects o WHERE o.type IN ('U', 'V') AND o.is_ms_shipped = 0 ORDER BY 1, 2"
            }
            Engine::Sqlite => {
                // SQLite no guarda un conteo; contar filas aquí recorrería cada tabla.
                "SELECT 'main', name, type = 'view', NULL FROM sqlite_master WHERE type IN ('table', 'view') \
                 AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY 2"
            }
        };
        let rows = self.rows(sql).await?;
        Ok(rows
            .into_iter()
            .map(|mut r| Table {
                view: matches!(r[2].as_deref(), Some("t" | "1")),
                rows: r[3].as_deref().and_then(|n| n.parse().ok()),
                schema: text(&mut r, 0),
                name: text(&mut r, 1),
            })
            .collect())
    }

    /// Columnas de una tabla, o de todas si es `None` (para autocompletar).
    pub async fn columns(&mut self, table: Option<(&str, &str)>) -> Result<Vec<Column>> {
        let e = self.engine;
        let only = |schema: &str, name: &str| match table {
            Some((s, t)) => format!(
                " AND {schema} = {} AND {name} = {}",
                literal(s, e),
                literal(t, e)
            ),
            None => String::new(),
        };
        let sql = match e {
            Engine::Postgres => format!(
                "SELECT n.nspname, c.relname, a.attname, format_type(a.atttypid, a.atttypmod), NOT a.attnotnull \
                 FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid \
                 JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE a.attnum > 0 AND NOT a.attisdropped AND c.relkind IN ('r', 'p', 'v', 'm', 'f') \
                 AND n.nspname <> 'information_schema' AND n.nspname !~ '^pg_'{} \
                 ORDER BY 1, 2, a.attnum",
                only("n.nspname", "c.relname")
            ),
            Engine::Mysql => format!(
                "SELECT table_schema, table_name, column_name, column_type, is_nullable = 'YES' \
                 FROM information_schema.columns WHERE table_schema = DATABASE(){} \
                 ORDER BY 1, 2, ordinal_position",
                only("table_schema", "table_name")
            ),
            Engine::Mssql => format!(
                "SELECT s.name, o.name, c.name, {MSSQL_TYPE}, c.is_nullable \
                 FROM sys.columns c JOIN sys.objects o ON o.object_id = c.object_id \
                 JOIN sys.schemas s ON s.schema_id = o.schema_id JOIN sys.types y ON y.user_type_id = c.user_type_id \
                 WHERE o.type IN ('U', 'V') AND o.is_ms_shipped = 0{} ORDER BY 1, 2, c.column_id",
                only("s.name", "o.name")
            ),
            Engine::Sqlite => format!(
                "SELECT 'main', m.name, c.name, c.type, c.\"notnull\" = 0 AND c.pk = 0 \
                 FROM sqlite_master m JOIN pragma_table_xinfo(m.name) c \
                 WHERE m.type IN ('table', 'view') AND c.hidden <> 1{} ORDER BY m.name, c.cid",
                only("'main'", "m.name")
            ),
        };
        let rows = self.rows(&sql).await?;
        Ok(rows
            .into_iter()
            .map(|mut r| Column {
                nullable: matches!(r[4].as_deref(), Some("t" | "1")),
                schema: text(&mut r, 0),
                table: text(&mut r, 1),
                name: text(&mut r, 2),
                kind: text(&mut r, 3),
            })
            .collect())
    }

    pub async fn routines(&mut self) -> Result<Vec<Routine>> {
        let sql = match self.engine {
            Engine::Postgres => {
                "SELECT p.oid::text, n.nspname, p.proname, pg_get_function_identity_arguments(p.oid), \
                 CASE p.prokind WHEN 'p' THEN 'p' ELSE 'f' END \
                 FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
                 WHERE n.nspname <> 'information_schema' AND n.nspname !~ '^pg_' AND p.prokind <> 'a' \
                 UNION ALL SELECT t.oid::text, n.nspname, t.tgname, c.relname, 't' FROM pg_trigger t \
                 JOIN pg_class c ON c.oid = t.tgrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE NOT t.tgisinternal ORDER BY 2, 3, 4"
            }
            Engine::Mysql => {
                "SELECT r.routine_name, r.routine_schema, r.routine_name, \
                 COALESCE((SELECT GROUP_CONCAT(CONCAT(p.parameter_name, ' ', p.dtd_identifier) \
                   ORDER BY p.ordinal_position SEPARATOR ', ') FROM information_schema.parameters p \
                   WHERE p.specific_schema = r.routine_schema AND p.specific_name = r.specific_name \
                   AND p.routine_type = r.routine_type AND p.ordinal_position > 0), ''), \
                 LOWER(LEFT(r.routine_type, 1)) \
                 FROM information_schema.routines r WHERE r.routine_schema = DATABASE() \
                 UNION ALL SELECT trigger_name, trigger_schema, trigger_name, event_object_table, 't' \
                 FROM information_schema.triggers WHERE trigger_schema = DATABASE() ORDER BY 2, 3, 4"
            }
            Engine::Mssql => {
                "SELECT o.object_id, SCHEMA_NAME(o.schema_id), o.name, \
                 COALESCE(IIF(o.type = 'TR', OBJECT_NAME(o.parent_object_id), \
                   STUFF((SELECT ', ' + p.name + ' ' + TYPE_NAME(p.user_type_id) FROM sys.parameters p \
                     WHERE p.object_id = o.object_id AND p.parameter_id > 0 ORDER BY p.parameter_id FOR XML PATH('')), 1, 2, '')), ''), \
                 CASE o.type WHEN 'P' THEN 'p' WHEN 'TR' THEN 't' ELSE 'f' END \
                 FROM sys.objects o WHERE o.type IN ('P', 'FN', 'IF', 'TF', 'TR') AND o.is_ms_shipped = 0 ORDER BY 2, 3"
            }
            Engine::Sqlite => {
                "SELECT name, 'main', name, tbl_name, 't' FROM sqlite_master WHERE type = 'trigger' ORDER BY 3"
            }
        };
        let rows = self.rows(sql).await?;
        Ok(rows
            .into_iter()
            .map(|mut r| Routine {
                kind: match r[4].as_deref() {
                    Some("p") => RoutineKind::Procedure,
                    Some("t") => RoutineKind::Trigger,
                    _ => RoutineKind::Function,
                },
                id: text(&mut r, 0),
                schema: text(&mut r, 1),
                name: text(&mut r, 2),
                signature: text(&mut r, 3),
            })
            .collect())
    }

    pub async fn definition(&mut self, kind: RoutineKind, id: &str) -> Result<String> {
        let e = self.engine;
        let (sql, column) = match (e, kind) {
            (Engine::Postgres, _) => {
                let oid: u32 = id
                    .parse()
                    .map_err(|_| Error::Other("Identificador inválido.".into()))?;
                let f = match kind {
                    RoutineKind::Trigger => "pg_get_triggerdef",
                    _ => "pg_get_functiondef",
                };
                (format!("SELECT {f}({oid})"), 0)
            }
            (Engine::Mysql, RoutineKind::Function) => {
                (format!("SHOW CREATE FUNCTION {}", quote(id, e)), 2)
            }
            (Engine::Mysql, RoutineKind::Procedure) => {
                (format!("SHOW CREATE PROCEDURE {}", quote(id, e)), 2)
            }
            (Engine::Mysql, RoutineKind::Trigger) => {
                (format!("SHOW CREATE TRIGGER {}", quote(id, e)), 2)
            }
            (Engine::Mssql, _) => {
                let oid: i32 = id
                    .parse()
                    .map_err(|_| Error::Other("Identificador inválido.".into()))?;
                (format!("SELECT OBJECT_DEFINITION({oid})"), 0)
            }
            (Engine::Sqlite, _) => (
                format!(
                    "SELECT sql FROM sqlite_master WHERE type = 'trigger' AND name = {}",
                    literal(id, e)
                ),
                0,
            ),
        };
        self.rows(&sql)
            .await?
            .first_mut()
            .and_then(|r| r[column].take())
            .ok_or_else(|| {
                Error::Other("No existe o tu usuario no puede ver su definición.".into())
            })
    }

    pub async fn close(self) -> Result<()> {
        self.conn.close().await
    }
}
