//! Creación de un proyecto desde una carpeta de imágenes o un PDF y reapertura
//! (§4.5, §6.3, §6.8).
//!
//! La entrada se abre antes de crear nada. Después se crean la serie, si
//! hace falta, y el proyecto, y se reserva una plaza por página, con su número
//! y su ID. Cada página se importa y se confirma por separado: una que falla no
//! impide las demás y conserva su plaza. Un corte, una cancelación o un error
//! en cualquier punto se completa repitiendo la misma petición, que reutiliza
//! la serie, el proyecto, las plazas y lo confirmado.
//!
//! Al repetirla, primero se compara todo lo confirmado con la entrada y solo
//! después se escribe.
//!
//! Todo este módulo bloquea mientras lee y escribe. Desde código asíncrono
//! debe llamarse en `spawn_blocking`.
//!
//! Los directorios `.musubi-create-*` y `.musubi-series-*` que pueda dejar un
//! corte junto al destino no contienen datos confirmados y se pueden borrar.

mod confirmed;
mod pages;

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{self, Path, PathBuf};

use musubi_domain::stages::ingest::{
    IngestOptions, IngestRequest, IngestSource, PageFailure, PageNotices, SourceLocator, SourcePage,
};
use musubi_domain::{
    Chapter, ChapterId, ChapterStyle, IdGenerator, PageId, Series, SeriesId, SourceLanguage,
    StageKind, StyleGuide, TargetLanguage,
};
use musubi_store::{
    CommandKind, DatabaseFailure, ImportSlot, ImportState, PROJECT_DATABASE, Project,
    SeriesSnapshot, SeriesStore, StoreError, SystemIdGenerator,
};

use crate::cancel::CancellationToken;
use crate::error::{OpenFailure, OptionsError, PipelineError, ProjectMismatch};
use crate::orchestrator::Orchestrator;

const PROJECT_EXTENSION: &str = ".musubi";
const SERIES_EXTENSION: &str = ".series.sqlite";

/// Petición de crear un proyecto o de reanudar el que ya se creó con ella.
#[derive(Clone)]
pub struct ImportRequest {
    pub project: PathBuf,
    /// Carpeta con las páginas PNG, JPG o WEBP, o archivo PDF.
    pub input: PathBuf,
    /// Archivo de la serie. Si no existe, se crea. `None` usa
    /// [`default_series_path`].
    pub series: Option<PathBuf>,
    pub source_language: SourceLanguage,
    pub target_language: TargetLanguage,
    /// Etapa en la que se quiere empezar después. Si es posterior a `detect` y
    /// queda alguna página por importar, la petición se rechaza sin escribir
    /// nada: esa etapa no tendría sus entradas.
    pub from: Option<StageKind>,
}

impl fmt::Debug for ImportRequest {
    /// No muestra rutas.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImportRequest")
            .field("source_language", &self.source_language)
            .field("target_language", &self.target_language)
            .field("from", &self.from)
            .finish_non_exhaustive()
    }
}

/// Qué hizo [`Orchestrator::import_project`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportOutcome {
    /// Creó el proyecto.
    Created,
    /// El proyecto ya existía y procesó las páginas que le faltaban.
    Completed,
    /// El proyecto ya tenía todas esas páginas y no se cambió nada.
    Resumed,
}

/// Página de la entrada y el archivo del que sale. Los errores que la llevan
/// solo escriben su número.
#[derive(Clone, PartialEq, Eq)]
pub struct InputPage {
    /// Número de la página, desde 1.
    pub number: u32,
    /// Nombre del archivo, sin su carpeta. Solo se debe mostrar al usuario: no
    /// se guarda en el proyecto ni en los registros.
    pub file: OsString,
    /// El archivo es un PDF y `number`, la página dentro de él.
    pub in_pdf: bool,
}

impl InputPage {
    fn new(slot: &ImportSlot, source: &SourcePage, input: &Path) -> Self {
        let (path, in_pdf) = match &source.locator {
            SourceLocator::File(path) => (path.as_path(), false),
            // El archivo que el usuario reconoce es el PDF que la contiene.
            SourceLocator::PdfPage(_) => (input, true),
        };
        Self {
            number: slot.number.get(),
            file: path.file_name().unwrap_or_default().to_owned(),
            in_pdf,
        }
    }

    /// Texto de un fallo de esta página. Los del dominio hablan de un archivo
    /// de imagen, que en un PDF no existe.
    pub fn reason(&self, failure: PageFailure) -> String {
        match failure {
            _ if !self.in_pdf => failure.to_string(),
            PageFailure::Unreadable(_) => "no se pudo leer del PDF".to_owned(),
            PageFailure::TooLarge => {
                "la página o una de sus imágenes es demasiado grande".to_owned()
            }
            PageFailure::Unsupported(_) => {
                "una de sus imágenes usa un formato no admitido".to_owned()
            }
            PageFailure::Damaged(_) => "está dañada o no se puede interpretar".to_owned(),
        }
    }
}

impl fmt::Debug for InputPage {
    /// No muestra el nombre del archivo.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InputPage")
            .field("number", &self.number)
            .field("in_pdf", &self.in_pdf)
            .finish_non_exhaustive()
    }
}

/// Página que no se pudo importar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedPage {
    pub page: InputPage,
    pub failure: PageFailure,
}

/// Página importada de la que hay algo que avisar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticedPage {
    pub page: InputPage,
    pub notices: PageNotices,
}

/// Por dónde va una importación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportProgress {
    /// Páginas confirmadas o fallidas, también las que ya estaban confirmadas.
    pub settled: usize,
    /// Páginas de la entrada.
    pub total: usize,
}

/// Proyecto que devuelve [`Orchestrator::import_project`].
#[derive(Debug)]
pub struct ImportedProject {
    pub project: Project,
    pub outcome: ImportOutcome,
    /// Páginas que siguen sin importar, en su orden. Si hay alguna, el
    /// proyecto no se puede procesar ni exportar.
    pub failed: Vec<FailedPage>,
    /// Páginas del proyecto que se importaron con algún cambio respecto del
    /// original, en su orden. Quien importa debe avisarlo (§6.3).
    pub noticed: Vec<NoticedPage>,
}

impl Orchestrator {
    /// Páginas que tiene una entrada, sin leer sus imágenes. Falla por lo mismo
    /// que haría fallar la importación antes de crear nada.
    pub fn count_input_pages(
        &self,
        input: &Path,
        cancel: &CancellationToken,
    ) -> Result<usize, PipelineError> {
        let request = IngestRequest {
            source: source_of(input),
            options: IngestOptions::default(),
        };
        let ingestor = self.registry().ingestor();
        let origin = ingestor.open(&request, &|| cancel.is_cancelled())?;
        Ok(origin.pages().len())
    }

    /// Crea el proyecto o, si ya existe, comprueba que sea el que se pide e
    /// importa las páginas que le falten.
    ///
    /// Que algunas páginas fallen, también por un pánico al decodificarlas, no
    /// es un error: están en [`ImportedProject::failed`], y repetir la petición
    /// solo las reintenta a ellas.
    ///
    /// Una página confirmada no se modifica nunca. Si el número de páginas,
    /// alguna confirmada, los idiomas o la serie no coinciden, devuelve
    /// [`PipelineError::Mismatch`] sin cambiar nada. La serie solo se compara
    /// si la petición la indica. Reanudar no adopta una versión nueva de la
    /// serie.
    ///
    /// Una página suelta coincide si su archivo es el mismo. Una de un PDF
    /// coincide también en otra copia, si al leerla sale lo que se guardó; si
    /// no se puede leer, el error es [`crate::IngestFailure::Page`].
    ///
    /// Si la carpeta tiene imágenes que no se pueden importar devuelve
    /// [`crate::IngestFailure::UnsupportedImages`], también al comparar.
    ///
    /// Llama a `on_reused_series` si crea el proyecto sin que la petición
    /// indique su serie y ya había una en [`default_series_path`]. Quien importa
    /// debe avisarlo (§6.8). Lo hace antes de importar las páginas: si después
    /// se cancela, al reanudar ya no se sabría.
    ///
    /// Cancelar conserva las páginas confirmadas. Si se cancela antes de crear
    /// el proyecto, no se crea nada.
    ///
    /// Tiene en memoria como máximo las páginas en vuelo de
    /// [`crate::ConcurrencyLimits`].
    pub fn import_project(
        &self,
        request: &ImportRequest,
        cancel: &CancellationToken,
        on_reused_series: impl FnOnce(),
    ) -> Result<ImportedProject, PipelineError> {
        self.import_project_with_progress(request, cancel, on_reused_series, |_| ())
    }

    /// Como [`Self::import_project`], y llama a `on_progress` al empezar con las
    /// páginas y después de confirmar cada una o su fallo, siempre desde este
    /// hilo. Si ya estaban todas, no lo llama.
    pub fn import_project_with_progress(
        &self,
        request: &ImportRequest,
        cancel: &CancellationToken,
        on_reused_series: impl FnOnce(),
        on_progress: impl FnMut(ImportProgress),
    ) -> Result<ImportedProject, PipelineError> {
        let on_created = |reused_series| {
            if reused_series {
                on_reused_series();
            }
        };
        self.import(request, cancel, true, on_created, on_progress)
    }

    /// Como [`Self::import_project_with_progress`], pero solo crea. Si ya hay un
    /// proyecto, también si otro programa se adelanta, devuelve
    /// [`PipelineError::ProjectExists`] sin importar nada en él.
    ///
    /// Llama a `on_created` en cuanto el proyecto existe, con si usa una serie
    /// que ya había. Un error posterior lo deja guardado y se puede completar.
    pub fn create_project(
        &self,
        request: &ImportRequest,
        cancel: &CancellationToken,
        on_created: impl FnOnce(bool),
        on_progress: impl FnMut(ImportProgress),
    ) -> Result<ImportedProject, PipelineError> {
        self.import(request, cancel, false, on_created, on_progress)
    }

    /// `complete` admite un proyecto que ya existe.
    fn import(
        &self,
        request: &ImportRequest,
        cancel: &CancellationToken,
        complete: bool,
        on_created: impl FnOnce(bool),
        mut on_progress: impl FnMut(ImportProgress),
    ) -> Result<ImportedProject, PipelineError> {
        let _span = tracing::debug_span!("pipeline.import").entered();
        let directory = path::absolute(&request.project)?;
        let series_path = path::absolute(match &request.series {
            Some(series) => series.clone(),
            None => default_series_path(&directory)?,
        })?;
        if series_path.starts_with(&directory) {
            return Err(OptionsError::SeriesInsideProject.into());
        }
        let existing = existing_project(&directory)?;
        if !complete && existing.is_some() {
            return Err(PipelineError::ProjectExists);
        }
        let is_whole = match &existing {
            Some(project) => {
                check_identity(project, request)?;
                is_complete(&project.import_slots()?)
            }
            None => false,
        };
        if !is_whole && let Some(from) = request.from.filter(|from| *from > StageKind::Detect) {
            return Err(OptionsError::DetectionRequired { from }.into());
        }
        let ingest = IngestRequest {
            source: source_of(&request.input),
            // El proyecto no guarda los DPI. Si se pudieran elegir, al comparar
            // con otra copia del PDF habría que usar los de la importación.
            options: IngestOptions::default(),
        };
        let ingestor = self.registry().ingestor();
        let origin = ingestor.open(&ingest, &|| cancel.is_cancelled())?;
        let origin = origin.as_ref();
        let sources = origin.pages();
        check_cancelled(cancel)?;

        // `new_series` solo se sabe si esta petición creó el proyecto.
        let (mut project, new_series) = match existing {
            Some(project) => (project, None),
            None => {
                let (project, new_series) = create(&directory, &series_path, request)?;
                match new_series {
                    Some(is_new) => on_created(request.series.is_none() && !is_new),
                    None if complete => check_identity(&project, request)?,
                    None => return Err(PipelineError::ProjectExists),
                }
                (project, new_series)
            }
        };
        let _span = tracing::debug_span!("pipeline.import.pages", chapter = %project.chapter()?.id)
            .entered();
        let slots = slots_for(&mut project, sources.len())?;
        let entries: Vec<pages::Entry> = slots.into_iter().zip(sources.iter().cloned()).collect();
        confirmed::check(&project, origin, &entries, &request.input, cancel)?;
        let missing: Vec<pages::Entry> = entries
            .into_iter()
            .filter(|(slot, _)| !slot.state.is_confirmed())
            .collect();
        let outcome = match (new_series, missing.is_empty()) {
            (Some(_), _) => ImportOutcome::Created,
            (None, false) => ImportOutcome::Completed,
            (None, true) => ImportOutcome::Resumed,
        };
        if !missing.is_empty() {
            remove_leftovers(&mut project)?;
            let limits = self.config().limits();
            let mut progress = ImportProgress {
                settled: sources.len() - missing.len(),
                total: sources.len(),
            };
            on_progress(progress);
            pages::import_pages(&mut project, origin, missing, limits, cancel, || {
                progress.settled += 1;
                on_progress(progress);
            })?;
            check_cancelled(cancel)?;
        }

        // Lo que quedó guardado es lo que se informa.
        let mut failed = Vec::new();
        let mut noticed = Vec::new();
        for (slot, source) in project.import_slots()?.iter().zip(sources) {
            let page = || InputPage::new(slot, source, &request.input);
            match slot.state {
                ImportState::Failed(failure) => failed.push(FailedPage {
                    page: page(),
                    failure,
                }),
                ImportState::Confirmed { notices, .. } => {
                    if notices != PageNotices::default() {
                        noticed.push(NoticedPage {
                            page: page(),
                            notices,
                        });
                    }
                }
                // Un hilo terminó sin devolver su página.
                ImportState::Pending => return Err(PipelineError::BackgroundTask),
            }
        }
        Ok(ImportedProject {
            project,
            outcome,
            failed,
            noticed,
        })
    }
}

/// Un archivo se lee como PDF y cualquier otra cosa como carpeta, también lo
/// que no existe: el error es el mismo.
fn source_of(input: &Path) -> IngestSource {
    if input.is_file() {
        IngestSource::Pdf(input.to_owned())
    } else {
        IngestSource::ImageFolder(input.to_owned())
    }
}

/// Crea el proyecto y su serie, si no existe. Devuelve también si la serie es
/// nueva, o `None` si otra importación se adelantó y creó el proyecto.
fn create(
    directory: &Path,
    series_path: &Path,
    request: &ImportRequest,
) -> Result<(Project, Option<bool>), PipelineError> {
    let mut ids = SystemIdGenerator::new()?;
    let (series, reused) = open_or_create_series(series_path, &mut ids)?;
    let chapter = Chapter {
        id: ChapterId::generate(&mut ids),
        series_id: series.series().id,
        source_language: request.source_language,
        style: ChapterStyle {
            target: Some(request.target_language),
        },
    };
    match Project::create(directory, &chapter, &series) {
        Ok(project) => Ok((project, Some(!reused))),
        // Otro proceso puede estar en la ventana entre quitar el directorio
        // vacío y publicar el suyo. Esperar a que aparezca evita devolver
        // `Store::AlreadyExists` al único creador que llegó tarde.
        Err(error) => {
            for _ in 0..200 {
                match existing_project(directory) {
                    Ok(Some(project)) => {
                        // Puede ser el de esta petición, que no se pudo abrir
                        // justo después de publicarlo.
                        let is_ours = project.chapter()?.id == chapter.id;
                        return Ok((project, is_ours.then_some(!reused)));
                    }
                    Ok(None) => {}
                    Err(_) => {}
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(error.into())
        }
    }
}

/// Plazas del proyecto. Las reserva si todavía no tiene.
fn slots_for(project: &mut Project, pages: usize) -> Result<Vec<ImportSlot>, PipelineError> {
    let mut slots = project.import_slots()?;
    if slots.is_empty() {
        slots = reserve(project, pages)?;
    }
    if slots.len() == pages {
        Ok(slots)
    } else {
        Err(ProjectMismatch::PageCount {
            project: slots.len(),
            input: pages,
        }
        .into())
    }
}

/// Reserva `pages` plazas. Si se adelantó otra importación, devuelve las suyas.
fn reserve(project: &mut Project, pages: usize) -> Result<Vec<ImportSlot>, PipelineError> {
    let mut ids = SystemIdGenerator::new()?;
    let ids: Vec<PageId> = (0..pages).map(|_| PageId::generate(&mut ids)).collect();
    let reserved = project.commit(
        pages::import_guard(),
        &CommandKind::new("pipeline.import")?,
        |writer| writer.reserve_import(&ids),
    );
    match reserved {
        Ok(_) | Err(StoreError::ImportReserved) => Ok(project.import_slots()?),
        Err(error) => Err(error.into()),
    }
}

/// La importación reservó sus páginas y las confirmó todas.
fn is_complete(slots: &[ImportSlot]) -> bool {
    !slots.is_empty() && slots.iter().all(|slot| slot.state.is_confirmed())
}

/// Rechaza un proyecto con páginas reservadas y sin confirmar: el capítulo no
/// se procesa ni se exporta incompleto (§6.3).
pub(crate) fn check_no_missing_pages(project: &Project) -> Result<(), PipelineError> {
    let slots = project.import_slots()?;
    let imported = slots.iter().filter(|slot| slot.state.is_confirmed());
    let missing = slots.len() - imported.count();
    if missing == 0 {
        Ok(())
    } else {
        Err(PipelineError::IncompleteImport {
            missing,
            pages: slots.len(),
        })
    }
}

/// Abre un proyecto para consultarlo, haya terminado o no su
/// importación.
pub fn open_project(directory: &Path) -> Result<Project, PipelineError> {
    match Project::open(directory) {
        Ok((project, _)) => Ok(project),
        Err(error) => {
            let database = directory.join(PROJECT_DATABASE);
            Err(match open_failure(directory, &database, &error) {
                Some(failure) => PipelineError::OpenProject(failure),
                None => error.into(),
            })
        }
    }
}

/// Reabre un proyecto para seguir procesándolo. Si su importación no terminó
/// devuelve [`PipelineError::NoPages`] o [`PipelineError::IncompleteImport`]:
/// hay que repetirla con [`Orchestrator::import_project`].
pub fn resume_project(directory: &Path) -> Result<Project, PipelineError> {
    let project = open_project(directory)?;
    if project.import_slots()?.is_empty() {
        return Err(PipelineError::NoPages);
    }
    check_no_missing_pages(&project)?;
    Ok(project)
}

/// Archivo de serie que corresponde a un proyecto creado sin indicar otro:
/// `<nombre del proyecto>.series.sqlite`, en su misma carpeta.
pub fn default_series_path(project: &Path) -> Result<PathBuf, PipelineError> {
    let directory = path::absolute(project)?;
    let name = directory.file_name().ok_or(OptionsError::ProjectName)?;
    let name = without_suffix(&name.to_string_lossy(), PROJECT_EXTENSION);
    Ok(directory.with_file_name(format!("{name}{SERIES_EXTENSION}")))
}

/// Idiomas con los que se importó un proyecto: los que hay que indicar para
/// completarlo.
pub fn project_languages(
    project: &Project,
) -> Result<(SourceLanguage, TargetLanguage), PipelineError> {
    let chapter = project.chapter()?;
    let series = project.applied_series()?;
    let style = series.series().style.for_chapter(&chapter.style);
    Ok((chapter.source_language, style.target))
}

/// Quita una extensión sin distinguir mayúsculas, salvo que sea todo el
/// nombre.
fn without_suffix(name: &str, suffix: &str) -> String {
    let split = name.len().saturating_sub(suffix.len());
    match name.get(split..) {
        Some(end) if split > 0 && end.eq_ignore_ascii_case(suffix) => name[..split].to_owned(),
        _ => name.to_owned(),
    }
}

// -- Apertura --------------------------------------------------------------

/// Proyecto que ya hay en `directory`, o `None` si se puede crear ahí.
fn existing_project(directory: &Path) -> Result<Option<Project>, PipelineError> {
    match open_project(directory) {
        Ok(project) => Ok(Some(project)),
        Err(PipelineError::OpenProject(OpenFailure::Missing)) => Ok(None),
        Err(PipelineError::OpenProject(OpenFailure::NotMusubi))
            if fs::read_dir(directory).is_ok_and(|mut entries| entries.next().is_none()) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Traduce el error al abrir `database`, que está en `location` o es
/// `location`. `None` si no se debe a su contenido ni a su acceso.
fn open_failure(location: &Path, database: &Path, error: &StoreError) -> Option<OpenFailure> {
    if let Some(failure) = error.database_failure() {
        return Some(match failure {
            DatabaseFailure::InUse => OpenFailure::InUse,
            DatabaseFailure::Damaged => OpenFailure::Damaged,
            DatabaseFailure::NotMusubi => OpenFailure::NotMusubi,
            DatabaseFailure::NoAccess => OpenFailure::Unreadable {
                kind: ErrorKind::PermissionDenied,
            },
        });
    }
    Some(match error {
        StoreError::NotFound { .. } | StoreError::UnsafePath => {
            if fs::symlink_metadata(location)
                .is_err_and(|error| error.kind() == ErrorKind::NotFound)
            {
                OpenFailure::Missing
            } else if database.is_file() {
                OpenFailure::Damaged
            } else {
                OpenFailure::NotMusubi
            }
        }
        StoreError::SchemaTooNew { .. } => OpenFailure::NewerVersion,
        StoreError::Io { kind } => OpenFailure::Unreadable { kind: *kind },
        _ => return None,
    })
}

// -- Serie -----------------------------------------------------------------

fn open_series(path: &Path) -> Result<SeriesSnapshot, PipelineError> {
    SeriesStore::open(path)
        .and_then(|store| store.current())
        .map_err(|error| match open_failure(path, path, &error) {
            Some(failure) => PipelineError::OpenSeries(failure),
            None => error.into(),
        })
}

/// Abre la serie o la crea si no existe. Devuelve si ya existía, también
/// cuando es la que dejó una creación interrumpida.
fn open_or_create_series(
    path: &Path,
    ids: &mut impl IdGenerator,
) -> Result<(SeriesSnapshot, bool), PipelineError> {
    match open_series(path) {
        Err(PipelineError::OpenSeries(OpenFailure::Missing)) => {}
        opened => return Ok((opened?, true)),
    }
    fs::create_dir_all(path.parent().unwrap_or(path))?;
    let series = Series {
        id: SeriesId::generate(ids),
        name: series_name(path),
        style: StyleGuide::default(),
    };
    match SeriesStore::create(path, &series) {
        Ok(store) => Ok((store.current()?, false)),
        // La creó otro proceso entretanto, o solo queda un archivo auxiliar.
        Err(StoreError::AlreadyExists) => match open_series(path) {
            Err(PipelineError::OpenSeries(OpenFailure::Missing)) => {
                Err(PipelineError::OpenSeries(OpenFailure::OrphanedFiles))
            }
            opened => Ok((opened?, true)),
        },
        Err(error) => Err(error.into()),
    }
}

/// Nombre inicial de la serie, tomado del de su archivo. El editor puede
/// cambiarlo.
fn series_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let short = without_suffix(&name, SERIES_EXTENSION);
    without_suffix(&short, ".sqlite")
}

// -- Comparación -----------------------------------------------------------

fn check_identity(project: &Project, request: &ImportRequest) -> Result<(), PipelineError> {
    let (source, target) = project_languages(project)?;
    if source != request.source_language {
        return Err(ProjectMismatch::SourceLanguage.into());
    }
    if target != request.target_language {
        return Err(ProjectMismatch::TargetLanguage.into());
    }
    if let Some(path) = &request.series
        && open_series(path)?.series().id != project.chapter()?.series_id
    {
        return Err(ProjectMismatch::Series.into());
    }
    Ok(())
}

/// Retira las imágenes que publicó una importación interrumpida. Si otra
/// apertura usa el proyecto se dejan: podrían ser suyas.
fn remove_leftovers(project: &mut Project) -> Result<(), PipelineError> {
    match project.remove_orphans() {
        Ok(_) | Err(StoreError::ProjectInUse) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn check_cancelled(cancel: &CancellationToken) -> Result<(), PipelineError> {
    if cancel.is_cancelled() {
        Err(PipelineError::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_series_sits_next_to_the_project() {
        let folder = std::env::temp_dir();
        for (project, series) in [
            ("cap01.musubi", "cap01.series.sqlite"),
            ("cap01.MUSUBI", "cap01.series.sqlite"),
            ("Serie v1.2", "Serie v1.2.series.sqlite"),
            (".musubi", ".musubi.series.sqlite"),
            ("año.musubi", "año.series.sqlite"),
        ] {
            assert_eq!(
                default_series_path(&folder.join(project)).unwrap(),
                folder.join(series)
            );
        }
        let root = folder.ancestors().last().unwrap();
        assert!(matches!(
            default_series_path(root),
            Err(PipelineError::InvalidOptions(OptionsError::ProjectName))
        ));
    }

    #[test]
    fn a_new_series_is_named_after_its_file() {
        for (file, name) in [
            ("cap01.series.sqlite", "cap01"),
            ("Mi serie.sqlite", "Mi serie"),
            ("serie.db", "serie.db"),
        ] {
            assert_eq!(series_name(Path::new(file)), name);
        }
    }

    /// Otro proceso crea la serie justo después de comprobar que no existía.
    #[test]
    fn a_series_created_meanwhile_is_reused() {
        struct OtherProcess<'a> {
            ids: SystemIdGenerator,
            path: &'a Path,
            created: Option<SeriesId>,
        }
        impl IdGenerator for OtherProcess<'_> {
            fn next_ulid(&mut self) -> musubi_domain::RawUlid {
                if self.created.is_none() {
                    let (other, reused) = open_or_create_series(self.path, &mut self.ids).unwrap();
                    assert!(!reused);
                    self.created = Some(other.series().id);
                }
                self.ids.next_ulid()
            }
        }
        let folder = tempfile::tempdir().unwrap();
        let mut ids = OtherProcess {
            ids: SystemIdGenerator::new().unwrap(),
            path: &folder.path().join("s.sqlite"),
            created: None,
        };
        let (series, reused) = open_or_create_series(ids.path, &mut ids).unwrap();
        assert!(reused);
        assert_eq!(Some(series.series().id), ids.created);
    }

    /// Otra importación reserva justo después de comprobar que no había plazas.
    #[test]
    fn the_slots_reserved_meanwhile_are_reused() {
        let folder = tempfile::tempdir().unwrap();
        let request = ImportRequest {
            project: folder.path().join("cap01.musubi"),
            input: PathBuf::new(),
            series: None,
            source_language: SourceLanguage::Japanese,
            target_language: TargetLanguage::LatinAmericanSpanish,
            from: None,
        };
        let series = folder.path().join("s.sqlite");
        let (mut project, _) = create(&request.project, &series, &request).unwrap();
        let mut other = open_project(&request.project).unwrap();
        let reserved = reserve(&mut other, 2).unwrap();
        assert_eq!(reserved.len(), 2);
        // Con el mismo número de páginas o con otro, mandan las de la primera.
        for pages in [2, 3] {
            assert_eq!(reserve(&mut project, pages).unwrap(), reserved);
        }
        assert!(matches!(
            slots_for(&mut project, 3),
            Err(PipelineError::Mismatch(ProjectMismatch::PageCount {
                project: 2,
                input: 3
            }))
        ));
    }

    #[test]
    fn a_database_that_cannot_be_opened_is_not_called_damaged() {
        let path = Path::new("s.sqlite");
        let failure = |code| open_failure(path, path, &StoreError::Database { code });
        // SQLITE_CANTOPEN, SQLITE_READONLY y SQLITE_CORRUPT.
        for code in [14, 8] {
            assert_eq!(
                failure(code),
                Some(OpenFailure::Unreadable {
                    kind: ErrorKind::PermissionDenied
                })
            );
        }
        assert_eq!(failure(11), Some(OpenFailure::Damaged));
        // SQLITE_FULL no dice nada de la base.
        assert_eq!(failure(13), None);
    }
}
