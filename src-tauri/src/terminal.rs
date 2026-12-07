//! Atiende a `balam-cli`: la terminal (o una IA en ella) usa las conexiones guardadas
//! sin volver a escribir contraseñas.
//!
//! Las sesiones de la terminal son aparte de las de la ventana: lo que haga una no
//! toca la transacción ni la pestaña de la otra. Toda escritura pasa por la misma
//! compuerta del núcleo, y lo que pide confirmación lo decide una persona aquí, en
//! la ventana: la terminal nunca confirma por su cuenta.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use balam_core::{
    Confirmation, Execution, Session, TxState,
    catalog::Catalog,
    library::{NewEntry, Outcome},
    profiles::{Environment, Profile},
};
use balam_terminal::{Fail, Request, Response, server::Reply};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State, UserAttentionType};
use tokio::sync::{Mutex, oneshot};

use crate::{Profiles, Reply as Answer, Shelf, open_session, text, with_store};

type Failure = (Fail, String);

/// Una conexión abierta por la terminal: la sesión para ejecutar y el catálogo para explorar.
struct Open {
    session: Mutex<Session>,
    catalog: Mutex<Catalog>,
}

#[derive(Default)]
pub struct Terminal {
    enabled: AtomicBool,
    /// Dónde se guarda si está activa; vacío hasta que arranca la app.
    settings: StdMutex<PathBuf>,
    open: Mutex<HashMap<String, Arc<Open>>>,
    next: AtomicU64,
    waiting: StdMutex<HashMap<u64, oneshot::Sender<Option<String>>>>,
    /// Perfiles de producción que una persona dejó usar mientras Balam siga abierto.
    trusted: StdMutex<HashSet<String>>,
    /// Contraseñas escritas en la ventana en esta ejecución, para no pedirlas otra vez.
    /// Solo en memoria: se van al cerrar Balam.
    typed: StdMutex<HashMap<String, String>>,
    /// Por qué no se pudo atender, si pasó.
    problem: StdMutex<Option<String>>,
}

#[derive(Serialize, Deserialize, Default)]
struct Settings {
    enabled: bool,
}

#[derive(Serialize)]
pub struct Status {
    enabled: bool,
    /// Dónde escucha, para quien quiera comprobarlo.
    address: String,
    problem: Option<String>,
}

/// Lo que se pregunta en la ventana.
#[derive(Clone, Serialize)]
struct Ask {
    id: u64,
    profile: Profile,
    /// `None`: pide usar una conexión de producción. Si no, lo que hay que confirmar.
    question: Option<Value>,
}

impl Terminal {
    pub fn load(&self, dir: &std::path::Path) {
        let path = dir.join("terminal.json");
        let saved: Settings = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        self.enabled.store(saved.enabled, Ordering::SeqCst);
        *self.settings.lock().unwrap() = path;
    }

    /// Recuerda la contraseña escrita al conectar desde la ventana.
    pub fn remember(&self, id: &str, password: &str) {
        self.typed
            .lock()
            .unwrap()
            .insert(id.to_owned(), password.to_owned());
    }

    /// El perfil cambió o se borró: su sesión y su permiso ya no valen.
    pub async fn forget(&self, id: &str) {
        self.typed.lock().unwrap().remove(id);
        self.trusted.lock().unwrap().remove(id);
        if let Some(open) = self.open.lock().await.remove(id) {
            close(open).await;
        }
    }

    async fn close_all(&self) {
        let all: Vec<_> = self.open.lock().await.drain().map(|(_, o)| o).collect();
        for open in all {
            close(open).await;
        }
        self.trusted.lock().unwrap().clear();
    }
}

async fn close(open: Arc<Open>) {
    if let Ok(open) = Arc::try_unwrap(open) {
        let _ = open.catalog.into_inner().close().await;
        let _ = open.session.into_inner().close().await;
    }
}

/// Empieza a atender. Si otra ventana de Balam ya atiende, esta no lo intenta.
pub fn start(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let at = balam_terminal::address();
        let serving = app.clone();
        let result = balam_terminal::server::serve(&at, move |request, reply| {
            let app = serving.clone();
            async move { handle(app, request, reply).await }
        })
        .await;
        if let Err(e) = result {
            *app.state::<Terminal>().problem.lock().unwrap() = Some(e.to_string());
        }
    });
}

async fn handle(app: AppHandle, request: Request, reply: Reply) {
    let response = match run(&app, request, &reply).await {
        Ok(data) => Response::Ok { data },
        Err((kind, message)) => Response::Error { kind, message },
    };
    let _ = reply.send(response);
}

async fn run(app: &AppHandle, request: Request, reply: &Reply) -> Result<Value, Failure> {
    let terminal = app.state::<Terminal>();
    if !terminal.enabled.load(Ordering::SeqCst) {
        return Err((
            Fail::Disabled,
            "La terminal está apagada. Actívala en Balam: Configuración › Terminal.".into(),
        ));
    }
    let store = app.state::<Profiles>();
    let all = with_store(&store, |s| Ok(s.profiles().to_vec()))
        .await
        .map_err(failed)?;
    if let Request::List = request {
        let open = terminal.open.lock().await;
        return Ok(Value::Array(
            all.iter()
                .map(|p| {
                    json!({
                        "id": p.id,
                        "name": p.name,
                        "environment": p.environment,
                        "engine": p.target.kind(),
                        "database": p.target.sql().map(|t| t.database_name()).unwrap_or_default(),
                        "read_only": p.read_only,
                        "open": open.contains_key(&p.id),
                    })
                })
                .collect(),
        ));
    }
    let (Request::Tables { connection }
    | Request::Columns { connection, .. }
    | Request::Query { connection, .. }
    | Request::Close { connection }) = &request
    else {
        unreachable!()
    };
    let profile = find(&all, connection)?;
    if let Request::Close { .. } = request {
        terminal.forget_session(&profile.id).await;
        return Ok(Value::Null);
    }
    let open = session(app, &terminal, &profile, reply).await?;
    match request {
        Request::Tables { .. } => {
            let tables = open.catalog.lock().await.tables().await.map_err(failed)?;
            Ok(json!(tables))
        }
        Request::Columns { table, .. } => {
            let mut catalog = open.catalog.lock().await;
            let (schema, name) = match table.rsplit_once('.') {
                Some((s, n)) => (s.to_owned(), n.to_owned()),
                None => {
                    let tables = catalog.tables().await.map_err(failed)?;
                    let found: Vec<_> = tables.iter().filter(|t| t.name == table).collect();
                    match found.as_slice() {
                        [one] => (one.schema.clone(), one.name.clone()),
                        [] => return Err((Fail::NotFound, format!("No hay una tabla «{table}»."))),
                        many => {
                            let names: Vec<_> = many
                                .iter()
                                .map(|t| format!("{}.{}", t.schema, t.name))
                                .collect();
                            return Err((
                                Fail::NotFound,
                                format!(
                                    "Hay varias «{table}»: {}. Escribe el esquema.",
                                    names.join(", ")
                                ),
                            ));
                        }
                    }
                }
            };
            let columns = catalog
                .columns(Some((&schema, &name)))
                .await
                .map_err(failed)?;
            if columns.is_empty() {
                return Err((
                    Fail::NotFound,
                    format!("No hay una tabla «{schema}.{name}»."),
                ));
            }
            Ok(json!(columns))
        }
        Request::Query { sql, .. } => query(app, &terminal, &profile, &open, &sql, reply).await,
        Request::List | Request::Close { .. } => unreachable!(),
    }
}

impl Terminal {
    async fn forget_session(&self, id: &str) {
        if let Some(open) = self.open.lock().await.remove(id) {
            close(open).await;
        }
    }
}

fn failed(e: impl ToString) -> Failure {
    (Fail::Failed, e.to_string())
}

fn find(all: &[Profile], wanted: &str) -> Result<Profile, Failure> {
    let wanted = wanted.trim();
    all.iter()
        .find(|p| p.id == wanted)
        .or_else(|| {
            all.iter()
                .find(|p| p.name.to_lowercase() == wanted.to_lowercase())
        })
        .cloned()
        .ok_or_else(|| {
            let names: Vec<_> = all.iter().map(|p| format!("«{}»", p.name)).collect();
            (
                Fail::NotFound,
                if names.is_empty() {
                    "No hay conexiones guardadas en Balam.".into()
                } else {
                    format!("No hay una conexión «{wanted}». Hay: {}.", names.join(", "))
                },
            )
        })
}

/// La escrita en la ventana en esta ejecución o la del llavero; nunca se pide a la terminal.
async fn password(
    app: &AppHandle,
    terminal: &State<'_, Terminal>,
    profile: &Profile,
) -> Result<String, Failure> {
    if profile.target.server().is_none() {
        return Ok(String::new());
    }
    if let Some(typed) = terminal.typed.lock().unwrap().get(&profile.id).cloned() {
        return Ok(typed);
    }
    let wanted = profile.clone();
    match with_store(&app.state::<Profiles>(), move |s| s.password(&wanted)).await {
        Ok(Some(p)) => Ok(p),
        Ok(None) => Err((
            Fail::Failed,
            format!(
                "Balam no tiene la contraseña de «{}». Conéctate una vez desde la ventana, o guárdala en el llavero.",
                profile.name
            ),
        )),
        Err(e) => Err(failed(e)),
    }
}

/// La sesión de la terminal con ese perfil; la abre la primera vez.
async fn session(
    app: &AppHandle,
    terminal: &State<'_, Terminal>,
    profile: &Profile,
    reply: &Reply,
) -> Result<Arc<Open>, Failure> {
    if let Some(open) = terminal.open.lock().await.get(&profile.id) {
        return Ok(Arc::clone(open));
    }
    if profile.target.sql().is_err() {
        return Err((
            Fail::Failed,
            "Por ahora la terminal solo usa bases SQL; MongoDB y Redis siguen en la ventana."
                .into(),
        ));
    }
    // Primero lo que puede fallar solo: no se le pide permiso a nadie para algo que no abrirá.
    let password = password(app, terminal, profile).await?;
    let trusted = terminal.trusted.lock().unwrap().contains(&profile.id);
    if profile.environment == Environment::Production && !trusted {
        let _ = reply.send(Response::Waiting {
            message: format!(
                "«{}» es de producción: Balam pide permiso en su ventana…",
                profile.name
            ),
        });
        if ask(app, terminal, profile, None).await.is_none() {
            return Err((
                Fail::Refused,
                "No se permitió usar esta conexión desde la terminal.".into(),
            ));
        }
        terminal.trusted.lock().unwrap().insert(profile.id.clone());
    }
    let store = app.state::<Profiles>();
    let mut session = open_session(app, &store, profile, &password, None, profile.guard())
        .await
        .map_err(failed)?;
    // Cada llamada es completa: lo aprobado se aplica y no quedan transacciones colgando.
    let _ = session.set_manual(false);
    let catalog = match session.catalog().await {
        Ok(c) => c,
        Err(e) => {
            let _ = session.close().await;
            return Err(failed(e));
        }
    };
    let open = Arc::new(Open {
        session: Mutex::new(session),
        catalog: Mutex::new(catalog),
    });
    let mut all = terminal.open.lock().await;
    // Si otra llamada la abrió mientras tanto, se usa esa.
    if let Some(first) = all.get(&profile.id) {
        let first = Arc::clone(first);
        drop(all);
        close(open).await;
        return Ok(first);
    }
    all.insert(profile.id.clone(), Arc::clone(&open));
    Ok(open)
}

async fn query(
    app: &AppHandle,
    terminal: &State<'_, Terminal>,
    profile: &Profile,
    open: &Open,
    sql: &str,
    reply: &Reply,
) -> Result<Value, Failure> {
    let mut session = open.session.lock().await;
    let started = Instant::now();
    let mut result = session.execute(sql, None).await;
    if let Ok(asked @ Execution::NeedsConfirmation { .. }) = &result {
        let Execution::NeedsConfirmation { token, .. } = asked else {
            unreachable!()
        };
        let token = *token;
        let _ = reply.send(Response::Waiting {
            message: "Esto pide confirmación: Balam la espera en su ventana…".into(),
        });
        let question = serde_json::to_value(asked).map_err(failed)?;
        let Some(typed) = ask(app, terminal, profile, Some(question)).await else {
            return Err((
                Fail::Refused,
                "Se rechazó en la ventana de Balam. No se ejecutó nada.".into(),
            ));
        };
        result = session
            .execute(sql, Some(&Confirmation { token, typed }))
            .await;
    }
    // Un BEGIN sin COMMIT en la misma llamada dejaría bloqueos hasta cerrar Balam.
    let dangling = session.transaction().state != TxState::None;
    if dangling {
        let _ = session.rollback().await;
    }
    drop(session);
    if dangling && result.is_ok() {
        return Err((
            Fail::Failed,
            "La terminal no deja transacciones abiertas entre llamadas: se revirtió. Manda BEGIN … COMMIT en una sola llamada.".into(),
        ));
    }
    let ms = started.elapsed().as_millis() as i64;
    let outcome = match &result {
        Ok(Execution::Done(_)) => Some(Outcome::Ok),
        Ok(Execution::NeedsConfirmation { .. }) => None,
        Err(balam_core::Error::ReadOnly | balam_core::Error::WrongName) => None,
        Err(_) => Some(Outcome::Error),
    };
    if let Some(outcome) = outcome {
        record(app, profile, sql, ms, outcome).await;
    }
    match result {
        Ok(Execution::Done(done)) => Ok(json!(done)),
        Ok(Execution::NeedsConfirmation { .. }) => Err((
            Fail::Refused,
            "Balam sigue pidiendo confirmación. No se ejecutó nada.".into(),
        )),
        Err(e) => Err(failed(text(e))),
    }
}

/// Lo que ejecuta la terminal también queda en el historial, para ver qué hizo una IA.
async fn record(app: &AppHandle, profile: &Profile, sql: &str, ms: i64, outcome: Outcome) {
    if !profile.history {
        return;
    }
    let shelf = app.state::<Shelf>();
    if let Some(library) = shelf.lock().await.as_mut() {
        let _ = library
            .record(NewEntry {
                sql,
                kind: profile.target.kind(),
                profile_id: &profile.id,
                profile: &profile.name,
                environment: profile.environment,
                ms,
                outcome,
            })
            .await;
    }
}

/// Pregunta en la ventana y espera. `None` si dijo que no o cerró el diálogo.
async fn ask(
    app: &AppHandle,
    terminal: &State<'_, Terminal>,
    profile: &Profile,
    question: Option<Value>,
) -> Option<String> {
    let id = terminal.next.fetch_add(1, Ordering::SeqCst);
    let (tx, rx) = oneshot::channel();
    terminal.waiting.lock().unwrap().insert(id, tx);
    let asked = Ask {
        id,
        profile: profile.clone(),
        question,
    };
    if app.emit("terminal-ask", asked).is_err() {
        terminal.waiting.lock().unwrap().remove(&id);
        return None;
    }
    if let Some(window) = app.webview_windows().values().next() {
        let _ = window.request_user_attention(Some(UserAttentionType::Critical));
    }
    rx.await.ok().flatten()
}

#[tauri::command]
pub fn answer_terminal(id: u64, typed: Option<String>, terminal: State<'_, Terminal>) {
    if let Some(tx) = terminal.waiting.lock().unwrap().remove(&id) {
        let _ = tx.send(typed);
    }
}

#[tauri::command]
pub fn terminal_status(terminal: State<'_, Terminal>) -> Status {
    Status {
        enabled: terminal.enabled.load(Ordering::SeqCst),
        address: balam_terminal::address().display().to_string(),
        problem: terminal.problem.lock().unwrap().clone(),
    }
}

#[tauri::command]
pub async fn set_terminal(enabled: bool, terminal: State<'_, Terminal>) -> Answer<Status> {
    let path = terminal.settings.lock().unwrap().clone();
    let bytes = serde_json::to_vec_pretty(&Settings { enabled }).map_err(text)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(text)?;
    }
    std::fs::write(&path, bytes).map_err(text)?;
    terminal.enabled.store(enabled, Ordering::SeqCst);
    if !enabled {
        // Apagarla corta también lo que ya estaba abierto.
        terminal.close_all().await;
        let waiting: Vec<_> = terminal.waiting.lock().unwrap().drain().collect();
        for (_, tx) in waiting {
            let _ = tx.send(None);
        }
    }
    Ok(terminal_status(terminal))
}
