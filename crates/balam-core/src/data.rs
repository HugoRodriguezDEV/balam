//! Compara las filas de dos bases por su llave. El servidor resume cada bloque y solo
//! viajan las llaves de los bloques distintos.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
};

use serde::{Deserialize, Serialize};

use crate::{
    Confirmation, Engine, Error, Result, Session, TxState,
    catalog::{literal, quote},
    copy::{TablePlan, find, is_identity, looks_personal, model, sorted, writable},
    ddl::{Change, DdlPlan, SchemaApplied},
    export::reset_sequences,
    grid::{GridColumn, Stmt, TableRef, as_text, mssql_style, table_name},
    schema::{Action, TableSchema},
};

/// Diferencias que se guardan por tabla.
pub const MAX_ROWS: usize = 1000;
/// Tres cifras hexadecimales de la llave.
const BLOCKS: usize = 4096;
/// Bloques que se revisan en cada recorrido de la tabla.
const STEP: usize = 64;

type Cells = Vec<Option<String>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RowKind {
    /// Está en el origen y falta en el destino.
    New,
    Different,
    /// Solo está en el destino.
    Missing,
}

#[derive(Debug, Clone, Serialize)]
pub struct RowDifference {
    pub kind: RowKind,
    pub key: Cells,
    /// Cómo estaba en el destino.
    #[serde(skip)]
    hash: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TableData {
    pub table: TableRef,
    pub key: Vec<String>,
    /// Filas en el origen y en el destino.
    pub counts: (u64, u64),
    pub rows: Vec<RowDifference>,
    /// Hay más diferencias que las guardadas.
    pub more: bool,
    /// Por qué no se comparó, si no se pudo.
    pub skipped: Option<String>,
    /// Columnas que no se compararon, con su razón.
    pub notes: Vec<String>,
    /// Las que se comparan, y por tanto se migran.
    pub compared: Vec<String>,
    /// Parecen datos personales y no salen del origen mientras nadie las elija.
    pub personal: Vec<String>,
    #[serde(skip)]
    from: TableRef,
    #[serde(skip)]
    columns: Vec<(GridColumn, GridColumn)>,
    #[serde(skip)]
    schema: TableSchema,
}

/// Protege los datos personales del origen, salvo las columnas elegidas una por una.
#[derive(Debug, Clone, Default)]
pub struct Privacy {
    pub protect: bool,
    pub allowed: Vec<ColumnRef>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ColumnRef {
    pub table: TableRef,
    pub column: String,
}

impl Privacy {
    fn hides(&self, table: &TableRef, column: &str, kind: &str) -> bool {
        let chosen = |c: &ColumnRef| c.table == *table && c.column == column;
        self.protect && looks_personal(column, kind) && !self.allowed.iter().any(chosen)
    }
}

/// Filas elegidas, por su posición.
#[derive(Debug, Clone, Deserialize)]
pub struct Chosen {
    pub table: usize,
    pub rows: Vec<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CellPair {
    pub column: String,
    pub source: Option<String>,
    pub target: Option<String>,
    pub same: bool,
}

fn other(text: impl Into<String>) -> Error {
    Error::Other(text.into())
}

fn changed() -> Error {
    other("Las filas cambiaron desde la comparación. Compara otra vez antes de aplicar.")
}

/// El valor, escrito como SQL. En SQLite ya llega así.
fn value(v: &Option<String>, c: &GridColumn, e: Engine) -> String {
    let Some(v) = v else {
        return "NULL".into();
    };
    match e {
        Engine::Sqlite => v.clone(),
        Engine::Postgres => format!("{}::{}", literal(v, e), c.cast),
        // `0x` sin cifras no es válido.
        Engine::Mysql if c.binary && v == "0x" => "''".into(),
        Engine::Mysql | Engine::Mssql if c.binary => v.clone(),
        Engine::Mysql => literal(v, e),
        Engine::Mssql => format!(
            "CONVERT({}, {}{})",
            c.cast,
            literal(v, e),
            mssql_style(&c.cast)
        ),
    }
}

/// Resumen de varias columnas, hecho por el servidor. NULL y vacío dan resúmenes distintos.
fn digest(columns: &[&GridColumn], e: Engine) -> String {
    let parts: Vec<_> = columns
        .iter()
        .map(|c| match e {
            Engine::Mysql if c.binary => format!("IFNULL(MD5({}), '-')", quote(&c.name, e)),
            Engine::Mysql => format!("IFNULL(MD5({}), '-')", as_text(c, e)),
            Engine::Mssql => format!(
                "ISNULL(CONVERT(varchar(32), HASHBYTES('MD5', {}), 2), '-')",
                as_text(c, e)
            ),
            _ => as_text(c, e),
        })
        .collect();
    match e {
        Engine::Mysql => format!("MD5(CONCAT({}))", parts.join(", ")),
        Engine::Mssql => format!(
            "LOWER(CONVERT(varchar(32), HASHBYTES('MD5', CAST('' AS varchar(max)) + {}), 2))",
            parts.join(" + ")
        ),
        _ => format!("md5(ROW({})::text)", parts.join(", ")),
    }
}

/// Solo para SQLite, que no sabe resumir.
fn local(cells: &[Option<String>]) -> String {
    let mut h = DefaultHasher::new();
    cells.hash(&mut h);
    format!("{:016x}", h.finish())
}

fn block(hash: &str) -> usize {
    usize::from_str_radix(&hash[..3], 16).unwrap_or(0)
}

fn number(v: &Option<String>) -> Result<u128> {
    v.as_ref()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| other("El servidor no resumió la tabla."))
}

/// Una de las dos tablas.
struct Side<'a> {
    table: &'a TableRef,
    columns: Vec<&'a GridColumn>,
    keys: Vec<&'a GridColumn>,
}

impl<'a> Side<'a> {
    fn new(d: &'a TableData, source: bool) -> Self {
        let pick = |(a, b): &'a (GridColumn, GridColumn)| if source { a } else { b };
        let key = |c: &&GridColumn| d.key.contains(&c.name);
        Self {
            table: if source { &d.from } else { &d.table },
            columns: d.columns.iter().map(pick).collect(),
            keys: d.columns.iter().map(pick).filter(key).collect(),
        }
    }

    fn places(&self) -> Vec<usize> {
        let of = |k: &&GridColumn| self.columns.iter().position(|c| c.name == k.name);
        self.keys.iter().filter_map(of).collect()
    }

    /// Cuántas filas hay en cada bloque y la suma de sus resúmenes.
    async fn blocks(&self, s: &mut Session) -> Result<Vec<[u128; 3]>> {
        let e = s.target().engine();
        let mut out = vec![[0u128; 3]; BLOCKS];
        if e == Engine::Sqlite {
            let places = self.places();
            let all = s.whole(self.table, &self.owned());
            all.each(&mut s.conn, |row| {
                let key: Cells = places.iter().map(|i| row[*i].clone()).collect();
                let slot = &mut out[block(&local(&key))];
                slot[0] += 1;
                slot[1] += u64::from_str_radix(&local(&row), 16).unwrap_or(0) as u128;
                Ok(())
            })
            .await?;
            return Ok(out);
        }
        let part = |from: u8| match e {
            Engine::Postgres => {
                format!("SUM(('x' || substr(h, {from}, 8))::bit(32)::bigint)")
            }
            Engine::Mysql => format!("SUM(CAST(CONV(SUBSTR(h, {from}, 8), 16, 10) AS UNSIGNED))"),
            _ => format!("SUM(CAST(CONVERT(varbinary(4), SUBSTRING(h, {from}, 8), 2) AS bigint))"),
        };
        let count = if e == Engine::Mssql {
            "COUNT_BIG"
        } else {
            "COUNT"
        };
        let sql = format!(
            "SELECT {}, {}, {}, {} FROM (SELECT SUBSTRING({}, 1, 3) AS b, {} AS h FROM {}) x GROUP BY b",
            text("b", e),
            text(&format!("{count}(*)"), e),
            text(&part(1), e),
            text(&part(9), e),
            digest(&self.keys, e),
            digest(&self.columns, e),
            table_name(self.table, e),
        );
        Stmt::plain(sql, e)
            .each(&mut s.conn, |row| {
                let at = block(row[0].as_deref().unwrap_or("000"));
                out[at] = [number(&row[1])?, number(&row[2])?, number(&row[3])?];
                Ok(())
            })
            .await?;
        Ok(out)
    }

    fn owned(&self) -> Vec<GridColumn> {
        self.columns.iter().map(|c| (*c).clone()).collect()
    }

    /// Llave y resumen de las filas de esos bloques.
    async fn hashes(&self, s: &mut Session, blocks: &[usize]) -> Result<HashMap<Cells, String>> {
        let e = s.target().engine();
        let mut out = HashMap::new();
        if e == Engine::Sqlite {
            let places = self.places();
            let all = s.whole(self.table, &self.owned());
            all.each(&mut s.conn, |row| {
                let key: Cells = places.iter().map(|i| row[*i].clone()).collect();
                if blocks.contains(&block(&local(&key))) {
                    out.insert(key, local(&row));
                }
                Ok(())
            })
            .await?;
            return Ok(out);
        }
        let list: Vec<_> = blocks.iter().map(|b| format!("('{b:03x}')")).collect();
        let list = match e {
            // Con una lista simple, SQL Server repite el resumen de la fila por cada elemento.
            Engine::Mssql => format!("SELECT v FROM (VALUES {}) t(v)", list.join(", ")),
            _ => list.join(", "),
        };
        let filter = format!("SUBSTRING({}, 1, 3) IN ({list})", digest(&self.keys, e));
        self.keyed(s, &filter, &mut out).await?;
        Ok(out)
    }

    async fn keyed(
        &self,
        s: &mut Session,
        filter: &str,
        out: &mut HashMap<Cells, String>,
    ) -> Result<()> {
        let e = s.target().engine();
        let keys: Vec<_> = self.keys.iter().map(|c| as_text(c, e)).collect();
        let sql = format!(
            "SELECT {}, {} FROM {} WHERE {filter}",
            keys.join(", "),
            text(&digest(&self.columns, e), e),
            table_name(self.table, e),
        );
        Stmt::plain(sql, e)
            .each(&mut s.conn, |mut row| {
                let hash = row.pop().flatten().unwrap_or_default();
                out.insert(row, hash);
                Ok(())
            })
            .await
    }

    fn filter(&self, keys: &[&Cells], e: Engine) -> String {
        let one = |key: &&Cells| {
            let parts: Vec<_> = self
                .keys
                .iter()
                .zip(key.iter())
                .map(|(c, v)| match v {
                    // SQLite permite NULL en algunas llaves.
                    None => format!("{} IS NULL", quote(&c.name, e)),
                    Some(_) => format!("{} = {}", quote(&c.name, e), value(v, c, e)),
                })
                .collect();
            parts.join(" AND ")
        };
        let all: Vec<_> = keys.iter().map(|k| format!("({})", one(k))).collect();
        all.join(" OR ")
    }

    /// Las filas completas, por su llave.
    async fn rows(&self, s: &mut Session, keys: &[&Cells]) -> Result<HashMap<Cells, Cells>> {
        let e = s.target().engine();
        let places = self.places();
        let mut out = HashMap::new();
        for group in keys.chunks(100) {
            let list: Vec<_> = self
                .columns
                .iter()
                .map(|c| match e {
                    Engine::Sqlite => format!("quote({})", quote(&c.name, e)),
                    _ => as_text(c, e),
                })
                .collect();
            let sql = format!(
                "SELECT {} FROM {} WHERE {}",
                list.join(", "),
                table_name(self.table, e),
                self.filter(group, e)
            );
            Stmt::plain(sql, e)
                .each(&mut s.conn, |row| {
                    let key = places.iter().map(|i| row[*i].clone()).collect();
                    out.insert(key, row);
                    Ok(())
                })
                .await?;
        }
        Ok(out)
    }
}

/// Para que el resultado llegue como texto.
fn text(sql: &str, e: Engine) -> String {
    match e {
        Engine::Postgres => format!("({sql})::text"),
        Engine::Mysql => format!("CAST({sql} AS CHAR)"),
        _ => format!("CONVERT(nvarchar(max), {sql})"),
    }
}

/// Dentro de una tabla que se apunta a sí misma, primero las filas a las que otras apuntan.
fn parents_first(d: &TableData, rows: Vec<Cells>) -> Vec<Cells> {
    let t = &d.schema;
    let at = |name: &String| d.columns.iter().position(|c| c.1.name == *name);
    let own = t
        .foreign_keys
        .iter()
        .filter(|k| k.ref_schema == t.schema && k.ref_table == t.name);
    let links: Vec<(Vec<usize>, Vec<usize>)> = own
        .filter_map(|k| {
            let from: Option<Vec<_>> = k.columns.iter().map(at).collect();
            let to: Option<Vec<_>> = k.ref_columns.iter().map(at).collect();
            Some((from?, to?))
        })
        .collect();
    let pick =
        |r: &Cells, places: &[usize]| -> Cells { places.iter().map(|i| r[*i].clone()).collect() };
    let (mut left, mut out) = (rows, Vec::new());
    while !left.is_empty() {
        let waits = |r: &Cells| {
            links.iter().any(|(from, to)| {
                let wanted = pick(r, from);
                left.iter().any(|p| p != r && pick(p, to) == wanted)
            })
        };
        let ready: Vec<bool> = left.iter().map(|r| !waits(r)).collect();
        // Un ciclo: que decida el servidor.
        let stuck = !ready.contains(&true);
        let mut later = Vec::new();
        for (row, ready) in left.into_iter().zip(ready) {
            if ready || stuck {
                out.push(row);
            } else {
                later.push(row);
            }
        }
        left = later;
    }
    out
}

impl Session {
    /// Qué filas sobran, faltan o son distintas en cada tabla. Solo lee.
    pub async fn compare_data(
        &mut self,
        source: &mut Session,
        tables: &[TableRef],
        privacy: &Privacy,
    ) -> Result<Vec<TableData>> {
        let e = self.target().engine();
        if source.target().engine() != e {
            return Err(other("Las dos conexiones deben ser del mismo motor."));
        }
        if source.target() == self.target() {
            return Err(other("Las dos conexiones son la misma base."));
        }
        let (there, here) = (model(source).await?, model(self).await?);
        let (a, b) = (self.canceller(), source.canceller());
        let running = (a.start(), b.start());
        let mut out = Vec::new();
        for from in tables {
            if a.cancelled() {
                return Err(other("Comparación cancelada."));
            }
            let mut to = from.clone();
            if e == Engine::Mysql {
                to.schema = self.target().database_name();
            }
            let d = self
                .compare_table(source, from, &to, (&there, &here), privacy, &a)
                .await
                .map_err(|error| a.explain(error, "Comparación cancelada."))?;
            out.push(d);
        }
        drop(running);
        Ok(out)
    }

    async fn compare_table(
        &mut self,
        source: &mut Session,
        from: &TableRef,
        to: &TableRef,
        (there, here): (&[TableSchema], &[TableSchema]),
        privacy: &Privacy,
        canceller: &crate::Canceller,
    ) -> Result<TableData> {
        let e = self.target().engine();
        let mut d = TableData {
            table: to.clone(),
            key: vec![],
            counts: (0, 0),
            rows: vec![],
            more: false,
            skipped: None,
            notes: vec![],
            compared: vec![],
            personal: vec![],
            from: from.clone(),
            columns: vec![],
            schema: TableSchema::default(),
        };
        let (Some(a), Some(b)) = (find(there, from), find(here, to)) else {
            d.skipped = Some("No existe en los dos lados: migra primero la estructura.".into());
            return Ok(d);
        };
        d.schema = b.clone();
        let (left, right) = (source.describe(from).await?, self.describe(to).await?);
        let keys = |list: &[GridColumn]| -> Vec<String> {
            let keys = list.iter().filter(|c| c.key);
            keys.map(|c| c.name.clone()).collect()
        };
        d.key = keys(&right);
        if d.key.is_empty() {
            d.skipped = Some(
                "No tiene llave primaria ni única sin nulos: no hay forma de saber qué fila es cuál."
                    .into(),
            );
            return Ok(d);
        }
        let mut theirs = keys(&left);
        let mut ours = d.key.clone();
        theirs.sort();
        ours.sort();
        if theirs != ours {
            d.skipped = Some("Su llave es distinta en cada lado.".into());
            return Ok(d);
        }
        for c in &a.columns {
            let Some(mine) = b.columns.iter().find(|x| x.name == c.name) else {
                d.notes
                    .push(format!("{}: no existe en el destino.", c.name));
                continue;
            };
            let key = d.key.contains(&c.name);
            let pair = (
                left.iter().find(|x| x.name == c.name),
                right.iter().find(|x| x.name == c.name),
            );
            let (Some(x), Some(y)) = pair else { continue };
            if privacy.hides(to, &c.name, &c.kind) {
                d.personal.push(c.name.clone());
                continue;
            }
            let opaque = e == Engine::Mssql && (x.cast.is_empty() || y.cast.is_empty());
            let opaque = opaque || x.kind == "sql_variant" || y.kind == "sql_variant";
            if !writable(mine) || !key && is_identity(mine) {
                d.notes.push(format!("{}: la calcula el destino.", c.name));
            } else if opaque {
                d.notes
                    .push(format!("{}: {} no se compara.", c.name, y.kind));
            } else {
                d.columns.push((x.clone(), y.clone()));
            }
        }
        for c in &b.columns {
            if !a.columns.iter().any(|x| x.name == c.name) {
                d.notes.push(format!("{}: no existe en el origen.", c.name));
            }
        }
        if !d
            .key
            .iter()
            .all(|k| d.columns.iter().any(|c| c.1.name == *k))
        {
            d.skipped = Some(match d.key.iter().any(|k| d.personal.contains(k)) {
                true => "Su llave parece un dato personal: elígela para comparar.".into(),
                false => "Su llave la calcula el servidor.".into(),
            });
            return Ok(d);
        }
        // Las llaves, siempre en el orden de las columnas comparadas.
        d.key = d
            .columns
            .iter()
            .map(|c| c.1.name.clone())
            .filter(|n| d.key.contains(n))
            .collect();

        d.compared = d.columns.iter().map(|c| c.1.name.clone()).collect();

        let (mut rows, mut more) = (Vec::new(), false);
        let counts;
        {
            let (x, y) = (Side::new(&d, true), Side::new(&d, false));
            let (left, right) = (x.blocks(source).await?, y.blocks(self).await?);
            let total = |b: &[[u128; 3]]| b.iter().map(|b| b[0] as u64).sum();
            counts = (total(&left), total(&right));
            let different: Vec<_> = (0..BLOCKS).filter(|i| left[*i] != right[*i]).collect();
            for group in different.chunks(STEP) {
                if canceller.cancelled() {
                    return Err(other("Comparación cancelada."));
                }
                if rows.len() >= MAX_ROWS {
                    more = true;
                    break;
                }
                let theirs = x.hashes(source, group).await?;
                let mut ours = y.hashes(self, group).await?;
                for (key, hash) in theirs {
                    let old = ours.remove(&key);
                    if old.as_ref() != Some(&hash) {
                        let kind = match old {
                            Some(_) => RowKind::Different,
                            None => RowKind::New,
                        };
                        rows.push(RowDifference {
                            kind,
                            key,
                            hash: old,
                        });
                    }
                }
                rows.extend(ours.into_iter().map(|(key, hash)| RowDifference {
                    kind: RowKind::Missing,
                    key,
                    hash: Some(hash),
                }));
            }
        }
        more |= rows.len() > MAX_ROWS;
        // Un número se ordena como número.
        rows.sort_by_cached_key(|r| {
            let cell = |v: &Option<String>| {
                let n: Option<i128> = v.as_ref().and_then(|v| v.parse().ok());
                (n.is_none(), n, v.clone())
            };
            r.key.iter().map(cell).collect::<Vec<_>>()
        });
        rows.truncate(MAX_ROWS);
        (d.rows, d.more, d.counts) = (rows, more, counts);
        Ok(d)
    }

    /// Una fila en los dos lados, columna por columna.
    pub async fn row_pair(
        &mut self,
        source: &mut Session,
        d: &TableData,
        row: usize,
    ) -> Result<Vec<CellPair>> {
        let r = d.rows.get(row).ok_or_else(changed)?;
        let mut a = Side::new(d, true).rows(source, &[&r.key]).await?;
        let mut b = Side::new(d, false).rows(self, &[&r.key]).await?;
        let (a, b) = (a.remove(&r.key), b.remove(&r.key));
        let cell = |row: &Option<Cells>, i: usize| row.as_ref().and_then(|r| r[i].clone());
        Ok(d.columns
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let (source, target) = (cell(&a, i), cell(&b, i));
                CellPair {
                    column: c.1.name.clone(),
                    same: a.is_some() == b.is_some() && source == target,
                    source,
                    target,
                }
            })
            .collect())
    }

    /// El script de las filas elegidas: primero lo que se quita, al final lo que se agrega.
    pub async fn data_migration(
        &mut self,
        source: &mut Session,
        data: &[TableData],
        chosen: &[Chosen],
    ) -> Result<(Vec<Change>, DdlPlan)> {
        let e = self.target().engine();
        let mut picked: Vec<(&TableData, Vec<&RowDifference>)> = Vec::new();
        for c in chosen {
            let d = data.get(c.table).ok_or_else(changed)?;
            let rows: Option<Vec<_>> = c.rows.iter().map(|i| d.rows.get(*i)).collect();
            let rows = rows.ok_or_else(changed)?;
            if !rows.is_empty() {
                picked.push((d, rows));
            }
        }
        if picked.is_empty() {
            return Err(other("Elige al menos una fila."));
        }
        let here = model(self).await?;
        let plans: Vec<_> = picked
            .iter()
            .map(|(d, _)| TablePlan {
                from: d.from.clone(),
                to: d.table.clone(),
                columns: vec![],
            })
            .collect();
        let order = sorted(&here, &plans)?;
        let mut plan = DdlPlan {
            atomic: true,
            ..DdlPlan::default()
        };
        let (mut deletes, mut updates, mut inserts) = (Vec::new(), Vec::new(), Vec::new());
        for i in order {
            let (d, rows) = &picked[i];
            let (x, y) = (Side::new(d, true), Side::new(d, false));
            let name = table_name(&d.table, e);
            let keys = |kinds: &[RowKind]| -> Vec<&Cells> {
                let rows = rows.iter().filter(|r| kinds.contains(&r.kind));
                rows.map(|r| &r.key).collect()
            };
            let wanted = keys(&[RowKind::New, RowKind::Different]);
            let new = x.rows(source, &wanted).await?;
            let old = y
                .rows(self, &keys(&[RowKind::Different, RowKind::Missing]))
                .await?;
            let get = |from: &HashMap<Cells, Cells>, key: &Cells| {
                from.get(key).cloned().ok_or_else(changed)
            };

            let gone = keys(&[RowKind::Missing]);
            if !gone.is_empty() {
                let rows: Result<Vec<_>> = gone.iter().map(|k| get(&old, k)).collect();
                let mut own = Vec::new();
                let places = y.places();
                for row in parents_first(d, rows?).into_iter().rev() {
                    let key: Cells = places.iter().map(|i| row[*i].clone()).collect();
                    own.push(format!("DELETE FROM {name} WHERE {}", y.filter(&[&key], e)));
                }
                // Los hijos se quitan antes que sus padres.
                deletes.splice(0..0, own);
                for t in &here {
                    let hit = t.foreign_keys.iter().any(|k| {
                        k.ref_schema == d.table.schema
                            && k.ref_table == d.table.name
                            && matches!(k.on_delete, Action::Cascade | Action::SetNull)
                    });
                    if hit {
                        plan.warnings.push(format!(
                            "Quitar filas de {} también borra o vacía las de {} que apunten a ellas.",
                            d.table.name, t.name
                        ));
                    }
                }
            }
            for key in keys(&[RowKind::Different]) {
                let (new, old) = (get(&new, key)?, get(&old, key)?);
                let sets: Vec<_> = y
                    .columns
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| new[*i] != old[*i])
                    .map(|(i, c)| format!("{} = {}", quote(&c.name, e), value(&new[i], c, e)))
                    .collect();
                if sets.is_empty() {
                    return Err(changed());
                }
                updates.push(format!(
                    "UPDATE {name} SET {} WHERE {}",
                    sets.join(", "),
                    y.filter(&[key], e)
                ));
            }
            let fresh = keys(&[RowKind::New]);
            if fresh.is_empty() {
                continue;
            }
            let identity = d
                .schema
                .columns
                .iter()
                .any(|c| is_identity(c) && y.columns.iter().any(|x| x.name == c.name));
            let names: Vec<_> = y.columns.iter().map(|c| quote(&c.name, e)).collect();
            let over = match e {
                Engine::Postgres if identity => " OVERRIDING SYSTEM VALUE",
                _ => "",
            };
            if e == Engine::Mssql && identity {
                inserts.push(format!("SET IDENTITY_INSERT {name} ON"));
            }
            let rows: Result<Vec<_>> = fresh.iter().map(|k| get(&new, k)).collect();
            for row in parents_first(d, rows?) {
                let cells: Vec<_> = row
                    .iter()
                    .zip(&y.columns)
                    .map(|(v, c)| value(v, c, e))
                    .collect();
                inserts.push(format!(
                    "INSERT INTO {name} ({}){over} VALUES ({})",
                    names.join(", "),
                    cells.join(", ")
                ));
            }
            if e == Engine::Mssql && identity {
                inserts.push(format!("SET IDENTITY_INSERT {name} OFF"));
            }
            if e == Engine::Postgres {
                inserts.extend(reset_sequences(&name, &d.schema));
            }
        }
        let mut changes = Vec::new();
        for sql in deletes.into_iter().chain(updates).chain(inserts) {
            plan.push(sql.clone());
            plan.steps.last_mut().unwrap().change = changes.len();
            changes.push(Change::Raw {
                table: picked[0].0.table.clone(),
                sql,
            });
        }
        Ok((changes, plan))
    }

    /// Aplica el script si esas filas siguen como se compararon. Siempre pregunta antes.
    pub async fn migrate_data(
        &mut self,
        source: &mut Session,
        data: &[TableData],
        chosen: &[Chosen],
        confirmation: Option<&Confirmation>,
    ) -> Result<SchemaApplied> {
        if self.transaction().state != TxState::None {
            return Err(other("Termina la transacción abierta antes de migrar."));
        }
        for c in chosen {
            let d = data.get(c.table).ok_or_else(changed)?;
            let y = Side::new(d, false);
            let rows: Option<Vec<_>> = c.rows.iter().map(|i| d.rows.get(*i)).collect();
            for group in rows.ok_or_else(changed)?.chunks(100) {
                let keys: Vec<_> = group.iter().map(|r| &r.key).collect();
                let mut now = HashMap::new();
                let e = self.target().engine();
                if e == Engine::Sqlite {
                    let rows = y.rows(self, &keys).await?;
                    now.extend(rows.into_iter().map(|(k, r)| (k, local(&r))));
                } else {
                    y.keyed(self, &y.filter(&keys, e), &mut now).await?;
                }
                if group.iter().any(|r| now.get(&r.key) != r.hash.as_ref()) {
                    return Err(changed());
                }
            }
        }
        let (changes, plan) = self.data_migration(source, data, chosen).await?;
        self.apply_plan(&changes, &plan, confirmation).await
    }
}
