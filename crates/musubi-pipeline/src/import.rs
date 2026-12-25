//! Creación de un proyecto desde una carpeta de imágenes y reapertura (§4.5,
//! §6.3, §6.8).
//!
//! La entrada se enumera antes de crear nada. Después se crean la serie, si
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

mod pages;

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{self, Path, PathBuf};

use musubi_domain::stages::ingest::{
    IngestOptions, IngestRequest, IngestSource, PageFailure, SourceLocator, SourcePage,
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
use crate::error::{IngestFailure, OpenFailure, OptionsError, PipelineError, ProjectMismatch};
use crate::orchestrator::Orchestrator;

const PROJECT_EXTENSION: &str = ".musubi";
const SERIES_EXTENSION: &str = ".series.sqlite";

/// Petición de crear un proyecto o de reanudar el que ya se creó con ella.
#[derive(Clone)]
pub struct ImportRequest {
    pub project: PathBuf,
    /// Carpeta con las páginas PNG, JPG o WEBP.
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
}

impl InputPage {
    fn new(slot: &ImportSlot, source: &SourcePage, input: &Path) -> Self {
        let path = match &source.locator {
            SourceLocator::File(path) => path,
            // El archivo que el usuario reconoce es el PDF que la contiene.
            SourceLocator::PdfPage(_) => input,
        };
        Self {
            number: slot.number.get(),
            file: path.file_name().unwrap_or_default().to_owned(),
        }
    }
}

impl fmt::Debug for InputPage {
    /// No muestra el nombre del archivo.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InputPage")
            .field("number", &self.number)
            .finish_non_exhaustive()
    }
}

/// Página que no se pudo importar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedPage {
    pub page: InputPage,
    pub failure: PageFailure,
}

/// Proyecto que devuelve [`Orchestrator::import_project`].
#[derive(Debug)]
pub struct ImportedProject {
    pub project: Project,
    pub outcome: ImportOutcome,
    /// La petición no indicaba serie y la del proyecto es la que ya había en
    /// [`default_series_path`]. Quien importa debe avisarlo (§6.8). No se
    /// repite al reintentar solo páginas que fallaron.
    pub reused_default_series: bool,
    /// Páginas que siguen sin importar, en su orden. Si hay alguna, el
    /// proyecto no se puede procesar ni exportar.
    pub failed: Vec<FailedPage>,
    /// Páginas del proyecto cuyo perfil de color no se pudo usar y se trató
    /// como sRGB, en su orden. Quien importa debe avisarlo (§6.3).
    pub damaged_profiles: Vec<InputPage>,
}

impl Orchestrator {
    /// Crea el proyecto o, si ya existe, comprueba que sea el que se pide e
    /// importa las páginas que le falten.
    ///
    /// Que algunas páginas fallen, también por un pánico al decodificarlas, no
    /// es un error: están en [`ImportedProject::failed`], y repetir la petición
    /// solo las reintenta a ellas.
    ///
    /// Una página confirmada no se modifica nunca. Si el número de páginas, el
    /// archivo de alguna confirmada, los idiomas o la serie no coinciden,
    /// devuelve [`PipelineError::Mismatch`] sin cambiar nada. La serie solo se
    /// compara si la petición la indica. Reanudar no adopta una versión nueva
    /// de la serie.
    ///
    /// Si la carpeta tiene imágenes que no se pueden importar devuelve
    /// [`IngestFailure::UnsupportedImages`], también al comparar.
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
        let ingest = IngestRequest {
            source: IngestSource::ImageFolder(request.input.clone()),
            options: IngestOptions::default(),
        };

        let existing = existing_project(&directory)?;
        let complete = match &existing {
            Some(project) => {
                check_identity(project, request)?;
                is_complete(&project.import_slots()?)
            }
            None => false,
        };
        if !complete && let Some(from) = request.from.filter(|from| *from > StageKind::Detect) {
            return Err(OptionsError::DetectionRequired { from }.into());
        }
        let ingestor = self.registry().ingestor();
        let sources = ingestor.enumerate(&ingest).map_err(IngestFailure::from)?;
        check_cancelled(cancel)?;

        // `new_series` solo se sabe si esta petición creó el proyecto.
        let (mut project, new_series) = match existing {
            Some(project) => (project, None),
            None => create(&directory, &series_path, request)?,
        };
        let _span = tracing::debug_span!("pipeline.import.pages", chapter = %project.chapter()?.id)
            .entered();
        let slots = slots_for(&mut project, sources.len())?;
        // Una importación que terminó, con fallos o sin ellos, ya dio su aviso.
        let cut_short = slots.iter().any(|slot| slot.state == ImportState::Pending);
        let entries: Vec<pages::Entry> = slots.into_iter().zip(sources.iter().cloned()).collect();
        pages::check_confirmed(&entries, &request.input, cancel)?;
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
            pages::import_pages(&mut project, ingestor, &ingest, missing, limits, cancel)?;
            check_cancelled(cancel)?;
        }

        // Lo que quedó guardado es lo que se informa.
        let mut failed = Vec::new();
        let mut damaged_profiles = Vec::new();
        for (slot, source) in project.import_slots()?.iter().zip(&sources) {
            let page = || InputPage::new(slot, source, &request.input);
            match slot.state {
                ImportState::Failed(failure) => failed.push(FailedPage {
                    page: page(),
                    failure,
                }),
                ImportState::Confirmed {
                    damaged_profile: true,
                    ..
                } => damaged_profiles.push(page()),
                ImportState::Confirmed { .. } => {}
                // Un hilo terminó sin devolver su página.
                ImportState::Pending => return Err(PipelineError::BackgroundTask),
            }
        }
        let reused_default_series = request.series.is_none()
            && match new_series {
                Some(new) => !new,
                None => cut_short && is_series_of(&series_path, &project)?,
            };
        Ok(ImportedProject {
            project,
            outcome,
            reused_default_series,
            failed,
            damaged_profiles,
        })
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
                        check_identity(&project, request)?;
                        return Ok((project, None));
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

/// La serie de ese archivo es la del proyecto. El proyecto ya lleva los datos
/// de su serie: que el archivo no se pueda abrir no es un error.
fn is_series_of(path: &Path, project: &Project) -> Result<bool, PipelineError> {
    let expected = project.chapter()?.series_id;
    Ok(open_series(path).is_ok_and(|series| series.series().id == expected))
}

// -- Comparación -----------------------------------------------------------

fn check_identity(project: &Project, request: &ImportRequest) -> Result<(), PipelineError> {
    let chapter = project.chapter()?;
    if chapter.source_language != request.source_language {
        return Err(ProjectMismatch::SourceLanguage.into());
    }
    let series = project.applied_series()?;
    if series.series().style.for_chapter(&chapter.style).target != request.target_language {
        return Err(ProjectMismatch::TargetLanguage.into());
    }
    if let Some(path) = &request.series
        && open_series(path)?.series().id != chapter.series_id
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
