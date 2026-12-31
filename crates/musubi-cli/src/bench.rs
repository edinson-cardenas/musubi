//! `musubi bench`: mide las etapas locales con un corpus anotado (§9, S3.6).
//!
//! Cada capítulo se importa en una carpeta temporal y se procesa dos veces con las
//! mismas etapas que `run`: con el detector y con las cajas de la referencia. La
//! segunda separa los errores de cada etapa de los de la detección. De los proyectos de
//! `--project` solo se leen las imágenes.

mod dataset;
mod error;
mod metrics;
mod page;
mod report;
mod text;

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::ArgMatches;
use musubi_pipeline::{
    AnnotatedBoxes, DetectStage, ImportRequest, ImportedProject, Location, MeasuredPage,
    Orchestrator, PageId, PipelineError, Project, RegionKind, RunOptions, SourceLanguage,
    StageKind, TargetLanguage, UnitOutcome, UnitScope, is_device_path, measured_pages,
    open_project, read_page_image, stage_name,
};
use tempfile::TempDir;

use crate::Session;
use crate::corpus::{CorpusSplit, LoadedPage, enclosing_projects, read_page_masks};
use crate::error::{CommandError, Exit};
use crate::labels::count;
use crate::run::{check_outside_project, check_report_file};

use dataset::Chapter;
pub(crate) use error::BenchError;
use metrics::{Combine, Counts};
use page::{Computed, measure_page, references};

/// Etapas que se miden, en su orden.
const STAGES: [StageKind; 5] = [
    StageKind::Detect,
    StageKind::BubbleSeg,
    StageKind::PanelsOrder,
    StageKind::Classify,
    StageKind::Ocr,
];
/// La carpeta temporal lleva este nombre, para reconocerla si se corta el proceso.
const TEMPORARY_PREFIX: &str = "musubi-bench-";
/// Lo que lleva al principio un informe de esta orden, y lo que se mira para encontrarlo.
const REPORT_MARK: &[u8] = b"\"musubi_version\"";
const REPORT_START: u64 = 256;

pub(crate) fn bench(matches: &ArgMatches, session: &mut Session<'_>) -> Result<Exit, CommandError> {
    match measure(matches, session) {
        Err(CommandError::Pipeline(PipelineError::Cancelled)) => Err(BenchError::Cancelled.into()),
        result => result,
    }
}

fn measure(matches: &ArgMatches, session: &mut Session<'_>) -> Result<Exit, CommandError> {
    let path = |name: &str| matches.get_one::<PathBuf>(name).cloned();
    let dataset = path("dataset").unwrap_or_default();
    if is_device_path(&dataset) {
        return Err(CommandError::DevicePath { option: "dataset" });
    }
    let (dataset, _) = session.locations.classify(&dataset);
    let mut projects = Vec::new();
    for project in matches.get_many::<PathBuf>("project").into_iter().flatten() {
        projects.push(session.check_location("El proyecto", project)?.0);
    }
    let report = path("report");
    if let Some(report) = &report {
        check_report(report, &dataset, &projects, session)?;
    }
    let unavailable = session.orchestrator.unavailable_stages();
    if let Some(stage) = STAGES.into_iter().find(|stage| unavailable.contains(stage)) {
        return Err(BenchError::MissingStage { stage }.into());
    }

    let mut chapters = dataset::read(&dataset, &session.cancel)?;
    let incomplete: usize = chapters.iter().map(Chapter::incomplete).sum();
    chapters.retain(|chapter| chapter.complete().next().is_some());
    if chapters.is_empty() {
        return Err(BenchError::NoCompletePages.into());
    }
    check_models(&chapters, session)?;
    if incomplete > 0 {
        session.inform(format_args!(
            "{} sin terminar: no se {}.",
            count(incomplete, "página", "páginas"),
            if incomplete == 1 { "mide" } else { "miden" }
        ));
    }

    let images = find_images(&chapters, &projects, session)?;
    let temporary = Temporary::new(session)?;
    let measured = measure_chapters(&chapters, &images, temporary.path(), session);
    // También si algo falló: contiene las páginas.
    temporary.remove(session);
    let results = report::Results::new(&chapters, measured?, session.orchestrator.config());
    // Antes de mostrarlo: el informe JSON no depende de la salida. Si no se puede guardar,
    // que no se pierdan las cifras.
    let saved = report.as_ref().map_or(Ok(()), |report| {
        // Otro programa pudo crear un archivo con ese nombre mientras tanto.
        check_report(report, &dataset, &projects, session)?;
        results.save(report)
    });
    results.show(session);
    saved?;
    Ok(if results.failed_units() > 0 {
        session.warn(format_args!(
            "Algunas unidades fallaron o no se pudieron ejecutar, y lo que les falta cuenta como \
             error de Musubi."
        ));
        Exit::Failure
    } else {
        Exit::Success
    })
}

/// El informe no puede acabar dentro del corpus ni de un proyecto, salvo en `exports`, ni
/// sustituir otra cosa que un informe anterior.
fn check_report(
    report: &Path,
    dataset: &Path,
    projects: &[PathBuf],
    session: &Session<'_>,
) -> Result<(), CommandError> {
    let option = "report";
    if is_device_path(report) {
        return Err(CommandError::DevicePath { option });
    }
    let locations = &session.locations;
    if locations.contains(dataset, report) {
        return Err(CommandError::InsideDataset);
    }
    let enclosing = enclosing_projects(report).map_err(|_| CommandError::ReportPath)?;
    for project in projects.iter().chain(&enclosing) {
        check_outside_project(option, report, project, session)?;
    }
    check_report_file(report)?;
    if report.exists() && !is_report(report).unwrap_or(false) {
        return Err(BenchError::NotAReport.into());
    }
    Ok(())
}

fn is_report(path: &Path) -> io::Result<bool> {
    let mut start = Vec::new();
    File::open(path)?
        .take(REPORT_START)
        .read_to_end(&mut start)?;
    let mut parts = start.windows(REPORT_MARK.len());
    Ok(parts.any(|part| part == REPORT_MARK))
}

/// Mejor antes de empezar que con varios capítulos ya medidos.
fn check_models(chapters: &[Chapter], session: &Session<'_>) -> Result<(), BenchError> {
    for chapter in chapters {
        for stage in STAGES {
            if let Some(failure) = session.orchestrator.model_failure(stage, chapter.language) {
                let cause = failure.to_string();
                return Err(BenchError::Model { stage, cause });
            }
        }
    }
    Ok(())
}

fn measure_chapters(
    chapters: &[Chapter],
    images: &[Images<'_>],
    temporary: &Path,
    session: &mut Session<'_>,
) -> Result<Vec<Measured>, CommandError> {
    let mut measured = Vec::with_capacity(chapters.len());
    for (chapter, images) in chapters.iter().zip(images) {
        session.inform(format_args!(
            "Midiendo «{}»: {}…",
            chapter.alias(),
            count(chapter.complete().count(), "página", "páginas")
        ));
        let folder = temporary.join(chapter.alias());
        copy_images(images, &folder, session)?;
        measured.push(measure_chapter(chapter, &folder, session)?);
        // Los capítulos no se acumulan en el disco. Si no se puede borrar ahora, se intenta
        // otra vez al final.
        let _ = fs::remove_dir_all(&folder);
    }
    Ok(measured)
}

/// Carpeta con una copia de las páginas y los proyectos que se miden.
struct Temporary(TempDir);

impl Temporary {
    fn new(session: &mut Session<'_>) -> Result<Self, CommandError> {
        // Los proyectos van dentro: tiene que ser un disco de este equipo.
        let (parent, location) = session.classify("La carpeta temporal", &session.temporary)?;
        if location == Location::Synced {
            return Err(BenchError::SyncedTemporary.into());
        }
        if has_leftovers(&parent) {
            session.warn(format_args!(
                "Aviso: en la carpeta temporal de tu usuario hay copias de páginas de otra \
                 medición, en {TEMPORARY_PREFIX}…. Si no hay ninguna en marcha, bórralas."
            ));
        }
        tempfile::Builder::new()
            .prefix(TEMPORARY_PREFIX)
            .tempdir_in(parent)
            .map(Self)
            .map_err(|error| temporary(&error).into())
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn remove(self, session: &mut Session<'_>) {
        if self.0.close().is_err() {
            session.warn(format_args!(
                "Aviso: no se pudo borrar una copia temporal de las páginas. Bórrala a mano: está \
                 en la carpeta temporal de tu usuario y su nombre empieza por {TEMPORARY_PREFIX}."
            ));
        }
    }
}

/// Quedan copias si una medición anterior se cortó.
fn has_leftovers(folder: &Path) -> bool {
    fs::read_dir(folder).is_ok_and(|entries| {
        let mut names = entries.flatten().map(|entry| entry.file_name());
        names.any(|name| name.to_string_lossy().starts_with(TEMPORARY_PREFIX))
    })
}

fn temporary(error: &io::Error) -> BenchError {
    BenchError::Temporary { kind: error.kind() }
}

fn check_cancelled(session: &Session<'_>) -> Result<(), CommandError> {
    if session.cancel.is_cancelled() {
        Err(PipelineError::Cancelled.into())
    } else {
        Ok(())
    }
}

/// Dónde está la imagen de cada página terminada de un capítulo, por su número.
type Images<'a> = BTreeMap<u32, (&'a Path, PageId)>;

/// Busca las páginas por su huella en los proyectos. Todas antes de procesar nada: puede
/// faltar alguna.
fn find_images<'a>(
    chapters: &[Chapter],
    projects: &'a [PathBuf],
    session: &Session<'_>,
) -> Result<Vec<Images<'a>>, CommandError> {
    let mut known: BTreeMap<String, (&Path, PageId)> = BTreeMap::new();
    for path in projects {
        check_cancelled(session)?;
        for page in open_project(path)?.load()?.0.pages {
            let fingerprint = page.page.source().fingerprint.to_hex();
            known.entry(fingerprint).or_insert((path, page.page.id()));
        }
    }
    let mut found = Vec::with_capacity(chapters.len());
    for chapter in chapters {
        let (mut images, mut missing) = (BTreeMap::new(), Vec::new());
        for page in chapter.complete() {
            match known.get(&page.entry.image_sha256) {
                Some(image) => {
                    images.insert(page.entry.number, *image);
                }
                None => missing.push(page.entry.number),
            }
        }
        if !missing.is_empty() {
            return Err(BenchError::MissingImages {
                alias: chapter.alias().to_owned(),
                pages: missing,
            }
            .into());
        }
        found.push(images);
    }
    Ok(found)
}

/// Copia las páginas de un capítulo en su carpeta, con nombres que conservan su orden. El
/// proyecto comprueba su huella al leerlas.
fn copy_images(
    images: &Images<'_>,
    folder: &Path,
    session: &Session<'_>,
) -> Result<(), CommandError> {
    let pages = folder.join("paginas");
    fs::create_dir_all(&pages).map_err(|error| temporary(&error))?;
    let mut by_project: BTreeMap<&Path, Vec<(u32, PageId)>> = BTreeMap::new();
    for (number, (project, id)) in images {
        by_project.entry(project).or_default().push((*number, *id));
    }
    for (path, images) in by_project {
        let project = open_project(path)?;
        for (number, id) in images {
            check_cancelled(session)?;
            let image = read_page_image(&project, id)?;
            let file = pages.join(format!("{number:05}.png"));
            fs::write(file, image).map_err(|error| temporary(&error))?;
        }
    }
    Ok(())
}

/// Recuentos de cada página de un capítulo, por su número.
struct Measured {
    pages: Vec<(u32, Counts)>,
    /// Lo que tardaron las etapas con el detector, sin importar las páginas.
    elapsed: Duration,
}

/// Capítulo importado y procesado en la carpeta temporal.
struct Processed {
    project: Project,
    pages: Vec<MeasuredPage>,
    failed: BTreeMap<PageId, BTreeMap<&'static str, u64>>,
    elapsed: Duration,
}

fn measure_chapter(
    chapter: &Chapter,
    folder: &Path,
    session: &Session<'_>,
) -> Result<Measured, CommandError> {
    let pages: Vec<&LoadedPage> = chapter.complete().collect();
    let project = import(chapter, folder, "detectado", &pages, session)?;
    let detected = process(project, &session.orchestrator, chapter.language, session)?;

    let project = import(chapter, folder, "anotado", &pages, session)?;
    let mut boxes = AnnotatedBoxes::default();
    let content = project.load()?.0;
    let mut ids: Vec<_> = content.pages.iter().map(|page| &page.page).collect();
    ids.sort_by_key(|page| page.number());
    for ((page, source), detected) in pages.iter().zip(ids).zip(&detected.pages) {
        let texts = references(page).into_iter().map(|reference| {
            let is_in_bubble = matches!(
                reference.kind,
                RegionKind::DialogueBubble | RegionKind::ThoughtBubble
            );
            (reference.bbox, is_in_bubble)
        });
        let size = source.dimensions().work();
        boxes.insert(source.id(), size, texts, detected.detections.as_ref());
    }
    let mut orchestrator = session.orchestrator.clone();
    orchestrator.register(DetectStage::new(Arc::new(boxes)));
    let annotated = process(project, &orchestrator, chapter.language, session)?;

    let mut measured = Vec::with_capacity(pages.len());
    for ((page, found), read) in pages.iter().zip(&detected.pages).zip(&annotated.pages) {
        check_cancelled(session)?;
        let masks = read_page_masks(&chapter.root, page).map_err(|error| chapter.error(error))?;
        let mut counts = measure_page(
            page,
            &masks,
            chapter.language,
            Computed {
                project: &detected.project,
                page: found,
            },
            Computed {
                project: &annotated.project,
                page: read,
            },
            &session.cancel,
        )?;
        let failed = |processed: &Processed, page: &MeasuredPage| {
            let failed = processed.failed.get(&page.content.page.id());
            failed.cloned().unwrap_or_default()
        };
        counts.failed_units = failed(&detected, found);
        counts.failed_units_with_reference_boxes = failed(&annotated, read);
        measured.push((page.entry.number, counts));
    }
    Ok(Measured {
        pages: measured,
        elapsed: detected.elapsed,
    })
}

/// Crea un proyecto con las páginas del capítulo.
fn import(
    chapter: &Chapter,
    folder: &Path,
    name: &str,
    pages: &[&LoadedPage],
    session: &Session<'_>,
) -> Result<Project, CommandError> {
    let request = ImportRequest {
        project: folder.join(format!("{name}.musubi")),
        input: folder.join("paginas"),
        series: None,
        source_language: chapter.language,
        // Ninguna etapa de las que se miden lo usa.
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    };
    let orchestrator = &session.orchestrator;
    let ImportedProject {
        project, failed, ..
    } = orchestrator.import_project(&request, &session.cancel, || {})?;
    let unusable = |page: u32| BenchError::UnusableImage {
        alias: chapter.alias().to_owned(),
        page,
    };
    if let Some(page) = failed.first() {
        let index = page.page.number as usize - 1;
        return Err(unusable(pages[index].entry.number).into());
    }
    let mut imported = project.load()?.0.pages;
    imported.sort_by_key(|page| page.page.number());
    for (page, imported) in pages.iter().zip(&imported) {
        let (expected, size) = (page.entry.work_size, imported.page.dimensions().work());
        if (expected.width, expected.height) != (size.width(), size.height()) {
            return Err(unusable(page.entry.number).into());
        }
    }
    Ok(project)
}

fn process(
    mut project: Project,
    orchestrator: &Orchestrator,
    language: SourceLanguage,
    session: &Session<'_>,
) -> Result<Processed, CommandError> {
    let mut options = RunOptions::local_only().between(None, Some(StageKind::Ocr));
    options.cancel = session.cancel.clone();
    let start = Instant::now();
    let report = orchestrator.run_blocking(&mut project, &options, None)?;
    let elapsed = start.elapsed();
    if report.cancelled {
        return Err(PipelineError::Cancelled.into());
    }
    if report.interrupted {
        return Err(BenchError::Interrupted.into());
    }
    let mut units = report.units.iter();
    if let Some(unit) = units.find(|unit| unit.outcome == UnitOutcome::ModelUnavailable) {
        let stage = unit.key.stage;
        let cause = orchestrator.model_failure(stage, language).map_or_else(
            || "no se pudo cargar su modelo".to_owned(),
            |failure| failure.to_string(),
        );
        return Err(BenchError::Model { stage, cause }.into());
    }
    let pages = measured_pages(&project)?;
    let mut failed: BTreeMap<_, BTreeMap<_, u64>> = BTreeMap::new();
    for unit in &report.units {
        let has_result = matches!(
            unit.outcome,
            UnitOutcome::Executed | UnitOutcome::Reused | UnitOutcome::Skipped
        );
        if has_result || !STAGES.contains(&unit.key.stage) {
            continue;
        }
        let page = pages.iter().find(|page| match unit.key.scope {
            UnitScope::Page(id) => page.content.page.id() == id,
            UnitScope::Region(id) => page.content.regions.iter().any(|region| region.id() == id),
            _ => false,
        });
        if let Some(page) = page {
            let stages = failed.entry(page.content.page.id()).or_default();
            *stages.entry(stage_name(unit.key.stage)).or_default() += 1;
        }
    }
    Ok(Processed {
        project,
        pages,
        failed,
        elapsed,
    })
}

/// Recuentos de un grupo de páginas.
fn total<'a>(pages: impl IntoIterator<Item = &'a (u32, Counts)>) -> Counts {
    let mut total = Counts::default();
    for (_, counts) in pages {
        total.combine(counts);
    }
    total
}

const fn split_label(split: CorpusSplit) -> &'static str {
    match split {
        CorpusSplit::Calibration => "Calibración",
        CorpusSplit::Evaluation => "Evaluación",
    }
}
