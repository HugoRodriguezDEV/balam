//! Compara dos bases del mismo motor y arma el script que deja el destino como el origen.
//! Comparar solo lee en ambos lados.

use std::collections::HashSet;

use serde::Serialize;

use crate::{
    Confirmation, Engine, Error, Result, Session, TxState,
    catalog::{Catalog, RoutineKind, literal, quote},
    copy::is_identity,
    ddl::{self, Change, DdlPlan, SchemaApplied},
    grid::TableRef,
    schema::{ColumnDef, ForeignKey, Index, TableSchema},
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Object {
    kind: Kind,
    schema: String,
    name: String,
    signature: String,
    create: String,
    /// Una vista de PostgreSQL solo se reemplaza en su lugar si conserva sus columnas.
    columns: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Type,
    Function,
    Procedure,
    View,
    Materialized,
    Trigger,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Type => "tipo",
            Self::Function => "función",
            Self::Procedure => "procedimiento",
            Self::View => "vista",
            Self::Materialized => "vista materializada",
            Self::Trigger => "trigger",
        }
    }
}

/// Lo que se comparó. Sirve también para saber si el destino cambió después.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    tables: Vec<TableSchema>,
    objects: Vec<Object>,
    /// El texto original de cada tabla, solo en SQLite.
    texts: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Difference {
    pub id: usize,
    pub object: String,
    pub text: String,
    /// Cómo está en cada lado, cuando ayuda a decidir.
    pub source: Option<String>,
    pub target: Option<String>,
    /// Puede perder datos o quitar algo: viene sin marcar.
    pub destructive: bool,
    /// Es un posible renombrado: elegirlo sustituye a estas otras.
    pub replaces: Vec<usize>,
    /// Balam no sabe escribir este cambio.
    pub problem: Option<String>,
    #[serde(skip)]
    changes: Vec<(Stage, Change)>,
    /// En PostgreSQL, la vista vieja impediría cambiar las tablas que usaba.
    #[serde(skip)]
    free: Option<(Stage, Change)>,
}

/// En este orden va el script, sin importar cómo se eligió.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    DropTrigger,
    DropView,
    DropRoutine,
    Type,
    Rename,
    DropLink,
    DropIndex,
    CreateTable,
    AddColumn,
    AlterColumn,
    /// Las calculadas usan a las demás, ya con su tipo final.
    AddComputed,
    DropKey,
    DropColumn,
    DropTable,
    DropType,
    AddKey,
    CreateIndex,
    AddLink,
    AddCheck,
    Routine,
    View,
    Trigger,
}

#[derive(Debug, Clone, Serialize)]
pub struct Comparison {
    pub differences: Vec<Difference>,
    pub notes: Vec<String>,
    #[serde(skip)]
    target: Snapshot,
}

fn other(text: impl Into<String>) -> Error {
    Error::Other(text.into())
}

fn at(t: &TableSchema) -> TableRef {
    TableRef {
        schema: t.schema.clone(),
        name: t.name.clone(),
    }
}

/// Dónde empieza la sentencia. En SQL Server los comentarios `/* */` se anidan.
fn skip_comments(sql: &str) -> usize {
    let mut at = 0;
    loop {
        let rest = &sql[at..];
        let blank = rest.len() - rest.trim_start().len();
        if blank > 0 {
            at += blank;
        } else if rest.starts_with("--") {
            at += rest.find('\n').unwrap_or(rest.len());
        } else if rest.starts_with("/*") {
            let mut depth = 0;
            loop {
                let rest = &sql[at..];
                if rest.starts_with("/*") {
                    (depth, at) = (depth + 1, at + 2);
                } else if rest.starts_with("*/") {
                    (depth, at) = (depth - 1, at + 2);
                } else {
                    at += rest.chars().next().map_or(0, char::len_utf8);
                }
                if depth == 0 || at >= sql.len() {
                    break;
                }
            }
        } else {
            return at;
        }
    }
}

/// `CREATE` por `CREATE OR ALTER`, o sin el dueño que trae MySQL. Los comentarios se respetan.
fn reword(sql: &str, e: Engine) -> String {
    let upper = sql.to_ascii_uppercase();
    match e {
        Engine::Mysql => {
            let Some(from) = upper.find("DEFINER=").filter(|i| *i < 12) else {
                return sql.to_owned();
            };
            let kinds = [" FUNCTION ", " PROCEDURE ", " TRIGGER "];
            let to = kinds.iter().filter_map(|k| upper[from..].find(k)).min();
            match to {
                Some(to) => format!("{}{}", &sql[..from], &sql[from + to + 1..]),
                None => sql.to_owned(),
            }
        }
        Engine::Mssql => {
            let at = skip_comments(sql);
            let word = upper[at..].starts_with("CREATE");
            let after = upper[at..].trim_start_matches("CREATE").trim_start();
            if !word || after.starts_with("OR ") {
                return sql.to_owned();
            }
            format!("{}CREATE OR ALTER{}", &sql[..at], &sql[at + 6..])
        }
        _ => sql.to_owned(),
    }
}

async fn snapshot(catalog: &mut Catalog, database: &str) -> Result<Snapshot> {
    let e = catalog.engine();
    let mut tables = catalog.schema(None).await?;
    for t in &mut tables {
        // En MySQL el esquema es la base, que en cada lado se llama distinto.
        if e == Engine::Mysql {
            for k in &mut t.foreign_keys {
                if k.ref_schema == t.schema {
                    k.ref_schema = database.to_owned();
                }
            }
            t.schema = database.to_owned();
        }
        for i in &mut t.indexes {
            (i.bytes, i.scans) = (None, None);
        }
    }
    let mut objects = Vec::new();
    let mut texts = Vec::new();
    let columns = catalog.columns(None).await?;
    let views = match e {
        Engine::Postgres => {
            "SELECT n.nspname, c.relname, c.relkind, pg_get_viewdef(c.oid) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE c.relkind IN ('v', 'm') AND n.nspname <> 'information_schema' AND n.nspname !~ '^pg_' \
             AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.objid = c.oid AND d.deptype = 'e') ORDER BY 1, 2"
        }
        Engine::Mysql => {
            "SELECT DATABASE(), table_name, security_type, REPLACE(view_definition, CONCAT('`', REPLACE(DATABASE(), '`', '``'), '`.'), '') \
             FROM information_schema.views WHERE table_schema = DATABASE() ORDER BY 2"
        }
        Engine::Mssql => {
            "SELECT SCHEMA_NAME(schema_id), name, 'v', OBJECT_DEFINITION(object_id) FROM sys.views WHERE is_ms_shipped = 0 ORDER BY 1, 2"
        }
        Engine::Sqlite => {
            "SELECT 'main', name, 'v', sql FROM sqlite_master WHERE type = 'view' ORDER BY 2"
        }
    };
    for r in catalog.rows(views).await? {
        let s = |i: usize| r[i].clone().unwrap_or_default();
        let schema = match e {
            Engine::Mysql => database.to_owned(),
            _ => s(0),
        };
        let name = s(1);
        let full = format!("{}.{}", quote(&schema, e), quote(&name, e));
        let body = s(3);
        let body = body.trim().trim_end_matches(';');
        if body.is_empty() {
            return Err(other(format!(
                "Tu usuario no puede ver la definición de la vista {name}. Compara con uno que sí pueda."
            )));
        }
        let kind = match s(2).as_str() {
            "m" => Kind::Materialized,
            _ => Kind::View,
        };
        let create = match e {
            Engine::Postgres if kind == Kind::Materialized => {
                format!("CREATE MATERIALIZED VIEW {full} AS {body}")
            }
            Engine::Postgres => format!("CREATE OR REPLACE VIEW {full} AS {body}"),
            Engine::Mysql => format!(
                "CREATE OR REPLACE SQL SECURITY {} VIEW {} AS {body}",
                s(2),
                quote(&name, e)
            ),
            _ => reword(body, e),
        };
        objects.push(Object {
            columns: columns
                .iter()
                .filter(|c| c.schema == s(0) && c.table == name)
                .map(|c| (c.name.clone(), c.kind.clone()))
                .collect(),
            kind,
            schema,
            name,
            signature: String::new(),
            create,
        });
    }
    // Lo que instala una extensión no se compara: se instala con ella.
    let mut extension = HashSet::new();
    if e == Engine::Postgres {
        let sql = "SELECT objid::text FROM pg_depend WHERE deptype = 'e' AND classid = 'pg_proc'::regclass";
        extension.extend(
            catalog
                .rows(sql)
                .await?
                .into_iter()
                .filter_map(|mut r| r[0].take()),
        );
        let sql = "SELECT n.nspname, t.typname, string_agg(quote_literal(e.enumlabel), ', ' ORDER BY e.enumsortorder) FROM pg_type t \
            JOIN pg_enum e ON e.enumtypid = t.oid JOIN pg_namespace n ON n.oid = t.typnamespace GROUP BY 1, 2 ORDER BY 1, 2";
        for r in catalog.rows(sql).await? {
            let s = |i: usize| r[i].clone().unwrap_or_default();
            objects.push(Object {
                kind: Kind::Type,
                create: format!(
                    "CREATE TYPE {}.{} AS ENUM ({})",
                    quote(&s(0), e),
                    quote(&s(1), e),
                    s(2)
                ),
                schema: s(0),
                name: s(1),
                signature: String::new(),
                columns: vec![],
            });
        }
    }
    for r in catalog.routines().await? {
        if extension.contains(&r.id) && r.kind != RoutineKind::Trigger {
            continue;
        }
        let create = reword(&catalog.definition(r.kind, &r.id).await?, e);
        objects.push(Object {
            kind: match r.kind {
                RoutineKind::Function => Kind::Function,
                RoutineKind::Procedure => Kind::Procedure,
                RoutineKind::Trigger => Kind::Trigger,
            },
            schema: match e {
                Engine::Mysql => database.to_owned(),
                _ => r.schema,
            },
            name: r.name,
            signature: r.signature,
            create: create.trim().trim_end_matches(';').to_owned(),
            columns: vec![],
        });
    }
    if e == Engine::Sqlite {
        let sql = "SELECT name, sql FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY 1";
        for mut r in catalog.rows(sql).await? {
            texts.push((
                r[0].take().unwrap_or_default(),
                r[1].take().unwrap_or_default(),
            ));
        }
    }
    Ok(Snapshot {
        tables,
        objects,
        texts,
    })
}

fn drop_object(o: &Object, e: Engine) -> String {
    let full = match e {
        Engine::Mysql | Engine::Sqlite => quote(&o.name, e),
        _ => format!("{}.{}", quote(&o.schema, e), quote(&o.name, e)),
    };
    match (o.kind, e) {
        (Kind::Trigger, Engine::Postgres) => format!(
            "DROP TRIGGER {} ON {}.{}",
            quote(&o.name, e),
            quote(&o.schema, e),
            quote(&o.signature, e)
        ),
        (Kind::Function, Engine::Postgres) => format!("DROP FUNCTION {full}({})", o.signature),
        (Kind::Procedure, Engine::Postgres) => format!("DROP PROCEDURE {full}({})", o.signature),
        (Kind::Type, _) => format!("DROP TYPE {full}"),
        (Kind::Function, _) => format!("DROP FUNCTION {full}"),
        (Kind::Procedure, _) => format!("DROP PROCEDURE {full}"),
        (Kind::View, _) => format!("DROP VIEW {full}"),
        (Kind::Materialized, _) => format!("DROP MATERIALIZED VIEW {full}"),
        (Kind::Trigger, _) => format!("DROP TRIGGER {full}"),
    }
}

fn stages(kind: Kind) -> (Stage, Stage) {
    match kind {
        Kind::Trigger => (Stage::DropTrigger, Stage::Trigger),
        Kind::View | Kind::Materialized => (Stage::DropView, Stage::View),
        // Un tipo se quita al final: las tablas lo usan.
        Kind::Type => (Stage::DropType, Stage::Type),
        Kind::Function | Kind::Procedure => (Stage::DropRoutine, Stage::Routine),
    }
}

/// Ignora los nombres que el motor inventa.
fn same_key(a: &ForeignKey, b: &ForeignKey) -> bool {
    let bare = |k: &ForeignKey| ForeignKey {
        name: String::new(),
        ..k.clone()
    };
    bare(a) == bare(b)
}

fn same_index(a: &Index, b: &Index, e: Engine) -> bool {
    let bare = |i: &Index| {
        let mut i = i.clone();
        if e == Engine::Mssql && i.constraint || i.name.starts_with("sqlite_autoindex") {
            i.name.clear();
        }
        // El modelo ya dice lo mismo, y las comillas pueden variar.
        if e == Engine::Sqlite && i.columns.iter().all(|c| c.name != "(expresión)") {
            i.definition = None;
        }
        i
    };
    bare(a) == bare(b)
}

fn same_column(a: &ColumnDef, b: &ColumnDef) -> bool {
    a.kind == b.kind && a.nullable == b.nullable && a.default == b.default
}

fn column_text(c: &ColumnDef) -> String {
    let default = c
        .default
        .as_ref()
        .map_or(String::new(), |d| format!(" DEFAULT {d}"));
    format!(
        "{}{}{default}{}{}",
        c.kind,
        if c.nullable { "" } else { " NOT NULL" },
        c.generated
            .as_ref()
            .map_or(String::new(), |g| format!(" {g}")),
        c.extra.trim_end(),
    )
}

fn key_text(k: &ForeignKey) -> String {
    format!(
        "({}) → {} ({})",
        k.columns.join(", "),
        k.ref_table,
        k.ref_columns.join(", ")
    )
}

struct Builder {
    e: Engine,
    out: Vec<Difference>,
}

impl Builder {
    fn add(
        &mut self,
        object: &str,
        text: impl Into<String>,
        destructive: bool,
        changes: Vec<(Stage, Change)>,
    ) -> &mut Difference {
        self.out.push(Difference {
            id: self.out.len(),
            object: object.to_owned(),
            text: text.into(),
            source: None,
            target: None,
            destructive,
            replaces: vec![],
            problem: None,
            changes,
            free: None,
        });
        self.out.last_mut().unwrap()
    }

    fn table(&mut self, a: &TableSchema, b: &TableSchema) {
        let e = self.e;
        let table = at(b);
        let object = format!("{}.{}", b.schema, b.name);
        let of = |list: &[ColumnDef], name: &str| list.iter().find(|c| c.name == name).cloned();
        let (mut added, mut dropped) = (Vec::new(), Vec::new());
        for c in &a.columns {
            match of(&b.columns, &c.name) {
                None => {
                    let mut new = c.clone();
                    if e == Engine::Postgres {
                        ddl::serial(&b.name, &mut new);
                    }
                    new.default_name = None;
                    let change = Change::AddColumn {
                        table: table.clone(),
                        column: new,
                    };
                    let text = format!("Agregar la columna {}: {}", c.name, column_text(c));
                    let stage = match c.generated.is_some() && !is_identity(c) {
                        true => Stage::AddComputed,
                        false => Stage::AddColumn,
                    };
                    let d = self.add(&object, text, false, vec![(stage, change)]);
                    if e == Engine::Sqlite && c.generated.is_some() {
                        d.problem = Some("Es calculada: créala con SQL.".into());
                    }
                    added.push((d.id, c));
                }
                Some(old) => {
                    let manual = c.generated != old.generated || c.extra != old.extra;
                    if same_column(c, &old) && !manual {
                        continue;
                    }
                    let change = Change::AlterColumn {
                        table: table.clone(),
                        column: ColumnDef {
                            default_name: old.default_name.clone(),
                            ..c.clone()
                        },
                    };
                    let text = format!("Cambiar la columna {}", c.name);
                    // Un tipo distinto puede recortar datos, y NOT NULL puede fallar.
                    let risky = c.kind != old.kind;
                    let d = self.add(&object, text, risky, vec![(Stage::AlterColumn, change)]);
                    d.source = Some(column_text(c));
                    d.target = Some(column_text(&old));
                    if manual || old.generated.is_some() {
                        d.problem = Some(
                            "Cambia la intercalación, el comentario o cómo se genera: hazlo con SQL."
                                .into(),
                        );
                    }
                }
            }
        }
        for c in &b.columns {
            if of(&a.columns, &c.name).is_none() {
                let change = Change::DropColumn {
                    table: table.clone(),
                    column: c.name.clone(),
                };
                let text = format!("Eliminar la columna {} y sus datos", c.name);
                let d = self.add(&object, text, true, vec![(Stage::DropColumn, change)]);
                dropped.push((d.id, c));
            }
        }
        for (add, new) in &added {
            let twin = dropped.iter().position(|(_, old)| old.kind == new.kind);
            let Some(i) = twin else { continue };
            let (drop, old) = dropped.remove(i);
            let change = Change::RenameColumn {
                table: table.clone(),
                column: old.name.clone(),
                to: new.name.clone(),
            };
            let text = format!(
                "¿Se renombró {} a {}? Conserva sus datos",
                old.name, new.name
            );
            let d = self.add(&object, text, true, vec![(Stage::Rename, change)]);
            d.replaces = vec![*add, drop];
        }

        let columns = |t: &TableSchema| t.primary_key.clone().map(|k| k.columns);
        if columns(a) != columns(b) {
            let mut changes = Vec::new();
            if b.primary_key.is_some() {
                let table = table.clone();
                changes.push((Stage::DropKey, Change::DropPrimaryKey { table }));
            }
            if let Some(columns) = columns(a) {
                let table = table.clone();
                changes.push((Stage::AddKey, Change::AddPrimaryKey { table, columns }));
            }
            let d = self.add(&object, "Cambiar la llave primaria", true, changes);
            d.source = columns(a).map(|c| c.join(", "));
            d.target = columns(b).map(|c| c.join(", "));
        }
        for k in &a.foreign_keys {
            if !b.foreign_keys.iter().any(|x| same_key(k, x)) {
                let change = Change::AddForeignKey {
                    table: table.clone(),
                    key: k.clone(),
                };
                let text = format!("Agregar la relación {}", key_text(k));
                self.add(&object, text, false, vec![(Stage::AddLink, change)]);
            }
        }
        for k in &b.foreign_keys {
            if !a.foreign_keys.iter().any(|x| same_key(k, x)) {
                let change = Change::DropForeignKey {
                    table: table.clone(),
                    key: k.clone(),
                };
                let text = format!("Quitar la relación {}", key_text(k));
                self.add(&object, text, true, vec![(Stage::DropLink, change)]);
            }
        }
        for i in &a.indexes {
            if b.indexes.iter().any(|x| same_index(i, x, e)) {
                continue;
            }
            let mut changes = Vec::new();
            let old = b.indexes.iter().find(|x| x.name == i.name);
            if old.is_some() {
                changes.push((
                    Stage::DropIndex,
                    Change::DropIndex {
                        table: table.clone(),
                        index: i.name.clone(),
                        concurrently: false,
                    },
                ));
            }
            changes.push((
                Stage::CreateIndex,
                Change::CreateIndex {
                    table: table.clone(),
                    index: i.clone(),
                    concurrently: false,
                },
            ));
            let verb = if old.is_some() { "Rehacer" } else { "Crear" };
            let d = self.add(
                &object,
                format!("{verb} el índice {}", i.name),
                false,
                changes,
            );
            if i.name.starts_with("sqlite_autoindex") {
                d.problem = Some("Es una restricción UNIQUE: cámbiala con SQL.".into());
            } else if i.definition.is_none() && i.columns.iter().any(|c| c.name == "(expresión)") {
                d.problem = Some("Es sobre una expresión: créalo con SQL.".into());
            }
        }
        for i in &b.indexes {
            let known = a
                .indexes
                .iter()
                .any(|x| same_index(i, x, e) || x.name == i.name);
            if !known {
                let change = Change::DropIndex {
                    table: table.clone(),
                    index: i.name.clone(),
                    concurrently: false,
                };
                let text = format!("Eliminar el índice {}", i.name);
                let d = self.add(&object, text, true, vec![(Stage::DropIndex, change)]);
                if i.name.starts_with("sqlite_autoindex") {
                    d.problem = Some("Es una restricción UNIQUE: cámbiala con SQL.".into());
                }
            }
        }
        let full = format!("{}.{}", quote(&b.schema, e), quote(&b.name, e));
        for c in &b.checks {
            if !a.checks.iter().any(|x| x.definition == c.definition) {
                let sql = format!("ALTER TABLE {full} DROP CONSTRAINT {}", quote(&c.name, e));
                let change = Change::Raw {
                    table: table.clone(),
                    sql,
                };
                let text = format!("Quitar la regla {}: {}", c.name, c.definition);
                self.add(&object, text, true, vec![(Stage::DropLink, change)]);
            }
        }
        for c in &a.checks {
            if !b.checks.iter().any(|x| x.definition == c.definition) {
                let sql = format!(
                    "ALTER TABLE {full} ADD CONSTRAINT {} {}",
                    quote(&c.name, e),
                    c.definition
                );
                let change = Change::Raw {
                    table: table.clone(),
                    sql,
                };
                let text = format!("Agregar la regla {}: {}", c.name, c.definition);
                self.add(&object, text, false, vec![(Stage::AddCheck, change)]);
            }
        }
    }

    fn tables(&mut self, a: &Snapshot, b: &Snapshot) {
        let e = self.e;
        let twin = |t: &TableSchema, list: &[TableSchema]| {
            list.iter()
                .find(|x| x.schema == t.schema && x.name == t.name)
                .cloned()
        };
        let mut created = Vec::new();
        for t in &a.tables {
            let object = format!("{}.{}", t.schema, t.name);
            if let Some(old) = twin(t, &b.tables) {
                let before = self.out.len();
                self.table(t, &old);
                let text = |s: &Snapshot| {
                    let found = s.texts.iter().find(|x| x.0 == t.name);
                    found.map(|x| x.1.clone()).unwrap_or_default()
                };
                // Reglas, intercalaciones y demás partes que el modelo no separa.
                if e == Engine::Sqlite
                    && before == self.out.len()
                    && unmodeled(&text(a)) != unmodeled(&text(b))
                {
                    let d = self.add(
                        &object,
                        "La definición tiene otras diferencias",
                        true,
                        vec![],
                    );
                    d.source = Some(text(a));
                    d.target = Some(text(b));
                    d.problem = Some("Balam no sabe qué parte cambió: hazlo con SQL.".into());
                }
                continue;
            }
            let mut changes = Vec::new();
            if e == Engine::Sqlite {
                let sql = a.texts.iter().find(|x| x.0 == t.name).map(|x| x.1.clone());
                changes.push((
                    Stage::CreateTable,
                    Change::Raw {
                        table: at(t),
                        sql: sql.unwrap_or_default(),
                    },
                ));
                for i in &t.indexes {
                    if !i.name.starts_with("sqlite_autoindex") {
                        changes.push((
                            Stage::CreateIndex,
                            Change::CreateIndex {
                                table: at(t),
                                index: i.clone(),
                                concurrently: false,
                            },
                        ));
                    }
                }
            } else {
                let (mut t, name) = (t.clone(), t.name.clone());
                let odd = |i: &Index| {
                    let opaque = i.columns.iter().any(|c| c.name == "(expresión)");
                    opaque && i.definition.is_none()
                };
                for i in t.indexes.iter().filter(|i| odd(i)) {
                    let text = format!("Crear el índice {} de {name}", i.name);
                    let d = self.add(&object, text, false, vec![]);
                    d.problem = Some("Es sobre una expresión: créalo con SQL.".into());
                }
                t.indexes.retain(|i| !odd(i));
                for c in ddl::recreate(std::slice::from_ref(&t)) {
                    let stage = match c {
                        Change::CreateTable { .. } => Stage::CreateTable,
                        Change::AddForeignKey { .. } => Stage::AddLink,
                        _ => Stage::CreateIndex,
                    };
                    changes.push((stage, c));
                }
            }
            let text = format!("Crear la tabla, con {} columnas", t.columns.len());
            let d = self.add(&object, text, false, changes);
            created.push((d.id, t));
        }
        let mut gone = Vec::new();
        for t in &b.tables {
            if twin(t, &a.tables).is_none() {
                let object = format!("{}.{}", t.schema, t.name);
                let change = Change::DropTable { table: at(t) };
                let text = "Eliminar la tabla y todos sus datos";
                let d = self.add(&object, text, true, vec![(Stage::DropTable, change)]);
                gone.push((d.id, t));
            }
        }
        let shape = |t: &TableSchema| -> Vec<(String, String)> {
            let columns = t.columns.iter();
            columns.map(|c| (c.name.clone(), c.kind.clone())).collect()
        };
        for (add, new) in created {
            let i = gone
                .iter()
                .position(|(_, old)| old.schema == new.schema && shape(old) == shape(new));
            let Some(i) = i else { continue };
            let (drop, old) = gone.remove(i);
            let change = Change::RenameTable {
                table: at(old),
                to: new.name.clone(),
            };
            let text = format!(
                "¿Se renombró {} a {}? Conserva sus datos",
                old.name, new.name
            );
            let object = format!("{}.{}", new.schema, new.name);
            let d = self.add(&object, text, true, vec![(Stage::Rename, change)]);
            d.replaces = vec![add, drop];
        }
    }

    fn objects(&mut self, a: &Snapshot, b: &Snapshot) {
        let e = self.e;
        let same = |x: &Object, y: &Object| {
            x.kind == y.kind
                && x.schema == y.schema
                && x.name == y.name
                && (x.signature == y.signature || e != Engine::Postgres)
        };
        let raw = |o: &Object, sql: String| Change::Raw {
            table: TableRef {
                schema: o.schema.clone(),
                name: o.name.clone(),
            },
            sql,
        };
        for o in &a.objects {
            let old = b.objects.iter().find(|x| same(x, o));
            if old.is_some_and(|x| squeeze(&x.create) == squeeze(&o.create)) {
                continue;
            }
            let (drop, make) = stages(o.kind);
            let label = format!("{}.{}", o.schema, o.name);
            let mut changes = Vec::new();
            let in_place = match (e, o.kind) {
                (Engine::Postgres, Kind::View) => {
                    old.is_some_and(|x| o.columns.starts_with(&x.columns))
                }
                (Engine::Postgres, Kind::Function | Kind::Procedure) => true,
                (Engine::Mysql, Kind::View) | (Engine::Mssql, _) => true,
                _ => false,
            };
            if let Some(old) = old.filter(|_| !in_place) {
                changes.push((drop, raw(old, drop_object(old, e))));
            }
            changes.push((make, raw(o, o.create.clone())));
            let verb = if old.is_some() { "Cambiar" } else { "Crear" };
            let text = format!("{verb} {} {}", o.kind.label(), o.signature);
            // Al recrearlo se pierden sus permisos, y falla si algo depende de él.
            let risky = old.is_some() && !in_place;
            let d = self.add(&label, text.trim_end(), risky, changes);
            d.source = Some(o.create.clone());
            d.target = old.map(|x| x.create.clone());
            if let (Engine::Postgres, Kind::View, Some(old), true) = (e, o.kind, old, in_place) {
                d.free = Some((drop, raw(old, drop_object(old, e))));
            }
            if o.kind == Kind::Type && old.is_some() {
                d.problem = Some("Agrega o quita los valores del tipo con SQL.".into());
            }
        }
        for o in &b.objects {
            if !a.objects.iter().any(|x| same(x, o)) {
                let change = raw(o, drop_object(o, e));
                let label = format!("{}.{}", o.schema, o.name);
                let text = format!("Eliminar {} {}", o.kind.label(), o.signature);
                let d = self.add(
                    &label,
                    text.trim_end(),
                    true,
                    vec![(stages(o.kind).0, change)],
                );
                d.target = Some(o.create.clone());
            }
        }
    }
}

/// Lo que el modelo de SQLite no separa: reglas, intercalaciones, columnas calculadas y opciones.
/// El orden y las comillas no importan.
fn unmodeled(sql: &str) -> Vec<String> {
    use sqlparser::tokenizer::{Token, Tokenizer};
    let Ok(tokens) = Tokenizer::new(ddl::dialect(Engine::Sqlite), sql).tokenize() else {
        return vec![squeeze(sql)];
    };
    let tokens: Vec<(bool, String)> = tokens
        .into_iter()
        .filter(|t| !matches!(t, Token::Whitespace(_)))
        .map(|t| match t {
            Token::Word(w) => (w.quote_style.is_none(), w.value.to_lowercase()),
            t => (false, t.to_string()),
        })
        .collect();
    let (mut out, mut depth, mut column) = (Vec::new(), 0, String::new());
    let mut i = 0;
    while i < tokens.len() {
        let (word, text) = &tokens[i];
        match text.as_str() {
            "(" => depth += 1,
            ")" => depth -= 1,
            _ => {}
        }
        if depth == 1 && matches!(text.as_str(), "(" | ",") {
            column = tokens.get(i + 1).map(|t| t.1.clone()).unwrap_or_default();
        }
        if *word && matches!(text.as_str(), "check" | "as") {
            let (mut inner, mut part) = (0, text.clone());
            while let Some((_, t)) = tokens.get(i + 1) {
                i += 1;
                part.push_str(&format!(" {t}"));
                match t.as_str() {
                    "(" => inner += 1,
                    ")" => inner -= 1,
                    _ => {}
                }
                if inner == 0 {
                    break;
                }
            }
            out.push(part);
        } else if *word && matches!(text.as_str(), "collate" | "conflict") {
            let next = tokens.get(i + 1).map(|t| t.1.as_str()).unwrap_or_default();
            out.push(format!("{column} {text} {next}"));
        } else if *word
            && matches!(
                text.as_str(),
                "autoincrement" | "strict" | "without" | "deferred"
            )
        {
            out.push(text.clone());
        }
        i += 1;
    }
    out.sort();
    out
}

/// El espacio de más no es una diferencia.
fn squeeze(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Comparison {
    fn new(e: Engine, a: &Snapshot, b: Snapshot) -> Self {
        let mut builder = Builder { e, out: vec![] };
        builder.tables(a, &b);
        builder.objects(a, &b);
        let mut notes = Vec::new();
        if e == Engine::Postgres {
            notes.push("No se comparan permisos, dueños, políticas de filas, secuencias sueltas, dominios ni extensiones.".into());
        } else {
            notes.push("No se comparan permisos ni opciones de almacenamiento.".into());
        }
        Self {
            differences: builder.out,
            notes,
            target: b,
        }
    }

    /// Los cambios elegidos, en un orden que respeta sus dependencias.
    fn changes(&self, e: Engine, chosen: &[usize]) -> Result<Vec<Change>> {
        let mut staged: Vec<&(Stage, Change)> = Vec::new();
        let mut replaced: HashSet<usize> = HashSet::new();
        for id in chosen {
            let d = self
                .differences
                .get(*id)
                .ok_or_else(|| other("Compara otra vez: esa diferencia ya no existe."))?;
            if let Some(p) = &d.problem {
                return Err(other(format!("{}: {}. {p}", d.object, d.text)));
            }
            replaced.extend(&d.replaces);
            staged.extend(&d.changes);
        }
        if let Some(id) = chosen.iter().find(|id| replaced.contains(id)) {
            let d = &self.differences[*id];
            return Err(other(format!(
                "Elegiste renombrar y también «{}» en {}. Deja solo una.",
                d.text, d.object
            )));
        }
        let touches = |s: &Stage| {
            use Stage::{AlterColumn, DropColumn, DropTable};
            matches!(s, AlterColumn | DropColumn | DropTable)
        };
        if staged.iter().any(|(s, _)| touches(s)) {
            let all = chosen.iter().map(|id| &self.differences[*id]);
            staged.extend(all.filter_map(|d| d.free.as_ref()));
        }
        staged.sort_by_key(|(s, _)| *s);

        let mut out = Vec::new();
        let schemas: HashSet<_> = self.target.tables.iter().map(|t| &t.schema).collect();
        let mut new: Vec<_> = staged
            .iter()
            .filter(|(s, _)| {
                use Stage::{CreateTable, Routine, Type, View};
                matches!(s, CreateTable | Routine | Type | View)
            })
            .map(|(_, c)| &c.table().schema)
            .filter(|s| !schemas.contains(s) && !["public", "dbo"].contains(&s.as_str()))
            .collect();
        new.sort();
        new.dedup();
        for schema in new {
            let name = quote(schema, e);
            let sql = match e {
                Engine::Postgres => format!("CREATE SCHEMA IF NOT EXISTS {name}"),
                Engine::Mssql => format!(
                    "IF SCHEMA_ID({}) IS NULL EXEC({})",
                    literal(schema, e),
                    literal(&format!("CREATE SCHEMA {name}"), e)
                ),
                _ => continue,
            };
            let table = TableRef {
                schema: schema.clone(),
                name: String::new(),
            };
            out.push(Change::Raw { table, sql });
        }
        let mut i = 0;
        while i < staged.len() {
            let stage = staged[i].0;
            let end = staged[i..]
                .iter()
                .position(|(s, _)| *s != stage)
                .map_or(staged.len(), |n| i + n);
            let group: Vec<Change> = staged[i..end].iter().map(|(_, c)| c.clone()).collect();
            out.extend(match stage {
                Stage::View | Stage::Routine | Stage::DropView => self.by_mention(stage, group),
                Stage::DropTable => self.children_first(group),
                _ => group,
            });
            i = end;
        }
        Ok(out)
    }

    /// Una vista que menciona a otra va después de ella; al eliminarlas, antes.
    fn by_mention(&self, stage: Stage, mut group: Vec<Change>) -> Vec<Change> {
        let text = |c: &Change| match c {
            Change::Raw { sql, table } if stage == Stage::DropView => {
                let known = self
                    .target
                    .objects
                    .iter()
                    .find(|o| o.schema == table.schema && o.name == table.name);
                known.map_or(sql.clone(), |o| o.create.clone())
            }
            Change::Raw { sql, .. } => sql.clone(),
            _ => String::new(),
        };
        let mut out: Vec<Change> = Vec::new();
        while !group.is_empty() {
            let next = (0..group.len())
                .find(|i| {
                    let mine = text(&group[*i]);
                    group.iter().enumerate().all(|(j, c)| {
                        let name = &c.table().name;
                        j == *i || *name == group[*i].table().name || !mentions(&mine, name)
                    })
                })
                .unwrap_or(0);
            out.push(group.remove(next));
        }
        if stage == Stage::DropView {
            out.reverse();
        }
        out
    }

    fn children_first(&self, mut group: Vec<Change>) -> Vec<Change> {
        let points = |from: &Change, to: &Change| {
            let (f, t) = (from.table(), to.table());
            let table = self
                .target
                .tables
                .iter()
                .find(|x| x.schema == f.schema && x.name == f.name);
            f != t
                && table.is_some_and(|x| {
                    let mut keys = x.foreign_keys.iter();
                    keys.any(|k| k.ref_schema == t.schema && k.ref_table == t.name)
                })
        };
        let mut out = Vec::new();
        while !group.is_empty() {
            let free = |c: &Change| !group.iter().any(|x| points(x, c));
            let next = group.iter().position(free).unwrap_or(0);
            out.push(group.remove(next));
        }
        out
    }
}

/// Como palabra completa.
fn mentions(sql: &str, name: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    sql.match_indices(name)
        .any(|(i, _)| !sql[..i].ends_with(part) && !sql[i + name.len()..].starts_with(part))
}

async fn look(s: &Session, database: &str) -> Result<Snapshot> {
    let mut catalog = s.catalog().await?;
    if catalog.engine() == Engine::Postgres {
        // Así cada definición nombra sus tablas con esquema y no depende de la sesión.
        catalog.rows("SET search_path = ''").await?;
    }
    let result = snapshot(&mut catalog, database).await;
    let _ = catalog.close().await;
    result
}

impl Session {
    /// Qué le falta o le sobra a esta base para quedar como `source`.
    pub async fn compare(&mut self, source: &Session) -> Result<Comparison> {
        let e = self.target().engine();
        if source.target().engine() != e {
            return Err(other("Las dos conexiones deben ser del mismo motor."));
        }
        if source.target() == self.target() {
            return Err(other("Las dos conexiones son la misma base."));
        }
        let database = self.target().database_name();
        let a = look(source, &database).await?;
        let b = look(self, &database).await?;
        Ok(Comparison::new(e, &a, b))
    }

    /// El script de lo elegido. No modifica nada.
    pub async fn migration(
        &mut self,
        c: &Comparison,
        chosen: &[usize],
    ) -> Result<(Vec<Change>, DdlPlan)> {
        let e = self.target().engine();
        let changes = c.changes(e, chosen)?;
        if changes.is_empty() {
            return Err(other("Elige al menos una diferencia."));
        }
        let mut plan = match e {
            Engine::Sqlite => {
                let mut catalog = self.catalog().await?;
                let plan = ddl::sqlite_plan(&mut catalog, &changes).await;
                let _ = catalog.close().await;
                plan?
            }
            _ => ddl::generate(e, &c.target.tables, &changes)?,
        };
        if plan.steps.iter().any(|s| s.sql.starts_with("DROP VIEW")) && e != Engine::Sqlite {
            plan.warnings
                .push("Las vistas que se quitan y se vuelven a crear pierden sus permisos.".into());
        }
        Ok((changes, plan))
    }

    /// Aplica el script si el destino sigue como se comparó. Siempre pregunta antes.
    pub async fn migrate(
        &mut self,
        c: &Comparison,
        chosen: &[usize],
        confirmation: Option<&Confirmation>,
    ) -> Result<SchemaApplied> {
        if self.transaction().state != TxState::None {
            return Err(other("Termina la transacción abierta antes de migrar."));
        }
        let database = self.target().database_name();
        if look(self, &database).await? != c.target {
            return Err(other(
                "El destino cambió desde la comparación. Compara otra vez antes de aplicar.",
            ));
        }
        let (changes, plan) = self.migration(c, chosen).await?;
        self.apply_plan(&changes, &plan, confirmation).await
    }
}

/// El script como archivo, para ejecutarlo con cualquier cliente.
pub fn script(plan: &DdlPlan, e: Engine, from: &str, to: &str) -> String {
    // Un nombre con un salto de línea se saldría del comentario.
    let (from, to) = (squeeze(from), squeeze(to));
    let mut out = format!("-- Deja {to} como {from}. Hecho por Balam; revísalo antes de usarlo.\n");
    let inside = plan.atomic && e != Engine::Mssql;
    match (e, inside) {
        (Engine::Sqlite, _) => out.push_str("PRAGMA foreign_keys = OFF;\nBEGIN;\n"),
        (Engine::Mssql, _) => {
            out.push_str("SET QUOTED_IDENTIFIER, XACT_ABORT ON;\nGO\nBEGIN TRANSACTION;\nGO\n");
        }
        (_, true) => out.push_str("BEGIN;\n"),
        _ => {}
    }
    for s in &plan.steps {
        match e {
            Engine::Mssql => out.push_str(&format!("{};\nGO\n", s.sql)),
            // El cliente de MySQL corta en cada `;`, también dentro de un procedimiento.
            Engine::Mysql if s.sql.contains(';') => {
                out.push_str(&format!("DELIMITER ;;\n{};;\nDELIMITER ;\n", s.sql));
            }
            _ => out.push_str(&format!("{};\n", s.sql)),
        }
    }
    match (e, inside) {
        (Engine::Sqlite, _) => out.push_str("COMMIT;\nPRAGMA foreign_keys = ON;\n"),
        (Engine::Mssql, _) => out.push_str("COMMIT;\nGO\n"),
        (_, true) => out.push_str("COMMIT;\n"),
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewords() {
        let sql = "-- CREATE VIEW vieja\n/* /* CREATE */ x */ create  view v as select 'CREATE' a";
        assert_eq!(
            reword(sql, Engine::Mssql),
            "-- CREATE VIEW vieja\n/* /* CREATE */ x */ CREATE OR ALTER  view v as select 'CREATE' a"
        );
        assert_eq!(
            reword(
                "CREATE DEFINER=`a b`@`%` FUNCTION `f`() RETURNS int RETURN 1",
                Engine::Mysql
            ),
            "CREATE FUNCTION `f`() RETURNS int RETURN 1"
        );
        let a = "CREATE TABLE t (a INT CHECK (a > 0), b TEXT COLLATE NOCASE) STRICT";
        let b = "CREATE TABLE \"t\" (\"b\" TEXT COLLATE nocase, a INT, CHECK (\"a\" > 0)) strict";
        assert_eq!(unmodeled(a), unmodeled(b));
        assert_ne!(unmodeled(a), unmodeled(&b.replace("> 0", "> 1")));
        assert!(mentions("select * from a.vista", "vista"));
        assert!(!mentions("select * from a.vista_2", "vista"));
    }
}
