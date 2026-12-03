//! Importa CSV, JSON y Excel a una tabla, sin cargar el archivo completo
//! (salvo Excel, cuyo formato obliga a leer la hoja entera).

use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

use calamine::{Data, ExcelDateTime, Reader, Xlsx, open_workbook};
use serde::{
    Deserialize, Serialize,
    de::{DeserializeSeed, Deserializer, Error as _, MapAccess, SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use tokio::sync::mpsc;

use crate::{
    Confirmation, Engine, Error, Execution, Result, Risk, Session, TxState,
    conn::Conn,
    grid::{GridColumn, Stmt, TableRef, execute},
    session::begin,
};

pub(crate) type Row = Vec<Option<String>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "format", rename_all = "lowercase")]
pub enum Source {
    Csv { separator: char },
    Json,
    Xlsx,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Mapping {
    /// Nombre en el archivo.
    pub from: String,
    /// Columna de la tabla.
    pub to: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Request {
    pub path: PathBuf,
    pub source: Source,
    pub table: TableRef,
    pub mapping: Vec<Mapping>,
    /// Si es falso, una sola fila rechazada cancela todo.
    #[serde(default)]
    pub skip_rejected: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct Preview {
    pub columns: Vec<String>,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Rejected {
    /// Contando desde 1, sin el encabezado.
    pub row: u64,
    pub error: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub inserted: u64,
    pub rejected: u64,
    /// Las primeras.
    pub examples: Vec<Rejected>,
    /// No se guardó nada.
    pub rolled_back: bool,
    /// Falta confirmar la transacción.
    pub open: bool,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum Imported {
    Done(Report),
    #[serde(untagged)]
    Question(Execution),
}

const EXAMPLES: usize = 100;
const PREVIEW: usize = 20;

fn other(text: impl Into<String>) -> Error {
    Error::Other(text.into())
}

/// Recibe el encabezado y después cada fila. Devuelve falso para dejar de leer.
type Sink<'a> = &'a mut dyn FnMut(&[String], Row) -> bool;

fn read(path: &Path, source: &Source, sink: Sink) -> Result<()> {
    match source {
        Source::Csv { separator } => {
            if !matches!(separator, ',' | ';' | '\t' | '|') {
                return Err(other("Separador no válido."));
            }
            read_csv(BufReader::new(File::open(path)?), *separator as u8, sink)
        }
        Source::Json => read_json(BufReader::new(File::open(path)?), sink),
        Source::Xlsx => read_xlsx(path, sink),
    }
}

/// Un registro. `None`: se acabó el archivo. Vacío sin comillas es NULL; con comillas, texto vacío,
/// igual que como exporta Balam.
fn record(input: &mut impl BufRead, separator: u8, line: u64) -> Result<Option<Row>> {
    let mut row = Vec::new();
    let mut cell: Vec<u8> = Vec::new();
    let (mut quoted, mut inside, mut any) = (false, false, false);
    let finish = |cell: &mut Vec<u8>, quoted: &mut bool| {
        let bytes = std::mem::take(cell);
        let was = std::mem::take(quoted);
        if bytes.is_empty() && !was {
            return Ok(None);
        }
        String::from_utf8(bytes).map(Some).map_err(|_| {
            other(format!(
                "La fila {line} no está en UTF-8. Guarda el archivo como CSV UTF-8."
            ))
        })
    };
    let mut byte = [0u8; 1];
    loop {
        if input.read(&mut byte)? == 0 {
            if inside {
                return Err(other(format!(
                    "La fila {line} abre comillas y no las cierra."
                )));
            }
            if !any {
                return Ok(None);
            }
            row.push(finish(&mut cell, &mut quoted)?);
            return Ok(Some(row));
        }
        any = true;
        match byte[0] {
            b'"' if inside => {
                if input.fill_buf()?.first() == Some(&b'"') {
                    input.consume(1);
                    cell.push(b'"');
                } else {
                    inside = false;
                }
            }
            b if inside => cell.push(b),
            b'"' if cell.is_empty() && !quoted => {
                inside = true;
                quoted = true;
            }
            b if b == separator => row.push(finish(&mut cell, &mut quoted)?),
            b'\r' if input.fill_buf()?.first() == Some(&b'\n') => {}
            b'\n' | b'\r' => {
                row.push(finish(&mut cell, &mut quoted)?);
                return Ok(Some(row));
            }
            b => cell.push(b),
        }
    }
}

fn read_csv(mut input: impl BufRead, separator: u8, sink: Sink) -> Result<()> {
    // Excel antepone esta marca al guardar como UTF-8.
    if input.fill_buf()?.starts_with(b"\xEF\xBB\xBF") {
        input.consume(3);
    }
    let Some(header) = record(&mut input, separator, 0)? else {
        return Err(other("El archivo está vacío."));
    };
    let header: Vec<String> = header.into_iter().map(Option::unwrap_or_default).collect();
    let mut line = 0;
    while let Some(row) = record(&mut input, separator, line + 1)? {
        line += 1;
        // Una línea en blanco al final no es una fila.
        if row == [None] && header.len() > 1 {
            continue;
        }
        if row.len() != header.len() {
            return Err(other(format!(
                "La fila {line} tiene {} columnas y el encabezado {}.",
                row.len(),
                header.len()
            )));
        }
        if !sink(&header, row) {
            break;
        }
    }
    Ok(())
}

/// Cada valor se queda como está escrito: un número largo no pasa por `f64`.
struct Object(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for Object {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Fields;
        impl<'de> Visitor<'de> for Fields {
            type Value = Object;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("un objeto")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Object, A::Error> {
                let mut out: Vec<(String, Box<RawValue>)> = Vec::new();
                while let Some((k, v)) = map.next_entry()? {
                    if out.iter().any(|(o, _)| *o == k) {
                        return Err(A::Error::custom(format!("el campo «{k}» está repetido")));
                    }
                    out.push((k, v));
                }
                Ok(Object(out))
            }
        }
        d.deserialize_map(Fields)
    }
}

/// Una lista de objetos, leída uno por uno. Las columnas salen del primero.
fn read_json(input: impl Read, sink: Sink) -> Result<()> {
    struct Rows<'a> {
        sink: Sink<'a>,
    }
    impl<'de> Visitor<'de> for Rows<'_> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("una lista de objetos")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
            let mut header: Vec<String> = Vec::new();
            let mut n = 0u64;
            while let Some(Object(item)) = seq.next_element()? {
                n += 1;
                if n == 1 {
                    header = item.iter().map(|(k, _)| k.clone()).collect();
                }
                let mut row: Row = vec![None; header.len()];
                for (k, v) in item {
                    // Un campo que se ignora en silencio sería un dato perdido.
                    let at = header.iter().position(|h| *h == k).ok_or_else(|| {
                        A::Error::custom(format!(
                            "el objeto {n} tiene el campo «{k}», que no está en el primero"
                        ))
                    })?;
                    row[at] = match v.get() {
                        "null" => None,
                        text if text.starts_with('"') => {
                            Some(serde_json::from_str(text).map_err(A::Error::custom)?)
                        }
                        text => Some(text.to_owned()),
                    };
                }
                if !(self.sink)(&header, row) {
                    return Err(A::Error::custom(STOP));
                }
            }
            Ok(())
        }
    }
    impl<'de> DeserializeSeed<'de> for Rows<'_> {
        type Value = ();
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
            d.deserialize_seq(self)
        }
    }
    const STOP: &str = "balam: basta";
    let mut json = serde_json::Deserializer::from_reader(input);
    match (Rows { sink }).deserialize(&mut json) {
        Err(e) if e.to_string().contains(STOP) => Ok(()),
        Err(e) => Err(other(format!("El JSON no es una lista de objetos: {e}"))),
        Ok(()) => json
            .end()
            .map_err(|e| other(format!("Sobra texto en el JSON: {e}"))),
    }
}

/// Excel guarda fechas, horas y duraciones como días desde 1900.
fn moment(d: &ExcelDateTime) -> String {
    if d.is_duration() {
        let ms = (d.as_f64().abs() * 86_400_000.0).round() as u64;
        let sign = if d.as_f64() < 0.0 { "-" } else { "" };
        let (s, ms) = (ms / 1000, ms % 1000);
        let mut out = format!("{sign}{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
        if ms > 0 {
            out.push_str(&format!(".{ms:03}"));
        }
        return out;
    }
    let (y, mo, day, h, m, s, ms) = d.to_ymd_hms_milli();
    let mut time = format!("{h:02}:{m:02}:{s:02}");
    if ms > 0 {
        time.push_str(&format!(".{ms:03}"));
    }
    match (d.as_f64() < 1.0, h == 0 && m == 0 && s == 0 && ms == 0) {
        (true, _) => time,
        (_, true) => format!("{y:04}-{mo:02}-{day:02}"),
        _ => format!("{y:04}-{mo:02}-{day:02} {time}"),
    }
}

fn read_xlsx(path: &Path, sink: Sink) -> Result<()> {
    let bad = |e: calamine::XlsxError| other(format!("No se pudo leer el libro de Excel: {e}"));
    let mut book: Xlsx<_> = open_workbook(path).map_err(bad)?;
    let sheet = book
        .worksheet_range_at(0)
        .ok_or_else(|| other("El libro no tiene hojas."))?
        .map_err(bad)?;
    let mut rows = sheet.rows();
    let Some(header) = rows.next() else {
        return Err(other("La hoja está vacía."));
    };
    let header: Vec<String> = header.iter().map(|c| c.to_string()).collect();
    for (n, row) in rows.enumerate() {
        let mut out = Vec::with_capacity(row.len());
        for c in row {
            out.push(match c {
                Data::Empty => None,
                Data::String(s) => Some(s.clone()),
                Data::DateTime(d) => Some(moment(d)),
                Data::Error(e) => {
                    return Err(other(format!(
                        "La fila {} tiene un error de Excel: {e}",
                        n + 1
                    )));
                }
                c => Some(c.to_string()),
            });
        }
        if !sink(&header, out) {
            break;
        }
    }
    Ok(())
}

pub fn preview(path: &Path, source: &Source) -> Result<Preview> {
    let mut out = Preview::default();
    read(path, source, &mut |header, row| {
        if out.columns.is_empty() {
            out.columns = header.to_vec();
        }
        out.rows.push(row);
        out.rows.len() < PREVIEW
    })?;
    if out.rows.is_empty() {
        return Err(other("El archivo no tiene filas."));
    }
    Ok(out)
}

/// Cuántas filas caben en una inserción sin pasar el límite de parámetros del motor.
pub(crate) fn batch(e: Engine, columns: usize) -> usize {
    let limit = match e {
        Engine::Postgres | Engine::Mysql => 60_000,
        Engine::Mssql => 2_000,
        Engine::Sqlite => 30_000,
    };
    (limit / columns.max(1)).clamp(1, 500)
}

struct Points {
    save: &'static str,
    release: &'static str,
    back: &'static str,
}

fn points(e: Engine) -> Points {
    match e {
        Engine::Mssql => Points {
            save: "SAVE TRANSACTION balam_fila",
            release: "SELECT 1",
            back: "ROLLBACK TRANSACTION balam_fila",
        },
        _ => Points {
            save: "SAVEPOINT balam_fila",
            release: "RELEASE SAVEPOINT balam_fila",
            back: "ROLLBACK TO SAVEPOINT balam_fila",
        },
    }
}

/// Inserta, o deja la transacción como estaba. `Ok(Some)`: el servidor rechazó los datos.
pub(crate) async fn attempt(conn: &mut Conn, s: &Stmt, e: Engine) -> Result<Option<String>> {
    let p = points(e);
    conn.run(p.save).await?;
    match execute(conn, s).await {
        Ok(_) => {
            conn.run(p.release).await?;
            Ok(None)
        }
        Err(
            error @ (Error::Database(sqlx::Error::Database(_))
            | Error::Other(_)
            | Error::Deadlock(_)),
        ) => {
            if e == Engine::Mssql {
                let state = conn.run("SELECT XACT_STATE()").await?.rows;
                if state[0][0].as_deref() != Some("1") {
                    return Err(other(format!(
                        "El servidor revirtió toda la importación: {error}"
                    )));
                }
            }
            // SQLite y MySQL a veces revierten toda la transacción, y con ella el punto de
            // retorno. Seguir guardaría solo una parte: importa el error original.
            if conn.run(p.back).await.is_err() {
                return Err(error);
            }
            Ok(Some(error.to_string()))
        }
        Err(e) => Err(e),
    }
}

/// Aparta las filas con valores que SQL Server no puede convertir.
async fn sift(
    conn: &mut Conn,
    columns: &[&GridColumn],
    rows: Vec<Row>,
) -> Result<(Vec<(usize, Row)>, Vec<(usize, String)>)> {
    let mut bad: HashMap<usize, String> = HashMap::new();
    if let Some(s) = Stmt::unconvertible(columns, &rows) {
        s.each(conn, |cells| {
            let n: usize = cells[0]
                .as_ref()
                .and_then(|n| n.parse().ok())
                .ok_or_else(|| other("Respuesta inesperada del servidor."))?;
            let (row, c) = (n / columns.len(), columns[n % columns.len()]);
            let value: String = rows[row][n % columns.len()]
                .iter()
                .flat_map(|v| v.chars())
                .take(60)
                .collect();
            bad.entry(row)
                .or_insert_with(|| format!("{}: «{value}» no es {} válido.", c.name, c.kind));
            Ok(())
        })
        .await?;
    }
    let good = rows.into_iter().enumerate();
    let good = good.filter(|(i, _)| !bad.contains_key(i)).collect();
    Ok((good, bad.into_iter().collect()))
}

impl Session {
    pub async fn import(
        &mut self,
        q: &Request,
        confirmation: Option<&Confirmation>,
    ) -> Result<Imported> {
        let e = self.target().engine();
        if self.transaction().state != TxState::None {
            return Err(other("Termina la transacción abierta antes de importar."));
        }
        if q.mapping.is_empty() {
            return Err(other("Relaciona al menos una columna."));
        }
        if !self.is_table(&q.table).await? {
            return Err(other("Solo se puede importar a una tabla."));
        }
        let described = self.describe(&q.table).await?;
        let mut columns: Vec<&GridColumn> = Vec::new();
        for m in &q.mapping {
            let c = described
                .iter()
                .find(|c| c.name == m.to && (c.editable || c.binary))
                .ok_or_else(|| other(format!("La columna {} no admite valores.", m.to)))?;
            if columns.iter().any(|x| x.name == c.name) {
                return Err(other(format!("La columna {} está repetida.", c.name)));
            }
            columns.push(c);
        }
        let names: Vec<_> = q.mapping.iter().map(|m| m.to.as_str()).collect();
        let sql = format!(
            "-- Importar {}\n-- {}\nINSERT INTO {} ({})",
            q.path.display(),
            if q.skip_rejected {
                "Guarda las filas válidas y omite las rechazadas"
            } else {
                "Todo o nada"
            },
            crate::grid::table_name(&q.table, e),
            names.join(", ")
        );
        if let Some(question) = self.gate(Risk::Write, false, true, &sql, confirmation)? {
            return Ok(Imported::Question(question));
        }

        // Pocos grupos en espera: el archivo se lee al ritmo del servidor.
        let (tx, mut rx) = mpsc::channel::<Vec<Row>>(2);
        let (path, source, mapping) = (q.path.clone(), q.source.clone(), q.mapping.clone());
        let size = batch(e, columns.len());
        let reader = tokio::task::spawn_blocking(move || {
            let mut places: Option<Vec<usize>> = None;
            let mut missing = None;
            let mut group = Vec::with_capacity(size);
            read(&path, &source, &mut |header, mut row| {
                let places = places.get_or_insert_with(|| {
                    let at: HashMap<_, _> =
                        header.iter().enumerate().map(|(i, h)| (h, i)).collect();
                    let mut out = Vec::new();
                    for m in &mapping {
                        match at.get(&m.from) {
                            Some(i) => out.push(*i),
                            None => missing = Some(m.from.clone()),
                        }
                    }
                    out
                });
                if missing.is_some() {
                    return false;
                }
                // `clone`: dos columnas pueden tomar el mismo dato.
                group.push(
                    places
                        .iter()
                        .map(|i| row.get_mut(*i).and_then(|c| c.clone()))
                        .collect(),
                );
                group.len() < size || tx.blocking_send(std::mem::take(&mut group)).is_ok()
            })?;
            if let Some(name) = missing {
                return Err(other(format!("El archivo no tiene la columna {name}.")));
            }
            if !group.is_empty() {
                let _ = tx.blocking_send(group);
            }
            Ok(())
        });

        let canceller = self.canceller();
        let running = canceller.start();
        let mut report = Report::default();
        let work = async {
            self.conn.run(begin(e)).await?;
            let mut seen = 0u64;
            while let Some(rows) = rx.recv().await {
                if canceller.cancelled() {
                    return Err(other("Importación cancelada. No se guardó nada."));
                }
                let total = rows.len() as u64;
                let (rows, mut bad) = if e == Engine::Mssql {
                    sift(&mut self.conn, &columns, rows).await?
                } else {
                    (rows.into_iter().enumerate().collect(), vec![])
                };
                let (places, rows): (Vec<usize>, Vec<Row>) = rows.into_iter().unzip();
                let all = Stmt::insert(&q.table, &columns, &rows, e, false);
                if rows.is_empty() || attempt(&mut self.conn, &all, e).await?.is_none() {
                    report.inserted += rows.len() as u64;
                } else {
                    for (i, row) in places.into_iter().zip(&rows) {
                        let one =
                            Stmt::insert(&q.table, &columns, std::slice::from_ref(row), e, false);
                        match attempt(&mut self.conn, &one, e).await? {
                            Some(error) => bad.push((i, error)),
                            None => report.inserted += 1,
                        }
                    }
                }
                bad.sort();
                report.rejected += bad.len() as u64;
                let room = EXAMPLES - report.examples.len();
                let examples = bad.into_iter().take(room).map(|(i, error)| Rejected {
                    row: seen + i as u64 + 1,
                    error,
                });
                report.examples.extend(examples);
                seen += total;
                // Una cancelación también parece una fila rechazada.
                if canceller.cancelled() {
                    return Err(other("Importación cancelada. No se guardó nada."));
                }
                // Ya se sabe que no se guardará y hay ejemplos de sobra.
                if !q.skip_rejected && report.examples.len() == EXAMPLES {
                    break;
                }
            }
            Ok::<_, Error>(())
        }
        .await;
        // Cierra el canal para que el lector no espere.
        drop(rx);
        let read = reader
            .await
            .map_err(|_| other("La lectura del archivo falló."))?;
        drop(running);
        let result = work
            .and(read)
            .map_err(|e| canceller.explain(e, "Importación cancelada. No se guardó nada."));
        if result.is_err() || (report.rejected > 0 && !q.skip_rejected) {
            report.rolled_back = true;
            report.inserted = 0;
            // Con la conexión perdida no hay nada que revertir: lo hace el servidor.
            let _ = self.conn.run("ROLLBACK").await;
        } else if self.transaction().manual {
            report.open = true;
        } else if let Err(e) = self.conn.run("COMMIT").await {
            let _ = self.probe().await;
            return Err(e);
        }
        let probed = self.probe().await;
        result?;
        probed?;
        Ok(Imported::Done(report))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn csv(text: &str) -> Result<(Vec<String>, Vec<Row>)> {
        let (mut names, mut rows) = (vec![], vec![]);
        read_csv(text.as_bytes(), b',', &mut |h, r| {
            names = h.to_vec();
            rows.push(r);
            true
        })?;
        Ok((names, rows))
    }

    #[test]
    fn reads_csv() {
        let t = |s: &str| Some(s.to_owned());
        let (names, rows) =
            csv("\u{feff}a,b\r\n1,\"x \"\"y\"\",\nz\"\r\n,\"\"\n ñ ,5\" tv").unwrap();
        assert_eq!(names, ["a", "b"]);
        assert_eq!(
            rows,
            [
                vec![t("1"), t("x \"y\",\nz")],
                vec![None, t("")],
                vec![t(" ñ "), t("5\" tv")]
            ]
        );
        assert!(csv("a,b\n1").is_err());
        assert!(csv("a\n\"1").is_err());
        assert!(csv("").is_err());
        assert!(read_csv(&b"a\n\xff"[..], b',', &mut |_, _| true).is_err());
    }

    #[test]
    fn reads_excel_moments() {
        use calamine::ExcelDateTimeType::{DateTime, TimeDelta};
        let t = |v, k| moment(&ExcelDateTime::new(v, k, false));
        assert_eq!(t(45943.0, DateTime), "2025-10-13");
        assert_eq!(t(45943.541, DateTime), "2025-10-13 12:59:02.400");
        assert_eq!(t(0.5, DateTime), "12:00:00");
        assert_eq!(t(1.5, TimeDelta), "36:00:00");
    }

    #[test]
    fn reads_json() {
        let read = |text: &str| {
            let mut rows = vec![];
            read_json(text.as_bytes(), &mut |_, r| {
                rows.push(r);
                true
            })
            .map(|()| rows)
        };
        let rows = read(r#"[{"a":1,"b":null},{"b":{"x":[1]},"a":"2"}]"#).unwrap();
        assert_eq!(rows[0], [Some("1".into()), None]);
        assert_eq!(rows[1], [Some("2".into()), Some(r#"{"x":[1]}"#.into())]);
        for bad in ["{}", "[1]", r#"[{"a":1},{"c":1}]"#, r#"[{"a":1}"#, "[] x"] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }
}
