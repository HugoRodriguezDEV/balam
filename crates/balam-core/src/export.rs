//! Exportación fila por fila: el resultado completo nunca está en memoria.

use std::{fs, io::Write, path::Path};

use futures_util::TryStreamExt;
use serde::Deserialize;
use sqlx::{AssertSqlSafe, Column, Either, Row, TypeInfo, ValueRef};

use crate::{
    Error, Result, Risk, Session,
    conn::{Conn, QueryResult, Raw, cell, watched},
    grid::PageRequest,
    mssql::Item,
    policy,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(tag = "format", rename_all = "lowercase")]
pub enum Format {
    Csv {
        separator: char,
        /// Antepone `'` a lo que una hoja de cálculo ejecutaría como fórmula.
        #[serde(default)]
        neutralize: bool,
    },
    Json,
}

pub(crate) struct Writer<'a> {
    out: &'a mut (dyn Write + Send),
    format: Format,
    names: Vec<String>,
    pub rows: u64,
}

impl<'a> Writer<'a> {
    pub fn new(
        out: &'a mut (dyn Write + Send),
        format: Format,
        columns: &[String],
    ) -> Result<Self> {
        let mut w = Self {
            out,
            format,
            names: unique(columns),
            rows: 0,
        };
        match format {
            Format::Csv { separator, .. } => {
                if !matches!(separator, ',' | ';' | '\t' | '|') {
                    return Err(Error::Other("Separador no válido.".into()));
                }
                let header = columns.iter().map(|c| Some(c.clone()));
                w.csv_line(header.collect::<Vec<_>>().as_slice())?;
            }
            Format::Json => w.out.write_all(b"[")?,
        }
        Ok(w)
    }

    fn csv_line(&mut self, cells: &[Option<String>]) -> Result<()> {
        let Format::Csv {
            separator,
            neutralize,
        } = self.format
        else {
            unreachable!()
        };
        for (i, c) in cells.iter().enumerate() {
            if i > 0 {
                write!(self.out, "{separator}")?;
            }
            // NULL queda vacío y el texto vacío, entre comillas.
            let Some(text) = c else { continue };
            let guard = if neutralize && is_formula(text) {
                "'"
            } else {
                ""
            };
            if text.is_empty()
                || text.contains([separator, '"', '\n', '\r'])
                || text.starts_with(' ')
                || text.ends_with(' ')
            {
                write!(self.out, "\"{guard}{}\"", text.replace('"', "\"\""))?;
            } else {
                write!(self.out, "{guard}{text}")?;
            }
        }
        self.out.write_all(b"\r\n")?;
        Ok(())
    }

    /// `kinds` son los nombres de tipo del servidor; solo deciden números y booleanos en JSON.
    pub fn row(&mut self, cells: &[Option<String>], kinds: &[String]) -> Result<()> {
        if let Format::Csv { .. } = self.format {
            self.csv_line(cells)?;
        } else {
            self.out
                .write_all(if self.rows == 0 { b"\n{" } else { b",\n{" })?;
            for (i, c) in cells.iter().enumerate() {
                if i > 0 {
                    self.out.write_all(b",")?;
                }
                serde_json::to_writer(&mut *self.out, &self.names[i])?;
                self.out.write_all(b":")?;
                let kind = kinds.get(i).map_or("", |k| k.as_str());
                match c {
                    None => self.out.write_all(b"null")?,
                    Some(t) if is_number(t, kind) => self.out.write_all(t.as_bytes())?,
                    Some(t) if kind.eq_ignore_ascii_case("bool") || kind == "boolean" => {
                        let yes = matches!(t.as_str(), "t" | "true" | "1");
                        write!(self.out, "{yes}")?;
                    }
                    Some(t) => serde_json::to_writer(&mut *self.out, t)?,
                }
            }
            self.out.write_all(b"}")?;
        }
        self.rows += 1;
        Ok(())
    }

    pub fn finish(self) -> Result<u64> {
        if self.format == Format::Json {
            self.out.write_all(b"\n]\n")?;
        }
        self.out.flush()?;
        Ok(self.rows)
    }
}

fn is_formula(text: &str) -> bool {
    text.starts_with(['=', '+', '-', '@', '\t', '\r']) && text.parse::<f64>().is_err()
}

fn is_number(text: &str, kind: &str) -> bool {
    let kind = kind.to_lowercase();
    [
        "int", "serial", "numeric", "decimal", "float", "double", "real", "year",
    ]
    .iter()
    .any(|k| kind.contains(k))
        && !kind.contains("interval")
        && !kind.contains("point")
        && serde_json::from_str::<serde_json::Number>(text).is_ok()
}

/// En JSON dos columnas no pueden llamarse igual: la segunda sería `id_2`.
fn unique(columns: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(columns.len());
    for c in columns {
        let mut name = c.clone();
        let mut n = 2;
        while out.contains(&name) {
            name = format!("{c}_{n}");
            n += 1;
        }
        out.push(name);
    }
    out
}

/// Escribe en un archivo temporal y lo renombra al final: nunca queda uno a medias.
pub(crate) struct Output {
    temp: std::path::PathBuf,
    done: bool,
}

impl Output {
    pub fn create(path: &Path) -> Result<(Self, std::io::BufWriter<fs::File>)> {
        let mut name = path.as_os_str().to_owned();
        name.push(".parcial");
        let temp = std::path::PathBuf::from(name);
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        // Lleva datos de la base: solo para quien lo crea.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(&temp)?;
        Ok((Self { temp, done: false }, std::io::BufWriter::new(file)))
    }

    pub fn temp(&self) -> &Path {
        &self.temp
    }

    pub fn commit(mut self, path: &Path) -> Result<()> {
        fs::rename(&self.temp, path)?;
        self.done = true;
        Ok(())
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        if !self.done {
            let _ = fs::remove_file(&self.temp);
        }
    }
}

/// Solo lo que ya se ve en pantalla.
pub fn export_visible(result: &QueryResult, format: Format, path: &Path) -> Result<u64> {
    let (output, mut file) = Output::create(path)?;
    let mut w = Writer::new(&mut file, format, &result.columns)?;
    for row in &result.rows {
        w.row(row, &result.kinds)?;
    }
    let rows = w.finish()?;
    drop(file);
    output.commit(path)?;
    Ok(rows)
}

impl Session {
    /// Ejecuta de nuevo una lectura y escribe todas sus filas.
    pub async fn export_query(&mut self, sql: &str, format: Format, path: &Path) -> Result<u64> {
        if policy::classify(sql, self.target().engine()) != Risk::Read {
            return Err(Error::Other(
                "Solo se puede exportar completa una consulta de lectura.".into(),
            ));
        }
        let canceller = self.canceller();
        let running = canceller.start();
        let result = write_query(&mut self.conn, sql, format, path).await;
        drop(running);
        self.probe().await?;
        result
    }

    /// Todas las filas de una tabla, con los filtros y el orden de la cuadrícula.
    pub async fn export_table(
        &mut self,
        q: &PageRequest,
        format: Format,
        path: &Path,
    ) -> Result<u64> {
        let (columns, kinds, statement) = self.select(q, None).await?;
        let canceller = self.canceller();
        let running = canceller.start();
        let (output, mut file) = Output::create(path)?;
        let mut w = Writer::new(&mut file, format, &columns)?;
        let result = statement
            .each(&mut self.conn, |row| w.row(&row, &kinds))
            .await;
        drop(running);
        self.probe().await?;
        result?;
        let rows = w.finish()?;
        drop(file);
        output.commit(path)?;
        Ok(rows)
    }
}

async fn write_query(conn: &mut Conn, sql: &str, format: Format, path: &Path) -> Result<u64> {
    macro_rules! write {
        ($c:expr) => {{
            let (output, mut file) = Output::create(path)?;
            let mut stream = sqlx::raw_sql(AssertSqlSafe(sql.to_owned())).fetch_many($c);
            let mut writer: Option<Writer> = None;
            let mut sink: Option<&mut (dyn Write + Send)> = Some(&mut file);
            let mut closed = false;
            while let Some(item) = stream.try_next().await? {
                let Either::Right(row) = item else {
                    closed = writer.is_some();
                    continue;
                };
                if closed {
                    return Err(Error::Other("Exporta una consulta a la vez.".into()));
                }
                if let Some(out) = sink.take() {
                    let names: Vec<_> = row.columns().iter().map(|c| c.name().to_owned()).collect();
                    writer = Some(Writer::new(out, format, &names)?);
                }
                let mut cells = Vec::with_capacity(row.len());
                let mut kinds = Vec::with_capacity(row.len());
                for i in 0..row.len() {
                    kinds.push(row.try_get_raw(i)?.type_info().name().to_owned());
                    cells.push(cell!(row, i));
                }
                writer.as_mut().unwrap().row(&cells, &kinds)?;
            }
            drop(stream);
            let rows = match (writer, sink) {
                (Some(w), _) => w.finish()?,
                (None, Some(out)) => Writer::new(out, format, &[])?.finish()?,
                (None, None) => unreachable!(),
            };
            drop(file);
            output.commit(path)?;
            Ok(rows)
        }};
    }
    watched!(conn, raw => match raw {
        Raw::Postgres(c) => write!(c),
        Raw::Mysql(c) => write!(c),
        Raw::Sqlite(c) => write!(c),
        Raw::Mssql(c) => {
            let (output, mut file) = Output::create(path)?;
            let mut writer: Option<Writer> = None;
            let mut sink: Option<&mut (dyn Write + Send)> = Some(&mut file);
            let mut types = Vec::new();
            if policy::batches(sql).len() > 1 {
                return Err(Error::Other("Exporta una consulta a la vez.".into()));
            }
            c.each(sql, &[], |item| {
                match (item, &mut writer) {
                    (Item::Columns { names, kinds }, None) => {
                        types = kinds;
                        writer = Some(Writer::new(sink.take().unwrap(), format, &names)?);
                    }
                    (Item::Columns { .. }, Some(_)) => {
                        return Err(Error::Other("Exporta una consulta a la vez.".into()));
                    }
                    (Item::Row(row), Some(w)) => w.row(&row, &types)?,
                    (Item::Row(_), None) => unreachable!(),
                }
                Ok(())
            })
            .await?;
            let rows = match (writer, sink) {
                (Some(w), _) => w.finish()?,
                (None, Some(out)) => Writer::new(out, format, &[])?.finish()?,
                (None, None) => unreachable!(),
            };
            drop(file);
            output.commit(path)?;
            Ok(rows)
        }
    })
}
