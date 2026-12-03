//! Copia datos de una conexión a otra del mismo motor. Todo o nada, y los datos
//! personales se enmascaran u omiten si así lo dice el plan.

use std::{
    collections::HashMap,
    future::poll_fn,
    hash::{BuildHasher, RandomState},
    sync::{Arc, Mutex},
    task::Poll,
};

use serde::{Deserialize, Serialize};

use crate::{
    Confirmation, Engine, Error, Execution, Result, Risk, Session, TxState,
    catalog::{literal, quote},
    export::reset_sequences,
    grid::{GridColumn, Stmt, TableRef, execute, table_name},
    import::{Row, attempt, batch},
    schema::{ColumnDef, TableSchema},
    session::begin,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Copy,
    /// Valores inventados con la misma forma. El mismo valor da siempre el mismo
    /// resultado dentro de una copia, así que las llaves siguen coincidiendo.
    Mask,
    Exclude,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnPlan {
    pub name: String,
    pub kind: String,
    /// Por su nombre o su tipo, puede tener datos personales.
    pub personal: bool,
    pub can_mask: bool,
    /// Sin valor, el destino rechazaría la fila.
    pub required: bool,
    pub action: Action,
    /// Por qué no se puede copiar, si no se puede.
    #[serde(default)]
    pub blocked: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TablePlan {
    pub from: TableRef,
    pub to: TableRef,
    pub columns: Vec<ColumnPlan>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Request {
    pub tables: Vec<TablePlan>,
    /// Vacía las tablas elegidas antes de copiar.
    #[serde(default)]
    pub replace: bool,
    /// Solo para producción: `WAIVER`, escrito por la persona.
    #[serde(default)]
    pub waiver: String,
}

pub const WAIVER: &str = "SIN RESPALDO";

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum Copied {
    Done {
        rows: Vec<(String, u64)>,
        /// Falta confirmar la transacción.
        open: bool,
    },
    #[serde(untagged)]
    Question(Execution),
}

fn other(text: impl Into<String>) -> Error {
    Error::Other(text.into())
}

/// `correoElectronico` y `correo_electrónico` dan las mismas palabras.
fn words(name: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut lower = false;
    for c in name.chars() {
        if !c.is_alphanumeric() || (c.is_uppercase() && lower) {
            out.push(String::new());
        }
        lower = c.is_lowercase();
        if c.is_alphanumeric() {
            let plain = match c.to_lowercase().next().unwrap_or(c) {
                'á' => 'a',
                'é' => 'e',
                'í' => 'i',
                'ó' => 'o',
                'ú' | 'ü' => 'u',
                'ñ' => 'n',
                c => c,
            };
            out.last_mut().unwrap().push(plain);
        }
    }
    out.retain(|w| !w.is_empty());
    out
}

/// Prefiere equivocarse por precaución: marcar de más solo cuesta un clic.
pub fn looks_personal(name: &str, kind: &str) -> bool {
    const EXACT: &[&str] = &[
        "tel", "cel", "rfc", "curp", "nss", "ssn", "ine", "dni", "cp", "zip", "ip", "dob", "pin",
        "cvv", "iban", "clabe", "lat", "lng", "lon", "sexo", "genero", "gender", "edad", "age",
        "foto", "photo", "firma", "user", "login", "pass", "pwd", "hash", "salt", "key", "llave",
    ];
    // Palabras largas: basta con que aparezcan, como en `correoelectronico`.
    const PARTS: &[&str] = &[
        "correo",
        "mail",
        "telefono",
        "phone",
        "celular",
        "movil",
        "mobile",
        "whatsapp",
        "nombre",
        "name",
        "apellido",
        "direccion",
        "address",
        "domicilio",
        "calle",
        "street",
        "colonia",
        "postal",
        "nacimiento",
        "birth",
        "contrasena",
        "password",
        "secret",
        "token",
        "tarjeta",
        "card",
        "cuenta",
        "account",
        "pasaporte",
        "passport",
        "licencia",
        "usuario",
        "username",
        "latitud",
        "longitud",
        "latitude",
        "longitude",
        "nota",
        "note",
        "comentario",
        "comment",
        "observacion",
        "salario",
        "sueldo",
        "salary",
        "diagnostico",
        "contacto",
        "contact",
    ];
    // Con un número dentro son una llave; con texto, casi siempre un nombre.
    const PEOPLE: &[&str] = &[
        "cliente",
        "customer",
        "client",
        "persona",
        "person",
        "paciente",
        "patient",
        "empleado",
        "employee",
        "alumno",
        "student",
        "contratante",
        "titular",
        "owner",
    ];
    let words = words(name);
    let whole = words.concat();
    let kind = kind.to_lowercase();
    words.iter().any(|w| EXACT.contains(&w.as_str()))
        || is_text(&kind) && words.iter().any(|w| PEOPLE.contains(&w.as_str()))
        || PARTS.iter().any(|p| whole.contains(p))
        // Pueden llevar cualquier cosa dentro.
        || ["json", "xml", "inet"].iter().any(|k| kind.contains(k))
}

fn is_text(kind: &str) -> bool {
    let kind = kind.to_lowercase();
    (kind.contains("char") || kind.contains("text") || kind.contains("clob"))
        && !kind.contains("[]")
}

struct Masker(RandomState);

impl Masker {
    /// Letras por letras y cifras por cifras. El secreto se olvida al terminar la copia,
    /// así que no se puede probar valor por valor hasta encontrar el original.
    fn mask(&self, text: &str) -> String {
        // Un correo de un dominio real podría llegar a alguien.
        if text.contains('@') {
            return format!("p{:x}@ejemplo.invalid", self.0.hash_one(text));
        }
        let letters = b"abcdefghijklmnopqrstuvwxyz";
        let mut pool = 0u64;
        text.chars()
            .enumerate()
            .map(|(i, c)| {
                if i % 8 == 0 {
                    pool = self.0.hash_one((i, text));
                }
                let byte = (pool & 0xff) as usize;
                pool >>= 8;
                if c.is_numeric() {
                    char::from(b'0' + (byte % 10) as u8)
                } else if c.is_uppercase() {
                    letters[byte % 26].to_ascii_uppercase() as char
                } else if c.is_alphabetic() {
                    letters[byte % 26] as char
                } else {
                    c
                }
            })
            .collect()
    }
}

/// Lo que el servidor calcula solo no se copia.
pub(crate) fn writable(c: &ColumnDef) -> bool {
    let generated = c.generated.as_deref().unwrap_or("IDENTITY").to_uppercase();
    generated.contains("IDENTITY") || generated == "AUTO_INCREMENT"
}

pub(crate) fn is_identity(c: &ColumnDef) -> bool {
    c.generated
        .as_ref()
        .is_some_and(|g| g.to_uppercase().contains("IDENTITY"))
}

pub(crate) async fn model(s: &Session) -> Result<Vec<TableSchema>> {
    let mut catalog = s.catalog().await?;
    let model = catalog.schema(None).await;
    let _ = catalog.close().await;
    model
}

pub(crate) fn find<'a>(model: &'a [TableSchema], t: &TableRef) -> Option<&'a TableSchema> {
    model
        .iter()
        .find(|m| m.schema == t.schema && m.name == t.name)
}

/// Primero las tablas a las que otras apuntan.
pub(crate) fn sorted(model: &[TableSchema], tables: &[TablePlan]) -> Result<Vec<usize>> {
    let place: HashMap<_, _> = tables
        .iter()
        .enumerate()
        .map(|(i, t)| ((t.to.schema.as_str(), t.to.name.as_str()), i))
        .collect();
    let parents: Vec<Vec<usize>> = tables
        .iter()
        .enumerate()
        .map(|(i, t)| {
            find(model, &t.to)
                .iter()
                .flat_map(|m| &m.foreign_keys)
                .filter_map(|k| place.get(&(k.ref_schema.as_str(), k.ref_table.as_str())))
                .copied()
                .filter(|p| *p != i)
                .collect()
        })
        .collect();
    let mut out: Vec<usize> = Vec::new();
    while out.len() < tables.len() {
        let next = (0..tables.len())
            .find(|i| !out.contains(i) && parents[*i].iter().all(|p| out.contains(p)));
        match next {
            Some(i) => out.push(i),
            None => {
                let names: Vec<_> = (0..tables.len())
                    .filter(|i| !out.contains(i))
                    .map(|i| tables[i].to.name.as_str())
                    .collect();
                return Err(other(format!(
                    "Estas tablas se apuntan entre sí y no hay un orden para copiarlas: {}.",
                    names.join(", ")
                )));
            }
        }
    }
    Ok(out)
}

impl Session {
    /// Qué pasará con cada columna. `protect`: los datos personales no pasan tal cual.
    pub async fn plan_copy(
        &mut self,
        source: &mut Session,
        tables: &[TableRef],
        protect: bool,
    ) -> Result<Vec<TablePlan>> {
        let e = self.target().engine();
        if source.target().engine() != e {
            return Err(other("Las dos conexiones deben ser del mismo motor."));
        }
        if source.target() == self.target() {
            return Err(other("El origen y el destino son la misma base."));
        }
        let (there, here) = (model(source).await?, model(self).await?);
        let mut out = Vec::new();
        for from in tables {
            let mut to = from.clone();
            if e == Engine::Mysql {
                to.schema = self.target().database_name();
            }
            let a = find(&there, from)
                .ok_or_else(|| other(format!("{} no existe en el origen.", from.name)))?;
            let b = find(&here, &to)
                .ok_or_else(|| other(format!("{} no existe en el destino.", to.name)))?;
            let columns = a.columns.iter().map(|c| {
                let target = b.columns.iter().find(|d| d.name == c.name);
                let blocked = match target {
                    None => Some("No existe en el destino.".to_owned()),
                    Some(d) if !writable(d) => Some("La calcula el destino.".to_owned()),
                    Some(_) => None,
                };
                let required = target
                    .is_some_and(|d| !d.nullable && d.default.is_none() && d.generated.is_none());
                let personal = looks_personal(&c.name, &c.kind);
                let can_mask = is_text(&c.kind);
                let action = match (blocked.is_some(), personal && protect, can_mask) {
                    (true, _, _) => Action::Exclude,
                    (_, false, _) => Action::Copy,
                    (_, _, true) => Action::Mask,
                    (_, _, false) => Action::Exclude,
                };
                ColumnPlan {
                    name: c.name.clone(),
                    kind: c.kind.clone(),
                    personal,
                    can_mask,
                    required,
                    action,
                    blocked,
                }
            });
            out.push(TablePlan {
                from: from.clone(),
                to,
                columns: columns.collect(),
            });
        }
        Ok(out)
    }

    /// `production`: el destino lo es, así que exige un respaldo en esta conexión o renunciar a él.
    pub async fn copy_from(
        &mut self,
        source: &mut Session,
        q: &Request,
        production: bool,
        confirmation: Option<&Confirmation>,
    ) -> Result<Copied> {
        let e = self.target().engine();
        if source.target().engine() != e || source.target() == self.target() {
            return Err(other("El origen debe ser otra base del mismo motor."));
        }
        if self.transaction().state != TxState::None {
            return Err(other("Termina la transacción abierta antes de copiar."));
        }
        if production && !self.backed_up && q.waiver != WAIVER {
            return Err(other(format!(
                "El destino es producción: respalda primero toda la base en esta conexión, o escribe {WAIVER}."
            )));
        }
        let here = model(self).await?;
        let order = sorted(&here, &q.tables)?;
        if q.replace {
            // Un borrado en cascada alcanzaría tablas que nadie eligió.
            for t in &here {
                let chosen =
                    |s: &str, n: &str| q.tables.iter().any(|p| p.to.schema == s && p.to.name == n);
                let hit = t
                    .foreign_keys
                    .iter()
                    .find(|k| chosen(&k.ref_schema, &k.ref_table));
                if let (Some(k), false) = (hit, chosen(&t.schema, &t.name)) {
                    return Err(other(format!(
                        "No se puede vaciar {}: {} apunta a ella. Elige también esa tabla.",
                        k.ref_table, t.name
                    )));
                }
            }
        }
        let sql = describe(source, self, q);
        let risk = if q.replace {
            Risk::Destructive
        } else {
            Risk::Write
        };
        if let Some(question) = self.gate(risk, false, true, &sql, confirmation)? {
            return Ok(Copied::Question(question));
        }

        source.freeze().await?;
        let mut rows = Vec::new();
        let (a, b) = (self.canceller(), source.canceller());
        let running = (a.start(), b.start());
        let result = async {
            self.conn.run(begin(e)).await?;
            if q.replace {
                for i in order.iter().rev() {
                    let sql = format!("DELETE FROM {}", table_name(&q.tables[*i].to, e));
                    self.conn.run(&sql).await?;
                }
            }
            let masker = Masker(RandomState::new());
            for i in order {
                let t = &q.tables[i];
                let target = find(&here, &t.to)
                    .ok_or_else(|| other(format!("{} no existe en el destino.", t.to.name)))?;
                let n = self.copy_table(source, t, target, &masker, &a).await?;
                rows.push((t.to.name.clone(), n));
            }
            Ok::<_, Error>(())
        }
        .await
        .map_err(|error| a.explain(error, "Copia cancelada. No se guardó nada."));
        drop(running);
        let _ = source.thaw().await;
        let open = self.transaction().manual;
        let end = match (&result, open) {
            (Err(_), _) => {
                let _ = self.conn.run("ROLLBACK").await;
                Ok(())
            }
            (Ok(()), true) => Ok(()),
            (Ok(()), false) => self.conn.run("COMMIT").await.map(drop),
        };
        let probed = self.probe().await;
        result?;
        end?;
        probed?;
        Ok(Copied::Done { rows, open })
    }

    async fn copy_table(
        &mut self,
        source: &mut Session,
        t: &TablePlan,
        target: &TableSchema,
        masker: &Masker,
        canceller: &crate::Canceller,
    ) -> Result<u64> {
        let e = self.target().engine();
        let (there, here) = (source.describe(&t.from).await?, self.describe(&t.to).await?);
        let (mut read, mut write, mut mask) = (Vec::new(), Vec::new(), Vec::new());
        for c in t.columns.iter().filter(|c| c.action != Action::Exclude) {
            let missing = || other(format!("La columna {}.{} ya no existe.", t.to.name, c.name));
            let there = there.iter().find(|x| x.name == c.name);
            if c.action == Action::Mask && !is_text(&c.kind) {
                return Err(other(format!("{} no se puede enmascarar.", c.name)));
            }
            read.push(there.ok_or_else(missing)?.clone());
            write.push(here.iter().find(|x| x.name == c.name).ok_or_else(missing)?);
            mask.push(c.action == Action::Mask);
        }
        if read.is_empty() {
            return Ok(0);
        }
        let identity = target
            .columns
            .iter()
            .any(|c| is_identity(c) && write.iter().any(|w| w.name == c.name));
        let name = table_name(&t.to, e);
        if e == Engine::Mssql && identity {
            self.conn
                .run(&format!("SET IDENTITY_INSERT {name} ON"))
                .await?;
        }
        // Una fila puede apuntar a otra de la misma tabla que todavía no llega.
        let own = target
            .foreign_keys
            .iter()
            .any(|k| k.ref_schema == target.schema && k.ref_table == target.name);
        let change = |mut row: Row| {
            for (cell, _) in row.iter_mut().zip(&mask).filter(|(_, m)| **m) {
                let Some(text) = cell.take() else { continue };
                // En SQLite llega escrito como SQL: 'O''Hara'.
                let inner = text.strip_prefix('\'').and_then(|t| t.strip_suffix('\''));
                *cell = Some(match inner {
                    Some(inner) if e == Engine::Sqlite => {
                        literal(&masker.mask(&inner.replace("''", "'")), e)
                    }
                    _ if e == Engine::Sqlite && text == "NULL" => text,
                    _ => masker.mask(&text),
                });
            }
            row
        };

        let size = batch(e, write.len());
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let statement = source.whole(&t.from, &read);
        let sink = Arc::clone(&buffer);
        let mut reading = Box::pin(statement.each(&mut source.conn, move |row| {
            sink.lock().unwrap().push(row);
            Ok(())
        }));
        let (mut copied, mut late, mut done) = (0, Vec::new(), false);
        while !done {
            // Lee solo lo que hace falta para el siguiente grupo: el origen espera al destino.
            poll_fn(|cx| {
                if buffer.lock().unwrap().len() >= size {
                    return Poll::Ready(Ok(()));
                }
                match reading.as_mut().poll(cx) {
                    Poll::Ready(r) => {
                        done = true;
                        Poll::Ready(r)
                    }
                    Poll::Pending if buffer.lock().unwrap().len() >= size => Poll::Ready(Ok(())),
                    Poll::Pending => Poll::Pending,
                }
            })
            .await?;
            let rows = std::mem::take(&mut *buffer.lock().unwrap());
            let rows: Vec<Row> = rows.into_iter().map(change).collect();
            for group in rows.chunks(size) {
                if canceller.cancelled() {
                    return Err(other("Copia cancelada. No se guardó nada."));
                }
                let all = insert(t, &write, group, e, identity);
                if !own {
                    execute(&mut self.conn, &all).await?;
                } else if attempt(&mut self.conn, &all, e).await?.is_some() {
                    late.extend_from_slice(group);
                    if late.len() > 100_000 {
                        return Err(other(format!(
                            "{} apunta a sí misma y sus filas vienen en un orden que no se puede copiar.",
                            t.to.name
                        )));
                    }
                    continue;
                }
                copied += group.len() as u64;
            }
        }
        drop(reading);
        let mut passes = 0;
        while !late.is_empty() {
            // Al revés una vuelta sí y otra no: así una cadena invertida se resuelve en una.
            late.reverse();
            passes += 1;
            let (before, mut reason) = (late.len(), String::new());
            let mut next = Vec::new();
            for row in late {
                if canceller.cancelled() {
                    return Err(other("Copia cancelada. No se guardó nada."));
                }
                let one = insert(t, &write, std::slice::from_ref(&row), e, identity);
                match attempt(&mut self.conn, &one, e).await? {
                    None => copied += 1,
                    Some(error) => {
                        reason = error;
                        next.push(row);
                    }
                }
            }
            // Cada vuelta cuesta una sentencia por fila: con muchas, el servidor se queda sin memoria.
            if next.len() == before || passes == 20 {
                return Err(other(format!("{}: {reason}", t.to.name)));
            }
            late = next;
        }
        if e == Engine::Mssql && identity {
            self.conn
                .run(&format!("SET IDENTITY_INSERT {name} OFF"))
                .await?;
        }
        if e == Engine::Postgres {
            for sql in reset_sequences(&name, target) {
                self.conn.run(&sql).await?;
            }
        }
        Ok(copied)
    }
}

fn insert(t: &TablePlan, columns: &[&GridColumn], rows: &[Row], e: Engine, identity: bool) -> Stmt {
    if e != Engine::Sqlite {
        return Stmt::insert(&t.to, columns, rows, e, identity);
    }
    // Los valores ya vienen escritos como SQL, con el tipo exacto de cada uno.
    let names: Vec<_> = columns.iter().map(|c| quote(&c.name, e)).collect();
    let rows: Vec<_> = rows
        .iter()
        .map(|r| {
            let cells: Vec<_> = r.iter().map(|c| c.as_deref().unwrap_or("NULL")).collect();
            format!("({})", cells.join(", "))
        })
        .collect();
    Stmt::plain(
        format!(
            "INSERT INTO {} ({}) VALUES {}",
            table_name(&t.to, e),
            names.join(", "),
            rows.join(", ")
        ),
        e,
    )
}

fn place(s: &Session) -> String {
    match s.target().server() {
        Some(server) => format!("{} en {}:{}", server.database, server.host, server.port),
        None => s.target().database_name(),
    }
}

fn describe(source: &Session, target: &Session, q: &Request) -> String {
    let mut out = format!("-- Copiar de {}\n-- a {}\n", place(source), place(target));
    for t in &q.tables {
        let name = table_name(&t.to, target.target().engine());
        if q.replace {
            out.push_str(&format!("DELETE FROM {name};\n"));
        }
        out.push_str(&format!("INSERT INTO {name}; --"));
        for (action, label) in [
            (Action::Copy, " tal cual: "),
            (Action::Mask, " · enmascaradas: "),
            (Action::Exclude, " · sin copiar: "),
        ] {
            let names: Vec<_> = t
                .columns
                .iter()
                .filter(|c| c.action == action)
                .map(|c| c.name.as_str())
                .collect();
            if !names.is_empty() {
                out.push_str(&format!("{label}{}", names.join(", ")));
            }
        }
        out.push('\n');
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_columns() {
        for name in [
            "correo",
            "correoElectronico",
            "Teléfono",
            "tel_casa",
            "RFC",
            "nombre_completo",
            "firstName",
            "direccion",
            "codigo_postal",
            "fecha_nacimiento",
            "userPassword",
        ] {
            assert!(looks_personal(name, "text"), "{name}");
        }
        for name in [
            "id",
            "total",
            "creado_en",
            "especie_id",
            "estado",
            "cantidad",
            "activo",
        ] {
            assert!(!looks_personal(name, "int"), "{name}");
        }
        assert!(looks_personal("datos", "jsonb"));
        assert!(looks_personal("cliente", "varchar(80)"));
        assert!(!looks_personal("cliente", "integer"));
    }

    #[test]
    fn masks() {
        let m = Masker(RandomState::new());
        let masked = m.mask("Ñandú 55-1234 AB");
        assert_eq!(masked, m.mask("Ñandú 55-1234 AB"));
        assert_ne!(masked, "Ñandú 55-1234 AB");
        assert_eq!(masked.chars().count(), 16);
        assert_eq!(masked.find('-'), Some(8));
        assert!(masked.starts_with(|c: char| c.is_ascii_uppercase()));
        assert!(m.mask("a@b.mx").ends_with("@ejemplo.invalid"));
        assert_ne!(
            Masker(RandomState::new()).mask("5512345678901"),
            m.mask("5512345678901")
        );
        assert_eq!(m.mask(""), "");
    }
}
