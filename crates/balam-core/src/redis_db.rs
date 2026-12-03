//! Redis: explorar llaves con `SCAN`, editarlas conservando su TTL y una consola clasificada.

use std::time::Duration;

use futures_util::FutureExt;
use redis::{
    AsyncConnectionConfig, Cmd, Pipeline, RedisConnectionInfo, Value, aio::MultiplexedConnection,
};
use serde::{Deserialize, Serialize};
use tokio::{net::TcpStream, task::JoinHandle};

use crate::{
    Confirmation, Error, Execution, Guard, Result, Risk, Server, TlsMode,
    redis_policy::{classify, split},
    session::{Asked, Gate},
    ssh::{Prompter, Tunnel},
    tls,
};

/// Más que esto no se muestra ni se edita: un valor enorme bloquearía la interfaz.
const MAX_VALUE: usize = 1024 * 1024;
const PAGE: isize = 200;
const WAIT: Duration = Duration::from_secs(60);

fn other(text: impl Into<String>) -> Error {
    Error::Other(text.into())
}

/// Las llaves y valores de Redis son bytes. Lo que no es texto viaja en hexadecimal, sin pérdida.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Bytes {
    Text(String),
    Hex { hex: String },
}

impl From<Vec<u8>> for Bytes {
    fn from(bytes: Vec<u8>) -> Self {
        match String::from_utf8(bytes) {
            Ok(text) => Self::Text(text),
            Err(e) => Self::Hex {
                hex: e.as_bytes().iter().map(|b| format!("{b:02x}")).collect(),
            },
        }
    }
}

impl Bytes {
    pub fn decode(&self) -> Result<Vec<u8>> {
        match self {
            Self::Text(t) => Ok(t.as_bytes().to_vec()),
            Self::Hex { hex } => {
                let bad = || other("El valor hexadecimal no es válido.");
                if hex.len() % 2 != 0 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(bad());
                }
                (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| bad()))
                    .collect()
            }
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Key {
    pub key: Bytes,
    pub kind: String,
    /// Milisegundos; `None` si no vence.
    pub ttl: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct Keys {
    pub keys: Vec<Key>,
    /// «0»: ya se recorrió todo. Es texto porque no cabe en un número de JavaScript.
    pub cursor: String,
}

#[derive(Debug, Serialize)]
pub struct Item {
    /// Campo, posición, puntaje o identificador, según el tipo.
    pub at: Option<Bytes>,
    pub value: Bytes,
}

#[derive(Debug, Serialize)]
pub struct Content {
    pub kind: String,
    pub ttl: Option<i64>,
    pub size: i64,
    pub items: Vec<Item>,
    /// Desde dónde seguir; `None` si no hay más.
    pub next: Option<String>,
    /// Se cortó por tamaño, así que no se puede editar.
    pub cut: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Edit {
    /// `old: None` crea la llave y falla si ya existe.
    SetString {
        old: Option<Bytes>,
        value: Bytes,
    },
    /// `old: None` agrega el campo y falla si ya existe.
    SetField {
        field: Bytes,
        old: Option<Bytes>,
        value: Bytes,
    },
    DeleteField {
        field: Bytes,
    },
    SetAt {
        index: i64,
        old: Bytes,
        value: Bytes,
    },
    Push {
        value: Bytes,
        front: bool,
    },
    DeleteAt {
        index: i64,
        old: Bytes,
    },
    Add {
        value: Bytes,
    },
    Remove {
        value: Bytes,
    },
    Score {
        value: Bytes,
        score: f64,
    },
    Unscore {
        value: Bytes,
    },
    AddEntry {
        fields: Vec<(Bytes, Bytes)>,
    },
    DeleteEntry {
        id: String,
    },
    /// Milisegundos; `None` quita el vencimiento.
    Ttl {
        ms: Option<i64>,
    },
    DeleteKey,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum Edited {
    Done,
    #[serde(untagged)]
    Question(Execution),
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum Reply {
    Answer {
        text: String,
    },
    #[serde(untagged)]
    Question(Execution),
}

pub struct RedisSession {
    conn: MultiplexedConnection,
    driver: JoinHandle<()>,
    _tunnel: Option<Tunnel>,
    server: Server,
    guard: Guard,
    gate: Gate,
    encrypted: bool,
    lost: bool,
}

impl Drop for RedisSession {
    fn drop(&mut self) {
        self.driver.abort();
    }
}

fn explain(error: &redis::RedisError) -> Error {
    if error.is_io_error() || error.is_connection_dropped() || error.is_timeout() {
        return Error::Lost;
    }
    other(error.to_string())
}

fn text(value: &Value) -> String {
    match value {
        Value::SimpleString(s) => s.clone(),
        Value::Okay => "OK".into(),
        Value::Int(n) => n.to_string(),
        Value::BulkString(b) => String::from_utf8_lossy(b).into_owned(),
        _ => String::new(),
    }
}

fn number(value: &Value) -> i64 {
    text(value).parse().unwrap_or(0)
}

fn list(value: Value) -> Vec<Value> {
    match value {
        Value::Array(v) | Value::Set(v) => v,
        _ => vec![],
    }
}

fn bytes(value: Value) -> Bytes {
    match value {
        Value::BulkString(b) => b.into(),
        v => Bytes::Text(text(&v)),
    }
}

/// `-1` no vence, `-2` ya no existe.
fn ttl(value: &Value) -> Option<i64> {
    Some(number(value)).filter(|n| *n >= 0)
}

fn pairs(value: Value) -> Vec<Item> {
    let mut all = list(value).into_iter();
    let mut out = Vec::new();
    while let (Some(at), Some(value)) = (all.next(), all.next()) {
        out.push(Item {
            at: Some(bytes(at)),
            value: bytes(value),
        });
    }
    out
}

/// Como lo muestra `redis-cli`.
fn show(value: &Value, indent: usize, out: &mut String) {
    use std::fmt::Write;
    if out.len() > MAX_VALUE {
        return;
    }
    let _ = match value {
        Value::Nil => write!(out, "(nil)"),
        Value::Int(n) => write!(out, "(integer) {n}"),
        Value::Okay => write!(out, "OK"),
        Value::SimpleString(s) => write!(out, "{s}"),
        Value::BulkString(b) => write!(out, "{}", quoted(b)),
        Value::ServerError(e) => write!(out, "(error) {e:?}"),
        Value::Array(items) | Value::Set(items) if items.is_empty() => write!(out, "(vacío)"),
        Value::Array(items) | Value::Set(items) => {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    let _ = write!(out, "\n{}", " ".repeat(indent));
                }
                let mark = format!("{}) ", i + 1);
                out.push_str(&mark);
                show(item, indent + mark.len(), out);
            }
            Ok(())
        }
        v => write!(out, "{v:?}"),
    };
}

/// Se puede volver a escribir en la consola tal cual.
fn quoted(bytes: &[u8]) -> String {
    let escape = |s: &str| {
        s.chars().fold(String::new(), |mut out, c| {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if c.is_control() => {
                    let mut buffer = [0; 4];
                    for b in c.encode_utf8(&mut buffer).bytes() {
                        out.push_str(&format!("\\x{b:02x}"));
                    }
                }
                c => out.push(c),
            }
            out
        })
    };
    let mut out = String::from("\"");
    for chunk in bytes.utf8_chunks() {
        out.push_str(&escape(chunk.valid()));
        for b in chunk.invalid() {
            out.push_str(&format!("\\x{b:02x}"));
        }
    }
    out + "\""
}

fn database(server: &Server) -> Result<i64> {
    match server.database.trim() {
        "" => Ok(0),
        n => n
            .parse()
            .ok()
            .filter(|n| *n >= 0)
            .ok_or_else(|| other("En Redis la base es un número, por ejemplo 0.")),
    }
}

fn cmd(words: &[&[u8]]) -> Cmd {
    let mut cmd = Cmd::new();
    for w in words {
        cmd.arg(*w);
    }
    cmd
}

impl RedisSession {
    pub async fn open(
        server: &Server,
        password: &str,
        ssh_secret: Option<&str>,
        prompter: &Prompter,
        guard: Guard,
    ) -> Result<Self> {
        let tunnel = match &server.ssh {
            Some(ssh) => {
                let to = (server.host.as_str(), server.port);
                Some(Tunnel::open(ssh, ssh_secret, to, server.timeout_secs, prompter).await?)
            }
            None => None,
        };
        Self::through(server, password, tunnel, guard).await
    }

    /// Por un túnel ya abierto hacia el servidor, o directo.
    pub async fn through(
        server: &Server,
        password: &str,
        tunnel: Option<Tunnel>,
        guard: Guard,
    ) -> Result<Self> {
        let db = database(server)?;
        let address = match &tunnel {
            Some(t) => ("127.0.0.1", t.port()),
            None => (server.host.as_str(), server.port),
        };
        let mut info = RedisConnectionInfo::default().set_db(db);
        if !server.user.is_empty() {
            info = info.set_username(&server.user);
        }
        if !password.is_empty() {
            info = info.set_password(password);
        }
        let work = async {
            let tcp = || async {
                let tcp = TcpStream::connect(address).await.map_err(|e| {
                    other(format!(
                        "No se pudo abrir la conexión: {e}. Revisa la red o tu VPN."
                    ))
                })?;
                tcp.set_nodelay(true)?;
                Ok::<_, Error>(tcp)
            };
            let config = || AsyncConnectionConfig::new().set_response_timeout(None);
            // Redis no negocia TLS: o el puerto cifra o no. «Preferido» cifra siempre, porque bajar
            // a texto plano por una espera mandaría la contraseña sin cifrar en una red lenta.
            if server.tls.mode != TlsMode::Disabled {
                let stream = tls::wrap(server, tcp().await?).await?;
                let (conn, driver) =
                    MultiplexedConnection::new_with_config(&info, stream, config())
                        .await
                        .map_err(|e| explain(&e))?;
                return Ok::<_, Error>((conn, driver.boxed(), true));
            }
            let (conn, driver) =
                MultiplexedConnection::new_with_config(&info, tcp().await?, config())
                    .await
                    .map_err(|e| explain(&e))?;
            Ok((conn, driver.boxed(), false))
        };
        let seconds = server.timeout_secs;
        let (conn, driver, encrypted) = tokio::time::timeout(Duration::from_secs(seconds), work)
            .await
            .map_err(|_| Error::Timeout(seconds))??;
        let mut session = Self {
            conn,
            driver: tokio::spawn(driver),
            _tunnel: tunnel,
            server: server.clone(),
            guard,
            gate: Gate::default(),
            encrypted,
            lost: false,
        };
        session.ask(&cmd(&[b"PING"])).await?;
        Ok(session)
    }

    pub fn encrypted(&self) -> bool {
        self.encrypted
    }

    pub fn guard(&self) -> Guard {
        self.guard
    }

    /// Lo que se escribe para confirmar en un entorno crítico: un número de base no distingue nada.
    pub fn name(&self) -> String {
        let db = database(&self.server).unwrap_or(0);
        format!("{}/{db}", self.server.host)
    }

    pub fn allow_writes(&mut self, typed: &str) -> Result<()> {
        if self.guard.critical && typed != self.name() {
            return Err(Error::WrongName);
        }
        self.guard.read_only = false;
        Ok(())
    }

    /// Si no hay respuesta no se sabe qué pasó: la sesión deja de usarse y nada se reintenta.
    async fn wait<T>(
        lost: &mut bool,
        work: impl Future<Output = redis::RedisResult<T>>,
    ) -> Result<T> {
        if *lost {
            return Err(Error::Lost);
        }
        let result = match tokio::time::timeout(WAIT, work).await {
            Ok(result) => result.map_err(|e| explain(&e)),
            Err(_) => Err(Error::Lost),
        };
        *lost |= matches!(result, Err(Error::Lost));
        result
    }

    async fn ask(&mut self, cmd: &Cmd) -> Result<Value> {
        Self::wait(&mut self.lost, self.conn.send_packed_command(cmd)).await
    }

    async fn all(&mut self, pipe: &Pipeline) -> Result<Vec<Value>> {
        if pipe.is_empty() {
            return Ok(vec![]);
        }
        Self::wait(&mut self.lost, pipe.query_async(&mut self.conn)).await
    }

    /// Las bases con llaves, y cuántas tienen.
    pub async fn databases(&mut self) -> Result<Vec<(i64, i64)>> {
        let info = self.ask(&cmd(&[b"INFO", b"keyspace"])).await?;
        let parse = |line: &str| {
            let (db, rest) = line.strip_prefix("db")?.split_once(":keys=")?;
            Some((db.parse().ok()?, rest.split(',').next()?.parse().ok()?))
        };
        Ok(text(&info).lines().filter_map(parse).collect())
    }

    pub async fn select(&mut self, db: i64) -> Result<()> {
        if db < 0 {
            return Err(other("Esa base no existe."));
        }
        self.ask(&cmd(&[b"SELECT", db.to_string().as_bytes()]))
            .await?;
        self.server.database = db.to_string();
        Ok(())
    }

    /// Una vuelta de `SCAN`. Puede venir vacía aunque falten llaves por recorrer.
    pub async fn keys(&mut self, pattern: &str, cursor: &str) -> Result<Keys> {
        let pattern = if pattern.is_empty() { "*" } else { pattern };
        let scan = cmd(&[
            b"SCAN",
            cursor.as_bytes(),
            b"MATCH",
            pattern.as_bytes(),
            b"COUNT",
            b"500",
        ]);
        let mut found = list(self.ask(&scan).await?).into_iter();
        let cursor = found.next().map_or("0".into(), |c| text(&c));
        let names: Vec<Vec<u8>> = list(found.next().unwrap_or_default())
            .into_iter()
            .filter_map(|v| match v {
                Value::BulkString(b) => Some(b),
                _ => None,
            })
            .collect();
        let mut pipe = redis::pipe();
        for n in &names {
            pipe.cmd("TYPE")
                .arg(n.as_slice())
                .cmd("PTTL")
                .arg(n.as_slice());
        }
        let details = self.all(&pipe).await?;
        let keys = names.into_iter().zip(details.chunks(2));
        let keys = keys
            .map(|(key, d)| Key {
                key: key.into(),
                kind: text(&d[0]),
                ttl: ttl(&d[1]),
            })
            // Venció entre una consulta y otra.
            .filter(|k| k.kind != "none");
        Ok(Keys {
            keys: keys.collect(),
            cursor,
        })
    }

    pub async fn read(&mut self, key: &Bytes, from: Option<&str>) -> Result<Content> {
        let key = key.decode()?;
        let k = key.as_slice();
        let mut pipe = redis::pipe();
        pipe.cmd("TYPE").arg(k).cmd("PTTL").arg(k);
        let head = self.all(&pipe).await?;
        let kind = text(&head[0]);
        let size = match kind.as_str() {
            "string" => "STRLEN",
            "hash" => "HLEN",
            "list" => "LLEN",
            "set" => "SCARD",
            "zset" => "ZCARD",
            "stream" => "XLEN",
            "none" => return Err(other("La llave ya no existe.")),
            _ => return Err(other(format!("Balam no sabe mostrar el tipo {kind}."))),
        };
        let size = number(&self.ask(&cmd(&[size.as_bytes(), k])).await?);
        let page = PAGE.to_string();
        let start = from.unwrap_or("0");
        let plain = |value| Item {
            at: None,
            value: bytes(value),
        };
        let (mut items, next) = match kind.as_str() {
            "string" => {
                let last = (MAX_VALUE - 1).to_string();
                let get = cmd(&[b"GETRANGE", k, b"0", last.as_bytes()]);
                (vec![plain(self.ask(&get).await?)], None)
            }
            "hash" | "set" => {
                let scan: &[u8] = if kind == "hash" { b"HSCAN" } else { b"SSCAN" };
                let scan = cmd(&[scan, k, start.as_bytes(), b"COUNT", page.as_bytes()]);
                let mut found = list(self.ask(&scan).await?).into_iter();
                let cursor = found.next().map_or("0".into(), |c| text(&c));
                let values = found.next().unwrap_or_default();
                let items = match kind.as_str() {
                    "hash" => pairs(values),
                    _ => list(values).into_iter().map(plain).collect(),
                };
                (items, Some(cursor).filter(|c| c != "0"))
            }
            "stream" => {
                let start = from.map_or("-".to_owned(), |f| format!("({f}"));
                let range = cmd(&[
                    b"XRANGE",
                    k,
                    start.as_bytes(),
                    b"+",
                    b"COUNT",
                    page.as_bytes(),
                ]);
                let entries = list(self.ask(&range).await?);
                let full = entries.len() as isize == PAGE;
                let items: Vec<Item> = entries
                    .into_iter()
                    .map(|entry| {
                        let mut entry = list(entry).into_iter();
                        let id = entry.next().map(bytes);
                        let fields = pairs(entry.next().unwrap_or_default());
                        let show = |b: &Bytes| b.decode().map(|b| quoted(&b)).unwrap_or_default();
                        let fields = fields.iter().map(|f| {
                            let name = f.at.as_ref().map(show).unwrap_or_default();
                            format!("{name}: {}", show(&f.value))
                        });
                        Item {
                            at: id,
                            value: Bytes::Text(fields.collect::<Vec<_>>().join("\n")),
                        }
                    })
                    .collect();
                let next = match items.last().and_then(|i| i.at.clone()) {
                    Some(Bytes::Text(id)) if full => Some(id),
                    _ => None,
                };
                (items, next)
            }
            _ => {
                let first: i64 = start.parse().map_err(|_| other("Posición no válida."))?;
                let last = (first + PAGE as i64 - 1).to_string();
                let (s, l) = (start.as_bytes(), last.as_bytes());
                let items: Vec<Item> = if kind == "list" {
                    let values = list(self.ask(&cmd(&[b"LRANGE", k, s, l])).await?);
                    let values = values.into_iter().enumerate();
                    values
                        .map(|(i, v)| Item {
                            at: Some(Bytes::Text((first + i as i64).to_string())),
                            value: bytes(v),
                        })
                        .collect()
                } else {
                    let found = self.ask(&cmd(&[b"ZRANGE", k, s, l, b"WITHSCORES"])).await?;
                    // Llegan miembro y puntaje; aquí el miembro es el valor.
                    let turn = |i: Item| Item {
                        at: Some(i.value),
                        value: i.at.unwrap_or(Bytes::Text(String::new())),
                    };
                    pairs(found).into_iter().map(turn).collect()
                };
                let seen = first + items.len() as i64;
                let more = seen < size && !items.is_empty();
                (items, more.then(|| seen.to_string()))
            }
        };
        // Un elemento enorme no debe pasar a la interfaz.
        let mut cut = kind == "string" && size as usize > MAX_VALUE;
        let mut room = MAX_VALUE * 8;
        for item in &mut items {
            let length = match &item.value {
                Bytes::Text(t) => t.len(),
                Bytes::Hex { hex } => hex.len(),
            };
            if length > MAX_VALUE * 2 || length > room {
                item.value = Bytes::Text(format!("(demasiado grande: {length} bytes)"));
                cut = true;
            } else {
                room -= length;
            }
        }
        Ok(Content {
            kind,
            ttl: ttl(&head[1]),
            size,
            items,
            next,
            cut,
        })
    }

    fn permit(
        &mut self,
        risk: Risk,
        text: &str,
        confirmation: Option<&Confirmation>,
    ) -> Result<Option<Execution>> {
        let asked = Asked {
            risk,
            commits: false,
            always: false,
            sql: text,
        };
        let name = self.name();
        self.gate.check(self.guard, asked, &name, confirmation)
    }

    /// Cambia una llave. Si lo que se edita ya no es lo que se veía, no cambia nada.
    pub async fn edit(
        &mut self,
        key: &Bytes,
        edit: &Edit,
        confirmation: Option<&Confirmation>,
    ) -> Result<Edited> {
        let key = key.decode()?;
        let (check, commands) = plan(&key, edit)?;
        let risk = match edit {
            Edit::DeleteKey => Risk::Destructive,
            _ => Risk::Write,
        };
        let shown: Vec<_> = commands.iter().map(|c| line(c)).collect();
        if let Some(q) = self.permit(risk, &shown.join("\n"), confirmation)? {
            return Ok(Edited::Question(q));
        }
        // `WATCH` hace que `EXEC` no aplique nada si alguien toca la llave entretanto.
        self.ask(&cmd(&[b"WATCH", &key])).await?;
        let result = self.apply(check, &commands).await;
        if result.is_err() {
            let _ = self.ask(&cmd(&[b"UNWATCH"])).await;
        }
        result.map(|()| Edited::Done)
    }

    async fn apply(&mut self, check: Option<Check>, commands: &[Vec<Vec<u8>>]) -> Result<()> {
        let changed =
            || other("La llave cambió desde que la viste. No se guardó nada: vuelve a abrirla.");
        if let Some(check) = check {
            let found = match self.ask(&to_cmd(&check.read)).await? {
                Value::Nil => None,
                Value::BulkString(b) => Some(b),
                v => Some(text(&v).into_bytes()),
            };
            if found != check.expected {
                return Err(changed());
            }
        }
        let mut pipe = redis::pipe();
        pipe.atomic();
        for c in commands {
            pipe.add_command(to_cmd(c));
        }
        let result: Option<Vec<Value>> =
            Self::wait(&mut self.lost, pipe.query_async(&mut self.conn)).await?;
        let answers = result.ok_or_else(changed)?;
        // «0» significa que no había nada que cambiar, salvo en las que sobrescriben.
        let nothing = |c: &Vec<Vec<u8>>, v: &Value| {
            let name = c[0].as_slice();
            let counts: [&[u8]; 8] = [
                b"HDEL", b"LREM", b"SADD", b"SREM", b"ZREM", b"XDEL", b"DEL", b"PEXPIRE",
            ];
            matches!(v, Value::Int(0)) && counts.contains(&name)
        };
        if commands.iter().zip(&answers).any(|(c, v)| nothing(c, v)) {
            return Err(other("No había nada que cambiar: ya existía o ya no está."));
        }
        Ok(())
    }

    /// La consola: un comando por vez.
    pub async fn run(&mut self, text: &str, confirmation: Option<&Confirmation>) -> Result<Reply> {
        let mut lines = text.lines().filter(|l| !l.trim().is_empty());
        let (Some(only), None) = (lines.next(), lines.next()) else {
            return Err(other("Escribe un solo comando, en una línea."));
        };
        let words = split(only)?;
        let risk = classify(&words)?;
        if let Some(q) = self.permit(risk, only, confirmation)? {
            return Ok(Reply::Question(q));
        }
        let value = self.ask(&to_cmd(&words)).await?;
        let mut out = String::new();
        show(&value, 0, &mut out);
        if out.len() > MAX_VALUE {
            let end = (0..=MAX_VALUE).rev().find(|i| out.is_char_boundary(*i));
            out.truncate(end.unwrap_or(0));
            out.push_str("\n… (cortado: la respuesta es muy grande)");
        }
        Ok(Reply::Answer { text: out })
    }
}

fn to_cmd(words: &[Vec<u8>]) -> Cmd {
    cmd(&words.iter().map(Vec::as_slice).collect::<Vec<_>>())
}

fn line(words: &[Vec<u8>]) -> String {
    let simple = |w: &[u8]| {
        !w.is_empty()
            && w.iter()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.:*".contains(b))
    };
    let words = words.iter().map(|w| match simple(w) {
        true => String::from_utf8_lossy(w).into_owned(),
        false => quoted(w),
    });
    words.collect::<Vec<_>>().join(" ")
}

type Words = Vec<Vec<u8>>;

struct Check {
    read: Vec<Vec<u8>>,
    expected: Option<Vec<u8>>,
}

/// Lo que debe seguir igual y los comandos, todos dentro de una transacción.
fn plan(key: &[u8], edit: &Edit) -> Result<(Option<Check>, Vec<Words>)> {
    let words = |list: &[&[u8]]| list.iter().map(|w| w.to_vec()).collect::<Vec<_>>();
    let check = |read: &[&[u8]], expected: Option<Vec<u8>>| {
        Some(Check {
            read: words(read),
            expected,
        })
    };
    let old = |b: &Option<Bytes>| b.as_ref().map(Bytes::decode).transpose();
    Ok(match edit {
        Edit::SetString { old: None, value } => (
            check(&[b"EXISTS", key], Some(b"0".to_vec())),
            vec![words(&[b"SET", key, &value.decode()?])],
        ),
        Edit::SetString { old: o, value } => (
            check(&[b"GET", key], old(o)?),
            vec![words(&[b"SET", key, &value.decode()?, b"KEEPTTL"])],
        ),
        Edit::SetField {
            field,
            old: o,
            value,
        } => {
            let field = field.decode()?;
            (
                check(&[b"HGET", key, &field], old(o)?),
                vec![words(&[b"HSET", key, &field, &value.decode()?])],
            )
        }
        Edit::DeleteField { field } => (None, vec![words(&[b"HDEL", key, &field.decode()?])]),
        Edit::SetAt { index, old, value } => {
            let index = index.to_string();
            (
                check(&[b"LINDEX", key, index.as_bytes()], Some(old.decode()?)),
                vec![words(&[b"LSET", key, index.as_bytes(), &value.decode()?])],
            )
        }
        Edit::Push { value, front } => {
            let push: &[u8] = if *front { b"LPUSH" } else { b"RPUSH" };
            (None, vec![words(&[push, key, &value.decode()?])])
        }
        // Redis no borra por posición: se marca con un valor irrepetible y se quita ese.
        Edit::DeleteAt { index, old } => {
            let index = index.to_string();
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            let mark = format!("balam-borrar-{}", nanos.map_or(0, |d| d.as_nanos()));
            (
                check(&[b"LINDEX", key, index.as_bytes()], Some(old.decode()?)),
                vec![
                    words(&[b"LSET", key, index.as_bytes(), mark.as_bytes()]),
                    words(&[b"LREM", key, b"1", mark.as_bytes()]),
                ],
            )
        }
        Edit::Add { value } => (None, vec![words(&[b"SADD", key, &value.decode()?])]),
        Edit::Remove { value } => (None, vec![words(&[b"SREM", key, &value.decode()?])]),
        Edit::Score { value, score } => {
            if score.is_nan() {
                return Err(other("El puntaje debe ser un número."));
            }
            let score = score.to_string();
            (
                None,
                vec![words(&[b"ZADD", key, score.as_bytes(), &value.decode()?])],
            )
        }
        Edit::Unscore { value } => (None, vec![words(&[b"ZREM", key, &value.decode()?])]),
        Edit::AddEntry { fields } => {
            if fields.is_empty() {
                return Err(other("La entrada necesita al menos un campo."));
            }
            let mut add = words(&[b"XADD", key, b"*"]);
            for (name, value) in fields {
                add.extend([name.decode()?, value.decode()?]);
            }
            (None, vec![add])
        }
        Edit::DeleteEntry { id } => (None, vec![words(&[b"XDEL", key, id.as_bytes()])]),
        Edit::Ttl { ms: None } => (None, vec![words(&[b"PERSIST", key])]),
        // Cero o menos borraría la llave.
        Edit::Ttl { ms: Some(ms) } if *ms <= 0 => {
            return Err(other("El tiempo debe ser mayor que cero."));
        }
        Edit::Ttl { ms: Some(ms) } => (
            None,
            vec![words(&[b"PEXPIRE", key, ms.to_string().as_bytes()])],
        ),
        Edit::DeleteKey => (None, vec![words(&[b"DEL", key])]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_survive_the_round_trip() {
        for raw in [&b"hola"[..], b"\xff\x00a", "ñ".as_bytes(), b""] {
            let sent = serde_json::to_string(&Bytes::from(raw.to_vec())).unwrap();
            let back: Bytes = serde_json::from_str(&sent).unwrap();
            assert_eq!(back.decode().unwrap(), raw);
            assert_eq!(split(&quoted(raw)).unwrap(), [raw.to_vec()]);
        }
        assert!(Bytes::Hex { hex: "f".into() }.decode().is_err());
        assert!(Bytes::Hex { hex: "+1".into() }.decode().is_err());
    }
}
