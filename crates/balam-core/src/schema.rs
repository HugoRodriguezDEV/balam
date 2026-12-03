//! Modelo común del esquema: tablas, columnas, llaves e índices de los motores SQL.

use serde::{Deserialize, Serialize};

use crate::{
    Engine, Result,
    catalog::{Catalog, MSSQL_TYPE},
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableSchema {
    pub schema: String,
    pub name: String,
    pub columns: Vec<ColumnDef>,
    pub primary_key: Option<Key>,
    pub foreign_keys: Vec<ForeignKey>,
    pub indexes: Vec<Index>,
    #[serde(default)]
    pub checks: Vec<Check>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    /// Lo que va después de `CONSTRAINT nombre`.
    pub definition: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnDef {
    pub name: String,
    pub kind: String,
    pub nullable: bool,
    /// Expresión SQL tal como se escribiría después de `DEFAULT`.
    #[serde(default)]
    pub default: Option<String>,
    /// Calculada o de identidad: la cláusula que la define. Se conserva y no se modifica.
    #[serde(default)]
    pub generated: Option<String>,
    /// Lo que el motor exige repetir al modificar la columna, como su intercalación.
    #[serde(default)]
    pub extra: String,
    /// SQL Server guarda los valores por omisión como restricciones con nombre.
    #[serde(default)]
    pub default_name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Key {
    #[serde(default)]
    pub name: String,
    pub columns: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    #[default]
    NoAction,
    Restrict,
    Cascade,
    SetNull,
    SetDefault,
}

impl Action {
    pub(crate) fn sql(self) -> &'static str {
        match self {
            Self::NoAction => "NO ACTION",
            Self::Restrict => "RESTRICT",
            Self::Cascade => "CASCADE",
            Self::SetNull => "SET NULL",
            Self::SetDefault => "SET DEFAULT",
        }
    }

    fn parse(text: &str) -> Self {
        match text.to_uppercase().replace('_', " ").as_str() {
            "R" | "RESTRICT" => Self::Restrict,
            "C" | "CASCADE" => Self::Cascade,
            "N" | "SET NULL" => Self::SetNull,
            "D" | "SET DEFAULT" => Self::SetDefault,
            _ => Self::NoAction,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForeignKey {
    /// En SQLite no tienen nombre y se reconocen por sus columnas.
    #[serde(default)]
    pub name: String,
    pub columns: Vec<String>,
    pub ref_schema: String,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
    #[serde(default)]
    pub on_delete: Action,
    #[serde(default)]
    pub on_update: Action,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexColumn {
    /// Nombre de la columna, o la expresión si no es una columna.
    pub name: String,
    #[serde(default)]
    pub desc: bool,
    /// MySQL puede indexar solo el principio del texto.
    #[serde(default)]
    pub length: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub name: String,
    pub columns: Vec<IndexColumn>,
    #[serde(default)]
    pub unique: bool,
    /// Columnas que solo acompañan al índice (`INCLUDE`).
    #[serde(default)]
    pub include: Vec<String>,
    /// El tipo de índice, si no es el habitual del motor.
    #[serde(default)]
    pub method: Option<String>,
    /// Condición de un índice parcial.
    #[serde(default)]
    pub filter: Option<String>,
    /// Pertenece a una restricción `UNIQUE`: no se elimina como índice suelto.
    #[serde(default)]
    pub constraint: bool,
    /// PostgreSQL deja inválido un índice `CONCURRENTLY` que falló.
    #[serde(default)]
    pub invalid: bool,
    /// Cómo lo escribe el motor: conserva las expresiones y opciones que el modelo no separa.
    /// No sale a la interfaz ni se acepta de ella.
    #[serde(skip)]
    pub definition: Option<String>,
    #[serde(default)]
    pub bytes: Option<u64>,
    /// Veces que el motor lo usó desde que reinició sus estadísticas.
    #[serde(default)]
    pub scans: Option<u64>,
}

type Row = Vec<Option<String>>;

fn s(r: &Row, i: usize) -> String {
    r[i].clone().unwrap_or_default()
}

fn yes(r: &Row, i: usize) -> bool {
    matches!(r[i].as_deref(), Some("t" | "true" | "1"))
}

impl Catalog {
    /// Todas las tablas de la base actual, o solo una.
    pub async fn schema(&mut self, only: Option<(&str, &str)>) -> Result<Vec<TableSchema>> {
        // PostgreSQL falla con XX000 si alguien borra una tabla mientras se lee el catálogo, y
        // SQL Server puede sacrificar esta lectura. Solo se lee, así que repetir es seguro.
        for _ in 0..4 {
            match self.read_schema(only).await {
                Err(crate::Error::Deadlock(_)) => {}
                Err(e) if e.code().as_deref() == Some("XX000") => {}
                result => return result,
            }
        }
        self.read_schema(only).await
    }

    async fn read_schema(&mut self, only: Option<(&str, &str)>) -> Result<Vec<TableSchema>> {
        let e = self.engine();
        let [columns, keys, indexes] = match e {
            Engine::Postgres => PG,
            Engine::Mysql => MYSQL,
            Engine::Mssql => MSSQL,
            Engine::Sqlite => SQLITE,
        };
        let columns = columns.replace("{TYPE}", MSSQL_TYPE);
        let mysql8 = e == Engine::Mysql
            && !s(&self.rows("SELECT VERSION()").await?.remove(0), 0).contains("MariaDB");
        let mut out: Vec<TableSchema> = Vec::new();
        // Las tres consultas vienen ordenadas por esquema y tabla.
        let keep = |r: &Row| only.is_none_or(|(schema, t)| s(r, 0) == schema && s(r, 1) == t);
        for r in self.rows(&columns).await?.into_iter().filter(keep) {
            if out
                .last()
                .is_none_or(|t| t.schema != s(&r, 0) || t.name != s(&r, 1))
            {
                out.push(TableSchema {
                    schema: s(&r, 0),
                    name: s(&r, 1),
                    ..TableSchema::default()
                });
            }
            out.last_mut().unwrap().columns.push(ColumnDef {
                name: s(&r, 2),
                kind: s(&r, 3),
                nullable: yes(&r, 4),
                default: r[5].as_ref().map(|d| match d.starts_with('(') {
                    true if mysql8 => mysql_expression(d),
                    _ => d.clone(),
                }),
                generated: r[6].as_ref().map(|g| match mysql8 {
                    true => mysql_expression(g),
                    false => g.clone(),
                }),
                extra: s(&r, 7),
                default_name: r[8].clone(),
            });
        }
        let place: std::collections::HashMap<_, _> = out
            .iter()
            .enumerate()
            .map(|(i, t)| ((t.schema.clone(), t.name.clone()), i))
            .collect();

        for r in self.rows(keys).await? {
            let Some(&i) = place.get(&(s(&r, 0), s(&r, 1))) else {
                continue;
            };
            let t = &mut out[i];
            let (name, column) = (s(&r, 3), s(&r, 4));
            if r[2].as_deref() == Some("p") {
                let key = t.primary_key.get_or_insert_with(|| Key {
                    name,
                    columns: Vec::new(),
                });
                key.columns.push(column);
                continue;
            }
            if t.foreign_keys.last().is_none_or(|f| f.name != name) {
                t.foreign_keys.push(ForeignKey {
                    name,
                    ref_schema: s(&r, 5),
                    ref_table: s(&r, 6),
                    on_delete: Action::parse(&s(&r, 8)),
                    on_update: Action::parse(&s(&r, 9)),
                    ..ForeignKey::default()
                });
            }
            let f = t.foreign_keys.last_mut().unwrap();
            f.columns.push(column);
            f.ref_columns.extend(r[7].clone());
        }

        for r in self.rows(indexes).await? {
            let Some(&i) = place.get(&(s(&r, 0), s(&r, 1))) else {
                continue;
            };
            let t = &mut out[i];
            let name = s(&r, 2);
            if t.indexes.last().is_none_or(|x| x.name != name) {
                t.indexes.push(Index {
                    name,
                    unique: yes(&r, 5),
                    filter: r[6].clone(),
                    constraint: yes(&r, 7),
                    invalid: yes(&r, 8),
                    method: r[9].clone(),
                    definition: r[12].clone(),
                    ..Index::default()
                });
            }
            let index = t.indexes.last_mut().unwrap();
            if yes(&r, 10) {
                index.include.push(s(&r, 3));
                continue;
            }
            index.columns.push(IndexColumn {
                name: s(&r, 3),
                desc: yes(&r, 4),
                length: r[11].as_ref().and_then(|n| n.parse().ok()),
            });
        }
        // Cada motor y versión los publica distinto. Donde ninguna consulta sirve, no existen.
        for (attempt, sql) in checks(e).iter().enumerate() {
            let rows = match self.rows(sql).await {
                Ok(rows) => rows,
                Err(_) if e == Engine::Mysql => continue,
                Err(e) => return Err(e),
            };
            for r in rows {
                if let Some(&i) = place.get(&(s(&r, 0), s(&r, 1))) {
                    out[i].checks.push(Check {
                        name: s(&r, 2),
                        // MySQL 8 la guarda con una capa más de barras invertidas.
                        definition: match attempt {
                            1 => mysql_expression(&s(&r, 3)),
                            _ => s(&r, 3),
                        },
                    });
                }
            }
            break;
        }
        // `REFERENCES t` sin columnas apunta a la llave primaria de `t`.
        for i in 0..out.len() {
            for f in 0..out[i].foreign_keys.len() {
                let fk = &out[i].foreign_keys[f];
                if !fk.ref_columns.is_empty() {
                    continue;
                }
                let target = out
                    .iter()
                    .find(|t| t.name.eq_ignore_ascii_case(&fk.ref_table));
                if let Some(key) = target.and_then(|t| t.primary_key.clone()) {
                    out[i].foreign_keys[f].ref_columns = key.columns;
                }
            }
        }
        // El tamaño y el uso pueden exigir permisos: sin ellos, el resto sigue sirviendo.
        for sql in stats(e) {
            let Ok(rows) = self.rows(sql).await else {
                continue;
            };
            for r in rows {
                let Some(&i) = place.get(&(s(&r, 0), s(&r, 1))) else {
                    continue;
                };
                let name = s(&r, 2);
                if let Some(x) = out[i].indexes.iter_mut().find(|x| x.name == name) {
                    let number = |i: usize| r[i].as_ref().and_then(|n| n.parse().ok());
                    x.bytes = number(3).or(x.bytes);
                    x.scans = number(4).or(x.scans);
                }
            }
        }
        Ok(out)
    }
}

// Columnas: esquema, tabla, columna, tipo, admite nulos, valor por omisión, generada, extra,
//           nombre del valor por omisión.
// Llaves:   esquema, tabla, 'p' o 'f', nombre, columna, esquema, tabla y columna de destino,
//           al borrar, al actualizar.
// Índices:  esquema, tabla, índice, columna, descendente, único, filtro, de restricción, inválido,
//           tipo, incluida, prefijo.

const PG: [&str; 3] = [
    "SELECT n.nspname, c.relname, a.attname, format_type(a.atttypid, a.atttypmod), NOT a.attnotnull, \
     CASE WHEN a.attgenerated = '' THEN pg_get_expr(d.adbin, d.adrelid) END, CASE WHEN a.attgenerated <> '' THEN 'GENERATED ALWAYS AS (' || pg_get_expr(d.adbin, d.adrelid) || ') ' || CASE a.attgenerated WHEN 's' THEN 'STORED' ELSE 'VIRTUAL' END \
       WHEN a.attidentity = 'a' THEN 'GENERATED ALWAYS AS IDENTITY' WHEN a.attidentity = 'd' THEN 'GENERATED BY DEFAULT AS IDENTITY' END, \
     COALESCE((SELECT format(' COLLATE %I.%I', cn.nspname, o.collname) FROM pg_collation o JOIN pg_namespace cn ON cn.oid = o.collnamespace \
       JOIN pg_type y ON y.oid = a.atttypid WHERE o.oid = a.attcollation AND a.attcollation <> y.typcollation), ''), NULL::text \
     FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
     LEFT JOIN pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum \
     WHERE a.attnum > 0 AND NOT a.attisdropped AND c.relkind IN ('r', 'p') AND n.nspname <> 'information_schema' AND n.nspname !~ '^pg_' \
     ORDER BY 1, 2, a.attnum",
    "SELECT n.nspname, c.relname, k.contype, k.conname, a.attname, rn.nspname, r.relname, ra.attname, k.confdeltype, k.confupdtype \
     FROM pg_constraint k JOIN pg_class c ON c.oid = k.conrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
     CROSS JOIN LATERAL unnest(k.conkey, CASE WHEN k.contype = 'f' THEN k.confkey ELSE k.conkey END) WITH ORDINALITY u(a, b, i) \
     JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum = u.a \
     LEFT JOIN pg_class r ON r.oid = k.confrelid LEFT JOIN pg_namespace rn ON rn.oid = r.relnamespace \
     LEFT JOIN pg_attribute ra ON ra.attrelid = r.oid AND ra.attnum = u.b \
     WHERE k.contype IN ('p', 'f') ORDER BY 1, 2, 3, 4, u.i",
    "SELECT n.nspname, c.relname, x.relname, COALESCE(a.attname, pg_get_indexdef(i.indexrelid, u.i::int, true)), u.i <= i.indnkeyatts AND (i.indoption[u.i - 1] & 1) = 1, \
     i.indisunique, pg_get_expr(i.indpred, i.indrelid), EXISTS (SELECT 1 FROM pg_constraint k WHERE k.conindid = i.indexrelid AND k.contype IN ('u', 'x')), NOT i.indisvalid, \
     NULLIF(m.amname, 'btree'), u.i > i.indnkeyatts, NULL::int, pg_get_indexdef(i.indexrelid) \
     FROM pg_index i JOIN pg_class c ON c.oid = i.indrelid JOIN pg_class x ON x.oid = i.indexrelid JOIN pg_am m ON m.oid = x.relam JOIN pg_namespace n ON n.oid = c.relnamespace \
     CROSS JOIN LATERAL unnest(i.indkey::int2[]) WITH ORDINALITY u(n, i) \
     LEFT JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum = u.n AND u.n > 0 \
     WHERE NOT i.indisprimary AND c.relkind IN ('r', 'p') AND n.nspname !~ '^pg_' ORDER BY 1, 2, 3, u.i",
];

// MariaDB ya entrega el valor por omisión como expresión; MySQL, sin comillas.
const MYSQL: [&str; 3] = [
    "SELECT c.table_schema, c.table_name, c.column_name, c.column_type, c.is_nullable = 'YES', \
     CASE WHEN c.column_default IS NULL OR (VERSION() LIKE '%MariaDB%' AND c.column_default = 'NULL') THEN NULL \
       WHEN VERSION() LIKE '%MariaDB%' THEN c.column_default \
       WHEN c.extra LIKE '%DEFAULT_GENERATED%' AND c.column_default LIKE 'CURRENT_TIMESTAMP%' THEN c.column_default \
       WHEN c.extra LIKE '%DEFAULT_GENERATED%' THEN CONCAT('(', c.column_default, ')') \
       WHEN c.data_type = 'bit' THEN c.column_default ELSE QUOTE(c.column_default) END, \
     CASE WHEN c.extra LIKE '%auto_increment%' THEN 'AUTO_INCREMENT' WHEN COALESCE(c.generation_expression, '') <> '' \
       THEN CONCAT('GENERATED ALWAYS AS (', c.generation_expression, ') ', IF(c.extra LIKE '%VIRTUAL%', 'VIRTUAL', 'STORED')) END, \
     CONCAT(IF(c.collation_name IS NULL, '', CONCAT(' CHARACTER SET ', c.character_set_name, ' COLLATE ', c.collation_name)), '\\n', \
       IF(c.extra LIKE '%on update%', CONCAT(' ON UPDATE ', SUBSTRING(c.extra, LOCATE('on update', LOWER(c.extra)) + 10)), ''), \
       IF(c.column_comment = '', '', CONCAT(' COMMENT ', QUOTE(c.column_comment)))), NULL \
     FROM information_schema.columns c JOIN information_schema.tables t ON t.table_schema = c.table_schema AND t.table_name = c.table_name \
     WHERE c.table_schema = DATABASE() AND t.table_type = 'BASE TABLE' ORDER BY 1, 2, c.ordinal_position",
    "SELECT k.table_schema, k.table_name, IF(k.constraint_name = 'PRIMARY', 'p', 'f'), k.constraint_name, k.column_name, \
     k.referenced_table_schema, k.referenced_table_name, k.referenced_column_name, r.delete_rule, r.update_rule \
     FROM information_schema.key_column_usage k LEFT JOIN information_schema.referential_constraints r \
       ON r.constraint_schema = k.constraint_schema AND r.constraint_name = k.constraint_name AND r.table_name = k.table_name \
     WHERE k.table_schema = DATABASE() AND (k.constraint_name = 'PRIMARY' OR k.referenced_table_name IS NOT NULL) ORDER BY 1, 2, 3, 4, k.ordinal_position",
    "SELECT table_schema, table_name, index_name, COALESCE(column_name, '(expresión)'), COALESCE(collation = 'D', 0), non_unique = 0, NULL, 0, 0, \
     IF(index_type = 'BTREE', NULL, index_type), 0, sub_part, NULL \
     FROM information_schema.statistics WHERE table_schema = DATABASE() AND index_name <> 'PRIMARY' ORDER BY 1, 2, 3, seq_in_index",
];

const MSSQL: [&str; 3] = [
    "SELECT SCHEMA_NAME(o.schema_id), o.name, c.name, {TYPE}, c.is_nullable, d.definition, \
     CASE WHEN c.is_computed = 1 THEN (SELECT 'AS ' + p.definition + IIF(p.is_persisted = 1, ' PERSISTED', '') FROM sys.computed_columns p WHERE p.object_id = c.object_id AND p.column_id = c.column_id) \
       WHEN c.is_identity = 1 THEN (SELECT 'IDENTITY(' + CONVERT(varchar(40), p.seed_value) + ',' + CONVERT(varchar(40), p.increment_value) + ')' FROM sys.identity_columns p WHERE p.object_id = c.object_id AND p.column_id = c.column_id) \
       WHEN c.generated_always_type <> 0 THEN 'GENERATED ALWAYS AS ROW ' + IIF(c.generated_always_type = 1, 'START', 'END') WHEN y.name = 'timestamp' THEN '' END, \
     IIF(c.collation_name IS NULL, '', ' COLLATE ' + c.collation_name), d.name \
     FROM sys.columns c JOIN sys.tables o ON o.object_id = c.object_id JOIN sys.types y ON y.user_type_id = c.user_type_id \
     LEFT JOIN sys.default_constraints d ON d.object_id = c.default_object_id WHERE o.is_ms_shipped = 0 ORDER BY 1, 2, c.column_id",
    "SELECT SCHEMA_NAME(o.schema_id), o.name, 'p', i.name, c.name, NULL, NULL, NULL, NULL, NULL, k.key_ordinal AS n \
     FROM sys.indexes i JOIN sys.tables o ON o.object_id = i.object_id JOIN sys.index_columns k ON k.object_id = i.object_id AND k.index_id = i.index_id \
     JOIN sys.columns c ON c.object_id = k.object_id AND c.column_id = k.column_id WHERE i.is_primary_key = 1 AND o.is_ms_shipped = 0 \
     UNION ALL SELECT SCHEMA_NAME(o.schema_id), o.name, 'f', f.name, c.name, SCHEMA_NAME(r.schema_id), r.name, rc.name, \
     f.delete_referential_action_desc, f.update_referential_action_desc, k.constraint_column_id \
     FROM sys.foreign_keys f JOIN sys.tables o ON o.object_id = f.parent_object_id JOIN sys.tables r ON r.object_id = f.referenced_object_id \
     JOIN sys.foreign_key_columns k ON k.constraint_object_id = f.object_id \
     JOIN sys.columns c ON c.object_id = k.parent_object_id AND c.column_id = k.parent_column_id \
     JOIN sys.columns rc ON rc.object_id = k.referenced_object_id AND rc.column_id = k.referenced_column_id ORDER BY 1, 2, 3, 4, n",
    "SELECT SCHEMA_NAME(o.schema_id), o.name, i.name, c.name, k.is_descending_key, i.is_unique, i.filter_definition, i.is_unique_constraint, i.is_disabled, \
     NULLIF(i.type_desc, 'NONCLUSTERED'), k.is_included_column, NULL, NULL \
     FROM sys.indexes i JOIN sys.tables o ON o.object_id = i.object_id JOIN sys.index_columns k ON k.object_id = i.object_id AND k.index_id = i.index_id \
     JOIN sys.columns c ON c.object_id = k.object_id AND c.column_id = k.column_id \
     WHERE i.is_primary_key = 0 AND i.name IS NOT NULL AND i.type > 0 AND o.is_ms_shipped = 0 ORDER BY 1, 2, 3, k.is_included_column, k.key_ordinal, k.index_column_id",
];

// `hidden` es 2 o 3 en las columnas calculadas.
const SQLITE: [&str; 3] = [
    "SELECT 'main', m.name, c.name, c.type, c.\"notnull\" = 0 AND c.pk = 0, c.dflt_value, CASE WHEN c.hidden > 1 THEN 'GENERATED' END, '', NULL \
     FROM sqlite_master m JOIN pragma_table_xinfo(m.name) c WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite\\_%' ESCAPE '\\' AND c.hidden <> 1 \
     ORDER BY m.name, c.cid",
    "SELECT * FROM (SELECT 'main', m.name AS t, 'p' AS k, '' AS id, c.name, NULL, NULL, NULL, NULL, NULL, c.pk AS n FROM sqlite_master m JOIN pragma_table_info(m.name) c \
       WHERE m.type = 'table' AND c.pk > 0 \
     UNION ALL SELECT 'main', m.name, 'f', CAST(f.id AS TEXT), f.\"from\", 'main', f.\"table\", f.\"to\", f.on_delete, f.on_update, f.seq \
       FROM sqlite_master m JOIN pragma_foreign_key_list(m.name) f WHERE m.type = 'table') ORDER BY t, k, CAST(id AS INTEGER), n",
    "SELECT 'main', m.name, i.name, COALESCE(c.name, '(expresión)'), c.\"desc\", i.\"unique\", \
     CASE WHEN i.partial THEN TRIM(SUBSTR(x.sql, INSTR(UPPER(x.sql), ' WHERE ') + 7)) END, i.origin = 'u', 0, NULL, 0, NULL, x.sql \
     FROM sqlite_master m JOIN pragma_index_list(m.name) i JOIN pragma_index_xinfo(i.name) c LEFT JOIN sqlite_master x ON x.type = 'index' AND x.name = i.name \
     WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite\\_%' ESCAPE '\\' AND i.origin <> 'pk' AND c.key = 1 ORDER BY m.name, i.name, c.seqno",
];

/// MySQL 8 guarda las expresiones con una capa más de barras invertidas y con el juego de
/// caracteres delante de cada texto, que cambia solo al volver a crearlas.
fn mysql_expression(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        plain.push(if c == '\\' {
            chars.next().unwrap_or(c)
        } else {
            c
        });
    }
    let mut out = String::with_capacity(plain.len());
    let mut quote = None;
    let mut chars = plain.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some('\'') if c == '\\' => {
                out.push(c);
                out.extend(chars.next());
                continue;
            }
            Some(q) if q == c => quote = None,
            None if c == '\'' => {
                for set in ["_utf8mb4", "_utf8mb3", "_latin1"] {
                    if out.ends_with(set) {
                        out.truncate(out.len() - set.len());
                    }
                }
                quote = Some(c);
            }
            None if c == '`' => quote = Some(c),
            _ => {}
        }
        out.push(c);
    }
    out
}

/// Restricciones `CHECK`: esquema, tabla, nombre, definición. En SQLite viven en el `CREATE TABLE`.
fn checks(e: Engine) -> &'static [&'static str] {
    match e {
        Engine::Postgres => &[
            "SELECT n.nspname, c.relname, k.conname, pg_get_constraintdef(k.oid) FROM pg_constraint k JOIN pg_class c ON c.oid = k.conrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace WHERE k.contype = 'c' AND n.nspname !~ '^pg_' ORDER BY 1, 2, 3",
        ],
        // MariaDB repite los nombres entre tablas y por eso publica la tabla; MySQL no.
        Engine::Mysql => &[
            "SELECT constraint_schema, table_name, constraint_name, CONCAT('CHECK (', check_clause, ')') FROM information_schema.check_constraints \
             WHERE constraint_schema = DATABASE() ORDER BY 1, 2, 3",
            "SELECT t.table_schema, t.table_name, t.constraint_name, CONCAT('CHECK ', c.check_clause) FROM information_schema.check_constraints c \
             JOIN information_schema.table_constraints t ON t.constraint_schema = c.constraint_schema AND t.constraint_name = c.constraint_name \
             WHERE t.constraint_type = 'CHECK' AND t.table_schema = DATABASE() ORDER BY 1, 2, 3",
        ],
        Engine::Mssql => &[
            "SELECT SCHEMA_NAME(o.schema_id), o.name, c.name, 'CHECK ' + c.definition FROM sys.check_constraints c \
             JOIN sys.tables o ON o.object_id = c.parent_object_id ORDER BY 1, 2, 3",
        ],
        Engine::Sqlite => &[],
    }
}

/// Consultas que pueden fallar por permisos: esquema, tabla, índice, bytes, usos.
fn stats(e: Engine) -> &'static [&'static str] {
    match e {
        Engine::Postgres => &[
            "SELECT schemaname, relname, indexrelname, pg_relation_size(indexrelid), idx_scan FROM pg_stat_user_indexes",
        ],
        Engine::Mysql => &[
            "SELECT database_name, table_name, index_name, stat_value * @@innodb_page_size, NULL FROM mysql.innodb_index_stats \
             WHERE database_name = DATABASE() AND stat_name = 'size'",
            "SELECT object_schema, object_name, index_name, NULL, count_star FROM performance_schema.table_io_waits_summary_by_index_usage \
             WHERE object_schema = DATABASE() AND index_name IS NOT NULL",
        ],
        Engine::Mssql => &[
            "SELECT SCHEMA_NAME(o.schema_id), o.name, i.name, SUM(a.total_pages) * 8192, NULL FROM sys.indexes i JOIN sys.tables o ON o.object_id = i.object_id \
             JOIN sys.partitions p ON p.object_id = i.object_id AND p.index_id = i.index_id JOIN sys.allocation_units a ON a.container_id = p.hobt_id \
             WHERE i.name IS NOT NULL GROUP BY o.schema_id, o.name, i.name",
            "SELECT SCHEMA_NAME(o.schema_id), o.name, i.name, NULL, u.user_seeks + u.user_scans + u.user_lookups FROM sys.dm_db_index_usage_stats u \
             JOIN sys.indexes i ON i.object_id = u.object_id AND i.index_id = u.index_id JOIN sys.tables o ON o.object_id = i.object_id \
             WHERE u.database_id = DB_ID() AND i.name IS NOT NULL",
        ],
        Engine::Sqlite => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mysql_expressions() {
        assert_eq!(
            mysql_expression(r"(`_utf8mb4` <> _utf8mb4\'it\\\'s _latin1\\\\\')"),
            r"(`_utf8mb4` <> 'it\'s _latin1\\')"
        );
    }
}
