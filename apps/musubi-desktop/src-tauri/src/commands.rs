//! Comandos que puede llamar la interfaz.
//!
//! Los que usan el proyecto comparten un cerrojo, así que se ejecutan de uno en
//! uno. Todos trabajan fuera de los hilos de la interfaz (§3.2).

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use tauri::{AppHandle, Manager, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

use crate::clipboard::Clipboard;
use crate::closing::Closing;
use crate::dto::{
    EditRequest, EditResult, HistoryStep, HomeView, PageView, ProjectView, RecentProject,
};
use crate::error::{CommandError, ErrorCode};
use crate::recents::Recents;
use crate::workspace::{Travel, Workspace};

type Result<T> = std::result::Result<T, CommandError>;

/// En una compilación de depuración, carpeta que se abre sin mostrar el
/// selector. La usan las pruebas de extremo a extremo.
#[cfg(debug_assertions)]
const DEBUG_PROJECT: &str = "MUSUBI_DESKTOP_PROJECT";

#[derive(Default)]
pub struct Shared(Mutex<Workspace>);

impl Shared {
    /// Un pánico a mitad de una edición revierte su transacción, así que el
    /// proyecto sigue siendo coherente.
    pub fn lock(&self) -> MutexGuard<'_, Workspace> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Ejecuta `work` con el proyecto en un hilo que puede bloquearse.
async fn with_workspace<T: Send + 'static>(
    app: AppHandle,
    operation: &'static str,
    work: impl FnOnce(&mut Workspace) -> Result<T> + Send + 'static,
) -> Result<T> {
    blocking(operation, move || work(&mut app.state::<Shared>().lock())).await
}

/// Ejecuta `work` en un hilo que puede bloquearse. Del error solo deja una
/// traza con la operación y su código.
async fn blocking<T: Send + 'static>(
    operation: &'static str,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| Err(CommandError::internal()))
        .inspect_err(|error| tracing::warn!(operation, code = ?error.code, "falló una operación"))
}

/// Versión de Musubi y proyectos recientes, para el Inicio.
#[tauri::command]
pub async fn read_home(app: AppHandle) -> Result<HomeView> {
    let version = app.package_info().version.to_string();
    blocking("home", move || {
        let recents = app.state::<Recents>().list();
        Ok(HomeView { version, recents })
    })
    .await
}

/// Abre un proyecto de la lista de recientes.
#[tauri::command]
pub async fn open_recent(app: AppHandle, window: WebviewWindow, id: u32) -> Result<ProjectView> {
    let recents = app.clone();
    let directory = blocking("recent", move || recents.state::<Recents>().directory(id)).await?;
    open(app, &window, directory)
        .await
        .map_err(CommandError::recent)
}

/// Quita un proyecto de la lista de recientes y devuelve los demás. No borra
/// nada del proyecto.
#[tauri::command]
pub async fn forget_recent(app: AppHandle, id: u32) -> Result<Vec<RecentProject>> {
    blocking("forget", move || app.state::<Recents>().forget(id)).await
}

/// Pregunta qué proyecto abrir y lo abre. `None` si se cancela.
#[tauri::command]
pub async fn choose_project(app: AppHandle, window: WebviewWindow) -> Result<Option<ProjectView>> {
    let chosen = {
        let window = window.clone();
        tauri::async_runtime::spawn_blocking(move || ask_directory(&window))
            .await
            .map_err(|_| CommandError::internal())??
    };
    let Some(directory) = chosen else {
        return Ok(None);
    };
    open(app, &window, directory).await.map(Some)
}

/// Abre el proyecto de `directory` y lo apunta como el más reciente.
async fn open(app: AppHandle, window: &WebviewWindow, directory: PathBuf) -> Result<ProjectView> {
    let recents = app.clone();
    let chosen = directory.clone();
    let project = with_workspace(app, "open", move |workspace| workspace.open(&chosen)).await?;
    let project = blocking("remember", move || {
        recents.state::<Recents>().remember(&directory, &project);
        Ok(project)
    })
    .await?;
    // El título es informativo: si falla, el proyecto está abierto igual.
    let _ = window.set_title(&format!("{} — Musubi", project.name));
    Ok(project)
}

fn ask_directory(window: &WebviewWindow) -> Result<Option<PathBuf>> {
    #[cfg(debug_assertions)]
    if let Some(directory) = std::env::var_os(DEBUG_PROJECT) {
        return Ok(Some(directory.into()));
    }
    let chosen = window
        .dialog()
        .file()
        .set_parent(window)
        .set_title("Abrir un proyecto de Musubi")
        .blocking_pick_folder();
    chosen
        .map(|directory| {
            directory
                .into_path()
                .map_err(|_| CommandError::new(ErrorCode::Open, "Esa carpeta no está en un disco."))
        })
        .transpose()
}

#[tauri::command]
pub async fn close_project(app: AppHandle, window: WebviewWindow) -> Result<()> {
    with_workspace(app, "close", |workspace| {
        workspace.close();
        Ok(())
    })
    .await?;
    let _ = window.set_title("Musubi");
    Ok(())
}

#[tauri::command]
pub async fn read_page(app: AppHandle, page: String) -> Result<PageView> {
    with_workspace(app, "read", move |workspace| workspace.read_page(&page)).await
}

/// Por qué no se pudo cargar la imagen de una página.
#[tauri::command]
pub async fn explain_image(app: AppHandle, page: String) -> Result<()> {
    with_workspace(app, "image", move |workspace| {
        workspace.explain_image(&page)
    })
    .await
}

/// Ruta en disco de la imagen de trabajo de una página, para preparar máscaras
/// en otro programa.
#[tauri::command]
pub async fn page_image_path(app: AppHandle, page: String) -> Result<String> {
    with_workspace(app, "image_path", move |workspace| {
        workspace.page_image_path(&page)
    })
    .await
}

/// Copia un texto en el portapapeles. No ocupa el proyecto mientras espera.
#[tauri::command]
pub async fn copy_text(app: AppHandle, text: String) -> Result<()> {
    blocking("copy", move || app.state::<Clipboard>().copy(&text)).await
}

#[tauri::command]
pub async fn edit_page(app: AppHandle, request: EditRequest) -> Result<EditResult> {
    with_workspace(app, "edit", move |workspace| workspace.edit(request)).await
}

#[tauri::command]
pub async fn undo_edit(app: AppHandle, step: HistoryStep, page: String) -> Result<EditResult> {
    with_workspace(app, "undo", move |workspace| {
        workspace.travel(Travel::Undo, &step, &page)
    })
    .await
}

#[tauri::command]
pub async fn redo_edit(app: AppHandle, step: HistoryStep, page: String) -> Result<EditResult> {
    with_workspace(app, "redo", move |workspace| {
        workspace.travel(Travel::Redo, &step, &page)
    })
    .await
}

/// La interfaz ya guardó lo que tenía en curso, o el usuario prefiere
/// perderlo.
#[tauri::command]
pub fn finish_closing(window: WebviewWindow) {
    let _ = window.destroy();
}

/// La interfaz responde: sigue guardando, o ha preguntado al usuario.
#[tauri::command]
pub fn keep_open(app: AppHandle) {
    app.state::<Closing>().cancel();
}
