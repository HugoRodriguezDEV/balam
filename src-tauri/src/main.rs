#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::{Arc, Mutex as StdMutex};

use balam_core::{
    Confirmation, Execution, Guard, Session, Table,
    profiles::{Environment, Keychain, Profile, Store},
    sharing::{self, Change, SharedProfile},
};
use serde::Serialize;
use tauri::{AppHandle, Manager, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::Mutex;

type Reply<T> = Result<T, String>;
type Profiles = Arc<StdMutex<Store>>;

#[derive(Default)]
struct Current(Mutex<Option<Session>>);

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
    store: State<'_, Profiles>,
) -> Reply<Saved> {
    if profile.id.is_empty() {
        profile.id = uuid::Uuid::new_v4().to_string();
    }
    with_store(&store, move |s| {
        let warning = s.save(profile.clone(), password.as_deref())?;
        Ok(Saved { profile, warning })
    })
    .await
}

#[tauri::command]
async fn delete_profile(id: String, store: State<'_, Profiles>) -> Reply<Option<String>> {
    with_store(&store, move |s| s.delete(&id)).await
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

/// Abre un perfil guardado: las protecciones salen del disco, no de la interfaz.
#[tauri::command]
async fn connect(
    id: String,
    password: Option<String>,
    window: WebviewWindow,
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
    let mut session = Session::connect(&profile.target, &password, profile.guard())
        .await
        .map_err(text)?;
    let encrypted = session.encrypted().await.map_err(text)?;
    let environment = match profile.environment {
        Environment::Local => "Local",
        Environment::Staging => "Pruebas",
        Environment::Production => "PRODUCCIÓN",
    };
    let _ = window.set_title(&format!("{environment} · {} · Balam", profile.name));
    *current.0.lock().await = Some(session);
    Ok(Connection::Connected { encrypted })
}

/// Prueba un perfil sin guardarlo. Siempre en solo lectura.
#[tauri::command]
async fn test_connection(
    profile: Profile,
    password: Option<String>,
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
    let mut session = Session::connect(&profile.target, &password, guard)
        .await
        .map_err(text)?;
    let encrypted = session.encrypted().await.map_err(text)?;
    let _ = session.close().await;
    Ok(Connection::Connected { encrypted })
}

#[tauri::command]
async fn disconnect(window: WebviewWindow, current: State<'_, Current>) -> Reply<()> {
    let _ = window.set_title("Balam");
    match current.0.lock().await.take() {
        Some(session) => session.close().await.map_err(text),
        None => Ok(()),
    }
}

#[tauri::command]
async fn tables(current: State<'_, Current>) -> Reply<Vec<Table>> {
    let mut guard = current.0.lock().await;
    let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
    session.tables().await.map_err(text)
}

#[tauri::command]
async fn execute(
    sql: String,
    confirmation: Option<Confirmation>,
    current: State<'_, Current>,
) -> Reply<Execution> {
    let mut guard = current.0.lock().await;
    let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
    session
        .execute(&sql, confirmation.as_ref())
        .await
        .map_err(text)
}

#[tauri::command]
async fn allow_writes(typed: String, current: State<'_, Current>) -> Reply<()> {
    let mut guard = current.0.lock().await;
    let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
    session.allow_writes(&typed).await.map_err(text)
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
    tauri::async_runtime::spawn_blocking(move || {
        let dialog = app.dialog().file().set_file_name("equipo.balam.json");
        let Some(path) = dialog.blocking_save_file() else {
            return Ok(false);
        };
        std::fs::write(path.into_path().map_err(text)?, content).map_err(text)?;
        Ok(true)
    })
    .await
    .map_err(text)?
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
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Current::default())
        .setup(|app| {
            let path = app.path().app_config_dir()?.join("profiles.json");
            let store = Store::open(&path, Box::new(Keychain))
                .map_err(|e| format!("No se pudo leer {}: {e}", path.display()))?;
            app.manage::<Profiles>(Arc::new(StdMutex::new(store)));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            profiles,
            save_profile,
            delete_profile,
            connect,
            test_connection,
            disconnect,
            tables,
            execute,
            allow_writes,
            pick_file,
            preview_export,
            export_profiles,
            team,
            set_team_file,
            apply_change
        ])
        .run(tauri::generate_context!())
        .expect("no se pudo iniciar Balam");
}
