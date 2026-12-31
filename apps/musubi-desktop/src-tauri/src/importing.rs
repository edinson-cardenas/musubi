//! Importación de páginas desde Desktop: crear un proyecto con una carpeta de
//! imágenes y completar otro al que le faltan páginas (§6.3).
//!
//! Las carpetas que se eligen no llegan a la interfaz, que solo recibe su
//! nombre. Un PDF no se admite: PDFium tiene que ejecutarse antes en un proceso
//! aparte (§6.3).
//!
//! Todo aquí bloquea. Una importación no ocupa el proyecto abierto: sus páginas
//! se pueden seguir viendo.

use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::{Mutex, MutexGuard, PoisonError};

use musubi_pipeline::{
    CancellationToken, ImportProgress, ImportRequest, ImportedProject, IngestFailure, InputPage,
    Location, Locations, Orchestrator, PipelineConfig, PipelineError, ProjectMismatch,
    SourceLanguage, TargetLanguage, is_device_path,
};

use crate::dto::{CreateRequest, DestinationView, DraftView, InputFile};
use crate::error::{CommandError, ErrorCode};
use crate::workspace::{PROJECT_EXTENSION, project_name, without_extension};

type Result<T> = std::result::Result<T, CommandError>;

/// Caracteres del nombre de un proyecto. Deja sitio a las extensiones de su
/// carpeta y de su serie.
const NAME_LIMIT: usize = 100;
/// Nombres que Windows reserva, con cualquier extensión.
const RESERVED: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

/// Proyecto que se está preparando e importación en curso.
pub struct Importing {
    locations: Locations,
    draft: Mutex<Option<Draft>>,
    /// Cómo cancelar la importación en curso.
    running: Mutex<Option<CancellationToken>>,
}

#[derive(Clone)]
struct Draft {
    pages: PathBuf,
    count: usize,
    /// Donde está la carpeta de las páginas, salvo que el usuario elija otra.
    /// `None` si ahí no se puede guardar un proyecto.
    destination: Option<Destination>,
    chosen: bool,
}

#[derive(Clone)]
struct Destination {
    folder: PathBuf,
    synced: bool,
}

/// Proyecto que se completa.
pub struct Target {
    pub directory: PathBuf,
    pub source_language: SourceLanguage,
    pub target_language: TargetLanguage,
}

/// Lo que hay que contar de una importación que dejó un proyecto.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Usa una serie que ya existía con su nombre.
    pub reused_series: bool,
    /// Archivos que hay que revisar.
    pub files: Vec<InputFile>,
    /// Por qué no terminó. Vacío si se canceló.
    pub problem: Option<CommandError>,
}

impl Default for Importing {
    fn default() -> Self {
        Self::new(Locations::system())
    }
}

impl Importing {
    pub fn new(locations: Locations) -> Self {
        Self {
            locations,
            draft: Mutex::default(),
            running: Mutex::default(),
        }
    }

    /// Empieza un proyecto con las imágenes de `folder`. Conserva el destino, si
    /// el usuario ya lo eligió.
    pub fn choose_pages(&self, folder: &Path) -> Result<DraftView> {
        check_input(folder)?;
        let count = orchestrator().count_input_pages(folder, &CancellationToken::new())?;
        let mut draft = lock(&self.draft);
        let chosen = draft.take().filter(|draft| draft.chosen);
        let next = Draft {
            pages: folder.to_owned(),
            count,
            chosen: chosen.is_some(),
            destination: match chosen {
                Some(draft) => draft.destination,
                None => folder.parent().and_then(|parent| self.destination(parent)),
            },
        };
        let view = next.view();
        *draft = Some(next);
        Ok(view)
    }

    /// Guarda el proyecto que se prepara dentro de `folder`.
    pub fn choose_destination(&self, folder: &Path) -> Result<DraftView> {
        let mut draft = lock(&self.draft);
        let draft = draft.as_mut().ok_or_else(no_draft)?;
        draft.destination = Some(self.destination(folder).ok_or_else(network_destination)?);
        draft.chosen = true;
        Ok(draft.view())
    }

    fn destination(&self, folder: &Path) -> Option<Destination> {
        if !folder.is_absolute() {
            return None;
        }
        let (folder, location) = self.locations.classify(folder);
        (location != Location::Network).then_some(Destination {
            folder,
            synced: location == Location::Synced,
        })
    }

    /// Crea el proyecto que se prepara e importa sus páginas. `None` si se
    /// canceló antes de crearlo. Si algo falla después, el proyecto queda
    /// guardado con las páginas que dio tiempo a importar.
    pub fn create(
        &self,
        request: &CreateRequest,
        on_progress: impl FnMut(ImportProgress),
    ) -> Result<Option<(PathBuf, Report)>> {
        let running = self.start()?;
        self.create_until(&running.cancel, request, on_progress)
    }

    fn create_until(
        &self,
        cancel: &CancellationToken,
        request: &CreateRequest,
        on_progress: impl FnMut(ImportProgress),
    ) -> Result<Option<(PathBuf, Report)>> {
        let draft = lock(&self.draft).clone().ok_or_else(no_draft)?;
        let destination = draft.destination.ok_or_else(network_destination)?;
        let name = check_name(&request.name)?;
        let project = destination
            .folder
            .join(format!("{name}{PROJECT_EXTENSION}"));
        // Otro proceso puede haber cambiado la carpeta desde que se eligió.
        let (project, location) = self.locations.classify(&project);
        if location == Location::Network {
            return Err(network_destination());
        }
        match fs::symlink_metadata(&project) {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(CommandError::storage()),
            Ok(_) => return Err(CommandError::taken()),
        }
        check_input(&draft.pages)?;
        let import = ImportRequest {
            project: project.clone(),
            input: draft.pages,
            series: None,
            source_language: request.source_language.into(),
            target_language: request.target_language.into(),
            from: None,
        };
        let mut created = None;
        let imported = orchestrator().create_project(
            &import,
            cancel,
            |reused_series| created = Some(reused_series),
            on_progress,
        );
        let report = report(imported);
        // Lo que falla antes de crear el proyecto se corrige en la misma
        // ventana. Después, sus páginas pendientes se ven en él.
        let Some(reused_series) = created else {
            return report.problem.map_or(Ok(None), Err);
        };
        *lock(&self.draft) = None;
        Ok(Some((
            project,
            Report {
                reused_series,
                ..report
            },
        )))
    }

    /// Importa en `target` las páginas que le faltan, desde `folder`.
    pub fn complete(
        &self,
        target: &Target,
        folder: &Path,
        on_progress: impl FnMut(ImportProgress),
    ) -> Result<Report> {
        let running = self.start()?;
        check_input(folder)?;
        let import = ImportRequest {
            project: target.directory.clone(),
            input: folder.to_owned(),
            series: None,
            source_language: target.source_language,
            target_language: target.target_language,
            from: None,
        };
        let imported = orchestrator().import_project_with_progress(
            &import,
            &running.cancel,
            || (),
            on_progress,
        );
        Ok(report(imported))
    }

    /// Detiene la importación en curso. Lo que ya se guardó se conserva.
    pub fn cancel(&self) {
        if let Some(cancel) = lock(&self.running).as_ref() {
            cancel.cancel();
        }
    }

    fn start(&self) -> Result<Running<'_>> {
        let mut running = lock(&self.running);
        if running.is_some() {
            return Err(CommandError::new(
                ErrorCode::Busy,
                "Ya hay una importación en curso.",
            ));
        }
        let cancel = CancellationToken::new();
        *running = Some(cancel.clone());
        Ok(Running {
            importing: self,
            cancel,
        })
    }
}

/// Importación en curso. Al soltarla se puede empezar otra, también después de
/// un pánico.
struct Running<'a> {
    importing: &'a Importing,
    cancel: CancellationToken,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        *lock(&self.importing.running) = None;
    }
}

impl Draft {
    fn view(&self) -> DraftView {
        DraftView {
            pages: folder_name(&self.pages),
            count: u32::try_from(self.count).unwrap_or(u32::MAX),
            name: self.free_name(),
            destination: self
                .destination
                .as_ref()
                .map(|destination| DestinationView {
                    folder: folder_name(&destination.folder),
                    synced: destination.synced,
                }),
        }
    }

    /// Nombre de la carpeta de las páginas o, si ya hay un proyecto con él, el
    /// mismo con un número.
    fn free_name(&self) -> String {
        let name = self.pages.file_name().map(|_| project_name(&self.pages));
        let name = name
            .and_then(|name| check_name(&name).ok().map(str::to_owned))
            .unwrap_or_else(|| "Proyecto".to_owned());
        let Some(Destination { folder, .. }) = &self.destination else {
            return name;
        };
        let is_free = |name: &str| {
            let project = folder.join(format!("{name}{PROJECT_EXTENSION}"));
            fs::symlink_metadata(project).is_err()
        };
        if is_free(&name) {
            return name;
        }
        // Con el número tampoco puede pasar del límite.
        let base: String = name.chars().take(NAME_LIMIT - " 99".len()).collect();
        (2..100)
            .map(|number| format!("{} {number}", base.trim_end()))
            .find(|name| is_free(name))
            .unwrap_or(name)
    }
}

/// Qué contar de una importación.
fn report(imported: std::result::Result<ImportedProject, PipelineError>) -> Report {
    let mut report = Report::default();
    match imported {
        Ok(imported) => {
            let failed = imported.failed.iter();
            report.files = failed.map(|failed| input_file(&failed.page)).collect();
        }
        Err(PipelineError::Cancelled) => {}
        Err(error) => {
            if let PipelineError::Mismatch(ProjectMismatch::Page { page })
            | PipelineError::Ingest(IngestFailure::Page { page, .. }) = &error
            {
                report.files = vec![input_file(page)];
            }
            report.problem = Some(error.into());
        }
    }
    report
}

/// La carpeta puede estar en una red, pero no en una ruta de dispositivo.
fn check_input(folder: &Path) -> Result<()> {
    // El pipeline leería un archivo como PDF en este mismo proceso.
    if !folder.is_absolute() || is_device_path(folder) || !folder.is_dir() {
        return Err(PipelineError::Ingest(IngestFailure::ReadInput).into());
    }
    Ok(())
}

/// Nombre sin espacios alrededor ni la extensión, si vale en Windows.
fn check_name(name: &str) -> Result<&str> {
    let name = without_extension(name.trim()).trim_end();
    let reject = |message: &str| Err(CommandError::rejected(message));
    if name.is_empty() {
        return reject("Escribe un nombre para el proyecto.");
    }
    if name.chars().count() > NAME_LIMIT {
        return reject("El nombre del proyecto es demasiado largo.");
    }
    if name.contains(|c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c)) {
        return reject(r#"El nombre no puede llevar < > : " / \ | ? *"#);
    }
    if name.starts_with('.') || name.ends_with('.') {
        return reject("El nombre no puede empezar ni acabar en punto.");
    }
    if is_reserved(name) {
        return reject("Windows reserva ese nombre. Elige otro.");
    }
    Ok(name)
}

/// `CON`, `com1.txt` o `LPT¹`: Windows abre un dispositivo.
fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_uppercase();
    let is_port = ["COM", "LPT"].iter().any(|port| {
        stem.strip_prefix(port).is_some_and(|number| {
            let mut characters = number.chars();
            characters
                .next()
                .is_some_and(|c| "0123456789¹²³".contains(c))
                && characters.next().is_none()
        })
    });
    is_port || RESERVED.contains(&stem.as_str())
}

fn input_file(page: &InputPage) -> InputFile {
    InputFile {
        page: page.number,
        file: page.file.to_string_lossy().into_owned(),
    }
}

/// Su nombre. En una raíz, el disco o el recurso compartido, sin su servidor.
fn folder_name(folder: &Path) -> String {
    let root = || match folder.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::UNC(_, share) | Prefix::VerbatimUNC(_, share) => share,
            _ => prefix.as_os_str(),
        },
        _ => folder.as_os_str(),
    };
    let name = folder.file_name().unwrap_or_else(root);
    name.to_string_lossy().into_owned()
}

fn orchestrator() -> Orchestrator {
    Orchestrator::new(PipelineConfig::default())
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

fn no_draft() -> CommandError {
    CommandError::rejected("Elige antes la carpeta de las páginas.")
}

fn network_destination() -> CommandError {
    CommandError::new(
        ErrorCode::Open,
        "El proyecto no se puede guardar en una red ni en un dispositivo.",
    )
    .with_hint("Elige una carpeta de un disco de este equipo: en una red, su base puede dañarse.")
}

#[cfg(test)]
mod tests;
