//! Cambios de estructura: de una lista de cambios al SQL de cada motor, y su aplicación.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sqlparser::{
    ast::{ColumnOption, CreateTable, Statement, TableConstraint},
    dialect::{Dialect, MsSqlDialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect},
    parser::Parser,
    tokenizer::{Token, Tokenizer, Whitespace},
};

use crate::{
    Confirmation, Engine, Error, Execution, QueryResult, Result, Risk, Session, Target, TxState,
    catalog::{Catalog, literal, quote},
    grid::TableRef,
    schema::{Check, ColumnDef, ForeignKey, Index, Key, TableSchema},
    session::begin,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Change {
    CreateTable {
        table: TableRef,
        columns: Vec<ColumnDef>,
        primary_key: Vec<String>,
        #[serde(default)]
        checks: Vec<Check>,
    },
    DropTable {
        table: TableRef,
    },
    RenameTable {
        table: TableRef,
        to: String,
    },
    AddColumn {
        table: TableRef,
        column: ColumnDef,
    },
    DropColumn {
        table: TableRef,
        column: String,
    },
    RenameColumn {
        table: TableRef,
        column: String,
        to: String,
    },
    /// `column.name` es la columna que se modifica.
    AlterColumn {
        table: TableRef,
        column: ColumnDef,
    },
    AddPrimaryKey {
        table: TableRef,
        columns: Vec<String>,
    },
    DropPrimaryKey {
        table: TableRef,
    },
    AddForeignKey {
        table: TableRef,
        key: ForeignKey,
    },
    DropForeignKey {
        table: TableRef,
        key: ForeignKey,
    },
    CreateIndex {
        table: TableRef,
        index: Index,
        /// Solo PostgreSQL: no bloquea las escrituras, pero va fuera de la transacción.
        #[serde(default)]
        concurrently: bool,
    },
    DropIndex {
        table: TableRef,
        index: String,
        #[serde(default)]
        concurrently: bool,
    },
    /// SQL que armó el propio Balam al comparar. La interfaz no puede enviarlo.
    #[serde(skip)]
    Raw {
        table: TableRef,
        sql: String,
    },
}

impl Change {
    pub(crate) fn table(&self) -> &TableRef {
        match self {
            Self::CreateTable { table, .. }
            | Self::DropTable { table }
            | Self::RenameTable { table, .. }
            | Self::AddColumn { table, .. }
            | Self::DropColumn { table, .. }
            | Self::RenameColumn { table, .. }
            | Self::AlterColumn { table, .. }
            | Self::AddPrimaryKey { table, .. }
            | Self::DropPrimaryKey { table }
            | Self::AddForeignKey { table, .. }
            | Self::DropForeignKey { table, .. }
            | Self::CreateIndex { table, .. }
            | Self::DropIndex { table, .. }
            | Self::Raw { table, .. } => table,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Step {
    pub sql: String,
    /// No puede ir dentro de la transacción.
    pub outside: bool,
    /// De qué cambio viene.
    pub change: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DdlPlan {
    pub steps: Vec<Step>,
    pub warnings: Vec<String>,
    /// Todo o nada, salvo los pasos `outside`.
    pub atomic: bool,
}

impl DdlPlan {
    pub fn sql(&self) -> String {
        self.steps
            .iter()
            .map(|s| format!("{};\n", s.sql))
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    pub(crate) fn push(&mut self, sql: impl Into<String>) {
        self.steps.push(Step {
            sql: sql.into(),
            outside: false,
            change: 0,
        });
    }

    fn warn(&mut self, text: impl Into<String>) {
        let text = text.into();
        if !self.warnings.contains(&text) {
            self.warnings.push(text);
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum SchemaApplied {
    Done,
    Failed {
        error: String,
        /// Sentencias que sí quedaron aplicadas.
        applied: Vec<String>,
        /// Los cambios que quedaron completos, por posición.
        done: Vec<usize>,
    },
    #[serde(untagged)]
    Question(Execution),
}

pub(crate) fn dialect(e: Engine) -> &'static dyn Dialect {
    match e {
        Engine::Postgres => &PostgreSqlDialect {},
        Engine::Mysql => &MySqlDialect {},
        Engine::Mssql => &MsSqlDialect {},
        Engine::Sqlite => &SQLiteDialect {},
    }
}

/// Un tipo o una expresión escritos a mano no pueden cerrar la sentencia ni añadir otra parte.
fn fragment<'a>(text: &'a str, what: &str, e: Engine) -> Result<&'a str> {
    let bad = || Error::Other(format!("{what} no es válido: {text}"));
    let tokens = Tokenizer::new(dialect(e), text)
        .tokenize()
        .map_err(|_| bad())?;
    let mut depth = 0i32;
    for t in &tokens {
        match t {
            Token::LParen => depth += 1,
            Token::RParen => depth -= 1,
            Token::SemiColon => return Err(bad()),
            Token::Comma if depth == 0 => return Err(bad()),
            Token::Whitespace(
                Whitespace::SingleLineComment { .. } | Whitespace::MultiLineComment(_),
            ) => return Err(bad()),
            _ => {}
        }
        if depth < 0 {
            return Err(bad());
        }
    }
    if depth != 0 || text.trim().is_empty() || text.contains(['\0', '\n']) {
        return Err(bad());
    }
    Ok(text.trim())
}

fn name(t: &TableRef, e: Engine) -> String {
    match e {
        Engine::Sqlite => quote(&t.name, e),
        _ => format!("{}.{}", quote(&t.schema, e), quote(&t.name, e)),
    }
}

fn list(columns: &[String], e: Engine) -> Result<String> {
    if columns.is_empty() {
        return Err(Error::Other("Elige al menos una columna.".into()));
    }
    let quoted: Vec<_> = columns.iter().map(|c| quote(c, e)).collect();
    Ok(quoted.join(", "))
}

fn column(c: &ColumnDef, e: Engine) -> Result<String> {
    if c.name.trim().is_empty() {
        return Err(Error::Other("Falta el nombre de una columna.".into()));
    }
    let generated = c.generated.as_deref().unwrap_or_default();
    if e == Engine::Sqlite && c.generated.is_some() {
        return Err(Error::Other(format!(
            "{} es calculada: créala con SQL.",
            c.name
        )));
    }
    if generated.starts_with("AS ") {
        return Ok(format!("{} {generated}", quote(&c.name, e)));
    }
    let (collation, tail) = c.extra.split_once('\n').unwrap_or((&c.extra, ""));
    let mut sql = format!(
        "{} {}{collation}",
        quote(&c.name, e),
        fragment(&c.kind, "El tipo", e)?
    );
    if !generated.is_empty() {
        sql.push_str(&format!(" {generated}"));
    }
    if !c.nullable {
        sql.push_str(" NOT NULL");
    }
    if let Some(d) = &c.default {
        sql.push_str(&format!(
            " DEFAULT {}",
            fragment(d, "El valor por omisión", e)?
        ));
    }
    Ok(sql + tail)
}

/// La secuencia de un `serial` nace con su columna.
pub(crate) fn serial(table: &str, c: &mut ColumnDef) {
    let own = format!("{table}_{}_seq", c.name);
    let is_own = c
        .default
        .as_ref()
        .is_some_and(|d| d.starts_with("nextval(") && d.replace('"', "").contains(&own));
    let kind = match c.kind.as_str() {
        "smallint" => "smallserial",
        "integer" => "serial",
        "bigint" => "bigserial",
        _ => return,
    };
    if is_own {
        c.kind = kind.into();
        c.default = None;
    }
}

/// Los cambios que vuelven a crear estas tablas: primero ellas, luego sus índices y relaciones.
pub fn recreate(model: &[TableSchema]) -> Vec<Change> {
    let mut out: Vec<Change> = Vec::new();
    let at = |t: &TableSchema| TableRef {
        schema: t.schema.clone(),
        name: t.name.clone(),
    };
    for t in model {
        let mut columns = t.columns.clone();
        for c in &mut columns {
            serial(&t.name, c);
        }
        out.push(Change::CreateTable {
            table: at(t),
            columns,
            primary_key: t.primary_key.clone().map_or(Vec::new(), |k| k.columns),
            checks: t.checks.clone(),
        });
    }
    for t in model {
        out.extend(t.indexes.iter().map(|i| Change::CreateIndex {
            table: at(t),
            index: i.clone(),
            concurrently: false,
        }));
    }
    for t in model {
        out.extend(t.foreign_keys.iter().map(|k| Change::AddForeignKey {
            table: at(t),
            key: k.clone(),
        }));
    }
    out
}

fn foreign_key(table: &TableRef, k: &ForeignKey, e: Engine) -> Result<String> {
    if k.columns.len() != k.ref_columns.len() {
        return Err(Error::Other(
            "La relación necesita el mismo número de columnas en cada lado.".into(),
        ));
    }
    let target = TableRef {
        schema: k.ref_schema.clone(),
        name: k.ref_table.clone(),
    };
    let mut sql = format!(
        "CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} ({})",
        quote(&fk_name(table, k), e),
        list(&k.columns, e)?,
        name(&target, e),
        list(&k.ref_columns, e)?
    );
    for (event, action) in [("DELETE", k.on_delete), ("UPDATE", k.on_update)] {
        // SQL Server no tiene RESTRICT, y su NO ACTION hace lo mismo.
        let text = match (e, action.sql()) {
            (_, "NO ACTION") | (Engine::Mssql, "RESTRICT") => continue,
            (_, text) => text,
        };
        sql.push_str(&format!(" ON {event} {text}"));
    }
    Ok(sql)
}

fn fk_name(table: &TableRef, k: &ForeignKey) -> String {
    if !k.name.is_empty() {
        return k.name.clone();
    }
    let full = format!("{}_{}_fk", table.name, k.columns.join("_"));
    // El límite más corto es el de PostgreSQL: 63 bytes.
    full.chars().take(30).collect::<String>() + if full.chars().count() > 30 { "_fk" } else { "" }
}

fn find<'a>(model: &'a [TableSchema], t: &TableRef) -> Result<&'a TableSchema> {
    model
        .iter()
        .find(|x| x.schema == t.schema && x.name == t.name)
        .ok_or_else(|| Error::Other(format!("No existe la tabla {}.", t.name)))
}

fn find_column<'a>(table: &'a TableSchema, column: &str) -> Result<&'a ColumnDef> {
    table
        .columns
        .iter()
        .find(|c| c.name == column)
        .ok_or_else(|| Error::Other(format!("No existe la columna {column}.")))
}

/// SQL de los cambios para los motores con `ALTER TABLE` completo.
pub fn generate(e: Engine, model: &[TableSchema], changes: &[Change]) -> Result<DdlPlan> {
    let mut model = model.to_vec();
    let mut plan = DdlPlan {
        atomic: e != Engine::Mysql,
        ..DdlPlan::default()
    };
    if e == Engine::Mysql && changes.len() > 1 {
        plan.warn(
            "MySQL confirma cada cambio por separado: si uno falla, los anteriores quedan aplicados.",
        );
    }
    for (n, change) in changes.iter().enumerate() {
        let start = plan.steps.len();
        one(e, &model, change, &mut plan)?;
        plan.steps[start..].iter_mut().for_each(|s| s.change = n);
        evolve(&mut model, change);
    }
    Ok(plan)
}

fn one(e: Engine, model: &[TableSchema], change: &Change, plan: &mut DdlPlan) -> Result<()> {
    let t = name(change.table(), e);
    let only = change.table();
    let string = |s: &str| literal(s, e);
    warnings(e, change, plan);
    match change {
        Change::CreateTable {
            columns,
            primary_key,
            checks,
            ..
        } => {
            if only.name.trim().is_empty() || columns.is_empty() {
                return Err(Error::Other(
                    "Una tabla nueva necesita nombre y al menos una columna.".into(),
                ));
            }
            let mut parts = columns
                .iter()
                .map(|c| column(c, e))
                .collect::<Result<Vec<_>>>()?;
            if !primary_key.is_empty() {
                parts.push(format!("PRIMARY KEY ({})", list(primary_key, e)?));
            }
            for c in checks {
                let definition = fragment(&c.definition, "La restricción", e)?;
                parts.push(format!("CONSTRAINT {} {definition}", quote(&c.name, e)));
            }
            plan.push(format!("CREATE TABLE {t} (\n  {}\n)", parts.join(",\n  ")));
        }
        Change::Raw { sql, .. } => plan.push(sql),
        Change::DropTable { .. } => plan.push(format!("DROP TABLE {t}")),
        Change::RenameTable { to, .. } => {
            if to.trim().is_empty() {
                return Err(Error::Other("Falta el nombre nuevo.".into()));
            }
            plan.push(match e {
                Engine::Mssql => format!("EXEC sp_rename {}, {}", string(&t), string(to)),
                Engine::Mysql => format!(
                    "RENAME TABLE {t} TO {}.{}",
                    quote(&only.schema, e),
                    quote(to, e)
                ),
                _ => format!("ALTER TABLE {t} RENAME TO {}", quote(to, e)),
            });
        }
        Change::AddColumn { column: c, .. } => {
            let add = if e == Engine::Mssql {
                "ADD"
            } else {
                "ADD COLUMN"
            };
            plan.push(format!("ALTER TABLE {t} {add} {}", column(c, e)?));
        }
        Change::DropColumn { column: c, .. } => {
            let old = find_column(find(model, only)?, c)?;
            // SQL Server no elimina una columna que tiene un valor por omisión.
            if let Some(d) = &old.default_name {
                plan.push(format!("ALTER TABLE {t} DROP CONSTRAINT {}", quote(d, e)));
            }
            plan.push(format!("ALTER TABLE {t} DROP COLUMN {}", quote(c, e)));
        }
        Change::RenameColumn { column: c, to, .. } => {
            find_column(find(model, only)?, c)?;
            if to.trim().is_empty() {
                return Err(Error::Other("Falta el nombre nuevo.".into()));
            }
            plan.push(match e {
                Engine::Mssql => format!(
                    "EXEC sp_rename {}, {}, 'COLUMN'",
                    string(&format!("{t}.{}", quote(c, e))),
                    string(to)
                ),
                _ => format!(
                    "ALTER TABLE {t} RENAME COLUMN {} TO {}",
                    quote(c, e),
                    quote(to, e)
                ),
            });
        }
        Change::AlterColumn { column: new, .. } => {
            let old = find_column(find(model, only)?, &new.name)?;
            if old.generated.is_some() {
                return Err(Error::Other(format!(
                    "{} es calculada o de identidad: modifícala con SQL para no perder su definición.",
                    old.name
                )));
            }
            alter(e, &t, only, old, new, plan)?;
        }
        Change::AddPrimaryKey { columns, .. } => plan.push(format!(
            "ALTER TABLE {t} ADD PRIMARY KEY ({})",
            list(columns, e)?
        )),
        Change::DropPrimaryKey { .. } => {
            let key = find(model, only)?
                .primary_key
                .as_ref()
                .ok_or_else(|| Error::Other("La tabla no tiene llave primaria.".into()))?;
            plan.push(match e {
                Engine::Mysql => format!("ALTER TABLE {t} DROP PRIMARY KEY"),
                _ if key.name.is_empty() => {
                    return Err(Error::Other(
                        "Aplica primero la llave nueva y después elimínala.".into(),
                    ));
                }
                _ => format!("ALTER TABLE {t} DROP CONSTRAINT {}", quote(&key.name, e)),
            });
        }
        Change::AddForeignKey { key, .. } => {
            plan.push(format!(
                "ALTER TABLE {t} ADD {}",
                foreign_key(only, key, e)?
            ));
        }
        Change::DropForeignKey { key, .. } => plan.push(format!(
            "ALTER TABLE {t} DROP {} {}",
            if e == Engine::Mysql {
                "FOREIGN KEY"
            } else {
                "CONSTRAINT"
            },
            quote(&key.name, e)
        )),
        Change::CreateIndex {
            index,
            concurrently,
            ..
        } => {
            let outside = *concurrently && e == Engine::Postgres;
            let sql = create_index(only, index, outside, e)?;
            plan.steps.push(Step {
                sql,
                outside,
                change: 0,
            });
        }
        Change::DropIndex {
            index,
            concurrently,
            ..
        } => {
            let known = find(model, only)?.indexes.iter().find(|i| i.name == *index);
            let outside = *concurrently && e == Engine::Postgres;
            let i = quote(index, e);
            let sql = match e {
                Engine::Postgres | Engine::Mssql if known.is_some_and(|i| i.constraint) => {
                    plan.steps.push(Step {
                        sql: format!("ALTER TABLE {t} DROP CONSTRAINT {i}"),
                        outside: false,
                        change: 0,
                    });
                    return Ok(());
                }
                Engine::Postgres => format!(
                    "DROP INDEX {}{}.{i}",
                    if outside { "CONCURRENTLY " } else { "" },
                    quote(&only.schema, e)
                ),
                Engine::Sqlite => format!("DROP INDEX {i}"),
                _ => format!("DROP INDEX {i} ON {t}"),
            };
            plan.steps.push(Step {
                sql,
                outside,
                change: 0,
            });
        }
    }
    Ok(())
}

fn create_index(t: &TableRef, index: &Index, concurrently: bool, e: Engine) -> Result<String> {
    if index.name.trim().is_empty() || index.columns.is_empty() {
        return Err(Error::Other(
            "Un índice necesita nombre y al menos una columna.".into(),
        ));
    }
    let columns: Vec<_> = index
        .columns
        .iter()
        .map(|c| {
            let length = c.length.map_or(String::new(), |n| format!("({n})"));
            quote(&c.name, e) + &length + if c.desc { " DESC" } else { "" }
        })
        .collect();
    if index.constraint && matches!(e, Engine::Postgres | Engine::Mssql) {
        if !index.unique || !index.include.is_empty() {
            return Err(Error::Other(format!(
                "{} es una restricción que Balam no sabe crear.",
                index.name
            )));
        }
        return Ok(format!(
            "ALTER TABLE {} ADD CONSTRAINT {} UNIQUE ({})",
            name(t, e),
            quote(&index.name, e),
            columns.join(", ")
        ));
    }
    if let (Some(sql), false) = (&index.definition, concurrently) {
        return Ok(sql.clone());
    }
    if index.columns.iter().any(|c| c.name == "(expresión)") {
        return Err(Error::Other(format!(
            "{} es un índice sobre una expresión: créalo con SQL.",
            index.name
        )));
    }
    let method = match &index.method {
        Some(m) if m.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => m.as_str(),
        Some(m) => return Err(Error::Other(format!("Tipo de índice no válido: {m}"))),
        None => "",
    };
    let (kind, using) = match (e, method) {
        (_, "") => (String::new(), String::new()),
        (Engine::Postgres, m) => (String::new(), format!(" USING {m}")),
        (Engine::Mysql, "FULLTEXT" | "SPATIAL") | (Engine::Mssql, "CLUSTERED") => {
            (format!("{method} "), String::new())
        }
        _ => {
            return Err(Error::Other(format!(
                "{} es un índice {method}: créalo con SQL.",
                index.name
            )));
        }
    };
    let mut sql = format!(
        "CREATE {}{kind}INDEX {}{} ON {}{using} ({})",
        if index.unique { "UNIQUE " } else { "" },
        if concurrently { "CONCURRENTLY " } else { "" },
        quote(&index.name, e),
        name(t, e),
        columns.join(", ")
    );
    if !index.include.is_empty() {
        sql.push_str(&format!(" INCLUDE ({})", list(&index.include, e)?));
    }
    match &index.filter {
        Some(_) if e == Engine::Mysql => {
            return Err(Error::Other("MySQL no tiene índices parciales.".into()));
        }
        Some(f) => sql.push_str(&format!(" WHERE {}", fragment(f, "El filtro", e)?)),
        None => {}
    }
    Ok(sql)
}

/// Solo emite lo que cambió.
fn alter(
    e: Engine,
    t: &str,
    table: &TableRef,
    old: &ColumnDef,
    new: &ColumnDef,
    plan: &mut DdlPlan,
) -> Result<()> {
    let c = quote(&old.name, e);
    let kind = fragment(&new.kind, "El tipo", e)?;
    let retype = old.kind != new.kind;
    let default = match &new.default {
        Some(d) => Some(fragment(d, "El valor por omisión", e)?),
        None => None,
    };
    let redefault = old.default != new.default;
    if !retype && !redefault && old.nullable == new.nullable {
        return Err(Error::Other(format!("{} no cambió.", old.name)));
    }
    match e {
        Engine::Postgres => {
            let alter = format!("ALTER TABLE {t} ALTER COLUMN {c}");
            // El valor por omisión viejo puede no convertirse solo al tipo nuevo.
            if retype && old.default.is_some() {
                plan.push(format!("{alter} DROP DEFAULT"));
            }
            if retype {
                plan.push(format!(
                    "{alter} TYPE {kind}{} USING {c}::{kind}",
                    if ["char", "text"].iter().any(|k| kind.contains(k)) {
                        old.extra.as_str()
                    } else {
                        ""
                    }
                ));
            }
            match default {
                Some(d) if redefault || retype => plan.push(format!("{alter} SET DEFAULT {d}")),
                None if redefault && !retype => plan.push(format!("{alter} DROP DEFAULT")),
                _ => {}
            }
            if old.nullable != new.nullable {
                let verb = if new.nullable { "DROP" } else { "SET" };
                plan.push(format!("{alter} {verb} NOT NULL"));
            }
        }
        Engine::Mysql => {
            // MODIFY reemplaza la definición completa: lo que no se repite se pierde.
            let (charset, tail) = old.extra.split_once('\n').unwrap_or(("", ""));
            let text = ["char", "text", "enum", "set"];
            let charset = if text.iter().any(|k| kind.to_lowercase().contains(k)) {
                charset
            } else {
                ""
            };
            plan.push(format!(
                "ALTER TABLE {t} MODIFY COLUMN {c} {kind}{charset} {}{}{tail}",
                if new.nullable { "NULL" } else { "NOT NULL" },
                default.map_or(String::new(), |d| format!(" DEFAULT {d}"))
            ));
        }
        Engine::Mssql => {
            if let Some(d) = old.default_name.as_ref().filter(|_| redefault || retype) {
                plan.push(format!("ALTER TABLE {t} DROP CONSTRAINT {}", quote(d, e)));
            }
            if retype || old.nullable != new.nullable {
                let text = kind.to_lowercase().contains("char");
                plan.push(format!(
                    "ALTER TABLE {t} ALTER COLUMN {c} {kind}{} {}",
                    if text { old.extra.as_str() } else { "" },
                    if new.nullable { "NULL" } else { "NOT NULL" }
                ));
            }
            if let Some(d) = default.filter(|_| redefault || retype) {
                let constraint = match &old.default_name {
                    Some(n) => n.clone(),
                    None => format!("DF_{}_{}", table.name, old.name),
                };
                plan.push(format!(
                    "ALTER TABLE {t} ADD CONSTRAINT {} DEFAULT {d} FOR {c}",
                    quote(&constraint, e)
                ));
            }
        }
        Engine::Sqlite => unreachable!("SQLite recrea la tabla"),
    }
    Ok(())
}

fn warnings(e: Engine, change: &Change, plan: &mut DdlPlan) {
    let t = &change.table().name;
    match change {
        Change::DropTable { .. } => plan.warn(format!(
            "Se pierden todos los datos de {t}. Solo un respaldo los recupera."
        )),
        Change::DropColumn { column, .. } => {
            plan.warn(format!("Se pierden los datos de {t}.{column}."));
        }
        Change::AlterColumn { column, .. } => {
            plan.warn(format!(
                "Cambiar {t}.{} puede fallar si hay datos que no caben en la definición nueva, y en una tabla grande la bloquea mientras se revisa o se reescribe.",
                column.name
            ));
            if matches!(e, Engine::Mysql | Engine::Mssql | Engine::Sqlite) {
                plan.warn("Según el tipo y la configuración del motor, una conversión puede redondear valores sin avisar.");
            }
        }
        Change::AddColumn { column, .. } if !column.nullable && column.default.is_none() => {
            plan.warn(format!(
                "{t}.{} no admite nulos ni tiene valor por omisión: si la tabla tiene filas, fallará o se llenará con el valor vacío del motor.",
                column.name
            ));
        }
        Change::AddPrimaryKey { .. } => plan.warn(format!(
            "Crear la llave primaria de {t} exige valores únicos y sin nulos, y bloquea la tabla mientras se construye."
        )),
        Change::DropPrimaryKey { .. } => plan.warn(format!(
            "Sin llave primaria, {t} no se podrá editar en la cuadrícula."
        )),
        Change::AddForeignKey { .. } => plan.warn(format!(
            "La relación de {t} se comprueba contra todas sus filas y bloquea escrituras mientras tanto."
        )),
        Change::CreateIndex {
            concurrently: false,
            ..
        } if e != Engine::Sqlite => plan.warn(match e {
            Engine::Postgres => format!(
                "Crear el índice bloquea las escrituras en {t} hasta terminar. CONCURRENTLY no lo hace."
            ),
            _ => format!("Crear el índice puede bloquear escrituras en {t} hasta terminar."),
        }),
        Change::CreateIndex {
            concurrently: true, ..
        } if e == Engine::Postgres => plan.warn(
            "CONCURRENTLY va fuera de la transacción: si falla, deja un índice inválido que hay que eliminar.",
        ),
        _ => {}
    }
}

/// Cómo quedaría el esquema con los cambios pendientes.
pub fn preview(mut model: Vec<TableSchema>, changes: &[Change]) -> Vec<TableSchema> {
    for c in changes {
        evolve(&mut model, c);
    }
    model
}

/// El modelo después del cambio, para generar el siguiente.
fn evolve(model: &mut Vec<TableSchema>, change: &Change) {
    let t = change.table();
    if let Change::CreateTable {
        columns,
        primary_key,
        checks,
        ..
    } = change
    {
        model.push(TableSchema {
            schema: t.schema.clone(),
            name: t.name.clone(),
            columns: columns.clone(),
            primary_key: (!primary_key.is_empty()).then(|| Key {
                name: String::new(),
                columns: primary_key.clone(),
            }),
            checks: checks.clone(),
            ..TableSchema::default()
        });
        return;
    }
    let Some(i) = model
        .iter()
        .position(|x| x.schema == t.schema && x.name == t.name)
    else {
        return;
    };
    // Lo que apunta desde otras tablas.
    for f in model.iter_mut().flat_map(|x| &mut x.foreign_keys) {
        if f.ref_schema != t.schema || f.ref_table != t.name {
            continue;
        }
        match change {
            Change::RenameTable { to, .. } => f.ref_table.clone_from(to),
            Change::RenameColumn { column, to, .. } => {
                for c in f.ref_columns.iter_mut().filter(|c| *c == column) {
                    c.clone_from(to);
                }
            }
            _ => {}
        }
    }
    let x = &mut model[i];
    if matches!(
        change,
        Change::RenameTable { .. } | Change::RenameColumn { .. }
    ) {
        // Todavía menciona el nombre viejo.
        for i in &mut x.indexes {
            i.definition = None;
        }
    }
    match change {
        Change::DropTable { .. } => {
            model.remove(i);
        }
        Change::RenameTable { to, .. } => x.name.clone_from(to),
        Change::AddColumn { column, .. } => x.columns.push(column.clone()),
        Change::DropColumn { column, .. } => {
            x.columns.retain(|c| c.name != *column);
            x.foreign_keys.retain(|k| !k.columns.contains(column));
            x.indexes
                .retain(|k| !k.columns.iter().any(|c| c.name == *column));
        }
        Change::RenameColumn { column, to, .. } => {
            let columns = x.columns.iter_mut().map(|c| &mut c.name);
            let indexed = x.indexes.iter_mut().flat_map(|i| &mut i.columns);
            let key = x.primary_key.iter_mut().flat_map(|k| &mut k.columns);
            let foreign = x.foreign_keys.iter_mut().flat_map(|k| &mut k.columns);
            for c in columns
                .chain(indexed.map(|c| &mut c.name))
                .chain(key)
                .chain(foreign)
                .filter(|c| *c == column)
            {
                c.clone_from(to);
            }
        }
        Change::AlterColumn { column, .. } => {
            for c in x.columns.iter_mut().filter(|c| c.name == column.name) {
                let extra = c.extra.clone();
                *c = column.clone();
                c.extra = extra;
                // El nombre nuevo lo fija `alter` si antes no había.
                if c.default.is_some() && c.default_name.is_none() {
                    c.default_name = Some(format!("DF_{}_{}", t.name, c.name));
                }
            }
        }
        Change::AddPrimaryKey { columns, .. } => {
            x.primary_key = Some(Key {
                name: String::new(),
                columns: columns.clone(),
            });
        }
        Change::DropPrimaryKey { .. } => x.primary_key = None,
        Change::AddForeignKey { key, .. } => x.foreign_keys.push(key.clone()),
        Change::DropForeignKey { key, .. } => x
            .foreign_keys
            .retain(|k| k.name != key.name || k.columns != key.columns),
        Change::CreateIndex { index, .. } => x.indexes.push(index.clone()),
        Change::DropIndex { index, .. } => x.indexes.retain(|k| k.name != *index),
        Change::CreateTable { .. } | Change::Raw { .. } => {}
    }
}

// --- SQLite -------------------------------------------------------------------------------

/// SQLite casi no tiene `ALTER TABLE`. Se parte del `CREATE TABLE` original, para conservar lo que
/// el modelo no conoce (CHECK, COLLATE, columnas calculadas), y se ensaya en una base en memoria.
pub(crate) async fn sqlite_plan(catalog: &mut Catalog, changes: &[Change]) -> Result<DdlPlan> {
    let mut plan = DdlPlan {
        atomic: true,
        ..DdlPlan::default()
    };
    let mut scratch = Session::connect(
        &Target::Sqlite {
            path: ":memory:".into(),
        },
        "",
        crate::Guard::default(),
    )
    .await?;
    // Primero las tablas: los triggers y las vistas pueden mencionarlas.
    let all = catalog
        .rows("SELECT sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY type <> 'table', type <> 'index', type <> 'view', rowid")
        .await?;
    for sql in all.iter().filter_map(|r| r[0].as_deref()) {
        // Una tabla virtual puede necesitar una extensión que aquí no está.
        let _ = scratch.conn.run(sql).await;
    }
    for (n, change) in changes.iter().enumerate() {
        warnings(Engine::Sqlite, change, &mut plan);
        let start = plan.steps.len();
        match change {
            Change::AlterColumn { .. }
            | Change::AddPrimaryKey { .. }
            | Change::DropPrimaryKey { .. }
            | Change::AddForeignKey { .. }
            | Change::DropForeignKey { .. } => rebuild(&mut scratch, change, &mut plan).await?,
            // `ALTER TABLE` no puede quitar una columna que otra cosa usa: da un error claro.
            Change::DropColumn { table, column } => plan.push(format!(
                "ALTER TABLE {} DROP COLUMN {}",
                name(table, Engine::Sqlite),
                quote(column, Engine::Sqlite)
            )),
            Change::RenameColumn { table, column, to } if !to.trim().is_empty() => {
                plan.push(format!(
                    "ALTER TABLE {} RENAME COLUMN {} TO {}",
                    name(table, Engine::Sqlite),
                    quote(column, Engine::Sqlite),
                    quote(to, Engine::Sqlite)
                ));
            }
            Change::DropIndex { index, .. } if index.starts_with("sqlite_autoindex") => {
                return Err(Error::Other(
                    "Ese índice pertenece a una restricción UNIQUE de la tabla.".into(),
                ));
            }
            Change::DropIndex { index, .. } => {
                plan.push(format!("DROP INDEX {}", quote(index, Engine::Sqlite)));
            }
            other => {
                // Estos cambios no consultan el modelo.
                let w = std::mem::take(&mut plan.warnings);
                one(Engine::Sqlite, &[], other, &mut plan)?;
                plan.warnings = w;
            }
        }
        for step in &mut plan.steps[start..] {
            step.change = n;
            scratch.conn.run(&step.sql).await?;
        }
    }
    let _ = scratch.close().await;
    Ok(plan)
}

async fn master(s: &mut Session, sql: &str) -> Result<Vec<String>> {
    let rows = s.conn.fetch(sql, usize::MAX).await?.rows;
    Ok(rows.into_iter().filter_map(|mut r| r[0].take()).collect())
}

async fn rebuild(s: &mut Session, change: &Change, plan: &mut DdlPlan) -> Result<()> {
    let e = Engine::Sqlite;
    let t = change.table();
    let lit = literal(&t.name, e);
    let original = master(
        s,
        &format!("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = {lit}"),
    )
    .await?
    .pop()
    .ok_or_else(|| Error::Other(format!("No existe la tabla {}.", t.name)))?;
    let Some(mut table) = parse_table(&original) else {
        return Err(Error::Other(format!(
            "Balam no entiende toda la definición de {} y no la recreará, para no perder nada. Hazlo con SQL.",
            t.name
        )));
    };
    edit_table(&mut table, change)?;
    let temp = format!("balam_{}", t.name);
    table.name = parse_table(&format!("CREATE TABLE {} (a)", quote(&temp, e)))
        .expect("nombre entre comillas")
        .name;
    let copied = master(
        s,
        &format!("SELECT name FROM pragma_table_xinfo({lit}) WHERE hidden = 0 ORDER BY cid"),
    )
    .await?;
    let copied = list(&copied, e)?;
    // Los índices y triggers desaparecen con la tabla vieja.
    let extras = master(
        s,
        &format!("SELECT sql FROM sqlite_master WHERE tbl_name = {lit} AND type IN ('index', 'trigger') AND sql IS NOT NULL ORDER BY type, rowid"),
    )
    .await?;
    let sequence = original.to_uppercase().contains("AUTOINCREMENT");

    plan.push(table.to_string());
    plan.push(format!(
        "INSERT INTO {} ({copied}) SELECT {copied} FROM {}",
        quote(&temp, e),
        quote(&t.name, e)
    ));
    if sequence {
        // El contador no debe volver a usar números ya entregados.
        plan.push(format!(
            "UPDATE sqlite_sequence SET seq = (SELECT seq FROM sqlite_sequence WHERE name = {lit}) WHERE name = {} AND EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = {lit})",
            literal(&temp, e)
        ));
    }
    plan.push(format!("DROP TABLE {}", quote(&t.name, e)));
    // Así el renombrado no toca las vistas ni las llaves de otras tablas, que usan el nombre final.
    plan.push("PRAGMA legacy_alter_table = ON");
    plan.push(format!(
        "ALTER TABLE {} RENAME TO {}",
        quote(&temp, e),
        quote(&t.name, e)
    ));
    plan.push("PRAGMA legacy_alter_table = OFF");
    for sql in extras {
        plan.push(sql);
    }
    plan.warn(format!(
        "SQLite no sabe hacer este cambio: {} se recrea completa, con sus datos, índices y triggers.",
        t.name
    ));
    Ok(())
}

fn parse_table(sql: &str) -> Option<CreateTable> {
    match Parser::parse_sql(&SQLiteDialect {}, sql).ok()?.pop()? {
        Statement::CreateTable(t) if t.query.is_none() => {
            // Lo que se escribe debe entenderse igual que lo que se leyó.
            let again = Parser::parse_sql(&SQLiteDialect {}, &t.to_string())
                .ok()?
                .pop()?;
            (again.to_string() == t.to_string()).then_some(t)
        }
        _ => None,
    }
}

fn edit_table(table: &mut CreateTable, change: &Change) -> Result<()> {
    let e = Engine::Sqlite;
    // Cada pieza nueva se toma de una tabla de muestra ya analizada.
    let sample = |body: String| {
        parse_table(&format!("CREATE TABLE x ({body})"))
            .ok_or_else(|| Error::Other("No se entiende la definición nueva.".into()))
    };
    let same = |a: &sqlparser::ast::Ident, b: &str| a.value.eq_ignore_ascii_case(b);
    match change {
        Change::AlterColumn { column: new, .. } => {
            let mut fresh = sample(column(new, e)?)?.columns.remove(0);
            let old = table
                .columns
                .iter_mut()
                .find(|c| same(&c.name, &new.name))
                .ok_or_else(|| Error::Other(format!("No existe la columna {}.", new.name)))?;
            if old
                .options
                .iter()
                .any(|o| matches!(o.option, ColumnOption::Generated { .. }))
            {
                return Err(Error::Other(
                    "Es una columna calculada: modifícala con SQL.".into(),
                ));
            }
            old.data_type = fresh.data_type;
            old.options.retain(|o| {
                !matches!(
                    o.option,
                    ColumnOption::Null | ColumnOption::NotNull | ColumnOption::Default(_)
                )
            });
            old.options.append(&mut fresh.options);
        }
        Change::AddPrimaryKey { columns, .. } => {
            let key = sample(format!("a, PRIMARY KEY ({})", list(columns, e)?))?;
            table.constraints.extend(key.constraints);
        }
        Change::DropPrimaryKey { .. } => {
            table
                .constraints
                .retain(|c| !matches!(c, TableConstraint::PrimaryKey(_)));
            for c in &mut table.columns {
                c.options.retain(|o| {
                    let text = o.option.to_string().to_uppercase();
                    !text.starts_with("PRIMARY KEY") && text != "AUTOINCREMENT"
                });
            }
        }
        Change::AddForeignKey { table: t, key } => {
            let fk = sample(format!("a, {}", foreign_key(t, key, e)?))?;
            table.constraints.extend(fk.constraints);
        }
        Change::DropForeignKey { key, .. } => {
            let wanted: Vec<_> = key.columns.iter().map(|c| c.to_lowercase()).collect();
            let target = key.ref_table.to_lowercase();
            let last = |n: &sqlparser::ast::ObjectName| {
                n.0.last()
                    .map(|p| {
                        p.to_string()
                            .replace(['"', '`', '[', ']'], "")
                            .to_lowercase()
                    })
                    .unwrap_or_default()
            };
            let before = table.to_string();
            table.constraints.retain(|c| match c {
                TableConstraint::ForeignKey(f) => {
                    let columns: Vec<_> =
                        f.columns.iter().map(|c| c.value.to_lowercase()).collect();
                    columns != wanted || last(&f.foreign_table) != target
                }
                _ => true,
            });
            if let [only] = key.columns.as_slice() {
                for c in table.columns.iter_mut().filter(|c| same(&c.name, only)) {
                    c.options.retain(|o| match &o.option {
                        ColumnOption::ForeignKey(f) => last(&f.foreign_table) != target,
                        _ => true,
                    });
                }
            }
            if table.to_string() == before {
                return Err(Error::Other("No se encontró esa relación.".into()));
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

// --- Aplicar ------------------------------------------------------------------------------

impl Session {
    /// El SQL y los avisos de los cambios. No modifica nada.
    pub async fn plan_schema(&mut self, changes: &[Change]) -> Result<DdlPlan> {
        let e = self.target().engine();
        let mut catalog = self.catalog().await?;
        let plan = match e {
            Engine::Sqlite => sqlite_plan(&mut catalog, changes).await,
            _ => {
                let tables: HashSet<_> = changes
                    .iter()
                    .map(|c| (&c.table().schema, &c.table().name))
                    .collect();
                let only = match tables.iter().next() {
                    Some((s, t)) if tables.len() == 1 => Some((s.as_str(), t.as_str())),
                    _ => None,
                };
                let model = catalog.schema(only).await;
                model.and_then(|m| generate(e, &m, changes))
            }
        };
        let _ = catalog.close().await;
        plan
    }

    /// Aplica los cambios juntos. Siempre pregunta antes, con el SQL exacto.
    pub async fn apply_schema(
        &mut self,
        changes: &[Change],
        confirmation: Option<&Confirmation>,
    ) -> Result<SchemaApplied> {
        if self.transaction().state != TxState::None {
            return Err(Error::Other(
                "Confirma o revierte la transacción abierta antes de cambiar la estructura.".into(),
            ));
        }
        let plan = self.plan_schema(changes).await?;
        if plan.steps.is_empty() {
            return Err(Error::Other("No hay cambios.".into()));
        }
        self.apply_plan(changes, &plan, confirmation).await
    }

    pub(crate) async fn apply_plan(
        &mut self,
        changes: &[Change],
        plan: &DdlPlan,
        confirmation: Option<&Confirmation>,
    ) -> Result<SchemaApplied> {
        let destructive = changes.iter().any(|c| {
            matches!(
                c,
                Change::Raw { .. }
                    | Change::DropTable { .. }
                    | Change::DropColumn { .. }
                    | Change::AlterColumn { .. }
                    | Change::DropPrimaryKey { .. }
            )
        });
        let risk = if destructive {
            Risk::Destructive
        } else {
            Risk::Write
        };
        if let Some(question) = self.gate(risk, false, true, &plan.sql(), confirmation)? {
            return Ok(SchemaApplied::Question(question));
        }
        let e = self.target().engine();
        // Un bloqueo que no llega no debe dejar a los demás formados detrás de este cambio.
        let (before, after) = match e {
            Engine::Postgres => ("SET lock_timeout = '5s'", "RESET lock_timeout"),
            Engine::Mysql => (
                "SET SESSION lock_wait_timeout = 5",
                "SET SESSION lock_wait_timeout = DEFAULT",
            ),
            Engine::Mssql => ("SET LOCK_TIMEOUT 5000", "SET LOCK_TIMEOUT -1"),
            // Solo se puede apagar fuera de la transacción. Se revisan todas al final.
            Engine::Sqlite => ("PRAGMA foreign_keys = OFF", "PRAGMA foreign_keys = ON"),
        };
        let canceller = self.canceller();
        let running = canceller.start();
        self.conn.run(before).await?;
        let mut applied: Vec<&Step> = Vec::new();
        let result = self.run_plan(plan, &mut applied).await;
        drop(running);
        if result.is_err() && (plan.atomic || e != Engine::Mysql) {
            // Sin transacción abierta falla, y no importa.
            let _ = self.conn.run("ROLLBACK").await;
            if e == Engine::Sqlite {
                let _ = self.conn.run("PRAGMA legacy_alter_table = OFF").await;
            }
        }
        let restored = self.conn.run(after).await;
        let probed = self.probe().await;
        match result {
            Err(e @ (Error::Lost | Error::CancelledWithReset)) => Err(e),
            Err(e) => Ok(SchemaApplied::Failed {
                error: e.to_string(),
                done: (0..changes.len())
                    .filter(|n| {
                        let of = |s: &&Step| s.change == *n;
                        let ran = applied.iter().filter(|s| of(s)).count();
                        ran > 0 && ran == plan.steps.iter().filter(of).count()
                    })
                    .collect(),
                applied: applied.iter().map(|s| s.sql.clone()).collect(),
            }),
            Ok(()) => {
                restored?;
                probed?;
                Ok(SchemaApplied::Done)
            }
        }
    }

    async fn run_plan<'a>(&mut self, plan: &'a DdlPlan, applied: &mut Vec<&'a Step>) -> Result<()> {
        let e = self.target().engine();
        let inside: Vec<_> = plan.steps.iter().filter(|s| !s.outside).collect();
        if plan.atomic && !inside.is_empty() {
            let broken = "SELECT COUNT(*) FROM pragma_foreign_key_check";
            let mut old = None;
            if e == Engine::Sqlite {
                old = Some(self.conn.run(broken).await?.rows);
            }
            self.conn.run(begin(e)).await?;
            for s in &inside {
                self.conn.run(&s.sql).await?;
            }
            if old.is_some() && old != Some(self.conn.run(broken).await?.rows) {
                return Err(Error::Other(
                    "Con este cambio habría filas que apuntan a otra que no existe.".into(),
                ));
            }
            self.conn.run("COMMIT").await?;
            applied.extend(inside);
        } else {
            for s in inside {
                self.conn.run(&s.sql).await?;
                applied.push(s);
            }
        }
        for s in plan.steps.iter().filter(|s| s.outside) {
            self.conn.run(&s.sql).await?;
            applied.push(s);
        }
        Ok(())
    }

    /// Filas que impedirían crear la relación.
    pub async fn violations(&mut self, table: &TableRef, key: &ForeignKey) -> Result<QueryResult> {
        let e = self.target().engine();
        foreign_key(table, key, e)?;
        let target = TableRef {
            schema: key.ref_schema.clone(),
            name: key.ref_table.clone(),
        };
        let pairs = key.columns.iter().zip(&key.ref_columns);
        let on: Vec<_> = pairs
            .map(|(a, b)| format!("p.{} = h.{}", quote(b, e), quote(a, e)))
            .collect();
        // Con un nulo en cualquiera de sus columnas, la fila no apunta a nada y es válida.
        let set: Vec<_> = key
            .columns
            .iter()
            .map(|c| format!("h.{} IS NOT NULL", quote(c, e)))
            .collect();
        let (top, limit) = match e {
            Engine::Mssql => ("TOP 100 ", ""),
            _ => ("", " LIMIT 100"),
        };
        let sql = format!(
            "SELECT {top}h.* FROM {} h WHERE {} AND NOT EXISTS (SELECT 1 FROM {} p WHERE {}){limit}",
            name(table, e),
            set.join(" AND "),
            name(&target, e),
            on.join(" AND ")
        );
        let canceller = self.canceller();
        let running = canceller.start();
        let result = self.conn.run(&sql).await;
        drop(running);
        self.probe().await?;
        result
    }
}
