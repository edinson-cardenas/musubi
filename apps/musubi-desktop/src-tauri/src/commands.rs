//! Comandos que puede llamar la interfaz.
//!
//! Los que usan el proyecto comparten un cerrojo, así que se ejecutan de uno en
//! uno. Todos trabajan fuera de los hilos de la interfaz (§3.2).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use musubi_pipeline::ImportProgress;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

use crate::clipboard::Clipboard;
use crate::closing::Closing;
use crate::detecting;
use crate::dto::{
    CreateRequest, DetectView, DraftView, EditRequest, EditResult, HistoryStep, HomeView,
    ImportStep, ImportView, ModelsView, PageView, ProjectView, RecentProject,
};
use crate::error::{CommandError, ErrorCode};
use crate::importing::{Importing, Report};
use crate::installing;
use crate::jobs::Jobs;
use crate::recents::Recents;
use crate::workspace::{Travel, Workspace};

type Result<T> = std::result::Result<T, CommandError>;

/// Evento con el que se cuenta por dónde va una importación.
const IMPORT_PROGRESS: &str = "import-progress";
/// Evento con el que se cuenta por dónde va una detección.
const DETECT_PROGRESS: &str = "detect-progress";
/// Evento con el que se cuenta por dónde va la instalación de los modelos.
const INSTALL_PROGRESS: &str = "install-progress";

/// Carpeta que se le pide al usuario.
struct Picker {
    title: &'static str,
    /// En una compilación de depuración, variable con la carpeta que se usa sin
    /// mostrar el selector. La usan las pruebas de extremo a extremo.
    #[cfg_attr(not(debug_assertions), expect(dead_code))]
    debug: &'static str,
}

const PROJECT: Picker = Picker {
    title: "Abrir un proyecto de Musubi",
    debug: "MUSUBI_DESKTOP_PROJECT",
};
const PAGES: Picker = Picker {
    title: "Carpeta con las imágenes del capítulo",
    debug: "MUSUBI_DESKTOP_PAGES",
};
const DESTINATION: Picker = Picker {
    title: "Dónde guardar el proyecto",
    debug: "MUSUBI_DESKTOP_DESTINATION",
};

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
    let Some(directory) = ask(&window, &PROJECT).await? else {
        return Ok(None);
    };
    open(app, &window, directory).await.map(Some)
}

/// Pregunta en qué carpeta están las páginas de un proyecto nuevo. `None` si se
/// cancela.
#[tauri::command]
pub async fn choose_pages(app: AppHandle, window: WebviewWindow) -> Result<Option<DraftView>> {
    let Some(folder) = ask(&window, &PAGES).await? else {
        return Ok(None);
    };
    blocking("pages", move || {
        app.state::<Importing>().choose_pages(&folder)
    })
    .await
    .map(Some)
}

/// Pregunta dónde guardar el proyecto nuevo. `None` si se cancela.
#[tauri::command]
pub async fn choose_destination(
    app: AppHandle,
    window: WebviewWindow,
) -> Result<Option<DraftView>> {
    let Some(folder) = ask(&window, &DESTINATION).await? else {
        return Ok(None);
    };
    blocking("destination", move || {
        app.state::<Importing>().choose_destination(&folder)
    })
    .await
    .map(Some)
}

/// Crea el proyecto con las carpetas elegidas y lo abre. `None` si se canceló
/// antes de crearlo.
#[tauri::command]
pub async fn create_project(
    app: AppHandle,
    window: WebviewWindow,
    request: CreateRequest,
) -> Result<Option<ImportView>> {
    let importer = app.clone();
    let created = blocking("create", move || {
        importer
            .state::<Importing>()
            .create(&request, |progress| show_progress(&importer, progress))
    })
    .await?;
    let Some((directory, report)) = created else {
        return Ok(None);
    };
    log_problem(&report);
    let project = open(app, &window, directory).await.map_err(|error| {
        let incomplete = report.problem.is_some() || !report.files.is_empty();
        error.unopened(incomplete, report.reused_series)
    })?;
    Ok(Some(import_view(project, report)))
}

/// Pregunta por la carpeta de las páginas e importa las que faltan en el
/// proyecto abierto. `None` si no se elige ninguna.
#[tauri::command]
pub async fn complete_import(app: AppHandle, window: WebviewWindow) -> Result<Option<ImportView>> {
    let target = with_workspace(app.clone(), "target", |workspace| workspace.target()).await?;
    let Some(folder) = ask(&window, &PAGES).await? else {
        return Ok(None);
    };
    blocking("complete", move || {
        // Ya hay carpeta: desde aquí se puede cancelar. Aún no se sabe cuántas
        // páginas tiene.
        show_progress(
            &app,
            ImportProgress {
                settled: 0,
                total: 0,
            },
        );
        let report = app
            .state::<Importing>()
            .complete(&target, &folder, |progress| show_progress(&app, progress))?;
        log_problem(&report);
        let project = app.state::<Shared>().lock().refresh(&target.directory)?;
        app.state::<Recents>().remember(&target.directory, &project);
        Ok(Some(import_view(project, report)))
    })
    .await
}

/// Modelos que faltan, sin comprobar sus huellas ni descargar nada.
#[tauri::command]
pub async fn read_models() -> Result<ModelsView> {
    blocking("read_models", installing::read).await
}

/// Lo que se descargará si el usuario acepta. `null` si se canceló.
#[tauri::command]
pub async fn plan_models(app: AppHandle) -> Result<Option<ModelsView>> {
    blocking("plan_models", move || {
        let jobs = app.state::<Arc<Jobs>>();
        let job = jobs.start()?;
        installing::plan(&job.cancel)
    })
    .await
}

/// Descarga los modelos que faltan y los dañados. La interfaz pregunta antes.
/// `false` si se canceló.
#[tauri::command]
pub async fn install_models(app: AppHandle) -> Result<bool> {
    blocking("install_models", move || {
        let jobs = app.state::<Arc<Jobs>>();
        let job = jobs.start()?;
        installing::install(&job.cancel, |step| {
            // Sin este aviso, la instalación termina igual.
            let _ = app.emit(INSTALL_PROGRESS, step);
        })
        .map(|installed| installed.is_some())
    })
    .await
}

/// Detecta los globos, los textos y las viñetas del proyecto abierto, propone su
/// orden y su tipo y lee los textos. Lo que ya estaba hecho no se repite y lo que
/// marcó el usuario se conserva (§4.4).
#[tauri::command]
pub async fn detect(app: AppHandle) -> Result<DetectView> {
    let target = with_workspace(app.clone(), "target", |workspace| workspace.target()).await?;
    blocking("detect", move || {
        let jobs = app.state::<Arc<Jobs>>();
        let job = jobs.start()?;
        let report = detecting::detect(&target.directory, &job.cancel, |step| {
            // Sin este aviso, la detección termina igual.
            let _ = app.emit(DETECT_PROGRESS, step);
        });
        for problem in &report.problems {
            tracing::warn!(code = ?problem.code, "la detección no se completó");
        }
        let project = app
            .state::<Shared>()
            .lock()
            .refresh(&target.directory)
            .map_err(CommandError::detected_but_unread)?;
        Ok(DetectView {
            project,
            cancelled: report.cancelled,
            changed: report.changed,
            failed: report.failed,
            too_large: report.too_large,
            problems: report.problems,
        })
    })
    .await
}

/// Pide que termine el trabajo en curso, que contesta por su cuenta.
#[tauri::command]
pub fn cancel_work(app: AppHandle) {
    app.state::<Arc<Jobs>>().cancel();
}

fn show_progress(app: &AppHandle, ImportProgress { settled, total }: ImportProgress) {
    let [settled, total] = [settled, total].map(|pages| u32::try_from(pages).unwrap_or(u32::MAX));
    // Sin este aviso, la importación termina igual.
    let _ = app.emit(IMPORT_PROGRESS, ImportStep { settled, total });
}

fn log_problem(report: &Report) {
    if let Some(problem) = &report.problem {
        tracing::warn!(code = ?problem.code, "la importación no terminó");
    }
}

fn import_view(project: ProjectView, report: Report) -> ImportView {
    ImportView {
        project,
        reused_series: report.reused_series,
        files: report.files,
        problem: report.problem,
    }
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

/// Pide una carpeta al usuario. `None` si no elige ninguna.
async fn ask(window: &WebviewWindow, picker: &'static Picker) -> Result<Option<PathBuf>> {
    let window = window.clone();
    tauri::async_runtime::spawn_blocking(move || ask_directory(&window, picker))
        .await
        .map_err(|_| CommandError::internal())?
}

fn ask_directory(window: &WebviewWindow, picker: &Picker) -> Result<Option<PathBuf>> {
    #[cfg(debug_assertions)]
    if let Some(directory) = std::env::var_os(picker.debug) {
        return Ok(Some(directory.into()));
    }
    let chosen = window
        .dialog()
        .file()
        .set_parent(window)
        .set_title(picker.title)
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
