//! Cuadrícula: páginas de una tabla, filtros, orden y edición.
//! Los valores viajan siempre como parámetros; los nombres, entre comillas del motor.

use std::collections::BTreeMap;

use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use sqlx::{AssertSqlSafe, Row};

use crate::{
    Confirmation, Engine, Error, Execution, Result, Risk, Session, TxState,
    catalog::{MSSQL_TYPE, literal, quote},
    conn::{Conn, Raw, watched},
    mssql::Item,
    session::begin,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableRef {
    pub schema: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Op {
    Equals,
    NotEquals,
    Contains,
    /// El patrón tal como se escribe: `%` y `_` son comodines.
    Like,
    NotLike,
    Greater,
    GreaterOrEquals,
    Less,
    LessOrEquals,
    /// Varios valores separados por coma, punto y coma o salto de línea.
    In,
    Null,
    NotNull,
}

/// Columna a la que apunta una llave foránea de una sola columna.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reference {
    pub schema: String,
    pub table: String,
    pub column: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Filter {
    pub column: String,
    pub op: Op,
    #[serde(default)]
    pub value: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Sort {
    pub column: String,
    #[serde(default)]
    pub desc: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PageRequest {
    pub table: TableRef,
    #[serde(default)]
    pub filters: Vec<Filter>,
    #[serde(default)]
    pub sort: Vec<Sort>,
    pub limit: u32,
    pub offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GridColumn {
    pub name: String,
    pub kind: String,
    pub nullable: bool,
    pub key: bool,
    /// Los tipos binarios y las columnas calculadas no se editan como texto.
    pub editable: bool,
    /// Solo en `page`: a qué fila de otra tabla apunta su valor.
    pub references: Option<Reference>,
    #[serde(skip)]
    pub(crate) binary: bool,
    /// Tipo sin longitud: convertir a `varchar(3)` recortaría el texto sin avisar.
    #[serde(skip)]
    pub(crate) cast: String,
}

/// `null`, texto o `{ "binary": "0x…" }`: los tres se distinguen en la interfaz.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Cell {
    Null,
    Text(String),
    Binary { binary: String },
}

impl Cell {
    fn text(&self) -> Result<Option<String>> {
        match self {
            Self::Null => Ok(None),
            Self::Text(t) => Ok(Some(t.clone())),
            Self::Binary { .. } => Err(Error::Other("Un valor binario no se puede editar.".into())),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Page {
    pub columns: Vec<GridColumn>,
    pub rows: Vec<Vec<Cell>>,
    pub more: bool,
    /// Por qué no se puede editar, si no se puede.
    pub read_only_reason: Option<String>,
}

const SQLITE_BLOB: &str = "\u{1}blob";

type Values = BTreeMap<String, Cell>;

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Edit {
    Insert {
        values: Values,
    },
    /// `old` es la fila completa como se leyó: sirve de llave y para detectar cambios ajenos.
    Update {
        old: Values,
        new: Values,
    },
    Delete {
        old: Values,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum Applied {
    Done,
    /// Alguien cambió la fila `index`. `current` es como está ahora, o nada si la borraron.
    Conflict {
        index: usize,
        current: Option<Vec<Cell>>,
    },
    #[serde(untagged)]
    Question(Execution),
}

macro_rules! bound {
    ($s:expr) => {{
        let mut q = sqlx::query(AssertSqlSafe($s.sql.clone())).persistent(false);
        for p in &$s.params {
            q = q.bind(p.clone());
        }
        q
    }};
}

/// Una sentencia con sus parámetros.
pub(crate) struct Stmt {
    sql: String,
    params: Vec<Option<String>>,
    engine: Engine,
}

impl Stmt {
    /// Recorre las filas sin juntarlas. Todas las columnas deben llegar como texto.
    pub(crate) async fn each(
        &self,
        conn: &mut Conn,
        mut f: impl FnMut(Vec<Option<String>>) -> Result<()>,
    ) -> Result<()> {
        macro_rules! each {
            ($c:expr) => {{
                let mut stream = bound!(self).fetch($c);
                let mut seen = 0u32;
                while let Some(row) = stream.try_next().await? {
                    let mut cells = Vec::with_capacity(row.len());
                    for i in 0..row.len() {
                        let text = row.try_get_unchecked::<Option<String>, _>(i)?;
                        cells.push(text.map(|t| match t.strip_prefix(SQLITE_BLOB) {
                            Some(hex) if self.engine == Engine::Sqlite => hex.to_owned(),
                            _ => t,
                        }));
                    }
                    f(cells)?;
                    // Deja que quien copia frene la lectura.
                    seen += 1;
                    if seen.is_multiple_of(500) {
                        tokio::task::yield_now().await;
                    }
                }
            }};
        }
        watched!(conn, raw => {
            match raw {
                Raw::Postgres(c) => each!(c),
                Raw::Mysql(c) => each!(c),
                Raw::Sqlite(c) => each!(c),
                Raw::Mssql(c) => {
                    c.each(&self.sql, &self.params, |item| match item {
                        Item::Row(cells) => f(cells),
                        Item::Columns { .. } => Ok(()),
                    })
                    .await?
                }
            }
            Ok(())
        })
    }

    fn new(engine: Engine) -> Self {
        Self {
            sql: String::new(),
            params: Vec::new(),
            engine,
        }
    }

    pub(crate) fn plain(sql: String, engine: Engine) -> Self {
        Self {
            sql,
            ..Self::new(engine)
        }
    }

    pub(crate) fn bound(sql: &str, params: &[&str], engine: Engine) -> Self {
        Self {
            params: params.iter().map(|p| Some((*p).to_owned())).collect(),
            ..Self::plain(sql.to_owned(), engine)
        }
    }

    fn push(&mut self, sql: &str) -> &mut Self {
        self.sql.push_str(sql);
        self
    }

    /// Agrega un parámetro convertido al tipo de la columna.
    fn value(&mut self, v: Option<String>, kind: &str) -> &mut Self {
        self.params.push(v);
        if self.engine == Engine::Postgres {
            // El doble cast hace que el parámetro viaje como texto y el servidor lo convierta.
            let n = self.params.len();
            self.sql.push_str(&format!("${n}::text::{kind}"));
        } else if self.engine == Engine::Mssql {
            let n = self.params.len();
            let style = mssql_style(kind);
            self.sql.push_str(&format!("CONVERT({kind}, @P{n}{style})"));
        } else {
            self.sql.push('?');
        }
        self
    }

    /// Inserción de varias filas. Los binarios llegan en hexadecimal, como se exportan.
    pub(crate) fn insert(
        t: &TableRef,
        columns: &[&GridColumn],
        rows: &[Vec<Option<String>>],
        e: Engine,
        identity: bool,
    ) -> Self {
        let mut s = Self::new(e);
        let names: Vec<_> = columns.iter().map(|c| quote(&c.name, e)).collect();
        let overriding = match e {
            Engine::Postgres if identity => " OVERRIDING SYSTEM VALUE",
            _ => "",
        };
        s.push(&format!(
            "INSERT INTO {} ({}){overriding} VALUES ",
            table_name(t, e),
            names.join(", ")
        ));
        for (i, row) in rows.iter().enumerate() {
            s.push(if i > 0 { ", (" } else { "(" });
            for (j, (c, v)) in columns.iter().zip(row).enumerate() {
                if j > 0 {
                    s.push(", ");
                }
                // `UNHEX` devuelve NULL si no es hexadecimal: eso perdería el dato en silencio.
                let hex = v
                    .as_ref()
                    .and_then(|v| v.strip_prefix("0x"))
                    .filter(|h| h.len() % 2 == 0 && h.bytes().all(|b| b.is_ascii_hexdigit()));
                let blob =
                    c.binary || e == Engine::Sqlite && c.kind.to_uppercase().contains("BLOB");
                match (e, hex) {
                    (Engine::Mysql | Engine::Sqlite, Some(hex)) if blob => {
                        s.params.push(Some(hex.to_owned()));
                        s.push("UNHEX(?)");
                    }
                    (Engine::Mssql, _) if c.binary => {
                        s.params.push(v.clone());
                        let n = s.params.len();
                        s.push(&format!("CONVERT(varbinary(max), @P{n}, 1)"));
                    }
                    _ => {
                        s.value(v.clone(), &c.cast);
                    }
                }
            }
            s.push(")");
        }
        s
    }

    /// En SQL Server un valor que no se puede convertir revierte la transacción entera.
    /// Por eso se buscan antes: devuelve la posición (fila × columnas + columna) de cada uno.
    pub(crate) fn unconvertible(
        columns: &[&GridColumn],
        rows: &[Vec<Option<String>>],
    ) -> Option<Self> {
        let mut s = Self::new(Engine::Mssql);
        for (i, row) in rows.iter().enumerate() {
            for (j, (c, v)) in columns.iter().zip(row).enumerate() {
                if v.is_none() || !c.binary && c.cast.ends_with("varchar(max)") {
                    continue;
                }
                s.push(if s.params.is_empty() {
                    "SELECT n FROM (VALUES "
                } else {
                    ", "
                });
                s.params.push(v.clone());
                let (kind, style) = match c.binary {
                    true => ("varbinary(max)", ", 1"),
                    false => (c.cast.as_str(), mssql_style(&c.cast)),
                };
                s.push(&format!(
                    "({}, IIF(TRY_CONVERT({kind}, @P{}{style}) IS NULL, 1, 0))",
                    i * columns.len() + j,
                    s.params.len()
                ));
            }
        }
        if s.params.is_empty() {
            return None;
        }
        s.push(") v(n, mal) WHERE mal = 1");
        Some(s)
    }

    /// Como `value`, pero para comparar contra el texto de la columna.
    fn text(&mut self, v: Option<String>) -> &mut Self {
        self.value(
            v,
            match self.engine {
                Engine::Mssql => "nvarchar(max)",
                _ => "text",
            },
        )
    }

    /// SQL legible con los valores puestos, solo para mostrarlo.
    fn preview(&self) -> String {
        let mut out = String::new();
        let mut params = self.params.iter();
        let mut rest = self.sql.as_str();
        let mut quoted: Option<char> = None;
        while let Some(c) = rest.chars().next() {
            let mut used = c.len_utf8();
            match quoted {
                // `]]` es un corchete dentro del nombre, no el final.
                Some(']') if rest.starts_with("]]") => used = 2,
                Some(q) if c == q => quoted = None,
                Some(_) => {}
                None if matches!(c, '"' | '`' | '\'') => quoted = Some(c),
                None if c == '[' && self.engine == Engine::Mssql => quoted = Some(']'),
                None if self.engine == Engine::Mssql && rest.starts_with("@P") => {
                    let digits = rest[2..].chars().take_while(char::is_ascii_digit).count();
                    match params.next() {
                        Some(Some(v)) => out.push_str(&literal(v, self.engine)),
                        _ => out.push_str("NULL"),
                    }
                    rest = &rest[2 + digits..];
                    continue;
                }
                None if c == '?' && self.engine != Engine::Postgres || c == '$' => {
                    let digits = rest[1..].chars().take_while(char::is_ascii_digit).count();
                    used += digits;
                    match params.next() {
                        Some(Some(v)) => out.push_str(&literal(v, self.engine)),
                        _ => out.push_str("NULL"),
                    }
                    rest = &rest[used..];
                    rest = rest.strip_prefix("::text").unwrap_or(rest);
                    continue;
                }
                None => {}
            }
            out.push_str(&rest[..used]);
            rest = &rest[used..];
        }
        out
    }
}

pub(crate) fn table_name(t: &TableRef, e: Engine) -> String {
    format!("{}.{}", quote(&t.schema, e), quote(&t.name, e))
}

/// Expresión que devuelve la columna como texto, igual al leer y al comparar.
pub(crate) fn as_text(c: &GridColumn, e: Engine) -> String {
    let name = quote(&c.name, e);
    match e {
        Engine::Postgres => format!("{name}::text"),
        Engine::Mysql if c.binary => format!("CONCAT('0x', HEX({name}))"),
        Engine::Mysql => format!("CAST({name} AS CHAR)"),
        Engine::Mssql if c.binary => {
            format!("CONVERT(nvarchar(max), CAST({name} AS varbinary(max)), 1)")
        }
        Engine::Mssql if c.cast.is_empty() => format!("{name}.ToString()"),
        Engine::Mssql => format!("CONVERT(nvarchar(max), {name}{})", mssql_style(&c.cast)),
        // Un BLOB puede estar en cualquier columna; la marca lo distingue de un texto igual.
        Engine::Sqlite => format!(
            "CASE typeof({name}) WHEN 'blob' THEN char(1) || 'blob0x' || hex({name}) ELSE CAST({name} AS TEXT) END"
        ),
    }
}

/// El servidor escribe 0.1 como `1.0000000000000001e-001`. Esta forma vuelve al mismo número.
fn shortest(text: String, cast: &str) -> String {
    match (cast, text.parse::<f64>()) {
        ("float", Ok(n)) => n.to_string(),
        ("real", Ok(n)) => (n as f32).to_string(),
        _ => text,
    }
}

/// Formatos sin pérdida y que no dependen del idioma de la sesión.
pub(crate) fn mssql_style(kind: &str) -> &'static str {
    match kind.split('(').next().unwrap_or_default() {
        "date" | "time" | "datetime" | "datetime2" | "smalldatetime" | "datetimeoffset" => ", 121",
        "float" | "real" => ", 3",
        "money" | "smallmoney" => ", 2",
        _ => "",
    }
}

impl Session {
    /// Columnas de la tabla y la llave con la que se identifica una fila.
    pub(crate) async fn describe(&mut self, t: &TableRef) -> Result<Vec<GridColumn>> {
        let e = self.target().engine();
        let (schema, name) = (literal(&t.schema, e), literal(&t.name, e));
        let sql = match e {
            Engine::Postgres => format!(
                "WITH k AS (SELECT i.indkey::int2[] AS cols FROM pg_index i WHERE i.indrelid = \
                   (SELECT c.oid FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = {schema} AND c.relname = {name}) \
                 AND i.indisunique AND i.indisvalid AND i.indimmediate AND i.indpred IS NULL AND i.indexprs IS NULL \
                 AND NOT EXISTS (SELECT 1 FROM pg_attribute a WHERE a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) AND NOT a.attnotnull) \
                 ORDER BY i.indisprimary DESC, i.indnatts, i.indexrelid LIMIT 1) \
                 SELECT a.attname, format_type(a.atttypid, a.atttypmod), NOT a.attnotnull, \
                 COALESCE(a.attnum = ANY((SELECT cols FROM k)::int2[]), false), \
                 a.attgenerated = '' AND a.attidentity <> 'a', a.atttypid = 'bytea'::regtype, format_type(a.atttypid, -1) \
                 FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = {schema} AND c.relname = {name} AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum"
            ),
            Engine::Mysql => format!(
                "SELECT c.column_name, c.column_type, c.is_nullable = 'YES', \
                 EXISTS (SELECT 1 FROM information_schema.statistics s WHERE s.table_schema = c.table_schema \
                   AND s.table_name = c.table_name AND s.column_name = c.column_name AND s.index_name = ( \
                     SELECT i.index_name FROM information_schema.statistics i WHERE i.table_schema = {schema} AND i.table_name = {name} \
                     AND i.non_unique = 0 GROUP BY i.index_name HAVING SUM(i.nullable = 'YES' OR i.sub_part IS NOT NULL) = 0 \
                     ORDER BY i.index_name = 'PRIMARY' DESC, COUNT(*), i.index_name LIMIT 1)), \
                 c.extra NOT LIKE '%GENERATED%' OR c.extra LIKE '%DEFAULT_GENERATED%', \
                 c.data_type IN ('binary', 'varbinary', 'tinyblob', 'blob', 'mediumblob', 'longblob', 'bit', 'geometry'), '' \
                 FROM information_schema.columns c WHERE c.table_schema = {schema} AND c.table_name = {name} ORDER BY c.ordinal_position"
            ),
            // `cast` usa el tipo de base. Para texto, sin longitud; los tipos CLR no tienen y van vacíos.
            Engine::Mssql => format!(
                "SELECT c.name, {MSSQL_TYPE}, c.is_nullable, \
                 IIF(EXISTS (SELECT 1 FROM sys.index_columns k WHERE k.object_id = c.object_id AND k.column_id = c.column_id \
                   AND k.is_included_column = 0 AND k.index_id = (SELECT TOP 1 i.index_id FROM sys.indexes i WHERE i.object_id = c.object_id \
                     AND i.is_unique = 1 AND i.has_filter = 0 AND i.is_disabled = 0 AND NOT EXISTS (SELECT 1 FROM sys.index_columns n \
                       JOIN sys.columns m ON m.object_id = n.object_id AND m.column_id = n.column_id \
                       WHERE n.object_id = i.object_id AND n.index_id = i.index_id AND n.is_included_column = 0 AND m.is_nullable = 1) \
                     ORDER BY i.is_primary_key DESC, i.index_id)), 1, 0), \
                 IIF(c.is_computed = 1 OR c.is_identity = 1 OR c.generated_always_type <> 0 OR b.name IS NULL OR b.name = 'sql_variant', 0, 1), \
                 IIF(b.name IN ('binary', 'varbinary', 'image', 'timestamp'), 1, 0), \
                 CASE WHEN b.name IN ('varchar', 'char', 'text') THEN 'varchar(max)' WHEN b.name IN ('nvarchar', 'nchar', 'ntext') THEN 'nvarchar(max)' \
                   WHEN b.name IS NULL THEN '' WHEN y.is_user_defined = 1 AND b.name IN ('decimal', 'numeric') THEN CONCAT('decimal(', c.precision, ',', c.scale, ')') \
                   WHEN y.is_user_defined = 1 AND b.name IN ('datetime2', 'datetimeoffset', 'time') THEN CONCAT(b.name, '(', c.scale, ')') \
                   WHEN y.is_user_defined = 1 THEN b.name ELSE {MSSQL_TYPE} END \
                 FROM sys.columns c JOIN sys.objects o ON o.object_id = c.object_id JOIN sys.types y ON y.user_type_id = c.user_type_id \
                 LEFT JOIN sys.types b ON b.user_type_id = c.system_type_id AND b.is_assembly_type = 0 \
                 WHERE SCHEMA_NAME(o.schema_id) = {schema} AND o.name = {name} ORDER BY c.column_id"
            ),
            Engine::Sqlite => format!(
                "SELECT c.name, c.type, c.\"notnull\" = 0 AND c.pk = 0, c.pk > 0, c.hidden = 0 AND c.type <> '', 0, '' \
                 FROM pragma_table_xinfo({name}) c WHERE c.hidden <> 1 ORDER BY c.cid"
            ),
        };
        let rows = self.conn.fetch(&sql, usize::MAX).await?.rows;
        if rows.is_empty() {
            return Err(Error::Other(
                "La tabla no existe o no tienes permiso para verla.".into(),
            ));
        }
        let yes = |v: &Option<String>| matches!(v.as_deref(), Some("t" | "1"));
        Ok(rows
            .into_iter()
            .map(|r| GridColumn {
                name: r[0].clone().unwrap_or_default(),
                kind: r[1].clone().unwrap_or_default(),
                nullable: yes(&r[2]),
                key: yes(&r[3]),
                editable: yes(&r[4]) && !yes(&r[5]),
                references: None,
                binary: yes(&r[5]),
                cast: r[6].clone().unwrap_or_default(),
            })
            .collect())
    }

    /// Columnas, tipos y sentencia de una tabla. `limit: None` trae todas las filas.
    pub(crate) async fn select(
        &mut self,
        q: &PageRequest,
        limit: Option<u64>,
    ) -> Result<(Vec<String>, Vec<String>, Stmt)> {
        let columns = self.describe(&q.table).await?;
        let is_table = self.is_table(&q.table).await?;
        let s = self.build(q, &columns, is_table, limit)?;
        let names = columns.iter().map(|c| c.name.clone()).collect();
        let kinds = columns
            .iter()
            .map(|c| match (self.target().engine(), c.kind.as_str()) {
                (Engine::Mssql, "bit") => "bool".into(),
                _ => c.kind.clone(),
            })
            .collect();
        Ok((names, kinds, s))
    }

    /// Todas las filas de esas columnas. En SQLite, cada valor llega escrito como SQL.
    pub(crate) fn whole(&self, t: &TableRef, columns: &[GridColumn]) -> Stmt {
        let e = self.target().engine();
        let list: Vec<_> = columns
            .iter()
            .map(|c| match e {
                Engine::Sqlite => format!("quote({})", quote(&c.name, e)),
                _ => as_text(c, e),
            })
            .collect();
        let mut s = Stmt::new(e);
        s.push(&format!(
            "SELECT {} FROM {}",
            list.join(", "),
            table_name(t, e)
        ));
        s
    }

    fn build(
        &self,
        q: &PageRequest,
        columns: &[GridColumn],
        is_table: bool,
        limit: Option<u64>,
    ) -> Result<Stmt> {
        let e = self.target().engine();
        let find = |name: &str| {
            columns
                .iter()
                .find(|c| c.name == name)
                .ok_or_else(|| Error::Other(format!("No existe la columna {name}.")))
        };
        let mut s = Stmt::new(e);
        let list: Vec<_> = columns.iter().map(|c| as_text(c, e)).collect();
        s.push(&format!(
            "SELECT {} FROM {} AS t",
            list.join(", "),
            table_name(&q.table, e)
        ));
        conditions(&mut s, &q.filters, columns)?;
        // Con `t.`: sin él, ORDER BY usaría la columna ya convertida a texto.
        let source = |name: &str| format!("t.{}", quote(name, e));
        let mut order = Vec::new();
        for o in &q.sort {
            let direction = if o.desc { " DESC" } else { "" };
            order.push(format!("{}{direction}", source(&find(&o.column)?.name)));
        }
        // La llave desempata: sin ella, una fila podría repetirse o faltar entre páginas.
        let keys: Vec<_> = columns
            .iter()
            .filter(|c| c.key)
            .map(|c| source(&c.name))
            .collect();
        if keys.is_empty() && e == Engine::Mysql {
            order.extend(
                columns
                    .iter()
                    .filter(|c| !c.binary)
                    .map(|c| source(&c.name)),
            );
        }
        if keys.is_empty() && e == Engine::Postgres && is_table {
            order.push("t.ctid".into());
        }
        if keys.is_empty() && e == Engine::Mssql {
            if is_table {
                order.push("%%physloc%%".into());
            } else {
                order.extend(columns.iter().map(|c| as_text(c, e)));
            }
        }
        // SQL Server no admite repetir una columna en ORDER BY.
        for key in keys {
            if !order.iter().any(|o| o.trim_end_matches(" DESC") == key) {
                order.push(key);
            }
        }
        if !order.is_empty() {
            s.push(" ORDER BY ").push(&order.join(", "));
        }
        if let Some(limit) = limit {
            s.push(&match e {
                Engine::Mssql => {
                    format!(" OFFSET {} ROWS FETCH NEXT {limit} ROWS ONLY", q.offset)
                }
                _ => format!(" LIMIT {limit} OFFSET {}", q.offset),
            });
        }
        Ok(s)
    }

    /// La misma página como SQL para el editor: `SELECT *`, con los valores escritos.
    pub async fn page_sql(&mut self, q: &PageRequest) -> Result<String> {
        let e = self.target().engine();
        let columns = self.describe(&q.table).await?;
        let mut s = Stmt::new(e);
        s.push(&format!("SELECT * FROM {}", table_name(&q.table, e)));
        conditions(&mut s, &q.filters, &columns)?;
        let mut order = Vec::new();
        for o in &q.sort {
            let direction = if o.desc { " DESC" } else { "" };
            order.push(format!(
                "{}{direction}",
                quote(&find(&columns, &o.column)?.name, e)
            ));
        }
        let (limit, offset) = (q.limit, q.offset);
        match e {
            // SQL Server pide ORDER BY para paginar.
            Engine::Mssql => {
                let order = if order.is_empty() {
                    "(SELECT NULL)".to_owned()
                } else {
                    order.join(", ")
                };
                s.push(&format!(
                    " ORDER BY {order} OFFSET {offset} ROWS FETCH NEXT {limit} ROWS ONLY"
                ));
            }
            _ => {
                if !order.is_empty() {
                    s.push(" ORDER BY ").push(&order.join(", "));
                }
                s.push(&format!(" LIMIT {limit}"));
                if offset > 0 {
                    s.push(&format!(" OFFSET {offset}"));
                }
            }
        }
        Ok(s.preview())
    }

    /// Llaves foráneas de una sola columna: columna → a dónde apunta.
    async fn references(&mut self, t: &TableRef) -> Result<Vec<(String, Reference)>> {
        let e = self.target().engine();
        let (schema, name) = (literal(&t.schema, e), literal(&t.name, e));
        let sql = match e {
            Engine::Postgres => format!(
                "SELECT a.attname, rn.nspname, rc.relname, ra.attname FROM pg_constraint k \
                 JOIN pg_class c ON c.oid = k.conrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
                 JOIN pg_class rc ON rc.oid = k.confrelid JOIN pg_namespace rn ON rn.oid = rc.relnamespace \
                 JOIN pg_attribute a ON a.attrelid = k.conrelid AND a.attnum = k.conkey[1] \
                 JOIN pg_attribute ra ON ra.attrelid = k.confrelid AND ra.attnum = k.confkey[1] \
                 WHERE k.contype = 'f' AND cardinality(k.conkey) = 1 AND n.nspname = {schema} AND c.relname = {name} \
                 ORDER BY k.conname"
            ),
            Engine::Mysql => format!(
                "SELECT k.column_name, k.referenced_table_schema, k.referenced_table_name, k.referenced_column_name \
                 FROM information_schema.key_column_usage k WHERE k.table_schema = {schema} AND k.table_name = {name} \
                 AND k.referenced_table_name IS NOT NULL AND (SELECT COUNT(*) FROM information_schema.key_column_usage o \
                 WHERE o.constraint_schema = k.constraint_schema AND o.table_name = k.table_name \
                 AND o.constraint_name = k.constraint_name) = 1 ORDER BY k.constraint_name"
            ),
            Engine::Mssql => format!(
                "SELECT pc.name, SCHEMA_NAME(r.schema_id), r.name, rc.name FROM sys.foreign_key_columns k \
                 JOIN sys.objects o ON o.object_id = k.parent_object_id \
                 JOIN sys.columns pc ON pc.object_id = k.parent_object_id AND pc.column_id = k.parent_column_id \
                 JOIN sys.objects r ON r.object_id = k.referenced_object_id \
                 JOIN sys.columns rc ON rc.object_id = k.referenced_object_id AND rc.column_id = k.referenced_column_id \
                 WHERE SCHEMA_NAME(o.schema_id) = {schema} AND o.name = {name} AND (SELECT COUNT(*) \
                 FROM sys.foreign_key_columns x WHERE x.constraint_object_id = k.constraint_object_id) = 1 \
                 ORDER BY k.constraint_object_id"
            ),
            // Sin columna de destino, la relación apunta a la llave primaria.
            Engine::Sqlite => format!(
                "SELECT f.\"from\", 'main', f.\"table\", COALESCE(f.\"to\", \
                 (SELECT p.name FROM pragma_table_info(f.\"table\") p WHERE p.pk = 1)) \
                 FROM pragma_foreign_key_list({name}) f WHERE f.id IN \
                 (SELECT id FROM pragma_foreign_key_list({name}) GROUP BY id HAVING COUNT(*) = 1) ORDER BY f.id"
            ),
        };
        let rows = self.conn.fetch(&sql, usize::MAX).await?.rows;
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let [Some(from), Some(schema), Some(table), Some(column)] =
                    <[_; 4]>::try_from(r).ok()?
                else {
                    return None;
                };
                Some((
                    from,
                    Reference {
                        schema,
                        table,
                        column,
                    },
                ))
            })
            .collect())
    }

    pub async fn page(&mut self, q: &PageRequest) -> Result<Page> {
        let mut columns = self.describe(&q.table).await?;
        // Sin permiso para leer el catálogo, la tabla se ve igual, solo sin enlaces.
        for (from, to) in self.references(&q.table).await.unwrap_or_default() {
            if let Some(c) = columns
                .iter_mut()
                .find(|c| c.name == from && c.references.is_none())
            {
                c.references = Some(to);
            }
        }
        let is_table = self.is_table(&q.table).await?;
        // Una fila de más dice si hay otra página.
        let s = self.build(q, &columns, is_table, Some(u64::from(q.limit) + 1))?;
        let canceller = self.canceller();
        let running = canceller.start();
        let fetched = fetch(&mut self.conn, &s, &columns).await;
        drop(running);
        // Un error aquí también invalida una transacción abierta en PostgreSQL.
        self.probe().await?;
        let mut rows = fetched?;
        let more = rows.len() > q.limit as usize;
        rows.truncate(q.limit as usize);
        let read_only_reason = if self.guard().read_only {
            Some("La conexión es de solo lectura.".into())
        } else if !is_table {
            Some("Es una vista: edita la tabla de origen.".into())
        } else if !columns.iter().any(|c| c.key) {
            Some("La tabla no tiene llave primaria ni única sin nulos, así que no se puede identificar una fila.".into())
        } else if columns
            .iter()
            .any(|c| c.key && (c.binary || c.kind.is_empty()))
        {
            Some("El tipo de la llave no permite identificar una fila con seguridad.".into())
        } else {
            None
        };
        Ok(Page {
            columns,
            rows,
            more,
            read_only_reason,
        })
    }

    pub(crate) async fn is_table(&mut self, t: &TableRef) -> Result<bool> {
        let e = self.target().engine();
        let (schema, name) = (literal(&t.schema, e), literal(&t.name, e));
        let sql = match e {
            Engine::Postgres => format!(
                "SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = {schema} AND c.relname = {name} AND c.relkind IN ('r', 'p')"
            ),
            Engine::Mysql => format!(
                "SELECT 1 FROM information_schema.tables WHERE table_schema = {schema} \
                 AND table_name = {name} AND table_type = 'BASE TABLE'"
            ),
            Engine::Mssql => format!(
                "SELECT 1 FROM sys.objects WHERE type = 'U' AND SCHEMA_NAME(schema_id) = {schema} AND name = {name}"
            ),
            Engine::Sqlite => {
                format!("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = {name}")
            }
        };
        Ok(!self.conn.run(&sql).await?.rows.is_empty())
    }

    /// Aplica todo o nada. Siempre pregunta primero, con el SQL que va a ejecutar.
    pub async fn apply(
        &mut self,
        table: &TableRef,
        edits: &[Edit],
        confirmation: Option<&Confirmation>,
    ) -> Result<Applied> {
        let e = self.target().engine();
        let columns = self.describe(table).await?;
        if !columns.iter().any(|c| c.key) || !self.is_table(table).await? {
            return Err(Error::Other(
                "Esta tabla no se puede editar desde la cuadrícula.".into(),
            ));
        }
        let statements = edits
            .iter()
            .map(|edit| statement(table, &columns, edit, e))
            .collect::<Result<Vec<_>>>()?;
        let text: String = statements.iter().map(|s| s.preview() + ";\n").collect();
        if let Some(question) =
            self.gate(Risk::Write, false, true, text.trim_end(), confirmation)?
        {
            return Ok(Applied::Question(question));
        }
        if self.transaction().state == TxState::Failed {
            return Err(Error::Other(
                "La transacción falló: reviértela primero.".into(),
            ));
        }

        // Dentro de una transacción abierta se usa un savepoint, para no confirmar ni perder lo demás.
        let nested = self.transaction().state == TxState::Open;
        let keep_open = nested || self.transaction().manual;
        if !nested {
            self.conn.run(begin(e)).await?;
        }
        let (save, release, back) = match e {
            // Sin RELEASE: el punto se queda hasta terminar la transacción y no estorba.
            Engine::Mssql => (
                "SAVE TRANSACTION balam_edit",
                "SELECT 1",
                "ROLLBACK TRANSACTION balam_edit",
            ),
            _ => (
                "SAVEPOINT balam_edit",
                "RELEASE SAVEPOINT balam_edit",
                "ROLLBACK TO SAVEPOINT balam_edit",
            ),
        };
        self.conn.run(save).await?;
        let outcome = self.apply_all(table, &columns, edits, &statements).await;
        let end = match (&outcome, keep_open) {
            (Ok(None), true) => self.conn.run(release).await,
            (Ok(None), false) => self.conn.run("COMMIT").await,
            (_, _) if nested => self.conn.run(back).await,
            (_, _) => self.conn.run("ROLLBACK").await,
        };
        let probed = self.probe().await;
        let outcome = outcome?;
        end?;
        probed?;
        Ok(outcome.unwrap_or(Applied::Done))
    }

    async fn apply_all(
        &mut self,
        table: &TableRef,
        columns: &[GridColumn],
        edits: &[Edit],
        statements: &[Stmt],
    ) -> Result<Option<Applied>> {
        for (index, (edit, s)) in edits.iter().zip(statements).enumerate() {
            let affected = execute(&mut self.conn, s).await?;
            if affected == 1 {
                continue;
            }
            let (Edit::Update { old, .. } | Edit::Delete { old }) = edit else {
                return Err(Error::Other(format!(
                    "El INSERT afectó {affected} filas en lugar de una."
                )));
            };
            if affected > 1 {
                return Err(Error::Other(format!(
                    "El cambio afectaba {affected} filas en lugar de una."
                )));
            }
            let e = self.target().engine();
            let list: Vec<_> = columns.iter().map(|c| as_text(c, e)).collect();
            let mut s = Stmt::new(e);
            s.push(&format!(
                "SELECT {} FROM {} WHERE ",
                list.join(", "),
                table_name(table, e)
            ));
            by_key(&mut s, columns, old)?;
            let current = fetch(&mut self.conn, &s, columns).await?.pop();
            return Ok(Some(Applied::Conflict { index, current }));
        }
        Ok(None)
    }
}

fn find<'a>(columns: &'a [GridColumn], name: &str) -> Result<&'a GridColumn> {
    columns
        .iter()
        .find(|c| c.name == name)
        .ok_or_else(|| Error::Other(format!("No existe la columna {name}.")))
}

/// `WHERE` con todos los filtros. Los valores siempre viajan como parámetros.
fn conditions(s: &mut Stmt, filters: &[Filter], columns: &[GridColumn]) -> Result<()> {
    let e = s.engine;
    for (i, f) in filters.iter().enumerate() {
        let c = find(columns, &f.column)?;
        let name = quote(&c.name, e);
        s.push(if i == 0 { " WHERE " } else { " AND " });
        let value = Some(f.value.clone());
        // SQL Server también usa `[a-z]` como comodín.
        let like = |s: &mut Stmt, not: bool, pattern: String, escape: bool| {
            let op = match (e, not) {
                (Engine::Postgres, false) if escape => "ILIKE",
                (_, false) => "LIKE",
                (_, true) => "NOT LIKE",
            };
            s.push(&format!("{} {op} ", as_text(c, e)))
                .text(Some(pattern));
            if escape {
                s.push(" ESCAPE '!'");
            }
        };
        match f.op {
            Op::Null => {
                s.push(&format!("{name} IS NULL"));
            }
            Op::NotNull => {
                s.push(&format!("{name} IS NOT NULL"));
            }
            Op::Contains => {
                let escaped = f
                    .value
                    .replace('!', "!!")
                    .replace('%', "!%")
                    .replace('_', "!_");
                let escaped = match e {
                    Engine::Mssql => escaped.replace('[', "!["),
                    _ => escaped,
                };
                like(s, false, format!("%{escaped}%"), true);
            }
            Op::Like => like(s, false, f.value.clone(), false),
            Op::NotLike => like(s, true, f.value.clone(), false),
            Op::Equals => {
                compare(s, c, "=", value);
            }
            Op::NotEquals => {
                compare(s, c, "<>", value);
            }
            Op::Greater => {
                compare(s, c, ">", value);
            }
            Op::GreaterOrEquals => {
                compare(s, c, ">=", value);
            }
            Op::Less => {
                compare(s, c, "<", value);
            }
            Op::LessOrEquals => {
                compare(s, c, "<=", value);
            }
            Op::In => {
                let values: Vec<_> = f
                    .value
                    .split([',', ';', '\n'])
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .collect();
                if values.is_empty() {
                    return Err(Error::Other(format!(
                        "Escribe al menos un valor para {}, separados por coma.",
                        c.name
                    )));
                }
                s.push(&format!("{name} IN ("));
                for (j, v) in values.iter().enumerate() {
                    if j > 0 {
                        s.push(", ");
                    }
                    s.value(Some((*v).to_owned()), &c.cast);
                }
                s.push(")");
            }
        }
    }
    Ok(())
}

fn compare<'a>(s: &'a mut Stmt, c: &GridColumn, op: &str, value: Option<String>) -> &'a mut Stmt {
    let name = quote(&c.name, s.engine);
    s.push(&format!("{name} {op} "));
    s.value(value, &c.cast)
}

fn by_key(s: &mut Stmt, columns: &[GridColumn], old: &Values) -> Result<()> {
    for (i, c) in columns.iter().filter(|c| c.key).enumerate() {
        let value = old
            .get(&c.name)
            .ok_or_else(|| Error::Other(format!("Falta la llave {}.", c.name)))?
            .text()?;
        if i > 0 {
            s.push(" AND ");
        }
        compare(s, c, "=", value);
    }
    Ok(())
}

fn statement(t: &TableRef, columns: &[GridColumn], edit: &Edit, e: Engine) -> Result<Stmt> {
    let editable = |name: &String| {
        columns
            .iter()
            .find(|c| c.name == *name && c.editable)
            .ok_or_else(|| Error::Other(format!("La columna {name} no se puede editar.")))
    };
    let mut s = Stmt::new(e);
    let table = table_name(t, e);
    match edit {
        Edit::Insert { values } if values.is_empty() => {
            s.push(&format!("INSERT INTO {table} "));
            s.push(if e == Engine::Mysql {
                "() VALUES ()"
            } else {
                "DEFAULT VALUES"
            });
        }
        Edit::Insert { values } => {
            let names: Vec<_> = values.keys().map(|n| quote(n, e)).collect();
            s.push(&format!(
                "INSERT INTO {table} ({}) VALUES (",
                names.join(", ")
            ));
            for (i, (name, v)) in values.iter().enumerate() {
                let c = editable(name)?;
                if i > 0 {
                    s.push(", ");
                }
                s.value(v.text()?, &c.cast);
            }
            s.push(")");
        }
        Edit::Update { new, .. } if new.is_empty() => {
            return Err(Error::Other("No hay cambios en la fila.".into()));
        }
        Edit::Update { old, new } => {
            s.push(&format!("UPDATE {table} SET "));
            for (i, (name, v)) in new.iter().enumerate() {
                let c = editable(name)?;
                if i > 0 {
                    s.push(", ");
                }
                s.push(&format!("{} = ", quote(name, e)));
                s.value(v.text()?, &c.cast);
            }
            s.push(" WHERE ");
            unchanged(&mut s, columns, old)?;
        }
        Edit::Delete { old } => {
            s.push(&format!("DELETE FROM {table} WHERE "));
            unchanged(&mut s, columns, old)?;
        }
    }
    Ok(s)
}

/// La fila, por su llave, y solo si sigue como se leyó.
fn unchanged(s: &mut Stmt, columns: &[GridColumn], old: &Values) -> Result<()> {
    by_key(s, columns, old)?;
    let e = s.engine;
    for c in columns.iter().filter(|c| !c.key) {
        let value = match old.get(&c.name) {
            None => {
                return Err(Error::Other(format!(
                    "Falta el valor anterior de {}.",
                    c.name
                )));
            }
            Some(Cell::Null) => None,
            Some(Cell::Binary { binary }) if e == Engine::Sqlite => {
                Some(format!("{SQLITE_BLOB}{binary}"))
            }
            Some(Cell::Text(v) | Cell::Binary { binary: v }) => Some(v.clone()),
        };
        let text = as_text(c, e);
        s.push(" AND ");
        match e {
            Engine::Postgres => s.push(&format!("{text} IS NOT DISTINCT FROM ")).text(value),
            // Comparación exacta: la intercalación normal ignora mayúsculas y acentos.
            Engine::Mysql => s
                .push(&format!("CAST({text} AS BINARY) <=> CAST("))
                .text(value)
                .push(" AS BINARY)"),
            Engine::Mssql if matches!(c.cast.as_str(), "float" | "real") => s
                .push(&format!(
                    "EXISTS (SELECT {} INTERSECT SELECT ",
                    quote(&c.name, e)
                ))
                .value(value, &c.cast)
                .push(")"),
            // INTERSECT trata dos NULL como iguales; la marca final conserva los espacios del final.
            Engine::Mssql => s
                .push(&format!(
                    "EXISTS (SELECT ({text} + N'|') COLLATE Latin1_General_100_BIN2 INTERSECT SELECT ("
                ))
                .text(value)
                .push(" + N'|') COLLATE Latin1_General_100_BIN2)"),
            Engine::Sqlite => s.push(&format!("{text} IS ")).text(value),
        };
    }
    Ok(())
}

pub(crate) async fn execute(conn: &mut Conn, s: &Stmt) -> Result<u64> {
    watched!(conn, raw => Ok(match raw {
        Raw::Postgres(c) => bound!(s).execute(c).await?.rows_affected(),
        Raw::Mysql(c) => bound!(s).execute(c).await?.rows_affected(),
        Raw::Sqlite(c) => bound!(s).execute(c).await?.rows_affected(),
        Raw::Mssql(c) => c.execute(&s.sql, &s.params).await?,
    }))
}

async fn fetch(conn: &mut Conn, s: &Stmt, columns: &[GridColumn]) -> Result<Vec<Vec<Cell>>> {
    macro_rules! rows {
        ($c:expr) => {{
            let mut out = Vec::new();
            for row in bound!(s).fetch_all($c).await? {
                let mut cells = Vec::with_capacity(columns.len());
                for (i, c) in columns.iter().enumerate() {
                    cells.push(match row.try_get_unchecked::<Option<String>, _>(i)? {
                        None => Cell::Null,
                        Some(binary) if c.binary => Cell::Binary { binary },
                        Some(text) => match text.strip_prefix(SQLITE_BLOB) {
                            Some(binary) if s.engine == Engine::Sqlite => Cell::Binary {
                                binary: binary.to_owned(),
                            },
                            _ => Cell::Text(text),
                        },
                    });
                }
                out.push(cells);
            }
            out
        }};
    }
    watched!(conn, raw => Ok(match raw {
        Raw::Postgres(c) => rows!(c),
        Raw::Mysql(c) => rows!(c),
        Raw::Sqlite(c) => rows!(c),
        Raw::Mssql(c) => {
            let mut out = Vec::new();
            c.each(&s.sql, &s.params, |item| {
                if let Item::Row(row) = item {
                    let cell = |(value, c): (Option<String>, &GridColumn)| match value {
                        None => Cell::Null,
                        Some(binary) if c.binary => Cell::Binary { binary },
                        Some(text) => Cell::Text(shortest(text, &c.cast)),
                    };
                    out.push(row.into_iter().zip(columns).map(cell).collect());
                }
                Ok(())
            })
            .await?;
            out
        }
    }))
}
