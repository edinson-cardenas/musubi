//! Creación de un proyecto desde una carpeta PNG y reapertura (§4.5, §6.3,
//! §6.8).
//!
//! Todas las páginas se comprueban antes de crear nada y se leen de una en
//! una. Después se crean la serie, si hace falta, y el proyecto; se publican
//! las imágenes y se confirman las páginas en una sola transacción. Un corte
//! o un error después de empezar a crear puede dejar solo la serie, o la serie
//! y un proyecto sin páginas. También si [`SeriesStore::create`] publica la
//! serie y falla al abrirla. En los dos casos se completa repitiendo la misma
//! petición, que reutiliza esa serie.
//!
//! Todo este módulo bloquea mientras lee y escribe. Desde código asíncrono
//! debe llamarse en `spawn_blocking`.
//!
//! Los directorios `.musubi-create-*` y `.musubi-series-*` que pueda dejar un
//! corte junto al destino no contienen datos confirmados y se pueden borrar.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::num::NonZeroU32;
use std::path::{self, Path, PathBuf};

use musubi_domain::{
    AssetRef, AssetRole, Chapter, ChapterContent, ChapterId, ChapterStyle, Fingerprint,
    IdGenerator, Page, PageContent, PageDimensions, PageId, ResolutionOrigin, Series, SeriesId,
    SourceLanguage, StageKind, StyleGuide, TargetLanguage,
};
use musubi_ingest::{IngestError, PngFolder, PngPage, read_page, scan_png_folder};
use musubi_store::{
    CommandKind, DatabaseFailure, PROJECT_DATABASE, Project, PublishedAsset, Revisions,
    SeriesSnapshot, SeriesStore, StoreError, SystemIdGenerator, sha256, sha256_reader,
};

use crate::cancel::CancellationToken;
use crate::error::{IngestFailure, OpenFailure, OptionsError, PipelineError, ProjectMismatch};

const PROJECT_EXTENSION: &str = ".musubi";
const SERIES_EXTENSION: &str = ".series.sqlite";

/// Petición de crear un proyecto o de reanudar el que ya se creó con ella.
#[derive(Clone)]
pub struct ImportRequest {
    pub project: PathBuf,
    /// Carpeta con las páginas PNG.
    pub input: PathBuf,
    /// Archivo de la serie. Si no existe, se crea. `None` usa
    /// [`default_series_path`].
    pub series: Option<PathBuf>,
    pub source_language: SourceLanguage,
    pub target_language: TargetLanguage,
    /// Etapa en la que se quiere empezar después. Si es posterior a `detect` y
    /// el proyecto todavía no tiene páginas, la petición se rechaza sin
    /// escribir nada: esa etapa nunca tendría sus entradas.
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

/// Qué hizo [`import_project`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportOutcome {
    /// Creó el proyecto con sus páginas.
    Created,
    /// Importó las páginas de un proyecto que se quedó sin ellas.
    Completed,
    /// El proyecto ya tenía esas mismas páginas y no se cambió nada.
    Resumed,
}

/// Proyecto que devuelve [`import_project`].
#[derive(Debug)]
pub struct ImportedProject {
    pub project: Project,
    pub outcome: ImportOutcome,
    /// La petición no indicaba serie, se importaron páginas y su serie es la
    /// que ya había en [`default_series_path`]. Quien importa debe avisarlo
    /// (§6.8).
    pub reused_default_series: bool,
}

/// Página comprobada. No retiene la imagen.
struct CheckedPage {
    #[allow(dead_code)]
    path: PathBuf,
    bytes: Vec<u8>,
    original_fingerprint: Fingerprint,
    fingerprint: Fingerprint,
    byte_len: u64,
    dimensions: PageDimensions,
    resolution: ResolutionOrigin,
}

/// Crea el proyecto o, si ya existe, comprueba que sea el que se pide.
///
/// Un proyecto con páginas no se modifica nunca: si el número, el orden o el
/// contenido de las páginas, los idiomas o la serie no coinciden, devuelve
/// [`PipelineError::Mismatch`]. La serie solo se compara si la petición la
/// indica. Reanudar no adopta una versión nueva de la serie.
///
/// Si la carpeta tiene imágenes que no se pueden importar devuelve
/// [`IngestFailure::UnsupportedImages`], también al comparar.
pub fn import_project(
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
    if let Some(mut project) = existing_project(&directory)? {
        let (content, _) = project.load()?;
        check_identity(&project, &content, request)?;
        if !content.pages.is_empty() {
            check_pages(&content, &request.input, cancel)?;
            return Ok(ImportedProject {
                project,
                outcome: ImportOutcome::Resumed,
                reused_default_series: false,
            });
        }
        check_first_stage(request)?;
        let pages = checked_pages(&request.input, cancel)?;
        remove_leftovers(&mut project)?;
        import_pages(&mut project, &pages, cancel)?;
        // El proyecto ya lleva los datos de su serie. Solo se abre para saber
        // si es la de este archivo.
        let reused_default_series = request.series.is_none()
            && open_series(&series_path)
                .is_ok_and(|series| series.series().id == content.chapter.series_id);
        return Ok(ImportedProject {
            project,
            outcome: ImportOutcome::Completed,
            reused_default_series,
        });
    }

    check_first_stage(request)?;
    let pages = checked_pages(&request.input, cancel)?;
    let mut ids = SystemIdGenerator::new()?;
    let (series, reused) = open_or_create_series(&series_path, &mut ids)?;
    let chapter = Chapter {
        id: ChapterId::generate(&mut ids),
        series_id: series.series().id,
        source_language: request.source_language,
        style: ChapterStyle {
            target: Some(request.target_language),
        },
    };
    let mut project = Project::create(&directory, &chapter, &series)?;
    import_pages(&mut project, &pages, cancel)?;
    Ok(ImportedProject {
        project,
        outcome: ImportOutcome::Created,
        reused_default_series: reused && request.series.is_none(),
    })
}

/// Un proyecto sin páginas no tiene ninguna detección que reutilizar.
fn check_first_stage(request: &ImportRequest) -> Result<(), OptionsError> {
    match request.from {
        Some(from) if from > StageKind::Detect => Err(OptionsError::DetectionRequired { from }),
        _ => Ok(()),
    }
}

/// Abre un proyecto para consultarlo, tenga páginas o no.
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
/// devuelve [`PipelineError::NoPages`]: hay que repetirla con
/// [`import_project`].
pub fn resume_project(directory: &Path) -> Result<Project, PipelineError> {
    let project = open_project(directory)?;
    if project.load()?.0.pages.is_empty() {
        return Err(PipelineError::NoPages);
    }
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

// -- Comparación -----------------------------------------------------------

fn check_identity(
    project: &Project,
    content: &ChapterContent,
    request: &ImportRequest,
) -> Result<(), PipelineError> {
    let chapter = &content.chapter;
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

/// Compara las páginas del proyecto con los archivos de la entrada. No hace
/// falta decodificarlos: las del proyecto ya se comprobaron al importarlas.
fn check_pages(
    content: &ChapterContent,
    input: &Path,
    cancel: &CancellationToken,
) -> Result<(), PipelineError> {
    let paths = list_pages(input)?;
    if paths.len() != content.pages.len() {
        return Err(ProjectMismatch::PageCount {
            project: content.pages.len(),
            input: paths.len(),
        }
        .into());
    }
    let mut pages: Vec<&Page> = content.pages.iter().map(|page| &page.page).collect();
    pages.sort_by_key(|page| page.number());
    for (number, (existing, path)) in (1..).zip(pages.into_iter().zip(paths)) {
        check_cancelled(cancel)?;
        let input_page =
            read_page(&path).map_err(|error| IngestFailure::classify(&error, number))?;
        let fingerprint = sha256(&input_page.bytes);
        if fingerprint != existing.source().fingerprint {
            return Err(ProjectMismatch::Page { page: number }.into());
        }
    }
    Ok(())
}

// -- Páginas ---------------------------------------------------------------

/// Páginas de la carpeta, en orden. Rechaza la carpeta si alguna imagen no se
/// puede importar: el capítulo quedaría incompleto (§6.3).
fn list_pages(input: &Path) -> Result<Vec<PathBuf>, IngestFailure> {
    let PngFolder {
        pages,
        skipped_formats: formats,
        skipped_links: links,
    } = scan_png_folder(input).map_err(|error| IngestFailure::classify(&error, 0))?;
    if formats > 0 || links > 0 {
        return Err(IngestFailure::UnsupportedImages { formats, links });
    }
    Ok(pages)
}

/// Lee y comprueba todas las páginas sin retener ninguna imagen.
fn checked_pages(
    input: &Path,
    cancel: &CancellationToken,
) -> Result<Vec<CheckedPage>, PipelineError> {
    check_page_files(list_pages(input)?, cancel, read_page)
}

fn check_page_files(
    paths: Vec<PathBuf>,
    cancel: &CancellationToken,
    read: impl Fn(&Path) -> Result<PngPage, IngestError>,
) -> Result<Vec<CheckedPage>, PipelineError> {
    let pages = (1..)
        .zip(paths)
        .map(|(number, path)| {
            check_cancelled(cancel)?;
            let _span = tracing::debug_span!("pipeline.import.check", page = number).entered();
            let page = read(&path).map_err(|error| IngestFailure::classify(&error, number))?;
            check_cancelled(cancel)?;
            Ok(CheckedPage {
                original_fingerprint: sha256_reader(
                    File::open(&path).map_err(|_| IngestFailure::ReadPage { page: number })?,
                )
                .map(|(fingerprint, _)| fingerprint)
                .map_err(|_| IngestFailure::ReadPage { page: number })?,
                path,
                bytes: page.bytes.clone(),
                fingerprint: sha256(&page.bytes),
                byte_len: page.bytes.len() as u64,
                dimensions: page.dimensions,
                resolution: page.resolution,
            })
        })
        .collect::<Result<_, PipelineError>>()?;
    // Cancelar en la última página tampoco crea nada.
    check_cancelled(cancel)?;
    Ok(pages)
}

fn import_pages(
    project: &mut Project,
    pages: &[CheckedPage],
    cancel: &CancellationToken,
) -> Result<(), PipelineError> {
    let revisions = project.revisions()?;
    let chapter = project.chapter()?.id;
    let _span = tracing::debug_span!("pipeline.import.pages", chapter = %chapter).entered();
    let imported = publish_pages(project, chapter, pages, cancel)?;
    confirm_pages(project, &revisions, imported, cancel)
}

/// Publica las imágenes, todavía sin ninguna referencia en la base.
fn publish_pages(
    project: &Project,
    chapter: ChapterId,
    pages: &[CheckedPage],
    cancel: &CancellationToken,
) -> Result<Vec<(PublishedAsset, Page)>, PipelineError> {
    let mut ids = SystemIdGenerator::new()?;
    let mut imported = Vec::with_capacity(pages.len());
    for (number, page) in (1..).zip(pages) {
        check_cancelled(cancel)?;
        let id = PageId::generate(&mut ids);
        let _span = tracing::debug_span!("pipeline.import.publish", page = %id, number).entered();
        let original = sha256_reader(
            File::open(&page.path).map_err(|_| IngestFailure::ReadPage { page: number })?,
        )
        .map_err(|_| IngestFailure::ReadPage { page: number })?
        .0;
        if original != page.original_fingerprint {
            return Err(IngestFailure::PageChanged { page: number }.into());
        }
        let source = publish(
            project,
            id,
            page,
            number,
            std::io::Cursor::new(page.bytes.clone()),
        )?;
        let number = u32::try_from(number)
            .ok()
            .and_then(NonZeroU32::new)
            .ok_or(StoreError::CounterOverflow)?;
        let page = Page::new(
            id,
            chapter,
            number,
            page.dimensions,
            page.resolution,
            AssetRef {
                page_id: id,
                role: AssetRole::SourceImage,
                fingerprint: source.fingerprint(),
            },
        );
        imported.push((source, page));
    }
    Ok(imported)
}

/// Confirma todas las páginas en una transacción.
fn confirm_pages(
    project: &mut Project,
    revisions: &Revisions,
    imported: Vec<(PublishedAsset, Page)>,
    cancel: &CancellationToken,
) -> Result<(), PipelineError> {
    check_cancelled(cancel)?;
    project.commit(
        revisions.expect_all_pipeline(),
        &CommandKind::new("pipeline.import")?,
        |writer| {
            // Otra apertura pudo completar la misma importación.
            if !writer.content()?.pages.is_empty() {
                return Err(StoreError::ProjectInUse);
            }
            for (source, page) in imported {
                writer.confirm_asset(&source)?;
                writer.insert_page_content(&PageContent {
                    page,
                    panels: Vec::new(),
                    regions: Vec::new(),
                })?;
            }
            Ok(())
        },
    )?;
    Ok(())
}

/// Copia una imagen al proyecto y comprueba que sigue siendo la que se
/// comprobó.
fn publish(
    project: &Project,
    id: PageId,
    page: &CheckedPage,
    number: usize,
    reader: impl Read,
) -> Result<PublishedAsset, PipelineError> {
    let mut input = InputReader {
        reader: reader.take(page.byte_len + 1),
        failed: false,
    };
    let published = project.assets().publish_reader(id, &mut input);
    // El almacén no distingue la lectura de la entrada de su propia escritura.
    if input.failed {
        return Err(IngestFailure::ReadPage { page: number }.into());
    }
    let source = published?;
    if source.fingerprint() != page.fingerprint {
        return Err(IngestFailure::PageChanged { page: number }.into());
    }
    Ok(source)
}

/// Lectura de un archivo de entrada que recuerda si falló.
struct InputReader<R> {
    reader: R,
    failed: bool,
}

impl<R: Read> Read for InputReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let result = self.reader.read(buffer);
        // Una lectura interrumpida se repite.
        self.failed |= result
            .as_ref()
            .is_err_and(|error| error.kind() != ErrorKind::Interrupted);
        result
    }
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

    /// Proyecto vacío y una página comprobada. El proyecto se cierra antes de
    /// borrar la carpeta.
    struct Desk {
        project: Project,
        page: CheckedPage,
        _folder: tempfile::TempDir,
    }

    fn desk(content: &[u8]) -> Desk {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("1.png");
        fs::write(&path, content).unwrap();
        let mut ids = SystemIdGenerator::new().unwrap();
        let (series, reused) =
            open_or_create_series(&folder.path().join("s.sqlite"), &mut ids).unwrap();
        assert!(!reused);
        let chapter = Chapter {
            id: ChapterId::generate(&mut ids),
            series_id: series.series().id,
            source_language: SourceLanguage::Japanese,
            style: ChapterStyle::default(),
        };
        let project = Project::create(folder.path().join("p"), &chapter, &series).unwrap();
        let PngPage {
            bytes,
            dimensions,
            resolution,
        } = png_page(content);
        Desk {
            project,
            page: CheckedPage {
                path,
                bytes: bytes.clone(),
                original_fingerprint: sha256(&bytes),
                fingerprint: sha256(&bytes),
                byte_len: bytes.len() as u64,
                dimensions,
                resolution,
            },
            _folder: folder,
        }
    }

    fn png_page(bytes: &[u8]) -> PngPage {
        PngPage {
            bytes: bytes.to_vec(),
            dimensions: PageDimensions::new(
                musubi_domain::PixelSize::new(1, 1).unwrap(),
                musubi_domain::PhysicalSize::new(1.0, 1.0).unwrap(),
            ),
            resolution: ResolutionOrigin::Assumed,
        }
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

    #[test]
    fn a_page_that_changes_after_being_checked_is_not_imported() {
        let mut desk = desk(b"comprobada");
        // Un cambio al final también cuenta.
        fs::write(&desk.page.path, b"comprobada y ampliada").unwrap();
        let cancel = CancellationToken::new();
        let error = import_pages(&mut desk.project, &[desk.page], &cancel).unwrap_err();
        assert!(matches!(
            error,
            PipelineError::Ingest(IngestFailure::PageChanged { page: 1 })
        ));
        assert!(desk.project.load().unwrap().0.pages.is_empty());
    }

    #[test]
    fn a_read_error_while_copying_names_the_page_and_not_the_project() {
        struct Failing;
        impl Read for Failing {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(ErrorKind::PermissionDenied.into())
            }
        }
        let desk = desk(b"comprobada");
        let id = PageId::generate(&mut SystemIdGenerator::new().unwrap());
        // También a mitad del archivo.
        for reader in [&b""[..], b"compro"] {
            let reader = reader.chain(Failing);
            let error = publish(&desk.project, id, &desk.page, 7, reader).unwrap_err();
            assert!(matches!(
                error,
                PipelineError::Ingest(IngestFailure::ReadPage { page: 7 })
            ));
        }
        publish(&desk.project, id, &desk.page, 7, &b"comprobada"[..]).unwrap();
    }

    #[test]
    fn cancelling_during_the_last_page_creates_and_confirms_nothing() {
        // Al comprobarla, antes de crear el proyecto.
        let cancel = CancellationToken::new();
        let folder = tempfile::tempdir().unwrap();
        let paths = vec![folder.path().join("1.png"), folder.path().join("2.png")];
        fs::write(&paths[0], b"1").unwrap();
        fs::write(&paths[1], b"2").unwrap();
        let checked = check_page_files(paths, &cancel, |path| {
            if path.ends_with("2.png") {
                cancel.cancel();
            }
            Ok(png_page(b"imagen"))
        });
        assert!(matches!(checked.err(), Some(PipelineError::Cancelled)));

        // Al publicarla, antes de confirmar las páginas.
        let mut desk = desk(b"comprobada");
        let cancel = CancellationToken::new();
        let revisions = desk.project.revisions().unwrap();
        let chapter = desk.project.chapter().unwrap().id;
        let imported = publish_pages(&desk.project, chapter, &[desk.page], &cancel).unwrap();
        assert_eq!(imported.len(), 1);
        cancel.cancel();
        let error = confirm_pages(&mut desk.project, &revisions, imported, &cancel).unwrap_err();
        assert!(matches!(error, PipelineError::Cancelled));
        assert!(desk.project.load().unwrap().0.pages.is_empty());
    }
}
