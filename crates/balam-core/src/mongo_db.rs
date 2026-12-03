//! MongoDB: explorar, consultar por páginas y editar documentos. Todo pasa por un comando que
//! `mongo_policy` clasifica antes de enviarlo.

use std::{sync::Arc, time::Duration};

use bson::{Bson, Document, doc};
use futures_util::{FutureExt, future::select_ok};
use mongodb::{
    Client, Cursor,
    error::{Error as DriverError, ErrorKind},
    options::{
        ClientOptions, ConnectionString, Credential, HostInfo, ServerAddress, Tls as DriverTls,
    },
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
};

use crate::{
    Cluster, Confirmation, Error, Execution, Guard, Mongo, Result, Risk, Server, Tls, TlsMode,
    conn::client_identity,
    default_timeout,
    mongo_policy::classify,
    mongo_text::{inline, parse_document, pretty, statement},
    session::{Asked, Gate},
    ssh::{Prompter, Tunnel},
    tls,
};

const PAGE: usize = 50;
const MAX_PAGE: usize = 4 * 1024 * 1024;
/// Más que esto no se muestra ni se edita: bloquearía la interfaz.
const MAX_DOCUMENT: usize = 1024 * 1024;
const WAIT: Duration = Duration::from_secs(65);
const MAX_TIME_MS: i32 = 60_000;

fn other(text: impl Into<String>) -> Error {
    Error::Other(text.into())
}

#[derive(Debug, Serialize)]
#[serde(tag = "k", rename_all = "kebab-case")]
pub enum Node {
    Object { items: Vec<(String, Node)> },
    Array { items: Vec<Node> },
    Value { kind: &'static str, text: String },
}

impl From<&Bson> for Node {
    fn from(value: &Bson) -> Self {
        let kind = match value {
            Bson::Document(d) => {
                let items = d.iter().map(|(k, v)| (k.clone(), v.into())).collect();
                return Self::Object { items };
            }
            Bson::Array(items) => {
                return Self::Array {
                    items: items.iter().map(Into::into).collect(),
                };
            }
            Bson::String(_) => "string",
            Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_) => "number",
            Bson::Null | Bson::Undefined => "null",
            _ => "other",
        };
        Self::Value {
            kind,
            text: inline(value),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Doc {
    /// Se puede volver a leer sin perder tipos. `None`: es demasiado grande para mostrarse.
    pub text: Option<String>,
    pub tree: Node,
}

impl Doc {
    fn new(doc: Document) -> Self {
        Self {
            text: Some(pretty(&doc)),
            tree: (&Bson::Document(doc)).into(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum Reply {
    Page {
        docs: Vec<Doc>,
        /// Con qué pedir la página siguiente; `None` si no hay más.
        next: Option<u64>,
    },
    #[serde(untagged)]
    Question(Execution),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Edit {
    Insert {
        text: String,
    },
    /// `old` es el documento tal como se leyó: si cambió, no se toca.
    Replace {
        old: String,
        text: String,
    },
    Delete {
        old: String,
    },
}

#[derive(Debug, Serialize)]
pub struct Collection {
    pub name: String,
    pub view: bool,
}

/// Lo que se obtuvo de una URI pegada.
#[derive(Debug, Serialize)]
pub struct Parsed {
    pub target: Mongo,
    pub password: String,
    /// Opciones que Balam no usa.
    pub ignored: Vec<String>,
}

/// Escucha en 127.0.0.1 y lleva cada conexión del driver al servidor, por el túnel si lo hay y con
/// TLS si se pidió. Así el nombre que se verifica es el real, y los cinco modos valen lo mismo que
/// en los demás motores.
struct Relay {
    port: u16,
    task: JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn connect(server: &Server, tunnel: Option<u16>) -> Result<TcpStream> {
    let address = match tunnel {
        Some(port) => ("127.0.0.1", port),
        None => (server.host.as_str(), server.port),
    };
    let tcp = TcpStream::connect(address).await.map_err(|e| {
        other(format!(
            "No se pudo abrir la conexión: {e}. Revisa la red o tu VPN."
        ))
    })?;
    tcp.set_nodelay(true)?;
    Ok(tcp)
}

impl Relay {
    async fn start(server: &Server, tunnel: Option<u16>) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let server = Arc::new(server.clone());
        let task = tokio::spawn(async move {
            // Al soltar el conjunto se cierran todas las conexiones.
            let mut open = JoinSet::new();
            loop {
                tokio::select! {
                    incoming = listener.accept() => {
                        let Ok((mut near, _)) = incoming else { continue };
                        let server = server.clone();
                        open.spawn(async move {
                            let _ = near.set_nodelay(true);
                            let Ok(mut far) = connect(&server, tunnel).await else { return };
                            let _ = if server.tls.mode == TlsMode::Disabled {
                                copy_bidirectional(&mut near, &mut far).await
                            } else {
                                let Ok(mut far) = tls::wrap(&server, far).await else { return };
                                copy_bidirectional(&mut near, &mut far).await
                            };
                        });
                    }
                    Some(_) = open.join_next() => {}
                }
            }
        });
        Ok(Self { port, task })
    }
}

pub struct MongoSession {
    client: Client,
    _relay: Relay,
    _tunnel: Option<Tunnel>,
    server: Server,
    guard: Guard,
    gate: Gate,
    cursor: Option<(u64, Cursor<Document>)>,
    last_cursor: u64,
    note: Option<String>,
    lost: bool,
}

fn explain(error: &DriverError) -> Error {
    match error.kind.as_ref() {
        ErrorKind::Authentication { .. } => other(
            "El servidor rechazó el usuario o la contraseña. Revisa también la base de autenticación.",
        ),
        ErrorKind::Command(e) if e.code == 18 => {
            other("El servidor rechazó el usuario o la contraseña.")
        }
        ErrorKind::Command(e) if e.code == 50 => {
            other("La consulta tardó más de 60 segundos y el servidor la detuvo.")
        }
        ErrorKind::Command(e) if e.code == 43 => {
            other("El servidor ya cerró esta consulta. Ejecútala de nuevo.")
        }
        ErrorKind::Command(e) => other(format!("{} ({})", e.message, e.code_name)),
        ErrorKind::Io(_)
        | ErrorKind::ServerSelection { .. }
        | ErrorKind::ConnectionPoolCleared { .. } => Error::Lost,
        _ => other(error.to_string()),
    }
}

/// `servidor:puerto`, también con IPv6 entre corchetes.
fn address(text: &str) -> Result<(String, u16)> {
    let bad = || {
        other(format!(
            "«{text}» no es un nodo válido. Escribe servidor:puerto."
        ))
    };
    match ServerAddress::parse(text.trim()).map_err(|_| bad())? {
        ServerAddress::Tcp { host, port } => Ok((host, port.unwrap_or(27017))),
        _ => Err(bad()),
    }
}

/// Los nodos por donde empezar y la base de autenticación que indique el DNS.
async fn seeds(target: &Mongo) -> Result<(Vec<(String, u16)>, Option<String>)> {
    if !target.cluster.srv {
        let mut all = vec![(target.server.host.clone(), target.server.port)];
        for node in &target.cluster.others {
            all.push(address(node)?);
        }
        return Ok((all, None));
    }
    let host = target.server.host.trim();
    if host.is_empty()
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._".contains(c))
    {
        return Err(other("El nombre del servidor no es válido."));
    }
    // El usuario de relleno solo sirve para que el driver lea `authSource` del DNS.
    let options = ClientOptions::parse(format!("mongodb+srv://x:x@{host}/"))
        .await
        .map_err(|e| {
            other(format!(
                "No se pudieron leer los registros SRV de «{host}»: {e}"
            ))
        })?;
    let hosts = options.hosts.iter().filter_map(|h| match h {
        ServerAddress::Tcp { host, port } => Some((host.clone(), port.unwrap_or(27017))),
        _ => None,
    });
    Ok((hosts.collect(), options.credential.and_then(|c| c.source)))
}

async fn client(
    relay: &Relay,
    target: &Mongo,
    password: &str,
    dns_source: Option<&str>,
) -> Result<Client> {
    let wait = Duration::from_secs(target.server.timeout_secs);
    let mut options = ClientOptions::builder()
        .hosts(vec![ServerAddress::Tcp {
            host: "127.0.0.1".into(),
            port: Some(relay.port),
        }])
        .app_name("Balam".to_owned())
        .direct_connection(true)
        // Nada se reintenta: ver `Error::Lost`.
        .retry_writes(false)
        .retry_reads(false)
        .max_pool_size(4)
        .connect_timeout(wait)
        .server_selection_timeout(wait)
        .tls(DriverTls::Disabled)
        .build();
    if !target.server.user.is_empty() {
        let chosen = [
            target.cluster.auth_source.as_str(),
            dns_source.unwrap_or_default(),
            target.server.database.as_str(),
            "admin",
        ];
        let source = chosen
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or("admin");
        options.credential = Some(
            Credential::builder()
                .username(target.server.user.clone())
                .password(password.to_owned())
                .source(source.to_owned())
                .build(),
        );
    }
    Client::with_options(options).map_err(|e| explain(&e))
}

async fn hello(client: &Client) -> Result<Document> {
    let db = client.database("admin");
    let hello = db.run_command(doc! { "hello": 1 }).await;
    hello.map_err(|e| match explain(&e) {
        // Todavía no se mandó nada, así que no hay duda de qué se aplicó.
        Error::Lost => other("El servidor aceptó la conexión pero no respondió como MongoDB."),
        e => e,
    })
}

impl MongoSession {
    pub async fn open(
        target: &Mongo,
        password: &str,
        ssh_secret: Option<&str>,
        prompter: &Prompter,
        guard: Guard,
    ) -> Result<Self> {
        let server = &target.server;
        let tunnel = match &server.ssh {
            Some(ssh) => {
                Self::check_tunnel(target)?;
                let to = (server.host.as_str(), server.port);
                Some(Tunnel::open(ssh, ssh_secret, to, server.timeout_secs, prompter).await?)
            }
            None => None,
        };
        Self::through(target, password, tunnel, guard).await
    }

    fn check_tunnel(target: &Mongo) -> Result<()> {
        if target.cluster.srv || !target.cluster.others.is_empty() {
            return Err(other(
                "Por SSH, Balam se conecta a un solo nodo: escribe su servidor y puerto, sin mongodb+srv ni otros nodos. \
                 Un conjunto de réplicas completo necesita un túnel por nodo.",
            ));
        }
        Ok(())
    }

    /// Por un túnel ya abierto hacia el servidor, o directo.
    pub async fn through(
        target: &Mongo,
        password: &str,
        tunnel: Option<Tunnel>,
        guard: Guard,
    ) -> Result<Self> {
        if tunnel.is_some() {
            Self::check_tunnel(target)?;
        }
        // Con un certificado de cliente, cualquier proceso local que usara el relevo se
        // identificaría con él.
        if client_identity(&target.server)?.is_some() {
            return Err(other(
                "El certificado de cliente todavía no está disponible en MongoDB. Quítalo del perfil y usa usuario y contraseña.",
            ));
        }
        let seconds = target.server.timeout_secs;
        let work = Self::find(target, password, tunnel, guard);
        tokio::time::timeout(Duration::from_secs(seconds), work)
            .await
            .map_err(|_| Error::Timeout(seconds))?
    }

    async fn find(
        target: &Mongo,
        password: &str,
        tunnel: Option<Tunnel>,
        guard: Guard,
    ) -> Result<Self> {
        let port = tunnel.as_ref().map(Tunnel::port);
        let (nodes, source) = seeds(target).await?;
        let at = |(host, port): (String, u16)| Server {
            host,
            port,
            ..target.server.clone()
        };
        // Se prueba la red y el certificado antes que el driver, que no sabría explicar el fallo.
        let reach = |server: Server| async move {
            let tcp = connect(&server, port).await?;
            if server.tls.mode != TlsMode::Disabled {
                tls::wrap(&server, tcp).await?;
            }
            Ok::<_, Error>(server)
        };
        if nodes.is_empty() {
            return Err(other("El DNS no indica ningún servidor."));
        }
        let tries = nodes.into_iter().map(|n| reach(at(n)).boxed());
        let (mut server, _) = select_ok(tries).await?;
        let mut relay = Relay::start(&server, port).await?;
        let mut found = client(&relay, target, password, source.as_deref()).await?;
        let mut reply = hello(&found).await?;
        let set = reply.get_str("setName").unwrap_or_default().to_owned();
        let writable = |r: &Document| r.get_bool("isWritablePrimary").unwrap_or(false);
        let mut note = None;
        if !set.is_empty() && port.is_none() && !writable(&reply) {
            // El primario que anuncia el conjunto puede no ser accesible desde aquí.
            let primary = reply.get_str("primary").ok().and_then(|p| address(p).ok());
            if let Some(next) = primary
                && let Ok(next) = reach(at(next)).await
            {
                let new_relay = Relay::start(&next, None).await?;
                let new_client = client(&new_relay, target, password, source.as_deref()).await?;
                reply = hello(&new_client).await?;
                (server, relay, found) = (next, new_relay, new_client);
            }
        }
        if !set.is_empty() && !writable(&reply) {
            note = Some(format!(
                "Este nodo es secundario del conjunto «{set}»: puedes leer, quizá con retraso, pero no escribir."
            ));
        } else if !set.is_empty() && port.is_some() {
            note = Some(format!(
                "Es un nodo del conjunto «{set}». Por SSH solo se usa este: si deja de ser el primario, no podrás escribir. \
                 Para los otros nodos hace falta un túnel por cada uno."
            ));
        }
        let mut session = Self {
            client: found,
            _relay: relay,
            _tunnel: tunnel,
            server,
            guard,
            gate: Gate::default(),
            cursor: None,
            last_cursor: 0,
            note,
            lost: false,
        };
        // `hello` no exige permisos: esto confirma que el usuario entró.
        session.ask("admin", doc! { "connectionStatus": 1 }).await?;
        Ok(session)
    }

    pub fn encrypted(&self) -> bool {
        self.server.tls.mode != TlsMode::Disabled
    }

    pub fn guard(&self) -> Guard {
        self.guard
    }

    /// Lo que conviene saber del nodo al que se llegó.
    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    /// El nodo real, que con SRV o réplicas no es el del perfil.
    pub fn name(&self) -> String {
        format!("{}:{}", self.server.host, self.server.port)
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
        work: impl Future<Output = mongodb::error::Result<T>>,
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

    async fn ask(&mut self, db: &str, command: Document) -> Result<Document> {
        let db = self.client.database(db);
        let mut reply = Self::wait(&mut self.lost, db.run_command(command).into_future()).await?;
        // Una escritura rechazada llega con `ok: 1`.
        let failed = match (
            reply.get_array("writeErrors"),
            reply.get_document("writeConcernError"),
        ) {
            (Ok(errors), _) => errors.first().and_then(Bson::as_document),
            (_, Ok(error)) => Some(error),
            _ => None,
        };
        if let Some(error) = failed {
            let message = error
                .get_str("errmsg")
                .unwrap_or("El servidor no explicó la causa");
            let done = reply.get("n").map_or_else(|| "0".into(), inline);
            return Err(other(format!(
                "{message}. Documentos que sí se procesaron: {done}."
            )));
        }
        for key in ["$clusterTime", "operationTime"] {
            reply.remove(key);
        }
        Ok(reply)
    }

    async fn list(&mut self, db: &str, command: Document) -> Result<Vec<Document>> {
        let db = self.client.database(db);
        let work = async {
            let mut cursor = db.run_cursor_command(command).await?;
            let mut out = Vec::new();
            while cursor.advance().await? {
                out.push(cursor.deserialize_current()?);
            }
            Ok(out)
        };
        Self::wait(&mut self.lost, work).await
    }

    /// Las que el usuario puede ver. Sin permiso para listarlas, la del perfil.
    pub async fn databases(&mut self) -> Result<Vec<String>> {
        let command = doc! { "listDatabases": 1, "nameOnly": true, "authorizedDatabases": true };
        let mut names: Vec<String> = match self.ask("admin", command).await {
            Ok(reply) => reply
                .get_array("databases")
                .into_iter()
                .flatten()
                .filter_map(|d| d.as_document()?.get_str("name").ok().map(str::to_owned))
                .collect(),
            Err(Error::Other(_)) => vec![],
            Err(e) => return Err(e),
        };
        let mine = &self.server.database;
        if !mine.is_empty() && !names.contains(mine) {
            names.push(mine.clone());
        }
        names.sort_unstable();
        Ok(names)
    }

    pub async fn collections(&mut self, db: &str) -> Result<Vec<Collection>> {
        let command =
            doc! { "listCollections": 1, "nameOnly": true, "authorizedCollections": true };
        let mut all: Vec<_> = self
            .list(db, command)
            .await?
            .into_iter()
            .filter_map(|d| {
                Some(Collection {
                    name: d.get_str("name").ok()?.to_owned(),
                    view: d.get_str("type").is_ok_and(|t| t == "view"),
                })
            })
            .collect();
        all.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Ok(all)
    }

    pub async fn indexes(&mut self, db: &str, collection: &str) -> Result<Vec<Doc>> {
        let all = self.list(db, doc! { "listIndexes": collection }).await?;
        Ok(all.into_iter().map(Doc::new).collect())
    }

    /// `db` va en el texto que se confirma: la confirmación no sirve para otra base.
    fn permit(
        &mut self,
        db: &str,
        risk: Risk,
        text: &str,
        confirmation: Option<&Confirmation>,
    ) -> Result<Option<Execution>> {
        let shown = format!("// Base: {db}\n{text}");
        let asked = Asked {
            risk,
            commits: false,
            always: false,
            sql: &shown,
        };
        self.gate.check(self.guard, asked, db, confirmation)
    }

    /// Una operación de la consola o una búsqueda. Solo queda abierto el cursor de la última.
    pub async fn run(
        &mut self,
        db: &str,
        text: &str,
        confirmation: Option<&Confirmation>,
    ) -> Result<Reply> {
        let statement = statement(text, db)?;
        let (db, mut command) = (statement.db, statement.command);
        let risk = classify(&command)?;
        if let Some(q) = self.permit(&db, risk, text, confirmation)? {
            return Ok(Reply::Question(q));
        }
        self.cursor = None;
        let name = command.keys().next().cloned().unwrap_or_default();
        if matches!(name.as_str(), "find" | "aggregate" | "count" | "distinct")
            && !command.contains_key("maxTimeMS")
        {
            command.insert("maxTimeMS", MAX_TIME_MS);
        }
        let explains = command.contains_key("explain");
        let cursor = matches!(
            name.as_str(),
            "find" | "aggregate" | "listCollections" | "listIndexes"
        );
        if !cursor || explains {
            let reply = self.ask(&db, command).await?;
            return Ok(Reply::Page {
                docs: vec![Doc::new(reply)],
                next: None,
            });
        }
        if name == "aggregate" && !command.contains_key("cursor") {
            command.insert("cursor", doc! {});
        }
        if name == "find" && !command.contains_key("batchSize") {
            command.insert("batchSize", PAGE as i32);
        }
        let target = self.client.database(&db);
        let work = target.run_cursor_command(command).into_future();
        let cursor = Self::wait(&mut self.lost, work).await?;
        self.last_cursor += 1;
        self.cursor = Some((self.last_cursor, cursor));
        self.page().await
    }

    pub async fn more(&mut self, id: u64) -> Result<Reply> {
        match &self.cursor {
            Some((current, _)) if *current == id => self.page().await,
            _ => Err(other("Esa consulta ya se cerró. Ejecútala de nuevo.")),
        }
    }

    async fn page(&mut self) -> Result<Reply> {
        // Si falla a la mitad, el cursor se suelta: no se puede seguir sin saltarse documentos.
        let Some((id, mut cursor)) = self.cursor.take() else {
            return Err(Error::Lost);
        };
        let work = async {
            let (mut docs, mut size) = (Vec::new(), 0);
            while docs.len() < PAGE && size < MAX_PAGE {
                if !cursor.advance().await? {
                    return Ok((docs, None));
                }
                let bytes = cursor.current().as_bytes().len();
                if bytes > MAX_DOCUMENT {
                    let id = cursor.current().get("_id").ok().flatten();
                    let id = id
                        .and_then(|v| Bson::try_from(v).ok())
                        .unwrap_or(Bson::Null);
                    docs.push(Doc {
                        text: None,
                        tree: (&Bson::Document(doc! { "_id": id })).into(),
                    });
                    continue;
                }
                size += bytes;
                docs.push(Doc::new(cursor.deserialize_current()?));
            }
            Ok((docs, Some(cursor)))
        };
        let (docs, rest) = Self::wait(&mut self.lost, work).await?;
        self.cursor = rest.map(|c| (id, c));
        let next = self.cursor.as_ref().map(|(id, _)| *id);
        Ok(Reply::Page { docs, next })
    }

    /// `Ok(None)`: hecho.
    pub async fn edit(
        &mut self,
        db: &str,
        collection: &str,
        edit: &Edit,
        confirmation: Option<&Confirmation>,
    ) -> Result<Option<Execution>> {
        let target = format!(
            "db.getCollection({})",
            inline(&Bson::String(collection.into()))
        );
        let (text, command) = match edit {
            Edit::Insert { text } => {
                let new = parse_document(text)?;
                let shown = format!("{target}.insertOne({})", pretty(&new));
                (shown, doc! { "insert": collection, "documents": [new] })
            }
            Edit::Replace { old, text } => {
                let (old, new) = (parse_document(old)?, parse_document(text)?);
                let id = id_of(&old)?;
                if new.get("_id") != Some(&id) {
                    return Err(other(
                        "El _id no se puede cambiar. Inserta otro documento y elimina este.",
                    ));
                }
                if new.keys().any(|k| k.starts_with('$')) {
                    return Err(other(
                        "Los campos de un documento no pueden empezar con «$» aquí.",
                    ));
                }
                let shown = format!(
                    "{target}.replaceOne({{ _id: {} }}, {})\n// Solo si sigue siendo:\n{}",
                    inline(&id),
                    pretty(&new),
                    pretty(&old)
                );
                let update =
                    doc! { "q": unchanged(id, old), "u": new, "collation": { "locale": "simple" } };
                (shown, doc! { "update": collection, "updates": [update] })
            }
            Edit::Delete { old } => {
                let old = parse_document(old)?;
                let id = id_of(&old)?;
                let shown = format!(
                    "{target}.deleteOne({{ _id: {} }})\n// Solo si sigue siendo:\n{}",
                    inline(&id),
                    pretty(&old)
                );
                let delete = doc! { "q": unchanged(id, old), "limit": 1, "collation": { "locale": "simple" } };
                (shown, doc! { "delete": collection, "deletes": [delete] })
            }
        };
        // Borrar es un clic y no se deshace: se confirma en cualquier entorno.
        let least = match edit {
            Edit::Delete { .. } => Risk::Destructive,
            _ => Risk::Write,
        };
        let risk = classify(&command)?.max(least);
        if let Some(q) = self.permit(db, risk, &text, confirmation)? {
            return Ok(Some(q));
        }
        let reply = self.ask(db, command).await?;
        match reply.get("n") {
            Some(Bson::Int32(1) | Bson::Int64(1)) => Ok(None),
            _ => Err(other(
                "El documento cambió o ya no existe desde que lo leíste. No se modificó nada: vuelve a buscarlo.",
            )),
        }
    }
}

fn id_of(doc: &Document) -> Result<Bson> {
    doc.get("_id").cloned().ok_or_else(|| {
        other("Este documento no tiene _id: viene de una vista o de una proyección.")
    })
}

/// Compara el documento entero en el servidor, en la misma operación que lo cambia.
fn unchanged(id: Bson, old: Document) -> Document {
    doc! { "_id": { "$eq": id }, "$expr": { "$eq": ["$$ROOT", { "$literal": old }] } }
}

/// Llena un perfil a partir de una URI. No se conecta ni consulta el DNS.
pub fn parse_uri(uri: &str) -> Result<Parsed> {
    let uri = uri.trim();
    // El detalle del driver podría repetir parte de la contraseña.
    let found = ConnectionString::parse(uri).map_err(|_| {
        other("La URI no es válida. Si la contraseña tiene símbolos, deben ir codificados, como %40 por @.")
    })?;
    let (srv, hosts) = match found.host_info {
        HostInfo::DnsRecord(host) => (true, vec![(host, 27017)]),
        HostInfo::HostIdentifiers(all) => {
            let tcp = |a: &ServerAddress| match a {
                ServerAddress::Tcp { host, port } => Some((host.clone(), port.unwrap_or(27017))),
                _ => None,
            };
            let hosts: Option<Vec<_>> = all.iter().map(tcp).collect();
            (
                false,
                hosts.ok_or_else(|| other("Balam no usa sockets locales de MongoDB."))?,
            )
        }
        _ => return Err(other("La URI no es válida.")),
    };
    let Some(((host, port), others)) = hosts.split_first() else {
        return Err(other("La URI no indica un servidor."));
    };
    let credential = found.credential.unwrap_or_default();
    let mechanism = credential.mechanism.as_ref().map(|m| format!("{m:?}"));
    if let Some(m) = mechanism.filter(|m| !m.starts_with("Scram")) {
        return Err(other(format!(
            "El método de autenticación {m} no está disponible: usa usuario y contraseña."
        )));
    }
    let encrypts = match found.tls {
        Some(DriverTls::Enabled(_)) => true,
        Some(DriverTls::Disabled) => false,
        None => srv,
    };
    let used = [
        "authsource",
        "tls",
        "ssl",
        "replicaset",
        "directconnection",
        "appname",
        "authmechanism",
    ];
    let query = uri.split_once('?').map_or("", |(_, q)| q);
    let names = query
        .split('&')
        .filter_map(|o| o.split_once('='))
        .map(|(k, _)| k);
    let ignored = names
        .filter(|k| !used.contains(&k.to_lowercase().as_str()))
        .map(str::to_owned)
        .collect();
    let explicit_source = query
        .split('&')
        .filter_map(|o| o.split_once('='))
        .any(|(k, _)| k.eq_ignore_ascii_case("authSource"));
    Ok(Parsed {
        target: Mongo {
            server: Server {
                host: host.clone(),
                port: *port,
                user: credential.username.unwrap_or_default(),
                database: found.default_database.unwrap_or_default(),
                tls: Tls {
                    mode: if encrypts {
                        TlsMode::VerifyFull
                    } else {
                        TlsMode::Disabled
                    },
                    ..Tls::default()
                },
                timeout_secs: default_timeout(),
                ssh: None,
            },
            cluster: Cluster {
                srv,
                others: others
                    .iter()
                    .map(|(h, p)| {
                        if h.contains(':') {
                            format!("[{h}]:{p}")
                        } else {
                            format!("{h}:{p}")
                        }
                    })
                    .collect(),
                auth_source: credential
                    .source
                    .filter(|_| explicit_source)
                    .unwrap_or_default(),
            },
        },
        password: credential.password.unwrap_or_default(),
        ignored,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_a_profile_from_a_uri() {
        let p = parse_uri(
            "mongodb://ana:a%40b@uno:27018,dos/aves?replicaSet=rs&authSource=admin&w=majority",
        )
        .unwrap();
        let (server, cluster) = (&p.target.server, &p.target.cluster);
        assert_eq!(
            (server.host.as_str(), server.port, server.database.as_str()),
            ("uno", 27018, "aves")
        );
        assert_eq!((server.user.as_str(), p.password.as_str()), ("ana", "a@b"));
        assert_eq!(server.tls.mode, TlsMode::Disabled);
        assert_eq!(
            (&cluster.others, cluster.auth_source.as_str()),
            (&vec!["dos:27017".to_owned()], "admin")
        );
        assert_eq!(p.ignored, ["w"]);
        let p = parse_uri("mongodb+srv://ana:x@aves.example.com/?appName=x").unwrap();
        assert!(p.target.cluster.srv && p.target.cluster.auth_source.is_empty());
        assert_eq!(p.target.server.tls.mode, TlsMode::VerifyFull);
        for bad in [
            "",
            "http://x",
            "mongodb://",
            "mongodb://ana:a@b@uno",
            "mongodb://uno/?authMechanism=MONGODB-X509&tls=true",
        ] {
            let error = parse_uri(bad).unwrap_err().to_string();
            assert!(!error.contains("a@b"), "{error}");
        }
        // Un perfil guardado vuelve igual, y la contraseña no forma parte de él.
        let place = crate::Place::NoSql(crate::NoSql::Mongo(p.target));
        let json = serde_json::to_string(&place).unwrap();
        assert!(json.contains("\"engine\":\"mongo\""), "{json}");
        assert_eq!(serde_json::from_str::<crate::Place>(&json).unwrap(), place);
    }
}
