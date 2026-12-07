#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use balam_core::{
    Canceller, Confirmation, Execution, Guard, Link, Mongo, NoSql, Place, QueryResult, Server,
    Session, Transaction, auto, backup,
    catalog::{Catalog, Column, Routine, RoutineKind, Table},
    compare::{self, Comparison},
    copy::{self, Copied},
    data::{CellPair, Chosen, ColumnRef, Privacy, TableData},
    ddl::{self, Change as SchemaChange, DdlPlan, SchemaApplied},
    edge::{EdgeCall, EdgeStatus, Response},
    explain::Explained,
    export::{self, Format},
    grid::{Applied, Edit, Page, PageRequest, TableRef},
    import::{self, Imported},
    jobs::{Job, JobChange, JobDone, Jobs, Run},
    library::{Entry, Favorite, Library, NewEntry, Outcome},
    mongo_db::{self, MongoSession},
    monitor::{Activity, Memory, Snapshot, Stop},
    profiles::{Environment, Keychain, Profile, Store},
    redis_db::{self, RedisSession},
    schema::{ForeignKey, TableSchema},
    sharing::{self, Change, SharedProfile},
    ssh::{Prompt, Prompter},
    supabase::{self, Supabase},
    users::{Effective, Principal, Principals, UserChange, UserDone},
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::{MappedMutexGuard, Mutex, MutexGuard, oneshot};

mod terminal;
use terminal::Terminal;

type Reply<T> = Result<T, String>;
type Profiles = Arc<StdMutex<Store>>;

type Shelf = Mutex<Option<Library>>;

/// Preguntas de un servidor SSH que esperan a una persona. Las respuestas no se guardan.
#[derive(Default)]
struct Prompts {
    next: AtomicU64,
    waiting: StdMutex<HashMap<u64, oneshot::Sender<Option<Vec<String>>>>>,
}

#[derive(Clone, Serialize)]
struct Asked {
    id: u64,
    prompt: Prompt,
}

fn prompter(app: &AppHandle) -> Prompter {
    let app = app.clone();
    Arc::new(move |prompt| {
        let prompts = app.state::<Prompts>();
        let id = prompts.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        prompts.waiting.lock().unwrap().insert(id, tx);
        if app.emit("ssh-prompt", Asked { id, prompt }).is_err() {
            prompts.waiting.lock().unwrap().remove(&id);
        }
        Box::pin(async move { rx.await.ok().flatten() })
    })
}

#[tauri::command]
fn answer_prompt(id: u64, answers: Option<Vec<String>>, prompts: State<'_, Prompts>) {
    if let Some(tx) = prompts.waiting.lock().unwrap().remove(&id) {
        let _ = tx.send(answers);
    }
}

async fn open_redis(
    app: &AppHandle,
    store: &State<'_, Profiles>,
    profile: &Profile,
    server: &Server,
    password: &str,
    ssh_secret: Option<String>,
    guard: Guard,
) -> Reply<RedisSession> {
    profile.check_exposure().map_err(text)?;
    let secret = ssh_secret_of(store, profile, ssh_secret).await;
    RedisSession::open(server, password, secret.as_deref(), &prompter(app), guard)
        .await
        .map_err(text)
}

async fn open_mongo(
    app: &AppHandle,
    store: &State<'_, Profiles>,
    profile: &Profile,
    target: &Mongo,
    password: &str,
    ssh_secret: Option<String>,
    guard: Guard,
) -> Reply<MongoSession> {
    profile.check_exposure().map_err(text)?;
    let secret = ssh_secret_of(store, profile, ssh_secret).await;
    MongoSession::open(target, password, secret.as_deref(), &prompter(app), guard)
        .await
        .map_err(text)
}

async fn ssh_secret_of(
    store: &State<'_, Profiles>,
    profile: &Profile,
    typed: Option<String>,
) -> Option<String> {
    if typed.is_some() {
        return typed;
    }
    let wanted = profile.clone();
    let saved = with_store(store, move |s| s.ssh_secret(&wanted)).await;
    saved.unwrap_or(None)
}

/// Abre el túnel, si el perfil lo usa, y la sesión. Sin secreto SSH guardado se pregunta.
async fn open_session(
    app: &AppHandle,
    store: &State<'_, Profiles>,
    profile: &Profile,
    password: &str,
    ssh_secret: Option<String>,
    guard: Guard,
) -> Reply<Session> {
    let secret = ssh_secret_of(store, profile, ssh_secret).await;
    let target = profile.target.sql().map_err(text)?;
    let link = Link::open(target, password, secret.as_deref(), &prompter(app))
        .await
        .map_err(text)?;
    Session::open(&link, guard).await.map_err(text)
}

/// La sesión, su cancelador y el explorador van por separado: una consulta larga
/// ocupa la sesión, pero se puede cancelar y seguir explorando.
#[derive(Default)]
struct Current {
    session: Mutex<Option<Session>>,
    /// En vez de `session`, cuando el perfil es de Redis.
    redis: Mutex<Option<RedisSession>>,
    mongo: Mutex<Option<MongoSession>>,
    /// Solo existe si el perfil tiene un proyecto y se abrió su sección.
    supabase: Mutex<Option<Supabase>>,
    canceller: StdMutex<Option<Arc<Canceller>>>,
    cancelled: AtomicBool,
    catalog: Mutex<Option<Catalog>>,
    profile: StdMutex<Option<Profile>>,
    /// Las protecciones de la sesión, para consultarlas aunque esté ocupada.
    guard: StdMutex<Option<Guard>>,
    /// Otra conexión, solo para leer: el origen de una copia o de una comparación.
    /// Siempre se toma después de `session`.
    other: Mutex<Option<(Profile, Session)>>,
    other_canceller: StdMutex<Option<Arc<Canceller>>>,
    /// Lo último que se comparó. La interfaz solo elige: el SQL se arma aquí.
    comparison: Mutex<Option<Comparison>>,
    data: Mutex<Vec<TableData>>,
}

impl Current {
    /// Después de abrir o reemplazar la conexión.
    async fn adopt(&self, session: &Session) -> Reply<()> {
        *self.canceller.lock().unwrap() = Some(session.canceller());
        *self.guard.lock().unwrap() = Some(session.guard());
        let catalog = session.catalog().await.map_err(text)?;
        *self.catalog.lock().await = Some(catalog);
        self.forget().await;
        Ok(())
    }

    /// Una comparación solo vale para las dos conexiones con que se hizo.
    async fn forget(&self) {
        *self.comparison.lock().await = None;
        self.data.lock().await.clear();
    }
}

/// Toma la sesión y llama un método suyo.
macro_rules! session {
    ($current:expr, $s:ident => $body:expr) => {{
        let mut guard = $current.session.lock().await;
        let $s = guard.as_mut().ok_or(NOT_CONNECTED)?;
        $body.map_err(text)
    }};
}

macro_rules! catalog {
    ($current:expr, $c:ident => $body:expr) => {{
        let mut guard = $current.catalog.lock().await;
        let $c = guard.as_mut().ok_or(NOT_CONNECTED)?;
        $body.await.map_err(text)
    }};
}

macro_rules! library {
    ($shelf:expr, $l:ident => $body:expr) => {{
        let mut guard = $shelf.lock().await;
        let $l = guard
            .as_mut()
            .ok_or("El archivo del historial y los favoritos no se pudo abrir")?;
        $body.await.map_err(text)
    }};
}

const NO_OTHER: &str = "Elige y abre primero la otra conexión";
const NOT_CONNECTED: &str = "No hay ninguna conexión abierta";

fn text(e: impl ToString) -> String {
    e.to_string()
}

/// El llavero y el disco bloquean, así que van fuera del hilo asíncrono.
async fn with_store<T: Send + 'static>(
    store: &State<'_, Profiles>,
    f: impl FnOnce(&mut Store) -> balam_core::Result<T> + Send + 'static,
) -> Reply<T> {
    let store = Arc::clone(store);
    tauri::async_runtime::spawn_blocking(move || f(&mut store.lock().unwrap()).map_err(text))
        .await
        .map_err(text)?
}

#[derive(Serialize)]
struct Saved {
    profile: Profile,
    warning: Option<String>,
}

#[tauri::command]
async fn profiles(store: State<'_, Profiles>) -> Reply<Vec<Profile>> {
    with_store(&store, |s| Ok(s.profiles().to_vec())).await
}

#[tauri::command]
async fn save_profile(
    mut profile: Profile,
    password: Option<String>,
    ssh_secret: Option<String>,
    store: State<'_, Profiles>,
    terminal: State<'_, Terminal>,
) -> Reply<Saved> {
    if profile.id.is_empty() {
        profile.id = uuid::Uuid::new_v4().to_string();
    }
    // Puede que cambie el servidor: la terminal vuelve a abrir con lo nuevo.
    terminal.forget(&profile.id).await;
    with_store(&store, move |s| {
        let mut warning = s.save(profile.clone(), password.as_deref())?;
        if let Some(secret) = ssh_secret.filter(|s| !s.is_empty())
            && let Err(e) = s.set_ssh_secret(&profile.id, &secret)
        {
            warning.get_or_insert(format!(
                "{e}. El secreto SSH no se guardó; Balam lo pedirá cada vez."
            ));
        }
        Ok(Saved { profile, warning })
    })
    .await
}

#[tauri::command]
async fn delete_profile(
    id: String,
    store: State<'_, Profiles>,
    shelf: State<'_, Shelf>,
    terminal: State<'_, Terminal>,
) -> Reply<Option<String>> {
    terminal.forget(&id).await;
    if let Some(library) = shelf.lock().await.as_mut() {
        library.forget_profile(&id).await.map_err(text)?;
    }
    // Sin perfil, el programador no debe seguir intentándolo.
    stop_auto(&id)?;
    with_store(&store, move |s| s.delete(&id)).await
}

const IDENTIFIER: &str = "io.github.hugorodriguezdev.balam";

/// La misma carpeta que usa Tauri, también sin interfaz.
fn config_dir() -> Reply<PathBuf> {
    let dir = dirs::config_dir().ok_or("No se encontró la carpeta de configuración")?;
    Ok(dir.join(IDENTIFIER))
}

fn home() -> Reply<PathBuf> {
    dirs::home_dir().ok_or("No se encontró tu carpeta de usuario".into())
}

/// Solo `launchctl` lo necesita.
fn uid() -> String {
    if auto::Os::here() != auto::Os::Mac {
        return String::new();
    }
    let out = std::process::Command::new("id").arg("-u").output();
    out.map_or(String::new(), |o| {
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    })
}

fn stop_auto(id: &str) -> Reply<()> {
    let config = config_dir()?;
    if auto::plan(&config, id).map_err(text)?.is_none() {
        return Ok(());
    }
    let steps = auto::uninstall(auto::Os::here(), &home()?, &uid(), id).map_err(text)?;
    auto::apply(&steps).map_err(text)?;
    auto::forget(&config, id).map_err(text)
}

macro_rules! redis {
    ($current:expr, $s:ident => $work:expr) => {{
        let mut guard = $current.redis.lock().await;
        let $s = guard.as_mut().ok_or(NOT_CONNECTED)?;
        $work.map_err(text)
    }};
}

#[tauri::command]
async fn redis_databases(current: State<'_, Current>) -> Reply<Vec<(i64, i64)>> {
    redis!(current, s => s.databases().await)
}

#[tauri::command]
async fn redis_select(db: i64, current: State<'_, Current>) -> Reply<()> {
    redis!(current, s => s.select(db).await)
}

/// El nombre que hay que escribir para permitir escrituras.
#[tauri::command]
async fn redis_name(current: State<'_, Current>) -> Reply<String> {
    redis!(current, s => Ok::<_, balam_core::Error>(s.name()))
}

#[tauri::command]
async fn redis_keys(
    pattern: String,
    cursor: String,
    current: State<'_, Current>,
) -> Reply<redis_db::Keys> {
    redis!(current, s => s.keys(&pattern, &cursor).await)
}

#[tauri::command]
async fn redis_read(
    key: redis_db::Bytes,
    from: Option<String>,
    current: State<'_, Current>,
) -> Reply<redis_db::Content> {
    redis!(current, s => s.read(&key, from.as_deref()).await)
}

#[tauri::command]
async fn redis_edit(
    key: redis_db::Bytes,
    edit: redis_db::Edit,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
) -> Reply<redis_db::Edited> {
    redis!(current, s => s.edit(&key, &edit, confirmation.as_ref()).await)
}

#[tauri::command]
async fn redis_allow_writes(typed: String, current: State<'_, Current>) -> Reply<()> {
    redis!(current, s => s.allow_writes(&typed))
}

#[tauri::command]
async fn redis_run(
    line: String,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
    shelf: State<'_, Shelf>,
) -> Reply<redis_db::Reply> {
    let started = Instant::now();
    let result = {
        let mut guard = current.redis.lock().await;
        let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
        session.run(&line, confirmation.as_ref()).await
    };
    let outcome = match &result {
        Ok(redis_db::Reply::Question(_)) => None,
        Err(balam_core::Error::ReadOnly | balam_core::Error::WrongName) => None,
        Ok(_) => Some(Outcome::Ok),
        Err(_) => Some(Outcome::Error),
    };
    let ms = started.elapsed().as_millis() as i64;
    record(&current, &shelf, &line, ms, outcome).await;
    result.map_err(text)
}

macro_rules! mongo {
    ($current:expr, $s:ident => $work:expr) => {{
        let mut guard = $current.mongo.lock().await;
        let $s = guard.as_mut().ok_or(NOT_CONNECTED)?;
        $work.map_err(text)
    }};
}

#[derive(Serialize)]
struct MongoInfo {
    /// Lo que hay que escribir para permitir escrituras.
    name: String,
    note: Option<String>,
    databases: Vec<String>,
}

#[tauri::command]
async fn mongo_info(current: State<'_, Current>) -> Reply<MongoInfo> {
    mongo!(current, s => {
        let databases = s.databases().await;
        databases.map(|databases| MongoInfo {
            name: s.name(),
            note: s.note().map(str::to_owned),
            databases,
        })
    })
}

#[tauri::command]
async fn mongo_collections(
    db: String,
    current: State<'_, Current>,
) -> Reply<Vec<mongo_db::Collection>> {
    mongo!(current, s => s.collections(&db).await)
}

#[tauri::command]
async fn mongo_indexes(
    db: String,
    collection: String,
    current: State<'_, Current>,
) -> Reply<Vec<mongo_db::Doc>> {
    mongo!(current, s => s.indexes(&db, &collection).await)
}

#[tauri::command]
async fn mongo_more(id: u64, current: State<'_, Current>) -> Reply<mongo_db::Reply> {
    mongo!(current, s => s.more(id).await)
}

#[tauri::command]
async fn mongo_edit(
    db: String,
    collection: String,
    edit: mongo_db::Edit,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
) -> Reply<Option<Execution>> {
    mongo!(current, s => s.edit(&db, &collection, &edit, confirmation.as_ref()).await)
}

#[tauri::command]
async fn mongo_allow_writes(typed: String, current: State<'_, Current>) -> Reply<()> {
    mongo!(current, s => s.allow_writes(&typed))
}

#[tauri::command]
async fn mongo_run(
    db: String,
    line: String,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
    shelf: State<'_, Shelf>,
) -> Reply<mongo_db::Reply> {
    let started = Instant::now();
    let result = {
        let mut guard = current.mongo.lock().await;
        let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
        session.run(&db, &line, confirmation.as_ref()).await
    };
    let outcome = match &result {
        Ok(mongo_db::Reply::Question(_)) => None,
        Err(balam_core::Error::ReadOnly | balam_core::Error::WrongName) => None,
        Ok(_) => Some(Outcome::Ok),
        Err(_) => Some(Outcome::Error),
    };
    let ms = started.elapsed().as_millis() as i64;
    record(&current, &shelf, &line, ms, outcome).await;
    result.map_err(text)
}

/// No se conecta: solo lee el texto.
#[tauri::command]
fn parse_mongo_uri(uri: String) -> Reply<mongo_db::Parsed> {
    mongo_db::parse_uri(&uri).map_err(text)
}

/// El perfil abierto, tal como está guardado.
async fn open_profile(store: &State<'_, Profiles>, current: &State<'_, Current>) -> Reply<Profile> {
    let id = current
        .profile
        .lock()
        .unwrap()
        .as_ref()
        .map(|p| p.id.clone());
    let id = id.ok_or(NOT_CONNECTED)?;
    with_store(store, move |s| Ok(s.get(&id).cloned()))
        .await?
        .ok_or_else(|| "El perfil ya no existe".into())
}

/// `None`: el perfil no está conectado con ningún proyecto. No contacta a nadie.
#[tauri::command]
async fn supabase_project(
    store: State<'_, Profiles>,
    current: State<'_, Current>,
) -> Reply<Option<String>> {
    Ok(open_profile(&store, &current).await?.supabase)
}

#[tauri::command]
async fn set_supabase(
    project: Option<(String, String)>,
    store: State<'_, Profiles>,
    current: State<'_, Current>,
) -> Reply<()> {
    let id = open_profile(&store, &current).await?.id;
    current.supabase.lock().await.take();
    with_store(&store, move |s| {
        let project = project.as_ref().map(|(r, t)| (r.trim(), t.trim()));
        s.set_supabase(&id, project)
    })
    .await
    .map(drop)
}

async fn supabase<'a>(
    store: &State<'_, Profiles>,
    current: &'a State<'_, Current>,
) -> Reply<MappedMutexGuard<'a, Supabase>> {
    let profile = open_profile(store, current).await?;
    let mut held = current.supabase.lock().await;
    if held.is_none() {
        let reference = profile.supabase.clone();
        let token = with_store(store, move |s| s.supabase_token(&profile)).await?;
        *held = Some(Supabase::new(reference.as_deref(), token).map_err(text)?);
    }
    MutexGuard::try_map(held, Option::as_mut).map_err(|_| NOT_CONNECTED.into())
}

#[tauri::command]
async fn supabase_overview(
    store: State<'_, Profiles>,
    current: State<'_, Current>,
) -> Reply<supabase::Overview> {
    let api = supabase(&store, &current).await?;
    api.overview().await.map_err(text)
}

#[tauri::command]
async fn supabase_source(
    slug: String,
    store: State<'_, Profiles>,
    current: State<'_, Current>,
) -> Reply<supabase::Source> {
    let api = supabase(&store, &current).await?;
    api.source(&slug).await.map_err(text)
}

#[tauri::command]
async fn supabase_local(folder: PathBuf) -> Reply<Vec<String>> {
    tauri::async_runtime::spawn_blocking(move || supabase::local_functions(&folder).map_err(text))
        .await
        .map_err(text)?
}

#[tauri::command]
async fn supabase_publish(
    publish: supabase::Publish,
    confirmation: Option<Confirmation>,
    store: State<'_, Profiles>,
    current: State<'_, Current>,
) -> Reply<supabase::Done> {
    let guard = current.guard.lock().unwrap().ok_or(NOT_CONNECTED)?;
    let mut api = supabase(&store, &current).await?;
    api.publish(guard, &publish, confirmation.as_ref())
        .await
        .map_err(text)
}

#[tauri::command]
async fn supabase_delete(
    slug: String,
    seen: i64,
    confirmation: Option<Confirmation>,
    store: State<'_, Profiles>,
    current: State<'_, Current>,
) -> Reply<supabase::Done> {
    let guard = current.guard.lock().unwrap().ok_or(NOT_CONNECTED)?;
    let mut api = supabase(&store, &current).await?;
    api.delete(guard, &slug, seen, confirmation.as_ref())
        .await
        .map_err(text)
}

#[tauri::command]
async fn auto_backups() -> Reply<Vec<auto::Status>> {
    auto::statuses(&config_dir()?, auto::now()).map_err(text)
}

#[tauri::command]
async fn save_auto_backup(plan: auto::Plan) -> Reply<()> {
    // En una AppImage, `current_exe` es una carpeta temporal.
    let exe = match std::env::var("APPIMAGE") {
        Ok(path) => path,
        Err(_) => std::env::current_exe().map_err(text)?.display().to_string(),
    };
    let steps = auto::install(auto::Os::here(), &home()?, &uid(), &exe, &plan).map_err(text)?;
    let config = config_dir()?;
    // Si el programador falla, no queda nada a medias.
    auto::save(&config, &plan).map_err(text)?;
    if let Err(e) = auto::apply(&steps) {
        let _ = stop_auto(&plan.profile);
        return Err(format!("No se programó el respaldo. {e}"));
    }
    Ok(())
}

#[tauri::command]
async fn stop_auto_backup(id: String) -> Reply<()> {
    stop_auto(&id)
}

/// Corre ahora lo mismo que correrá el programador.
#[tauri::command]
async fn run_auto_backup(id: String) -> Reply<String> {
    let config = config_dir()?;
    let store = Store::open(config.join("profiles.json"), Box::new(Keychain)).map_err(text)?;
    auto::run(&config, &store, &id).await.map_err(text)
}

/// `balam backup --profile <nombre>`: 0 si respaldó, 1 si falló, 2 si la orden está mal.
fn headless(args: &[String]) -> i32 {
    let [flag, profile] = args else {
        eprintln!("Uso: balam backup --profile <nombre>");
        return 2;
    };
    if flag != "--profile" {
        eprintln!("Uso: balam backup --profile <nombre>");
        return 2;
    }
    let work = async {
        let config = config_dir()?;
        let store = Store::open(config.join("profiles.json"), Box::new(Keychain)).map_err(text)?;
        auto::run(&config, &store, profile).await.map_err(text)
    };
    match tauri::async_runtime::block_on(work) {
        Ok(path) => {
            println!("{path}");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            auto::notify(&e);
            1
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
enum Connection {
    Connected {
        encrypted: Option<bool>,
    },
    /// No hay contraseña guardada, o el llavero no respondió.
    NeedsPassword {
        reason: Option<String>,
    },
}

/// Contraseña escrita, o la del llavero. `Err` interno: hay que pedirla.
async fn find_password(
    profile: &Profile,
    typed: Option<String>,
    store: &State<'_, Profiles>,
) -> Result<String, Option<String>> {
    if profile.target.server().is_none() {
        return Ok(String::new());
    }
    if let Some(p) = typed {
        return Ok(p);
    }
    let wanted = profile.clone();
    match with_store(store, move |s| s.password(&wanted)).await {
        Ok(found) => found.ok_or(None),
        Err(reason) => Err(Some(reason)),
    }
}

fn title(profile: &Profile) -> String {
    let environment = match profile.environment {
        Environment::Local => "Local",
        Environment::Staging => "Pruebas",
        Environment::Production => "PRODUCCIÓN",
    };
    format!("{environment} · {} · Balam", profile.name)
}

/// Abre un perfil guardado: las protecciones salen del disco, no de la interfaz.
#[tauri::command]
async fn connect(
    id: String,
    password: Option<String>,
    ssh_secret: Option<String>,
    app: AppHandle,
    window: WebviewWindow,
    store: State<'_, Profiles>,
    current: State<'_, Current>,
) -> Reply<Connection> {
    let profile = with_store(&store, move |s| Ok(s.get(&id).cloned()))
        .await?
        .ok_or("El perfil ya no existe")?;
    let typed = password.clone();
    let password = match find_password(&profile, password, &store).await {
        Ok(p) => p,
        Err(reason) => return Ok(Connection::NeedsPassword { reason }),
    };
    let guard = profile.guard();
    if let Place::NoSql(NoSql::Redis(server)) = &profile.target {
        let session =
            open_redis(&app, &store, &profile, server, &password, ssh_secret, guard).await?;
        let encrypted = Some(session.encrypted());
        let _ = window.set_title(&title(&profile));
        *current.profile.lock().unwrap() = Some(profile);
        *current.redis.lock().await = Some(session);
        return Ok(Connection::Connected { encrypted });
    }
    if let Place::NoSql(NoSql::Mongo(target)) = &profile.target {
        let session =
            open_mongo(&app, &store, &profile, target, &password, ssh_secret, guard).await?;
        let encrypted = Some(session.encrypted());
        let _ = window.set_title(&title(&profile));
        *current.profile.lock().unwrap() = Some(profile);
        *current.mongo.lock().await = Some(session);
        return Ok(Connection::Connected { encrypted });
    }
    let mut session = open_session(&app, &store, &profile, &password, ssh_secret, guard).await?;
    // Ya funcionó: la terminal puede usarla sin pedirla otra vez mientras Balam siga abierto.
    if let Some(typed) = typed {
        app.state::<Terminal>().remember(&profile.id, &typed);
    }
    let encrypted = session.encrypted().await.map_err(text)?;
    let _ = window.set_title(&title(&profile));
    current.adopt(&session).await?;
    *current.profile.lock().unwrap() = Some(profile);
    *current.session.lock().await = Some(session);
    Ok(Connection::Connected { encrypted })
}

/// Prueba un perfil sin guardarlo. Siempre en solo lectura.
#[tauri::command]
async fn test_connection(
    profile: Profile,
    password: Option<String>,
    ssh_secret: Option<String>,
    app: AppHandle,
    store: State<'_, Profiles>,
) -> Reply<Connection> {
    let password = match find_password(&profile, password, &store).await {
        Ok(p) => p,
        Err(reason) => return Ok(Connection::NeedsPassword { reason }),
    };
    let guard = Guard {
        read_only: true,
        critical: true,
    };
    if let Place::NoSql(NoSql::Redis(server)) = &profile.target {
        let session =
            open_redis(&app, &store, &profile, server, &password, ssh_secret, guard).await?;
        let encrypted = Some(session.encrypted());
        return Ok(Connection::Connected { encrypted });
    }
    if let Place::NoSql(NoSql::Mongo(target)) = &profile.target {
        let session =
            open_mongo(&app, &store, &profile, target, &password, ssh_secret, guard).await?;
        let encrypted = Some(session.encrypted());
        return Ok(Connection::Connected { encrypted });
    }
    let mut session = open_session(&app, &store, &profile, &password, ssh_secret, guard).await?;
    let encrypted = session.encrypted().await.map_err(text)?;
    let _ = session.close().await;
    Ok(Connection::Connected { encrypted })
}

#[tauri::command]
async fn disconnect(window: WebviewWindow, current: State<'_, Current>) -> Reply<()> {
    let _ = window.set_title("Balam");
    current.canceller.lock().unwrap().take();
    current.profile.lock().unwrap().take();
    current.redis.lock().await.take();
    current.mongo.lock().await.take();
    current.supabase.lock().await.take();
    if let Some(catalog) = current.catalog.lock().await.take() {
        let _ = catalog.close().await;
    }
    if let Some((_, other)) = current.other.lock().await.take() {
        let _ = other.close().await;
    }
    match current.session.lock().await.take() {
        Some(session) => session.close().await.map_err(text),
        None => Ok(()),
    }
}

#[tauri::command]
async fn databases(current: State<'_, Current>) -> Reply<Vec<String>> {
    catalog!(current, c => c.databases())
}

#[tauri::command]
async fn tables(current: State<'_, Current>) -> Reply<Vec<Table>> {
    catalog!(current, c => c.tables())
}

#[tauri::command]
async fn columns(table: Option<TableRef>, current: State<'_, Current>) -> Reply<Vec<Column>> {
    let table = table.as_ref().map(|t| (t.schema.as_str(), t.name.as_str()));
    catalog!(current, c => c.columns(table))
}

#[tauri::command]
async fn routines(current: State<'_, Current>) -> Reply<Vec<Routine>> {
    catalog!(current, c => c.routines())
}

#[tauri::command]
async fn definition(kind: RoutineKind, id: String, current: State<'_, Current>) -> Reply<String> {
    catalog!(current, c => c.definition(kind, &id))
}

#[tauri::command]
async fn use_database(name: String, current: State<'_, Current>) -> Reply<()> {
    let mut guard = current.session.lock().await;
    let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
    session.use_database(&name).await.map_err(text)?;
    current.adopt(session).await
}

async fn record(
    current: &State<'_, Current>,
    shelf: &State<'_, Shelf>,
    sql: &str,
    ms: i64,
    outcome: Option<Outcome>,
) {
    let profile = current.profile.lock().unwrap().clone();
    if let (Some(outcome), Some(profile)) = (outcome, profile.filter(|p| p.history))
        && let Some(library) = shelf.lock().await.as_mut()
    {
        // Un historial que falla no debe ocultar el resultado de la consulta.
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

#[tauri::command]
async fn execute(
    sql: String,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
    shelf: State<'_, Shelf>,
) -> Reply<Execution> {
    let mut guard = current.session.lock().await;
    let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
    current.cancelled.store(false, Ordering::SeqCst);
    let started = Instant::now();
    let result = session.execute(&sql, confirmation.as_ref()).await;
    let ms = started.elapsed().as_millis() as i64;
    drop(guard);

    let cancelled = current.cancelled.load(Ordering::SeqCst);
    let outcome = match &result {
        Ok(Execution::NeedsConfirmation { .. }) => None,
        Err(balam_core::Error::ReadOnly | balam_core::Error::WrongName) => None,
        _ if cancelled => Some(Outcome::Cancelled),
        Ok(_) => Some(Outcome::Ok),
        Err(_) => Some(Outcome::Error),
    };
    record(&current, &shelf, &sql, ms, outcome).await;
    match result {
        Err(e @ (balam_core::Error::CancelledWithReset | balam_core::Error::Lost)) => Err(text(e)),
        Err(_) if cancelled => Err("Consulta cancelada.".into()),
        other => other.map_err(text),
    }
}

#[tauri::command]
async fn cancel(current: State<'_, Current>) -> Reply<bool> {
    let canceller = current.canceller.lock().unwrap().clone();
    let Some(canceller) = canceller else {
        return Ok(false);
    };
    current.cancelled.store(true, Ordering::SeqCst);
    // En una copia o comparación, la que está trabajando puede ser la otra conexión.
    let other = current.other_canceller.lock().unwrap().clone();
    if let Some(other) = other {
        let _ = other.cancel().await;
    }
    canceller.cancel().await.map_err(text)
}

#[tauri::command]
async fn allow_writes(typed: String, current: State<'_, Current>) -> Reply<()> {
    let mut guard = current.session.lock().await;
    let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
    session.allow_writes(&typed).await.map_err(text)?;
    current.adopt(session).await
}

#[tauri::command]
async fn transaction(current: State<'_, Current>) -> Reply<Transaction> {
    let guard = current.session.lock().await;
    Ok(guard.as_ref().ok_or(NOT_CONNECTED)?.transaction())
}

#[tauri::command]
async fn set_manual(manual: bool, current: State<'_, Current>) -> Reply<()> {
    session!(current, s => s.set_manual(manual))
}

#[tauri::command]
async fn commit(current: State<'_, Current>) -> Reply<()> {
    session!(current, s => s.commit().await)
}

#[tauri::command]
async fn rollback(current: State<'_, Current>) -> Reply<()> {
    session!(current, s => s.rollback().await)
}

#[tauri::command]
async fn page(request: PageRequest, current: State<'_, Current>) -> Reply<Page> {
    session!(current, s => s.page(&request).await)
}

#[tauri::command]
async fn page_sql(request: PageRequest, current: State<'_, Current>) -> Reply<String> {
    session!(current, s => s.page_sql(&request).await)
}

#[tauri::command]
async fn apply_edits(
    table: TableRef,
    edits: Vec<Edit>,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
) -> Reply<Applied> {
    session!(current, s => s.apply(&table, &edits, confirmation.as_ref()).await)
}

async fn save_dialog(app: AppHandle, name: String) -> Reply<Option<PathBuf>> {
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog().file().set_file_name(name).blocking_save_file()
    })
    .await
    .map_err(text)?;
    picked.map(|p| p.into_path().map_err(text)).transpose()
}

#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Source {
    Visible { result: QueryResult },
    Query { sql: String },
    Table { request: PageRequest },
}

/// Pide dónde guardar y devuelve cuántas filas escribió; nada si se canceló el diálogo.
#[tauri::command]
async fn export_data(
    source: Source,
    format: Format,
    app: AppHandle,
    current: State<'_, Current>,
) -> Reply<Option<u64>> {
    let name = match format {
        Format::Csv { .. } => "resultado.csv",
        Format::Json => "resultado.json",
        Format::Xlsx => "resultado.xlsx",
        Format::Sql { .. } => "resultado.sql",
    };
    let Some(path) = save_dialog(app, name.into()).await? else {
        return Ok(None);
    };
    let rows = match source {
        Source::Visible { result } => export::export_visible(&result, format, &path).map_err(text),
        Source::Query { sql } => {
            session!(current, s => s.export_query(&sql, format, &path).await)
        }
        Source::Table { request } => {
            session!(current, s => s.export_table(&request, format, &path).await)
        }
    }?;
    Ok(Some(rows))
}

/// CSV y JSON van a una carpeta, un archivo por tabla. SQL y Excel, a un solo archivo.
#[tauri::command]
async fn export_tables(
    tables: Vec<TableRef>,
    format: Format,
    content: export::Content,
    app: AppHandle,
    current: State<'_, Current>,
) -> Reply<Option<u64>> {
    let path = match format {
        Format::Xlsx => save_dialog(app, "tablas.xlsx".into()).await?,
        Format::Sql { .. } => save_dialog(app, "tablas.sql".into()).await?,
        Format::Csv { .. } | Format::Json => folder_dialog(app).await?,
    };
    let Some(path) = path else {
        return Ok(None);
    };
    match format {
        Format::Sql { .. } => {
            session!(current, s => s.export_script(&tables, content, &path).await)
        }
        _ => session!(current, s => s.export_tables(&tables, format, &path).await),
    }
    .map(Some)
}

async fn folder_dialog(app: AppHandle) -> Reply<Option<PathBuf>> {
    let picked =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
            .await
            .map_err(text)?;
    picked.map(|p| p.into_path().map_err(text)).transpose()
}

#[tauri::command]
async fn pick_folder(app: AppHandle) -> Reply<Option<PathBuf>> {
    folder_dialog(app).await
}

#[tauri::command]
async fn preview_import(path: PathBuf, source: import::Source) -> Reply<import::Preview> {
    tauri::async_runtime::spawn_blocking(move || import::preview(&path, &source).map_err(text))
        .await
        .map_err(text)?
}

#[tauri::command]
async fn import_data(
    request: import::Request,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
) -> Reply<Imported> {
    session!(current, s => s.import(&request, confirmation.as_ref()).await)
}

/// Un script se abre en el editor: así pasa por las mismas protecciones que lo escrito a mano.
#[tauri::command]
async fn open_script(app: AppHandle) -> Reply<Option<String>> {
    const LIMIT: u64 = 5 * 1024 * 1024;
    let picked = tauri::async_runtime::spawn_blocking(move || {
        let file = app.dialog().file().add_filter("SQL", &["sql"]);
        file.blocking_pick_file()
    })
    .await
    .map_err(text)?;
    let Some(path) = picked else { return Ok(None) };
    let path = path.into_path().map_err(text)?;
    if std::fs::metadata(&path).map_err(text)?.len() > LIMIT {
        return Err(
            "El archivo pasa de 5 MB. Si es un respaldo, usa Restaurar en una base vacía.".into(),
        );
    }
    let content = std::fs::read_to_string(path).map_err(text)?;
    Ok(Some(content))
}

/// Pide dónde guardar y devuelve los bytes escritos.
#[tauri::command]
async fn backup(
    options: backup::Options,
    name: String,
    app: AppHandle,
    current: State<'_, Current>,
) -> Reply<Option<u64>> {
    let Some(path) = save_dialog(app, name).await? else {
        return Ok(None);
    };
    session!(current, s => s.backup(&options, &path).await).map(Some)
}

/// Devuelve la pregunta, o nada si ya restauró.
#[tauri::command]
async fn restore(
    path: PathBuf,
    tools: Option<PathBuf>,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
) -> Reply<Option<Execution>> {
    session!(current, s => s.restore(&path, tools.as_deref(), confirmation.as_ref()).await)
}

#[tauri::command]
async fn backup_on_server(name: String, current: State<'_, Current>) -> Reply<String> {
    session!(current, s => s.backup_on_server(&name).await)
}

#[tauri::command]
async fn restore_on_server(
    path: String,
    database: String,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
) -> Reply<Option<Execution>> {
    session!(current, s => s.restore_on_server(&path, &database, confirmation.as_ref()).await)
}

/// Abre otro perfil guardado, siempre en solo lectura.
#[tauri::command]
async fn connect_other(
    id: String,
    password: Option<String>,
    ssh_secret: Option<String>,
    app: AppHandle,
    store: State<'_, Profiles>,
    current: State<'_, Current>,
) -> Reply<Connection> {
    let profile = with_store(&store, move |s| Ok(s.get(&id).cloned()))
        .await?
        .ok_or("El perfil ya no existe")?;
    let password = match find_password(&profile, password, &store).await {
        Ok(p) => p,
        Err(reason) => return Ok(Connection::NeedsPassword { reason }),
    };
    let guard = Guard {
        read_only: true,
        critical: true,
    };
    let mut session = open_session(&app, &store, &profile, &password, ssh_secret, guard).await?;
    let encrypted = session.encrypted().await.map_err(text)?;
    *current.other_canceller.lock().unwrap() = Some(session.canceller());
    let old = current.other.lock().await.replace((profile, session));
    current.forget().await;
    if let Some((_, old)) = old {
        let _ = old.close().await;
    }
    Ok(Connection::Connected { encrypted })
}

#[tauri::command]
async fn disconnect_other(current: State<'_, Current>) -> Reply<()> {
    if let Some((_, other)) = current.other.lock().await.take() {
        let _ = other.close().await;
    }
    current.forget().await;
    Ok(())
}

#[tauri::command]
async fn other_tables(current: State<'_, Current>) -> Reply<Vec<Table>> {
    let guard = current.other.lock().await;
    let (_, other) = guard.as_ref().ok_or(NO_OTHER)?;
    let mut catalog = other.catalog().await.map_err(text)?;
    let tables = catalog.tables().await.map_err(text);
    let _ = catalog.close().await;
    tables
}

fn is_production(current: &Current) -> bool {
    let profile = current.profile.lock().unwrap();
    profile
        .as_ref()
        .is_none_or(|p| p.environment == Environment::Production)
}

#[tauri::command]
async fn plan_copy(
    tables: Vec<TableRef>,
    current: State<'_, Current>,
) -> Reply<Vec<copy::TablePlan>> {
    let mut guard = current.session.lock().await;
    let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
    let mut other = current.other.lock().await;
    let (from, source) = other.as_mut().ok_or(NO_OTHER)?;
    let protect = from.environment == Environment::Production && !is_production(&current);
    session
        .plan_copy(source, &tables, protect)
        .await
        .map_err(text)
}

#[tauri::command]
async fn copy_data(
    request: copy::Request,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
) -> Reply<Copied> {
    let mut guard = current.session.lock().await;
    let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
    let mut other = current.other.lock().await;
    let (_, source) = other.as_mut().ok_or(NO_OTHER)?;
    let production = is_production(&current);
    session
        .copy_from(source, &request, production, confirmation.as_ref())
        .await
        .map_err(text)
}

const NO_COMPARISON: &str = "Compara otra vez antes de continuar";

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Work {
    Structure { ids: Vec<usize> },
    Data { rows: Vec<Chosen> },
}

#[tauri::command]
async fn compare_structure(current: State<'_, Current>) -> Reply<Comparison> {
    let mut guard = current.session.lock().await;
    let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
    let other = current.other.lock().await;
    let (_, source) = other.as_ref().ok_or(NO_OTHER)?;
    let found = session.compare(source).await.map_err(text)?;
    *current.comparison.lock().await = Some(found.clone());
    Ok(found)
}

#[tauri::command]
async fn compare_data(
    tables: Vec<TableRef>,
    allowed: Vec<ColumnRef>,
    current: State<'_, Current>,
) -> Reply<Vec<TableData>> {
    let mut guard = current.session.lock().await;
    let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
    let mut other = current.other.lock().await;
    let (from, source) = other.as_mut().ok_or(NO_OTHER)?;
    let privacy = Privacy {
        protect: from.environment == Environment::Production && !is_production(&current),
        allowed,
    };
    let found = session
        .compare_data(source, &tables, &privacy)
        .await
        .map_err(text)?;
    *current.data.lock().await = found.clone();
    Ok(found)
}

#[tauri::command]
async fn row_pair(table: usize, row: usize, current: State<'_, Current>) -> Reply<Vec<CellPair>> {
    let mut guard = current.session.lock().await;
    let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
    let mut other = current.other.lock().await;
    let (_, source) = other.as_mut().ok_or(NO_OTHER)?;
    let data = current.data.lock().await;
    let data = data.get(table).ok_or(NO_COMPARISON)?;
    session.row_pair(source, data, row).await.map_err(text)
}

async fn planned(work: &Work, current: &Current) -> Reply<(DdlPlan, String)> {
    let mut guard = current.session.lock().await;
    let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
    let mut other = current.other.lock().await;
    let (from, source) = other.as_mut().ok_or(NO_OTHER)?;
    let plan = match work {
        Work::Structure { ids } => {
            let found = current.comparison.lock().await;
            let found = found.as_ref().ok_or(NO_COMPARISON)?;
            session.migration(found, ids).await
        }
        Work::Data { rows } => {
            let data = current.data.lock().await;
            session.data_migration(source, &data, rows).await
        }
    };
    let (_, plan) = plan.map_err(text)?;
    let to = current
        .profile
        .lock()
        .unwrap()
        .as_ref()
        .map(|p| p.name.clone());
    let script = compare::script(
        &plan,
        session.target().engine(),
        &from.name,
        &to.unwrap_or_default(),
    );
    Ok((plan, script))
}

#[tauri::command]
async fn plan_migration(work: Work, current: State<'_, Current>) -> Reply<DdlPlan> {
    Ok(planned(&work, &current).await?.0)
}

#[tauri::command]
async fn save_migration(work: Work, app: AppHandle, current: State<'_, Current>) -> Reply<bool> {
    let (_, script) = planned(&work, &current).await?;
    let Some(path) = save_dialog(app, "migracion.sql".into()).await? else {
        return Ok(false);
    };
    std::fs::write(path, script).map_err(text)?;
    Ok(true)
}

#[tauri::command]
async fn migrate(
    work: Work,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
) -> Reply<SchemaApplied> {
    let mut guard = current.session.lock().await;
    let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
    let mut other = current.other.lock().await;
    let (_, source) = other.as_mut().ok_or(NO_OTHER)?;
    let c = confirmation.as_ref();
    match work {
        Work::Structure { ids } => {
            let found = current.comparison.lock().await;
            let found = found.as_ref().ok_or(NO_COMPARISON)?;
            session.migrate(found, &ids, c).await
        }
        Work::Data { rows } => {
            let data = current.data.lock().await;
            session.migrate_data(source, &data, &rows, c).await
        }
    }
    .map_err(text)
}

#[tauri::command]
async fn activity(current: State<'_, Current>) -> Reply<Snapshot> {
    catalog!(current, c => c.activity())
}

#[tauri::command]
async fn memory(current: State<'_, Current>) -> Reply<Memory> {
    catalog!(current, c => c.memory())
}

#[tauri::command]
async fn jobs(current: State<'_, Current>) -> Reply<Jobs> {
    catalog!(current, c => c.jobs())
}

#[tauri::command]
async fn job_runs(job: Job, current: State<'_, Current>) -> Reply<Vec<Run>> {
    catalog!(current, c => c.job_runs(&job))
}

#[tauri::command]
async fn change_job(
    change: JobChange,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
) -> Reply<JobDone> {
    session!(current, s => s.change_job(&change, confirmation.as_ref()).await)
}

#[tauri::command]
async fn principals(current: State<'_, Current>) -> Reply<Principals> {
    catalog!(current, c => c.principals())
}

#[tauri::command]
async fn user_access(who: Principal, current: State<'_, Current>) -> Reply<Effective> {
    catalog!(current, c => c.access(&who))
}

#[tauri::command]
async fn change_user(
    change: UserChange,
    accepted: String,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
) -> Reply<UserDone> {
    session!(current, s => s.change_user(&change, &accepted, confirmation.as_ref()).await)
}

#[tauri::command]
async fn edge_status(current: State<'_, Current>) -> Reply<EdgeStatus> {
    catalog!(current, c => c.edge_status())
}

#[tauri::command]
async fn edge_responses(current: State<'_, Current>) -> Reply<Vec<Response>> {
    catalog!(current, c => c.edge_responses())
}

#[tauri::command]
async fn schedule_call(
    call: EdgeCall,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
) -> Reply<JobDone> {
    session!(current, s => s.schedule_call(&call, confirmation.as_ref()).await)
}

/// Va por la conexión del explorador: la propia puede ser justo la que está esperando.
#[tauri::command]
async fn stop_session(
    seen: Activity,
    how: Stop,
    typed: String,
    current: State<'_, Current>,
) -> Reply<()> {
    let guard = current.guard.lock().unwrap().ok_or(NOT_CONNECTED)?;
    let mut catalog = current.catalog.lock().await;
    let catalog = catalog.as_mut().ok_or(NOT_CONNECTED)?;
    let database = catalog.database();
    catalog
        .stop(&seen, how, guard, &typed, &database)
        .await
        .map_err(text)
}

#[tauri::command]
async fn schema(current: State<'_, Current>) -> Reply<Vec<TableSchema>> {
    catalog!(current, c => c.schema(None))
}

#[tauri::command]
fn preview_schema(model: Vec<TableSchema>, changes: Vec<SchemaChange>) -> Vec<TableSchema> {
    ddl::preview(model, &changes)
}

#[derive(Serialize)]
struct PlannedSchema {
    #[serde(flatten)]
    plan: DdlPlan,
    sql: String,
}

#[tauri::command]
async fn plan_schema(
    changes: Vec<SchemaChange>,
    current: State<'_, Current>,
) -> Reply<PlannedSchema> {
    let plan = session!(current, s => s.plan_schema(&changes).await)?;
    let sql = plan.sql();
    Ok(PlannedSchema { plan, sql })
}

#[tauri::command]
async fn apply_schema(
    changes: Vec<SchemaChange>,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
) -> Reply<SchemaApplied> {
    session!(current, s => s.apply_schema(&changes, confirmation.as_ref()).await)
}

#[tauri::command]
async fn violations(
    table: TableRef,
    key: ForeignKey,
    current: State<'_, Current>,
) -> Reply<QueryResult> {
    session!(current, s => s.violations(&table, &key).await)
}

#[tauri::command]
async fn explain(
    sql: String,
    actual: bool,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
) -> Reply<Explained> {
    session!(current, s => s.explain(&sql, actual, confirmation.as_ref()).await)
}

/// Guarda el diagrama donde elija el usuario. Los bytes llegan tal cual, sin pasar por JSON.
#[tauri::command]
async fn save_diagram(request: tauri::ipc::Request<'_>, app: AppHandle) -> Reply<bool> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("Falta el diagrama".into());
    };
    let name = if bytes.starts_with(b"\x89PNG") {
        "diagrama.png"
    } else {
        "diagrama.svg"
    };
    let Some(path) = save_dialog(app, name.into()).await? else {
        return Ok(false);
    };
    std::fs::write(path, bytes).map_err(text)?;
    Ok(true)
}

#[derive(Serialize)]
struct History {
    entries: Vec<Entry>,
    days: i64,
}

#[tauri::command]
async fn history(
    environment: Option<Environment>,
    search: String,
    shelf: State<'_, Shelf>,
) -> Reply<History> {
    Ok(History {
        entries: library!(shelf, l => l.history(environment, &search))?,
        days: library!(shelf, l => l.days())?,
    })
}

#[tauri::command]
async fn set_history_days(days: i64, shelf: State<'_, Shelf>) -> Reply<()> {
    library!(shelf, l => l.set_days(days))
}

#[tauri::command]
async fn forget_history(
    id: Option<i64>,
    environment: Option<Environment>,
    shelf: State<'_, Shelf>,
) -> Reply<()> {
    library!(shelf, l => l.forget(id, environment))
}

#[tauri::command]
async fn favorites(profile_id: String, shelf: State<'_, Shelf>) -> Reply<Vec<Favorite>> {
    library!(shelf, l => l.favorites(&profile_id))
}

#[tauri::command]
async fn save_favorite(favorite: Favorite, shelf: State<'_, Shelf>) -> Reply<()> {
    library!(shelf, l => l.save_favorite(&favorite))
}

#[tauri::command]
async fn delete_favorite(id: i64, shelf: State<'_, Shelf>) -> Reply<()> {
    library!(shelf, l => l.delete_favorite(id))
}

/// El selector se abre desde el núcleo: la interfaz no tiene acceso al disco.
#[tauri::command]
async fn pick_file(app: AppHandle) -> Reply<Option<String>> {
    let picked =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_file())
            .await
            .map_err(text)?;
    Ok(picked.map(|p| p.to_string()))
}

fn export_text(store: &Store, ids: &[String]) -> balam_core::Result<String> {
    let chosen: Vec<_> = store
        .profiles()
        .iter()
        .filter(|p| ids.contains(&p.id))
        .collect();
    sharing::export(&chosen)
}

#[tauri::command]
async fn preview_export(ids: Vec<String>, store: State<'_, Profiles>) -> Reply<String> {
    with_store(&store, move |s| export_text(s, &ids)).await
}

#[tauri::command]
async fn export_profiles(
    ids: Vec<String>,
    app: AppHandle,
    store: State<'_, Profiles>,
) -> Reply<bool> {
    let content = with_store(&store, move |s| export_text(s, &ids)).await?;
    let Some(path) = save_dialog(app, "equipo.balam.json".into()).await? else {
        return Ok(false);
    };
    std::fs::write(path, content).map_err(text)?;
    Ok(true)
}

#[derive(Serialize)]
struct Team {
    path: Option<String>,
    changes: Vec<Change>,
    error: Option<String>,
}

fn read_changes(store: &Store) -> balam_core::Result<Vec<Change>> {
    match store.team_file() {
        Some(path) => sharing::changes(store, &std::fs::read_to_string(path)?),
        None => Ok(Vec::new()),
    }
}

#[tauri::command]
async fn team(store: State<'_, Profiles>) -> Reply<Team> {
    with_store(&store, |s| {
        let path = s.team_file().map(str::to_owned);
        Ok(match read_changes(s) {
            Ok(changes) => Team {
                path,
                changes,
                error: None,
            },
            Err(e) => Team {
                path,
                changes: Vec::new(),
                error: Some(e.to_string()),
            },
        })
    })
    .await
}

#[tauri::command]
async fn set_team_file(path: Option<String>, store: State<'_, Profiles>) -> Reply<()> {
    with_store(&store, move |s| s.set_team_file(path)).await
}

/// Solo aplica lo que el usuario vio: si el archivo cambió mientras tanto, no hace nada.
#[tauri::command]
async fn apply_change(shared: SharedProfile, store: State<'_, Profiles>) -> Reply<()> {
    with_store(&store, move |s| {
        if !read_changes(s)?.iter().any(|c| c.shared == shared) {
            return Err(balam_core::Error::Other(
                "El archivo cambió. Revísalo otra vez.".into(),
            ));
        }
        sharing::apply(s, shared)
    })
    .await
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "backup") {
        std::process::exit(headless(&args[1..]));
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Current::default())
        .manage(Prompts::default())
        .manage(Terminal::default())
        .setup(|app| {
            let dir = app.path().app_config_dir()?;
            app.state::<Terminal>().load(&dir);
            terminal::start(app.handle());
            let path = dir.join("profiles.json");
            let store = Store::open(&path, Box::new(Keychain))
                .map_err(|e| format!("No se pudo leer {}: {e}", path.display()))?;
            app.manage::<Profiles>(Arc::new(StdMutex::new(store)));
            // Si falla, Balam sigue sirviendo sin historial ni favoritos.
            let library = tauri::async_runtime::block_on(Library::open(&dir.join("library.db")));
            app.manage::<Shelf>(Mutex::new(library.ok()));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            profiles,
            save_profile,
            delete_profile,
            connect,
            answer_prompt,
            test_connection,
            disconnect,
            databases,
            tables,
            columns,
            routines,
            definition,
            use_database,
            execute,
            cancel,
            allow_writes,
            transaction,
            set_manual,
            commit,
            rollback,
            page,
            page_sql,
            apply_edits,
            export_data,
            export_tables,
            pick_folder,
            preview_import,
            import_data,
            open_script,
            backup,
            restore,
            backup_on_server,
            restore_on_server,
            activity,
            memory,
            stop_session,
            jobs,
            job_runs,
            change_job,
            supabase_project,
            set_supabase,
            supabase_overview,
            supabase_source,
            supabase_local,
            supabase_publish,
            supabase_delete,
            mongo_info,
            mongo_collections,
            mongo_indexes,
            mongo_more,
            mongo_edit,
            mongo_allow_writes,
            mongo_run,
            parse_mongo_uri,
            redis_databases,
            redis_select,
            redis_name,
            redis_keys,
            redis_read,
            redis_edit,
            redis_allow_writes,
            redis_run,
            auto_backups,
            save_auto_backup,
            stop_auto_backup,
            run_auto_backup,
            principals,
            user_access,
            change_user,
            edge_status,
            edge_responses,
            schedule_call,
            connect_other,
            disconnect_other,
            other_tables,
            plan_copy,
            copy_data,
            compare_structure,
            compare_data,
            row_pair,
            plan_migration,
            save_migration,
            migrate,
            schema,
            preview_schema,
            plan_schema,
            apply_schema,
            violations,
            explain,
            save_diagram,
            history,
            set_history_days,
            forget_history,
            favorites,
            save_favorite,
            delete_favorite,
            pick_file,
            preview_export,
            export_profiles,
            team,
            set_team_file,
            apply_change,
            terminal::answer_terminal,
            terminal::terminal_status,
            terminal::set_terminal
        ])
        .run(tauri::generate_context!())
        .expect("no se pudo iniciar Balam");
}
