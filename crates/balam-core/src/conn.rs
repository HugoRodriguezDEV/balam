//! Conexión física: abre, ejecuta y cancela. Sin reglas de seguridad; esas están en `session`.

use std::{
    net::Ipv4Addr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use sqlx::{
    AssertSqlSafe, Column, ConnectOptions, Connection, Either, Row, TypeInfo,
    mysql::{MySqlConnectOptions, MySqlSslMode},
    postgres::{PgConnectOptions, PgSslMode},
    sqlite::SqliteConnectOptions,
};

use crate::{
    Error, Result, Server, Target, TlsMode,
    mssql::{self, Mssql},
    ssh::{Prompter, Tunnel},
};

/// Máximo de filas que se devuelven a la interfaz por ejecución.
pub const MAX_ROWS: usize = 1000;

/// Filas del último conjunto de resultados. `None` representa `NULL`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct QueryResult {
    pub columns: Vec<String>,
    /// Tipo de cada columna según el servidor.
    #[serde(default)]
    pub kinds: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub rows_affected: u64,
    pub truncated: bool,
}

/// Cómo llegar a la base: destino, contraseña y túnel. Todas las conexiones de una
/// sesión comparten el mismo, para no repetir el segundo factor.
#[derive(Clone)]
pub struct Link {
    pub target: Target,
    password: String,
    tunnel: Option<Arc<Tunnel>>,
}

impl Link {
    pub async fn open(
        target: &Target,
        password: &str,
        ssh_secret: Option<&str>,
        prompter: &Prompter,
    ) -> Result<Self> {
        let tunnel = match target.server().and_then(|s| Some((s, s.ssh.as_ref()?))) {
            Some((s, ssh)) => {
                let to = (s.host.as_str(), s.port);
                let tunnel = Tunnel::open(ssh, ssh_secret, to, s.timeout_secs, prompter).await?;
                Some(Arc::new(tunnel))
            }
            None => None,
        };
        Ok(Self::with_tunnel(target, password, tunnel))
    }

    pub fn with_tunnel(target: &Target, password: &str, tunnel: Option<Arc<Tunnel>>) -> Self {
        Self {
            target: target.clone(),
            password: password.to_owned(),
            tunnel,
        }
    }

    pub(crate) fn password(&self) -> &str {
        &self.password
    }

    /// Puerto local del túnel, si hay uno.
    pub(crate) fn tunnel_port(&self) -> Option<u16> {
        self.tunnel.as_ref().map(|t| t.port())
    }

    pub(crate) fn with_database(&self, database: &str) -> Self {
        let mut link = self.clone();
        if let Target::Postgres(s) | Target::Mysql(s) | Target::Mssql(s) = &mut link.target {
            s.database = database.to_owned();
        }
        link
    }

    /// Espera `f`, pero se rinde si el servidor dejó de existir para la red.
    /// Una VPN caída no cierra la conexión: sin esto, la consulta esperaría sin fin.
    pub(crate) async fn watch<T>(&self, f: impl Future<Output = Result<T>>) -> Result<T> {
        tokio::select! {
            r = f => r,
            _ = Box::pin(self.gone()) => Err(Error::Lost),
        }
    }

    /// Termina solo si la red se cayó: unos 50 s en el peor caso.
    async fn gone(&self) {
        // El túnel ya vigila su conexión con mensajes propios; SQLite no usa red.
        let (Some(server), None) = (self.target.server(), &self.tunnel) else {
            return std::future::pending().await;
        };
        let wait = Duration::from_secs(5);
        let mut failures = 0;
        while failures < 2 {
            let pause = if failures == 0 { 30 } else { 1 };
            tokio::time::sleep(Duration::from_secs(pause)).await;
            // Una conexión completa: las que se abren a medias ensucian el registro del
            // servidor, y MySQL acaba bloqueando al equipo que las hace.
            if let Ok(Ok(conn)) = tokio::time::timeout(wait, Box::pin(Raw::open(self, true))).await
            {
                let _ = tokio::time::timeout(wait, conn.close()).await;
                failures = 0;
                continue;
            }
            // Puede estar saturado o sin cupo; solo cuenta como caído si la red no responde.
            let tcp =
                tokio::net::TcpStream::connect((mssql::instance(&server.host).0, server.port));
            match tokio::time::timeout(wait, tcp).await {
                Ok(Ok(_)) => failures = 0,
                _ => failures += 1,
            }
        }
    }
}

pub(crate) struct Conn {
    pub(crate) raw: Raw,
    pub(crate) link: Link,
    /// Ya no se puede usar: cualquier intento falla de inmediato en vez de esperar.
    pub(crate) lost: bool,
}

/// Usa la conexión física con la red vigilada. El cuerpo puede usar `?`.
macro_rules! watched {
    ($conn:expr, $raw:ident => $body:expr) => {{
        let conn: &mut crate::conn::Conn = $conn;
        if conn.lost {
            return Err(crate::Error::Lost);
        }
        let $raw = &mut conn.raw;
        // En el montón: sumados, estos futuros no caben en la pila de un hilo.
        let result = conn.link.watch(Box::pin(async { $body })).await;
        conn.settle(result)
    }};
}
pub(crate) use watched;

pub(crate) enum Raw {
    Postgres(sqlx::PgConnection),
    Mysql(sqlx::MySqlConnection),
    Mssql(Box<Mssql>),
    Sqlite(sqlx::SqliteConnection),
}

// `raw_sql` usa el protocolo de texto en PostgreSQL y MySQL, y SQLite convierte
// a texto por su cuenta; por eso cualquier tipo se puede leer como `String`.
macro_rules! cell {
    ($row:expr, $i:expr) => {
        match $row.try_get_unchecked::<Option<String>, _>($i) {
            Ok(text) => text,
            // No es UTF-8 válido: se muestra como binario.
            Err(_) => $row
                .try_get_unchecked::<Option<Vec<u8>>, _>($i)?
                .map(|bytes| crate::conn::hex(&bytes)),
        }
    };
}
pub(crate) use cell;

macro_rules! run {
    ($conn:expr, $sql:expr, $limit:expr) => {{
        let mut out = QueryResult::default();
        let mut stream = sqlx::raw_sql(AssertSqlSafe($sql.to_owned())).fetch_many($conn);
        let mut new_set = true;
        while let Some(item) = stream.try_next().await? {
            match item {
                Either::Left(done) => {
                    out.rows_affected += done.rows_affected();
                    new_set = true;
                }
                Either::Right(row) => {
                    if new_set {
                        out.columns = row.columns().iter().map(|c| c.name().to_owned()).collect();
                        out.kinds = row
                            .columns()
                            .iter()
                            .map(|c| c.type_info().name().to_owned())
                            .collect();
                        out.rows.clear();
                        out.truncated = false;
                        new_set = false;
                    }
                    // Se sigue leyendo aunque se llegue al tope: abandonar el
                    // stream dejaría sin ejecutar las sentencias siguientes.
                    if out.rows.len() == $limit {
                        out.truncated = true;
                        continue;
                    }
                    let mut cells = Vec::with_capacity(row.len());
                    for i in 0..row.len() {
                        cells.push(cell!(row, i));
                    }
                    out.rows.push(cells);
                }
            }
        }
        Ok(out)
    }};
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::from("0x"), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

impl Raw {
    async fn open(link: &Link, read_only: bool) -> Result<Self> {
        let password = link.password.as_str();
        let tunnel = link.tunnel.as_ref().map(|t| t.port());
        Ok(match &link.target {
            Target::Postgres(s) => {
                let mut options = PgConnectOptions::new()
                    .host(&s.host)
                    .port(s.port)
                    .username(&s.user)
                    .password(password)
                    .database(&s.database)
                    .application_name("Balam")
                    .ssl_mode(match s.tls.mode {
                        TlsMode::Disabled => PgSslMode::Disable,
                        TlsMode::Preferred => PgSslMode::Prefer,
                        TlsMode::Required => PgSslMode::Require,
                        TlsMode::VerifyCa => PgSslMode::VerifyCa,
                        TlsMode::VerifyFull => PgSslMode::VerifyFull,
                    });
                if let Some(port) = tunnel {
                    // El certificado se sigue comprobando contra `host`, no contra el túnel.
                    options = options.hostaddr(Ipv4Addr::LOCALHOST).port(port);
                }
                if let Some(ca) = file(&s.tls.ca) {
                    options = options.ssl_root_cert(ca);
                }
                if let Some((cert, key)) = client_identity(s)? {
                    options = options.ssl_client_cert(cert).ssl_client_key(key);
                }
                if read_only {
                    options = options.options([("default_transaction_read_only", "on")]);
                }
                Self::Postgres(options.connect().await?)
            }
            Target::Mysql(s) => {
                let mut options = MySqlConnectOptions::new()
                    .host(&s.host)
                    .port(s.port)
                    .username(&s.user)
                    .password(password)
                    .database(&s.database)
                    .ssl_mode(match s.tls.mode {
                        TlsMode::Disabled => MySqlSslMode::Disabled,
                        TlsMode::Preferred => MySqlSslMode::Preferred,
                        TlsMode::Required => MySqlSslMode::Required,
                        TlsMode::VerifyCa => MySqlSslMode::VerifyCa,
                        TlsMode::VerifyFull => MySqlSslMode::VerifyIdentity,
                    });
                if let Some(port) = tunnel {
                    options = options
                        .host("127.0.0.1")
                        .port(port)
                        .tls_sni_servername(&s.host);
                }
                if let Some(ca) = file(&s.tls.ca) {
                    options = options.ssl_ca(ca);
                }
                if let Some((cert, key)) = client_identity(s)? {
                    options = options.ssl_client_cert(cert).ssl_client_key(key);
                }
                let mut conn = Self::Mysql(options.connect().await?);
                if read_only {
                    conn.fetch("SET SESSION TRANSACTION READ ONLY", 0).await?;
                }
                conn
            }
            Target::Mssql(s) => Self::Mssql(Box::new(Mssql::open(s, password, tunnel).await?)),
            // No crea el archivo: una ruta mal escrita debe dar error.
            Target::Sqlite { path } => Self::Sqlite(
                SqliteConnectOptions::new()
                    .filename(path)
                    .read_only(read_only)
                    .connect()
                    .await?,
            ),
        })
    }

    async fn close(self) -> Result<()> {
        match self {
            Self::Postgres(c) => c.close().await?,
            Self::Mysql(c) => c.close().await?,
            Self::Mssql(c) => c.close().await?,
            Self::Sqlite(c) => c.close().await?,
        }
        Ok(())
    }

    async fn fetch(&mut self, sql: &str, limit: usize) -> Result<QueryResult> {
        match self {
            Self::Postgres(c) => run!(c, sql, limit),
            Self::Mysql(c) => run!(c, sql, limit),
            Self::Mssql(c) => c.fetch(sql, limit).await,
            Self::Sqlite(c) => run!(c, sql, limit),
        }
    }
}

impl Conn {
    /// Abre con el límite de tiempo del perfil.
    pub(crate) async fn connect(link: &Link, read_only: bool) -> Result<Self> {
        // `sqlx` y `tiberius` traen proveedores distintos; sin elegir uno, `rustls` aborta.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let open = Box::pin(Raw::open(link, read_only));
        let raw = match link.target.server() {
            Some(s) => tokio::time::timeout(Duration::from_secs(s.timeout_secs), open)
                .await
                .map_err(|_| Error::Timeout(s.timeout_secs))??,
            None => open.await?,
        };
        Ok(Self {
            raw,
            link: link.clone(),
            lost: false,
        })
    }

    /// Un fallo de red deja la conexión inservible: el servidor pudo aplicar o no lo último.
    pub(crate) fn settle<T>(&mut self, result: Result<T>) -> Result<T> {
        match result {
            Err(Error::Lost | Error::Database(sqlx::Error::Io(_)))
                if self.link.target.server().is_some() =>
            {
                self.lost = true;
                Err(Error::Lost)
            }
            other => other,
        }
    }

    pub(crate) async fn close(self) -> Result<()> {
        if self.lost {
            return Ok(());
        }
        // Despedirse es cortesía: con la red caída no debe bloquear.
        tokio::time::timeout(Duration::from_secs(5), self.raw.close())
            .await
            .unwrap_or(Ok(()))
    }

    /// Lo necesario para cancelar desde fuera lo que esta conexión ejecute.
    pub(crate) async fn canceller(&mut self) -> Result<Canceller> {
        let how = match &mut self.raw {
            Raw::Sqlite(c) => {
                let flag = Arc::new(AtomicBool::new(false));
                let seen = Arc::clone(&flag);
                c.lock_handle()
                    .await?
                    .set_progress_handler(1000, move || !seen.load(Ordering::Relaxed));
                How::Flag(flag)
            }
            Raw::Mssql(c) => How::Signal(Arc::clone(&c.stop)),
            Raw::Postgres(_) => How::Sql(format!(
                "SELECT pg_cancel_backend({})",
                self.number("SELECT pg_backend_pid()").await?
            )),
            Raw::Mysql(_) => How::Sql(format!(
                "KILL QUERY {}",
                self.number("SELECT CONNECTION_ID()").await?
            )),
        };
        Ok(Canceller {
            how,
            link: self.link.clone(),
            running: AtomicBool::new(false),
            asked: AtomicBool::new(false),
        })
    }

    async fn number(&mut self, sql: &str) -> Result<u64> {
        let r = self.run(sql).await?;
        r.rows
            .first()
            .and_then(|r| r[0].as_deref()?.parse().ok())
            .ok_or_else(|| Error::Other("El servidor no identificó la conexión.".into()))
    }

    pub(crate) async fn run(&mut self, sql: &str) -> Result<QueryResult> {
        self.fetch(sql, MAX_ROWS).await
    }

    pub(crate) async fn fetch(&mut self, sql: &str, limit: usize) -> Result<QueryResult> {
        watched!(self, raw => raw.fetch(sql, limit).await)
    }
}

pub(crate) fn file(path: &Option<String>) -> Option<&str> {
    path.as_deref().filter(|p| !p.trim().is_empty())
}

pub(crate) fn client_identity(s: &Server) -> Result<Option<(&str, &str)>> {
    match (file(&s.tls.cert), file(&s.tls.key)) {
        (Some(cert), Some(key)) => Ok(Some((cert, key))),
        (None, None) => Ok(None),
        _ => Err(Error::Other(
            "El certificado de cliente y su llave van juntos.".into(),
        )),
    }
}

enum How {
    /// SQL que se manda por otra conexión.
    Sql(String),
    Flag(Arc<AtomicBool>),
    /// La propia conexión avisa al servidor.
    Signal(Arc<tokio::sync::watch::Sender<bool>>),
}

/// Cancela la consulta en curso de una sesión, sin esperar a que termine.
pub struct Canceller {
    how: How,
    link: Link,
    running: AtomicBool,
    asked: AtomicBool,
}

/// Marca la consulta como en curso; al soltarse, deja de poder cancelarse.
pub(crate) struct Running<'a>(&'a Canceller);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.running.store(false, Ordering::SeqCst);
        self.0.set(false);
    }
}

impl Canceller {
    pub(crate) fn start(&self) -> Running<'_> {
        // Una cancelación que llegó tarde no debe alcanzar a la consulta siguiente.
        self.set(false);
        self.asked.store(false, Ordering::SeqCst);
        self.running.store(true, Ordering::SeqCst);
        Running(self)
    }

    fn set(&self, stop: bool) {
        match &self.how {
            How::Flag(flag) => flag.store(stop, Ordering::SeqCst),
            How::Signal(signal) => {
                signal.send_replace(stop);
            }
            How::Sql(_) => {}
        }
    }

    /// Para el trabajo de varias sentencias: la cancelación pudo caer entre dos.
    pub(crate) fn cancelled(&self) -> bool {
        self.asked.load(Ordering::SeqCst)
    }

    /// Tras cancelar, el error del servidor puede ser cualquier otro. Los de conexión se conservan.
    pub(crate) fn explain(&self, error: Error, text: &str) -> Error {
        match error {
            Error::Database(sqlx::Error::Database(_)) | Error::Other(_) | Error::Deadlock(_)
                if self.cancelled() =>
            {
                Error::Other(text.into())
            }
            error => error,
        }
    }

    /// `false` si no había nada que cancelar.
    pub async fn cancel(&self) -> Result<bool> {
        if !self.running.load(Ordering::SeqCst) {
            return Ok(false);
        }
        self.asked.store(true, Ordering::SeqCst);
        match &self.how {
            How::Flag(_) | How::Signal(_) => self.set(true),
            How::Sql(sql) => {
                let mut conn = Conn::connect(&self.link, false).await?;
                // La consulta pudo terminar mientras se abría la conexión.
                if !self.running.load(Ordering::SeqCst) {
                    return Ok(false);
                }
                conn.run(sql).await?;
                let _ = conn.close().await;
            }
        }
        Ok(true)
    }
}
