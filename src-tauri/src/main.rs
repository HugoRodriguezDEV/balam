#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use balam_core::{ConnectionConfig, QueryResult, Session, Table};
use tauri::State;
use tokio::sync::Mutex;

#[derive(Default)]
struct Current(Mutex<Option<Session>>);

const NOT_CONNECTED: &str = "No hay ninguna conexión abierta";

#[tauri::command]
async fn connect(config: ConnectionConfig, current: State<'_, Current>) -> Result<(), String> {
    let session = Session::connect(&config).await.map_err(|e| e.to_string())?;
    *current.0.lock().await = Some(session);
    Ok(())
}

#[tauri::command]
async fn disconnect(current: State<'_, Current>) -> Result<(), String> {
    match current.0.lock().await.take() {
        Some(session) => session.close().await.map_err(|e| e.to_string()),
        None => Ok(()),
    }
}

#[tauri::command]
async fn tables(current: State<'_, Current>) -> Result<Vec<Table>, String> {
    let mut guard = current.0.lock().await;
    let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
    session.tables().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn execute(sql: String, current: State<'_, Current>) -> Result<QueryResult, String> {
    let mut guard = current.0.lock().await;
    let session = guard.as_mut().ok_or(NOT_CONNECTED)?;
    session.execute(&sql).await.map_err(|e| e.to_string())
}

fn main() {
    tauri::Builder::default()
        .manage(Current::default())
        .invoke_handler(tauri::generate_handler![
            connect, disconnect, tables, execute
        ])
        .run(tauri::generate_context!())
        .expect("no se pudo iniciar Balam");
}
