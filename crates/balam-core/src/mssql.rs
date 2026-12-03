//! SQL Server, con `tiberius`: `sqlx` no lo soporta. Todo valor se entrega como texto.

use std::{sync::Arc, time::Duration};

use futures_util::TryStreamExt;
use tiberius::{
    AuthMethod, Client, ColumnData, ColumnType, Config, EncryptionLevel, Query, QueryItem,
    SqlBrowser,
};
use tokio::{net::TcpStream, sync::watch};
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

use crate::{
    Error, Result, Server, TlsMode,
    conn::{QueryResult, hex},
    policy::batches,
};

type Connection = Client<Compat<TcpStream>>;

pub(crate) struct Mssql {
    /// `None` si se cerró para cancelar y no se pudo volver a abrir.
    client: Option<Connection>,
    access: (Server, String, Option<u16>),
    /// En `true` mientras se pide cancelar lo que está en curso.
    pub stop: Arc<watch::Sender<bool>>,
}

pub(crate) enum Item {
    Columns {
        names: Vec<String>,
        kinds: Vec<String>,
    },
    Row(Vec<Option<String>>),
}

impl From<tiberius::error::Error> for Error {
    fn from(e: tiberius::error::Error) -> Self {
        use tiberius::error::Error as E;
        match e {
            E::Io { kind, message } => {
                Self::Database(sqlx::Error::Io(std::io::Error::new(kind, message)))
            }
            E::Server(e) if e.code() == 1205 => Self::Deadlock(e.message().to_owned()),
            E::Server(e) => Self::Other(e.message().to_owned()),
            E::Tls(detail) => Self::Other(crate::describe_tls(&detail)),
            // Ya no se sabe en qué punto de la respuesta va: no se puede reutilizar.
            E::Protocol(detail) => Self::Database(sqlx::Error::Io(std::io::Error::other(detail))),
            other => Self::Other(other.to_string()),
        }
    }
}

/// `servidor\instancia`, como en las demás herramientas de SQL Server.
pub(crate) fn instance(host: &str) -> (&str, Option<&str>) {
    match host.split_once('\\') {
        Some((host, name)) => (host, Some(name)),
        None => (host, None),
    }
}

async fn connect(s: &Server, password: &str, tunnel: Option<u16>) -> Result<Connection> {
    let (host, instance) = instance(&s.host);
    let mut c = Config::new();
    c.application_name("Balam");
    c.database(&s.database);
    c.authentication(AuthMethod::sql_server(&s.user, password));
    c.host(host);
    match (tunnel, instance) {
        (Some(_), Some(_)) => {
            return Err(Error::Other(
                    "Por SSH no se puede buscar una instancia por nombre. Escribe solo el servidor y el puerto de la instancia.".into(),
                ));
        }
        (Some(port), None) => {
            c.host("127.0.0.1");
            c.port(port);
            // El certificado se sigue comprobando contra el servidor real.
            c.hostname_in_certificate(host);
        }
        (None, Some(name)) => c.instance_name(name),
        (None, None) => c.port(s.port),
    }
    match s.tls.mode {
        // Aun así el inicio de sesión viaja cifrado.
        TlsMode::Disabled => {
            c.encryption(EncryptionLevel::Off);
            c.trust_cert();
        }
        TlsMode::Preferred | TlsMode::Required => {
            c.encryption(EncryptionLevel::Required);
            c.trust_cert();
        }
        TlsMode::VerifyCa => {
            return Err(Error::Other(
                "Con SQL Server no se puede verificar solo la CA: usa la verificación completa."
                    .into(),
            ));
        }
        TlsMode::VerifyFull => {
            c.encryption(EncryptionLevel::Required);
            if let Some(ca) = crate::conn::file(&s.tls.ca) {
                c.trust_cert_ca(ca);
            }
        }
    }
    if let Some((cert, key)) = crate::conn::client_identity(s)? {
        c.client_certificate(cert, key);
    }
    let tcp = TcpStream::connect_named(&c).await?;
    tcp.set_nodelay(true)?;
    Ok(Client::connect(c, tcp.compat_write()).await?)
}

impl Mssql {
    pub async fn open(s: &Server, password: &str, tunnel: Option<u16>) -> Result<Self> {
        Ok(Self {
            client: Some(connect(s, password, tunnel).await?),
            access: (s.clone(), password.to_owned(), tunnel),
            stop: Arc::new(watch::Sender::new(false)),
        })
    }

    /// Recorre los resultados sin juntarlos. Sin parámetros, el lote se manda tal cual:
    /// así `SET`, `USE` y las tablas temporales siguen vigentes después.
    pub async fn each(
        &mut self,
        sql: &str,
        params: &[Option<String>],
        mut f: impl FnMut(Item) -> Result<()>,
    ) -> Result<()> {
        let client = self.client.as_mut().ok_or(Error::Lost)?;
        let work = async {
            let mut stream = if params.is_empty() {
                client.simple_query(sql).await?
            } else {
                let mut q = Query::new(sql);
                for p in params {
                    q.bind(p.as_deref());
                }
                q.query(client).await?
            };
            let mut seen = 0u32;
            while let Some(item) = stream.try_next().await? {
                seen += 1;
                if seen.is_multiple_of(500) {
                    tokio::task::yield_now().await;
                }
                f(match item {
                    QueryItem::Metadata(m) => Item::Columns {
                        names: m.columns().iter().map(|c| c.name().to_owned()).collect(),
                        kinds: m
                            .columns()
                            .iter()
                            .map(|c| kind(c.column_type()).to_owned())
                            .collect(),
                    },
                    QueryItem::Row(row) => Item::Row(
                        row.cells()
                            .map(|(c, v)| money(c, v).or_else(|| text(v)))
                            .collect(),
                    ),
                })?;
            }
            Ok(())
        };
        let mut stop = self.stop.subscribe();
        let cancelled = async {
            let _ = stop.wait_for(|s| *s).await;
        };
        tokio::select! {
            // Primero la señal: con un resultado grande, leer agota el turno de `tokio`
            // y lo que se revise después nunca se atiende.
            biased;
            () = cancelled => {}
            result = work => return result,
        }
        // Cerrar la conexión detiene el trabajo en el servidor. `cancel_query` de `tiberius` 0.13
        // no sirve: deja pendiente la confirmación y cada consulta recibe la respuesta de la
        // anterior, o se queda colgado si el resultado iba a la mitad.
        self.client = None;
        let (server, password, tunnel) = &self.access;
        let limit = Duration::from_secs(server.timeout_secs);
        let again = connect(server, password, *tunnel);
        match tokio::time::timeout(limit, again).await {
            Ok(Ok(client)) => {
                self.client = Some(client);
                Err(Error::CancelledWithReset)
            }
            _ => Err(Error::Lost),
        }
    }

    pub async fn fetch(&mut self, sql: &str, limit: usize) -> Result<QueryResult> {
        let mut out = QueryResult::default();
        for batch in batches(sql) {
            self.each(batch, &[], |item| {
                match item {
                    Item::Columns { names, kinds } => {
                        out.columns = names;
                        out.kinds = kinds;
                        out.rows.clear();
                        out.truncated = false;
                    }
                    Item::Row(_) if out.rows.len() == limit => out.truncated = true,
                    Item::Row(row) => out.rows.push(row),
                }
                Ok(())
            })
            .await?;
        }
        if out.columns.is_empty() {
            out.rows_affected = self.affected("SELECT ROWCOUNT_BIG()", &[]).await?;
        }
        Ok(out)
    }

    /// Un `SET` que debe ir solo en su lote.
    pub async fn execute_batch(&mut self, sql: &str) -> Result<()> {
        self.each(sql, &[], |_| Ok(())).await
    }

    /// Filas de una sentencia. Se pregunta al final porque los avisos sueltos del
    /// servidor también cuentan lo que hicieron los triggers.
    pub async fn execute(&mut self, sql: &str, params: &[Option<String>]) -> Result<u64> {
        self.affected(&format!("{sql};\nSELECT ROWCOUNT_BIG()"), params)
            .await
    }

    async fn affected(&mut self, sql: &str, params: &[Option<String>]) -> Result<u64> {
        let mut last = None;
        self.each(sql, params, |item| {
            if let Item::Row(mut row) = item {
                last = row.pop().flatten();
            }
            Ok(())
        })
        .await?;
        Ok(last.and_then(|n| n.parse().ok()).unwrap_or(0))
    }

    pub async fn close(self) -> Result<()> {
        match self.client {
            Some(client) => Ok(client.close().await?),
            None => Ok(()),
        }
    }
}

fn kind(t: ColumnType) -> &'static str {
    use ColumnType::*;
    match t {
        Null => "null",
        // Con este nombre lo reconoce también la exportación.
        Bit | Bitn => "bool",
        Int1 => "tinyint",
        Int2 => "smallint",
        Int8 => "bigint",
        Int4 | Intn => "int",
        Float4 => "real",
        Float8 | Floatn => "float",
        Money | Money4 => "money",
        Datetime4 => "smalldatetime",
        Datetime | Datetimen => "datetime",
        Datetime2 => "datetime2",
        DatetimeOffsetn => "datetimeoffset",
        Daten => "date",
        Timen => "time",
        Guid => "uniqueidentifier",
        Decimaln | Numericn => "decimal",
        BigVarBin => "varbinary",
        BigBinary => "binary",
        Image => "image",
        BigVarChar => "varchar",
        BigChar => "char",
        NVarchar => "nvarchar",
        NChar => "nchar",
        Text => "text",
        NText => "ntext",
        Xml => "xml",
        Udt => "udt",
        SSVariant => "sql_variant",
    }
}

/// `tiberius` entrega `money` como `f64`: con más de 15 cifras ya no es exacto, y se marca.
/// La cuadrícula lo pide como texto y no tiene este límite.
fn money(c: &tiberius::Column, v: &ColumnData<'static>) -> Option<String> {
    match (c.column_type(), v) {
        (ColumnType::Money | ColumnType::Money4, ColumnData::F64(Some(v))) => {
            let sign = if v.abs() > 9e11 { "≈" } else { "" };
            Some(format!("{sign}{v:.4}"))
        }
        _ => None,
    }
}

fn text(v: &ColumnData<'static>) -> Option<String> {
    Some(match v {
        ColumnData::U8(v) => (*v)?.to_string(),
        ColumnData::I16(v) => (*v)?.to_string(),
        ColumnData::I32(v) => (*v)?.to_string(),
        ColumnData::I64(v) => (*v)?.to_string(),
        ColumnData::F32(v) => (*v)?.to_string(),
        ColumnData::F64(v) => (*v)?.to_string(),
        ColumnData::Bit(v) => u8::from((*v)?).to_string(),
        ColumnData::String(v) => v.as_deref()?.to_owned(),
        ColumnData::Guid(v) => (*v)?.to_string().to_uppercase(),
        ColumnData::Binary(v) => hex(v.as_deref()?),
        ColumnData::Numeric(v) => {
            let n = (*v)?;
            decimal(n.value(), n.scale())
        }
        ColumnData::Xml(v) => v.as_ref()?.to_string(),
        ColumnData::DateTime(v) => {
            let v = (*v)?;
            // Viene en 1/300 de segundo.
            let ms = (u64::from(v.seconds_fragments()) * 10 + 1) / 3;
            format!(
                "{} {}",
                date(i64::from(v.days()) + DAYS_TO_1900),
                time(ms, 3)
            )
        }
        ColumnData::SmallDateTime(v) => {
            let v = (*v)?;
            let seconds = u64::from(v.seconds_fragments()) * 60;
            format!(
                "{} {}",
                date(i64::from(v.days()) + DAYS_TO_1900),
                time(seconds, 0)
            )
        }
        ColumnData::Time(v) => {
            let v = (*v)?;
            time(v.increments(), v.scale())
        }
        ColumnData::Date(v) => date(i64::from((*v)?.days())),
        ColumnData::DateTime2(v) => {
            let v = (*v)?;
            let t = v.time();
            format!(
                "{} {}",
                date(i64::from(v.date().days())),
                time(t.increments(), t.scale())
            )
        }
        ColumnData::DateTimeOffset(v) => {
            let v = (*v)?;
            let (utc, offset) = (v.datetime2(), i64::from(v.offset()));
            let t = utc.time();
            let unit = 10i64.pow(u32::from(t.scale()));
            let day = 86_400 * unit;
            // Llega en UTC; se muestra en la hora de su propia zona, como hace el servidor.
            let local =
                i64::from(utc.date().days()) * day + t.increments() as i64 + offset * 60 * unit;
            format!(
                "{} {} {}{:02}:{:02}",
                date(local.div_euclid(day)),
                time(local.rem_euclid(day) as u64, t.scale()),
                if offset < 0 { '-' } else { '+' },
                offset.abs() / 60,
                offset.abs() % 60
            )
        }
    })
}

fn decimal(value: i128, scale: u8) -> String {
    let scale = usize::from(scale);
    let digits = format!("{:0>1$}", value.unsigned_abs(), scale + 1);
    let (whole, part) = digits.split_at(digits.len() - scale);
    let sign = if value < 0 { "-" } else { "" };
    let dot = if scale > 0 { "." } else { "" };
    format!("{sign}{whole}{dot}{part}")
}

const DAYS_TO_1900: i64 = 693_595;

/// Días desde el 1 de enero del año 1, en el calendario gregoriano.
fn date(days: i64) -> String {
    let z = days + 306;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// `n` fracciones de 10^-scale segundos desde la medianoche.
fn time(n: u64, scale: u8) -> String {
    let unit = 10u64.pow(u32::from(scale));
    let (s, part) = (n / unit, n % unit);
    let clock = format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    match scale {
        0 => clock,
        _ => format!("{clock}.{part:0>0$}", usize::from(scale)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_as_text() {
        assert_eq!(date(0), "0001-01-01");
        assert_eq!(date(DAYS_TO_1900), "1900-01-01");
        assert_eq!(date(3_652_058), "9999-12-31");
        assert_eq!(decimal(-5, 2), "-0.05");
        assert_eq!(decimal(1234, 0), "1234");
        assert_eq!(decimal(i128::from(i64::MAX), 4), "922337203685477.5807");
        assert_eq!(time(1_234_567, 7), "00:00:00.1234567");
    }
}
