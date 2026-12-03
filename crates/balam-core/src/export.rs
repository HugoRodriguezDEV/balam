//! Exportación fila por fila: el resultado completo nunca está en memoria.

use std::{fs, io::Write, path::Path};

use futures_util::TryStreamExt;
use rust_xlsxwriter::{Workbook, XlsxError};
use serde::Deserialize;
use sqlx::{AssertSqlSafe, Column, Either, Row, TypeInfo, ValueRef};

use crate::{
    Engine, Error, Result, Risk, Session, TxState,
    catalog::{literal, quote},
    conn::{Conn, QueryResult, Raw, cell, watched},
    ddl::{self, Change},
    grid::{PageRequest, TableRef, table_name},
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
    Xlsx,
    /// Solo los `INSERT`, hacia una tabla llamada `consulta`.
    Sql {
        engine: Engine,
    },
}

/// Filas que admite una hoja, sin contar el encabezado.
pub const SHEET_ROWS: u64 = 1_048_575;

/// Un libro de Excel que pasa las filas a disco conforme llegan.
struct Book {
    book: Workbook,
    names: Vec<String>,
    row: u32,
}

impl From<XlsxError> for Error {
    fn from(e: XlsxError) -> Self {
        Self::Other(format!("No se pudo escribir el libro de Excel: {e}"))
    }
}

impl Book {
    fn new(dir: &Path) -> Result<Self> {
        let mut book = Workbook::new();
        // Junto al destino: la carpeta temporal del sistema puede ser memoria.
        book.set_tempdir(dir)?;
        Ok(Self {
            book,
            names: vec![],
            row: 0,
        })
    }

    fn sheet(&mut self, name: &str, columns: &[String]) -> Result<()> {
        let clean: String = name
            .chars()
            .map(|c| if "[]:*?/\\'".contains(c) { '_' } else { c })
            .take(25)
            .collect();
        let mut unique = clean.clone();
        let mut n = 2;
        while self.names.contains(&unique.to_lowercase()) {
            unique = format!("{clean}_{n}");
            n += 1;
        }
        self.names.push(unique.to_lowercase());
        let sheet = self.book.add_worksheet_with_constant_memory()?;
        sheet.set_name(unique)?;
        for (i, c) in columns.iter().enumerate() {
            sheet.write_string(0, column(i)?, c)?;
        }
        self.row = 0;
        Ok(())
    }

    fn row(&mut self, cells: &[Option<String>], kinds: &[String]) -> Result<()> {
        if u64::from(self.row) == SHEET_ROWS {
            return Err(Error::Other(
                "Son más de 1 048 575 filas y no caben en una hoja de Excel. Usa CSV o un filtro. No se guardó nada."
                    .into(),
            ));
        }
        self.row += 1;
        let at = self.names.len() - 1;
        let sheet = self.book.worksheet_from_index(at)?;
        for (i, c) in cells.iter().enumerate() {
            let Some(text) = c else { continue };
            let kind = kinds.get(i).map_or("", |k| k.as_str());
            // Excel guarda 15 cifras: un número más largo cambiaría.
            let digits = text.chars().filter(char::is_ascii_digit).count();
            match text.parse::<f64>() {
                Ok(n) if digits <= 15 && is_number(text, kind) => {
                    sheet.write_number(self.row, column(i)?, n)?
                }
                // Nunca como fórmula.
                _ => sheet.write_string(self.row, column(i)?, text)?,
            };
        }
        Ok(())
    }
}

fn column(i: usize) -> Result<u16> {
    u16::try_from(i).map_err(|_| Error::Other("Son demasiadas columnas para Excel.".into()))
}

/// Escribe `INSERT` de varias filas.
struct Inserts {
    engine: Engine,
    head: String,
    tail: &'static str,
    /// Filas y bytes de la sentencia abierta.
    rows: usize,
    bytes: usize,
}

/// El valor ya viene escrito como SQL.
const RAW: &str = "\u{1}sql";

impl Inserts {
    fn new(engine: Engine, table: &str, columns: &[String], overriding: bool) -> Self {
        let names: Vec<_> = columns.iter().map(|c| quote(c, engine)).collect();
        let extra = if overriding {
            " OVERRIDING SYSTEM VALUE"
        } else {
            ""
        };
        Self {
            engine,
            head: format!("INSERT INTO {table} ({}){extra} VALUES\n", names.join(", ")),
            tail: ";\n",
            rows: 0,
            bytes: 0,
        }
    }

    fn row(
        &mut self,
        out: &mut dyn Write,
        cells: &[Option<String>],
        kinds: &[String],
    ) -> Result<()> {
        // Por debajo de los límites de todos los motores, como `max_allowed_packet`.
        if self.rows == 200 || self.bytes > 256 * 1024 {
            self.end(out)?;
        }
        let mut line = String::from("(");
        for (i, c) in cells.iter().enumerate() {
            if i > 0 {
                line.push_str(", ");
            }
            let kind = kinds.get(i).map_or("", |k| k.as_str());
            match c {
                None => line.push_str("NULL"),
                Some(t) if kind == RAW || is_number(t, kind) => line.push_str(t),
                Some(t) => line.push_str(&match (self.engine, t.strip_prefix("0x")) {
                    (Engine::Postgres, Some(hex)) if is_binary(kind) => format!("'\\x{hex}'"),
                    (Engine::Sqlite, Some(hex)) if is_binary(kind) => format!("X'{hex}'"),
                    // MySQL no acepta un literal `0x` vacío.
                    (Engine::Mysql, Some("")) if is_binary(kind) => "''".into(),
                    (_, Some(_)) if is_binary(kind) => t.clone(),
                    _ => literal(t, self.engine),
                }),
            }
        }
        line.push(')');
        out.write_all(if self.rows == 0 {
            self.head.as_bytes()
        } else {
            b",\n"
        })?;
        out.write_all(line.as_bytes())?;
        self.rows += 1;
        self.bytes += line.len();
        Ok(())
    }

    fn end(&mut self, out: &mut dyn Write) -> Result<()> {
        if self.rows > 0 {
            out.write_all(self.tail.as_bytes())?;
        }
        (self.rows, self.bytes) = (0, 0);
        Ok(())
    }
}

fn is_binary(kind: &str) -> bool {
    let kind = kind.to_lowercase();
    let kind = kind.split('(').next().unwrap_or_default();
    ["binary", "blob", "bytea", "image", "timestamp", "geometry"]
        .iter()
        .any(|k| kind.ends_with(k))
        || kind == "bit"
}

pub(crate) struct Writer<'a> {
    out: &'a mut (dyn Write + Send),
    format: Format,
    names: Vec<String>,
    book: Option<Book>,
    inserts: Option<Inserts>,
    pub rows: u64,
}

impl<'a> Writer<'a> {
    pub fn new(
        out: &'a mut (dyn Write + Send),
        format: Format,
        columns: &[String],
        path: &Path,
    ) -> Result<Self> {
        let mut w = Self {
            out,
            format,
            names: unique(columns),
            book: None,
            inserts: None,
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
            Format::Xlsx => {
                let mut book = Book::new(folder(path))?;
                book.sheet("Resultado", columns)?;
                w.book = Some(book);
            }
            Format::Sql { engine } => {
                w.out.write_all(settings(engine).as_bytes())?;
                let table = quote("consulta", engine);
                w.inserts = Some(Inserts::new(engine, &table, &w.names, false));
            }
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
        if let Some(book) = &mut self.book {
            book.row(cells, kinds)?;
        } else if let Some(inserts) = &mut self.inserts {
            inserts.row(self.out, cells, kinds)?;
        } else if let Format::Csv { .. } = self.format {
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

    pub fn finish(mut self) -> Result<u64> {
        if let Some(book) = &mut self.book {
            book.book.save_to_writer(&mut *self.out)?;
        }
        if let Some(inserts) = &mut self.inserts {
            inserts.end(self.out)?;
        }
        if self.format == Format::Json {
            self.out.write_all(b"\n]\n")?;
        }
        self.out.flush()?;
        Ok(self.rows)
    }
}

fn folder(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// Para que los valores se lean igual sin importar cómo esté la sesión.
fn settings(e: Engine) -> &'static str {
    match e {
        Engine::Postgres => "SET standard_conforming_strings = on;\n",
        Engine::Mysql => "SET NAMES utf8mb4;\n",
        Engine::Mssql => "SET DATEFORMAT ymd;\n",
        Engine::Sqlite => "",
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
    let mut w = Writer::new(&mut file, format, &result.columns, path)?;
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
        let mut w = Writer::new(&mut file, format, &columns, path)?;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Content {
    All,
    Schema,
    Data,
}

fn first_page(table: &TableRef) -> PageRequest {
    PageRequest {
        table: table.clone(),
        filters: vec![],
        sort: vec![],
        offset: 0,
        limit: 0,
    }
}

impl Session {
    /// Lectura consistente de varias tablas. SQL Server bloquea lo que va leyendo.
    async fn freeze(&mut self) -> Result<()> {
        if self.transaction().state != TxState::None {
            return Err(Error::Other(
                "Termina la transacción abierta antes de exportar.".into(),
            ));
        }
        let begin: &[&str] = match self.target().engine() {
            Engine::Postgres => &["BEGIN ISOLATION LEVEL REPEATABLE READ"],
            Engine::Mysql => &[
                "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ",
                "START TRANSACTION WITH CONSISTENT SNAPSHOT",
            ],
            Engine::Mssql => &[
                "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ",
                "BEGIN TRANSACTION",
            ],
            Engine::Sqlite => &["BEGIN"],
        };
        for sql in begin {
            self.conn.run(sql).await?;
        }
        Ok(())
    }

    async fn thaw(&mut self) -> Result<()> {
        let _ = self.conn.run("ROLLBACK").await;
        if self.target().engine() == Engine::Mssql {
            let _ = self
                .conn
                .run("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
                .await;
        }
        self.probe().await
    }

    /// CSV y JSON: `path` es una carpeta y cada tabla, un archivo. Excel: una hoja por tabla.
    pub async fn export_tables(
        &mut self,
        tables: &[TableRef],
        format: Format,
        path: &Path,
    ) -> Result<u64> {
        if matches!(format, Format::Sql { .. }) {
            return self.export_script(tables, Content::All, path).await;
        }
        self.freeze().await?;
        let canceller = self.canceller();
        let running = canceller.start();
        let result = if format == Format::Xlsx {
            self.write_book(tables, path).await
        } else {
            self.write_files(tables, format, path).await
        };
        drop(running);
        self.thaw().await?;
        result
    }

    async fn write_book(&mut self, tables: &[TableRef], path: &Path) -> Result<u64> {
        let (output, mut file) = Output::create(path)?;
        let mut book = Book::new(folder(path))?;
        let mut rows = 0;
        for t in tables {
            let (columns, kinds, statement) = self.select(&first_page(t), None).await?;
            book.sheet(&t.name, &columns)?;
            statement
                .each(&mut self.conn, |row| book.row(&row, &kinds))
                .await?;
            rows += u64::from(book.row);
        }
        book.book.save_to_writer(&mut file)?;
        file.flush()?;
        drop(file);
        output.commit(path)?;
        Ok(rows)
    }

    async fn write_files(
        &mut self,
        tables: &[TableRef],
        format: Format,
        dir: &Path,
    ) -> Result<u64> {
        let extension = if format == Format::Json {
            "json"
        } else {
            "csv"
        };
        let mut ready = Vec::new();
        let mut rows = 0;
        for t in tables {
            // El nombre de una tabla puede traer `/` o `..`.
            let name: String = format!("{}.{}", t.schema, t.name)
                .chars()
                .map(|c| match c {
                    c if c.is_alphanumeric() || "._- ".contains(c) => c,
                    _ => '_',
                })
                .collect();
            let path = dir.join(format!("{name}.{extension}"));
            if path.exists() || ready.iter().any(|(_, p)| *p == path) {
                return Err(Error::Other(format!(
                    "Ya existe {}. Elige una carpeta vacía.",
                    path.display()
                )));
            }
            let (columns, kinds, statement) = self.select(&first_page(t), None).await?;
            let (output, mut file) = Output::create(&path)?;
            let mut w = Writer::new(&mut file, format, &columns, &path)?;
            statement
                .each(&mut self.conn, |row| w.row(&row, &kinds))
                .await?;
            rows += w.finish()?;
            ready.push((output, path));
        }
        for (output, path) in ready {
            output.commit(&path)?;
        }
        Ok(rows)
    }

    /// Un script que vuelve a crear las tablas elegidas, con sus índices y relaciones.
    /// No incluye vistas, funciones, disparadores ni permisos: para eso está el respaldo.
    pub async fn export_script(
        &mut self,
        tables: &[TableRef],
        content: Content,
        path: &Path,
    ) -> Result<u64> {
        let mut catalog = self.catalog().await?;
        let model = catalog.schema(None).await;
        let _ = catalog.close().await;
        let model = model?;
        self.freeze().await?;
        let canceller = self.canceller();
        let running = canceller.start();
        let result = self.write_script(tables, &model, content, path).await;
        drop(running);
        self.thaw().await?;
        result
    }

    async fn write_script(
        &mut self,
        tables: &[TableRef],
        model: &[crate::schema::TableSchema],
        content: Content,
        path: &Path,
    ) -> Result<u64> {
        let e = self.target().engine();
        let mut chosen = Vec::new();
        for t in tables {
            let found = model
                .iter()
                .find(|m| m.schema == t.schema && m.name == t.name);
            chosen.push(found.cloned().ok_or_else(|| {
                Error::Other(format!("{} no es una tabla o ya no existe.", t.name))
            })?);
        }
        let go = if e == Engine::Mssql { "GO\n" } else { "" };
        let (output, mut out) = Output::create(path)?;
        writeln!(
            out,
            "-- Tablas exportadas por Balam. No incluye vistas, funciones, disparadores ni permisos."
        )?;
        out.write_all(settings(e).as_bytes())?;
        if e == Engine::Mysql {
            // Conserva un 0 en AUTO_INCREMENT y admite cualquier orden de tablas.
            out.write_all(
                b"SET SESSION sql_mode = CONCAT(@@sql_mode, ',NO_AUTO_VALUE_ON_ZERO');\nSET FOREIGN_KEY_CHECKS = 0;\n",
            )?;
        }
        let mut after = Vec::new();
        if content != Content::Data {
            if e == Engine::Sqlite {
                writeln!(out, "PRAGMA foreign_keys = OFF;")?;
                for t in tables {
                    let sql = format!(
                        "SELECT type, sql FROM {}.sqlite_schema WHERE tbl_name = {} AND sql IS NOT NULL AND type IN ('table', 'index') ORDER BY type DESC",
                        quote(&t.schema, e),
                        literal(&t.name, e)
                    );
                    for row in self.conn.fetch(&sql, usize::MAX).await?.rows {
                        let sql = row[1].clone().unwrap_or_default();
                        match row[0].as_deref() {
                            Some("table") => writeln!(out, "{sql};")?,
                            _ => after.push(sql),
                        }
                    }
                }
            } else {
                // MySQL escribiría la base de origen y SQL Server y PostgreSQL necesitan su esquema.
                let mut schemas: Vec<_> = chosen.iter().map(|t| &t.schema).collect();
                schemas.sort();
                schemas.dedup();
                for schema in schemas {
                    match e {
                        Engine::Postgres if schema != "public" => {
                            writeln!(out, "CREATE SCHEMA IF NOT EXISTS {};", quote(schema, e))?
                        }
                        Engine::Mssql if schema != "dbo" => writeln!(
                            out,
                            "IF SCHEMA_ID({}) IS NULL EXEC({});",
                            literal(schema, e),
                            literal(&format!("CREATE SCHEMA {}", quote(schema, e)), e)
                        )?,
                        _ => {}
                    }
                }
                let (create, rest): (Vec<_>, Vec<_>) = ddl::recreate(&chosen)
                    .into_iter()
                    .partition(|c| matches!(c, Change::CreateTable { .. }));
                for step in ddl::generate(e, &[], &create)?.steps {
                    write!(out, "{};\n{go}", step.sql)?;
                }
                let bare = ddl::preview(vec![], &create);
                after.extend(
                    ddl::generate(e, &bare, &rest)?
                        .steps
                        .into_iter()
                        .map(|s| s.sql),
                );
            }
        }
        let mut rows = 0;
        if content != Content::Schema {
            for (t, m) in tables.iter().zip(&chosen) {
                rows += self.write_rows(&mut out, t, m).await?;
            }
        }
        for sql in after {
            write!(out, "{sql};\n{go}")?;
        }
        if e == Engine::Mysql {
            writeln!(out, "SET FOREIGN_KEY_CHECKS = 1;")?;
        }
        out.flush()?;
        drop(out);
        output.commit(path)?;
        Ok(rows)
    }

    async fn write_rows(
        &mut self,
        out: &mut (dyn Write + Send),
        t: &TableRef,
        m: &crate::schema::TableSchema,
    ) -> Result<u64> {
        let e = self.target().engine();
        let described = self.describe(t).await?;
        let identity = |c: &crate::schema::ColumnDef| {
            c.generated
                .as_ref()
                .is_some_and(|g| g.to_uppercase().contains("IDENTITY"))
        };
        // Lo calculado lo vuelve a calcular el servidor.
        let keep: Vec<_> = described
            .iter()
            .filter(|c| {
                m.columns
                    .iter()
                    .find(|d| d.name == c.name)
                    .is_some_and(|d| {
                        d.generated.is_none()
                            || identity(d)
                            || d.generated.as_ref().is_some_and(|g| {
                                let g = g.to_uppercase();
                                e == Engine::Mysql && g.contains("AUTO_INCREMENT")
                            })
                    })
            })
            .cloned()
            .collect();
        if keep.is_empty() {
            return Ok(0);
        }
        let names: Vec<_> = keep.iter().map(|c| c.name.clone()).collect();
        let kinds: Vec<_> = keep
            .iter()
            .map(|c| match e {
                Engine::Sqlite => RAW.to_owned(),
                _ if c.binary => "blob".into(),
                _ => c.kind.clone(),
            })
            .collect();
        let has_identity = m.columns.iter().any(identity);
        let name = table_name(t, e);
        // En SQLite y MySQL el script sirve en cualquier base: sin el nombre de la de origen.
        let target = match e {
            Engine::Sqlite | Engine::Mysql => quote(&t.name, e),
            _ => name.clone(),
        };
        let mut inserts = Inserts::new(e, &target, &names, e == Engine::Postgres && has_identity);
        if e == Engine::Mssql && has_identity {
            writeln!(out, "SET IDENTITY_INSERT {target} ON;")?;
        }
        let statement = self.whole(t, &keep);
        let mut rows = 0;
        statement
            .each(&mut self.conn, |row| {
                rows += 1;
                inserts.row(out, &row, &kinds)
            })
            .await?;
        inserts.end(out)?;
        if e == Engine::Mssql && has_identity {
            writeln!(out, "SET IDENTITY_INSERT {target} OFF;\nGO")?;
        }
        if e == Engine::Postgres {
            for c in &m.columns {
                let serial = c
                    .default
                    .as_ref()
                    .is_some_and(|d| d.starts_with("nextval("));
                if serial || identity(c) {
                    let column = quote(&c.name, e);
                    writeln!(
                        out,
                        "SELECT setval(pg_get_serial_sequence({}, {}), COALESCE((SELECT MAX({column}) FROM {target}), 0) + 1, false);",
                        literal(&target, e),
                        literal(&c.name, e),
                    )?;
                }
            }
        }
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
                    writer = Some(Writer::new(out, format, &names, path)?);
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
                (None, Some(out)) => Writer::new(out, format, &[], path)?.finish()?,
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
                        writer = Some(Writer::new(sink.take().unwrap(), format, &names, path)?);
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
                (None, Some(out)) => Writer::new(out, format, &[], path)?.finish()?,
                (None, None) => unreachable!(),
            };
            drop(file);
            output.commit(path)?;
            Ok(rows)
        }
    })
}
