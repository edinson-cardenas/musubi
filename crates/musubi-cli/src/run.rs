//! `musubi run`: crea o reanuda un proyecto, lo procesa y, si se pide, exporta
//! un borrador y un informe (§6.8).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use clap::ArgMatches;
use musubi_pipeline::{
    FailedPage, ImportOutcome, ImportRequest, ImportSlot, ImportedProject, Location, ModelFailure,
    ModelFailureKind, NoticedPage, OptionsError, PageId, PageNotices, PipelineError, Project,
    RunOptions, RunReport, SourceLanguage, StageKind, TargetLanguage, UnitOutcome, UnitScope,
    check_draft_output, default_series_path, draft_output_path, export_draft, is_device_path,
    resume_project, stage_name,
};

use crate::Session;
use crate::error::{CommandError, Exit};
use crate::labels::{OUTCOMES, count, input_page, page_failure, pdf_page_advice};
use crate::report::{self, Progress};

/// Primeros bytes de cualquier base de SQLite 3.
const SQLITE_SIGNATURE: &[u8] = b"SQLite format 3\0";
const PDF_SIGNATURE: &[u8] = b"%PDF-";
/// Primeros bytes de un PNG, un JPEG y un WEBP.
const IMAGE_SIGNATURES: [&[u8]; 3] = [b"\x89PNG\r\n\x1a\n", b"\xFF\xD8\xFF", b"RIFF"];
/// Donde se busca la cabecera de un PDF, que puede ir precedida de otros datos.
const START_BYTES: u64 = 1024;
/// Título que lleva todo borrador entre sus metadatos.
const DRAFT_TITLE: &[u8] = b"(Musubi - BORRADOR)";
/// Donde se busca ese título. Detrás solo va la tabla de objetos, que con
/// 10 000 páginas ocupa menos.
const DRAFT_END_BYTES: u64 = 1024 * 1024;

struct Request {
    project: PathBuf,
    /// Lo que se importa. `None` si solo se reanuda.
    import: Option<ImportRequest>,
    options: RunOptions,
    report: Option<PathBuf>,
    /// Ruta del borrador.
    draft: Option<PathBuf>,
}

pub(crate) fn run(matches: &ArgMatches, session: &mut Session<'_>) -> Result<Exit, CommandError> {
    let mut request = Request::read(matches, session);
    request.check(session)?;

    let unavailable = session.orchestrator.unavailable_stages();
    let mut progress = Progress::default();
    let result = request.process(session, &unavailable, &mut progress);
    let exit = match &result {
        Ok(exit) => *exit,
        Err(error) => error.exit(),
    };
    // Una opción que solo se pudo rechazar al abrir el proyecto tampoco
    // escribe nada.
    if let Some(path) = &request.report
        && exit != Exit::Usage
    {
        let saved = report::save(path, exit, result.is_ok(), &progress, &unavailable);
        // El primer error es el que explica lo que pasó.
        if result.is_ok() {
            saved?;
        } else if let Err(error) = saved {
            session.show_error(&error);
        }
    }
    result
}

impl Request {
    fn read(matches: &ArgMatches, session: &Session<'_>) -> Self {
        let path = |name: &str| matches.get_one::<PathBuf>(name).cloned();
        let tag = |name: &str| matches.get_one::<String>(name).map(String::as_str);
        let stage = |name: &str| matches.get_one::<StageKind>(name).copied();
        // `clap` exige la carpeta del proyecto y que `--input` lleve los dos
        // idiomas.
        let project = path("project").unwrap_or_default();
        let languages = tag("lang")
            .and_then(SourceLanguage::from_tag)
            .zip(tag("target").and_then(TargetLanguage::from_tag));
        let import =
            path("input")
                .zip(languages)
                .map(
                    |(input, (source_language, target_language))| ImportRequest {
                        project: project.clone(),
                        input,
                        series: path("series"),
                        source_language,
                        target_language,
                        from: stage("from"),
                    },
                );
        let mut options = RunOptions::new().between(stage("from"), stage("until"));
        options.local_only = matches.get_flag("local-only");
        options.cancel = session.cancel.clone();
        Self {
            project,
            import,
            options,
            report: path("report"),
            draft: path("out"),
        }
    }

    /// Comprueba todo lo que se puede saber antes de escribir nada y avisa de
    /// las carpetas sincronizadas. Las rutas del proyecto y de la serie quedan
    /// absolutas: son las que se comprobaron.
    fn check(&mut self, session: &mut Session<'_>) -> Result<(), CommandError> {
        let (project, location) = session.check_location("El proyecto", &self.project)?;
        self.project = project;
        // Al reanudar, el proyecto no dice en qué archivo está su serie: por
        // la ruta solo se puede proteger la que le corresponde por su nombre.
        let requested = self
            .import
            .as_ref()
            .and_then(|import| import.series.clone());
        let mut series = match requested {
            Some(series) => series,
            None => default_series_path(&self.project)?,
        };
        if let Some(import) = &mut self.import {
            import.project.clone_from(&self.project);
            // Se clasifica antes de compararla con nada.
            let (path, series_location) = session.classify("La serie", &series)?;
            series = path;
            if let Some(requested) = &mut import.series {
                requested.clone_from(&series);
            }
            // El pipeline compara las rutas como texto; aquí se resuelven.
            if session.locations.contains(&self.project, &series) {
                return Err(PipelineError::from(OptionsError::SeriesInsideProject).into());
            }
            // Sin `--series` está junto al proyecto: el aviso sería el mismo.
            if series_location == Location::Synced && location != Location::Synced {
                session.warn_synced("La serie");
            }
        }
        session.orchestrator.check_options(&self.options)?;
        self.check_destinations(&series, session)
    }

    /// Comprueba las rutas de los archivos que se van a guardar. Primero las
    /// compara y después consulta las carpetas, que pueden estar en una red.
    fn check_destinations(&self, series: &Path, session: &Session<'_>) -> Result<(), CommandError> {
        // El borrador se guarda con otro nombre que el pedido.
        let draft = self.draft.as_deref().map(draft_output_path).transpose()?;
        let input = self.import.as_ref().map(|import| import.input.as_path());
        for (option, path) in [
            ("input", input),
            ("out", draft.as_deref()),
            ("report", self.report.as_deref()),
        ] {
            if path.is_some_and(is_device_path) {
                return Err(CommandError::DevicePath { option });
            }
        }
        if let Some(draft) = &draft {
            self.check_destination("out", draft, series, session)?;
        }
        if let Some(report) = &self.report {
            if report.file_name().is_none() {
                return Err(CommandError::ReportPath);
            }
            self.check_destination("report", report, series, session)?;
            if let Some(draft) = &draft
                && session.locations.same_file(draft, report)
            {
                return Err(CommandError::SameFile);
            }
        }
        if let Some(out) = &self.draft {
            check_draft_output(out)?;
        }
        if let Some(draft) = &draft {
            check_replaced("out", draft)?;
        }
        if let Some(report) = &self.report {
            check_report_file(report)?;
        }
        Ok(())
    }

    /// Un archivo que se va a guardar no puede sustituir la base ni los
    /// recursos del proyecto, salvo en `exports`, ni la serie, ni el PDF o una
    /// página de la entrada. `exports` solo exime de estar dentro del proyecto.
    fn check_destination(
        &self,
        option: &'static str,
        path: &Path,
        series: &Path,
        session: &Session<'_>,
    ) -> Result<(), CommandError> {
        check_outside_project(option, path, &self.project, session)?;
        let locations = &session.locations;
        // SQLite guarda parte de la serie en estos archivos mientras se usa.
        let mut series_files = ["", "-wal", "-shm", "-journal"].into_iter().map(|suffix| {
            let mut file = series.as_os_str().to_owned();
            file.push(suffix);
            PathBuf::from(file)
        });
        if series_files.any(|file| locations.contains(&file, path)) {
            return Err(CommandError::InternalFile { option });
        }
        if let Some(import) = &self.import
            && locations.contains(&import.input, path)
        {
            // Sin consultar si la entrada es una carpeta: puede estar en una red.
            return Err(if locations.same_file(&import.input, path) {
                CommandError::ReplacesInput { option }
            } else {
                CommandError::InsideInput { option }
            });
        }
        Ok(())
    }

    fn process(
        &self,
        session: &mut Session<'_>,
        unavailable: &[StageKind],
        progress: &mut Progress,
    ) -> Result<Exit, CommandError> {
        let Some(mut project) = self.open(session, progress)? else {
            return Ok(Exit::Failure);
        };
        if !unavailable.is_empty() {
            let names: Vec<_> = unavailable.iter().copied().map(stage_name).collect();
            session.inform(format_args!(
                "Etapas no disponibles en esta versión: {}.",
                names.join(", ")
            ));
        }
        let report = session
            .orchestrator
            .run_blocking(&mut project, &self.options, None)?;
        // Antes de mostrarlo: el informe JSON no depende de la salida.
        let report = progress.report.insert(report);
        show_report(session, report);
        let (cancelled, interrupted) = (report.cancelled, report.interrupted);
        let failed = report.failed > 0;
        let too_large: Vec<(StageKind, PageId)> = report
            .units
            .iter()
            .filter(|unit| unit.too_large)
            .filter_map(|unit| match unit.key.scope {
                UnitScope::Page(page) => Some((unit.key.stage, page)),
                _ => None,
            })
            .collect();
        // Fallos que repetir la orden puede resolver.
        let retryable = report.failed > too_large.len();
        let mut without_model: BTreeMap<StageKind, usize> = BTreeMap::new();
        for unit in &report.units {
            if unit.outcome == UnitOutcome::ModelUnavailable {
                *without_model.entry(unit.key.stage).or_default() += 1;
            }
        }
        if cancelled {
            return Err(PipelineError::Cancelled.into());
        }
        if interrupted {
            session.warn(format_args!(
                "La ejecución se interrumpió antes de terminar. Repite la orden para continuar."
            ));
            return Ok(Exit::Failure);
        }
        if let Some(out) = &self.draft {
            let saved = export_draft(&project, out, &session.cancel, session.labels)?;
            progress.draft = true;
            session.inform(format_args!("Borrador exportado a {}", saved.display()));
        }
        let mut lacks_requested = false;
        if !without_model.is_empty() {
            let language = project
                .chapter()
                .map_err(PipelineError::from)?
                .source_language;
            for (stage, units) in without_model {
                lacks_requested |= self.explain_model(session, stage, units, language);
            }
        }
        if !too_large.is_empty() {
            show_too_large(session, &too_large, progress.pages.as_deref());
        }
        if retryable {
            session.warn(format_args!(
                "Algunas unidades fallaron; el resto quedó guardado. Repite la orden para \
                 reintentarlas y usa inspect para ver a qué páginas afectan."
            ));
        }
        Ok(if failed || lacks_requested {
            Exit::Failure
        } else {
            Exit::Success
        })
    }

    /// Explica por qué no se ejecutaron las unidades de una etapa que necesitan su modelo y
    /// dice si es un error. Que falte por instalar o no exista para la plataforma o el
    /// idioma no lo es, como cualquier etapa no disponible, salvo que se pida un
    /// intervalo.
    fn explain_model(
        &self,
        session: &mut Session<'_>,
        stage: StageKind,
        units: usize,
        language: SourceLanguage,
    ) -> bool {
        let failure = session.orchestrator.model_failure(stage, language);
        let kind = failure.as_ref().map(ModelFailure::kind);
        let expected = matches!(
            kind,
            Some(
                ModelFailureKind::NotInstalled
                    | ModelFailureKind::UnsupportedPlatform
                    | ModelFailureKind::UnsupportedLanguage
            )
        );
        let is_requested = self.options.from.is_some() || self.options.until.is_some();
        let cause = failure.map_or_else(
            || "no se pudo cargar su modelo".to_owned(),
            |failure| failure.to_string(),
        );
        // Las demás páginas sí se limpian.
        let subject = if stage == StageKind::Clean {
            let pages = count(
                units,
                "página no se limpió porque necesita",
                "páginas no se limpiaron porque necesitan",
            );
            format!("{pages} el modelo de relleno")
        } else {
            format!("La etapa {} no está disponible", stage_name(stage))
        };
        let message = format!("{subject}: {cause}.{}", model_advice(kind));
        if expected && !is_requested {
            session.inform(format_args!("{message}"));
            false
        } else {
            session.warn(format_args!("{message}"));
            true
        }
    }

    /// Importa las páginas o reabre el proyecto. Devuelve `None` si alguna
    /// página no se pudo importar, tras explicarlo: el capítulo no se procesa
    /// ni se exporta incompleto (§6.3).
    fn open(
        &self,
        session: &mut Session<'_>,
        progress: &mut Progress,
    ) -> Result<Option<Project>, CommandError> {
        let ImportedProject {
            project,
            outcome,
            failed,
            noticed,
        } = match &self.import {
            Some(import) => {
                let Session {
                    orchestrator,
                    cancel,
                    err,
                    ..
                } = &mut *session;
                orchestrator.import_project(import, cancel, || {
                    let _ = writeln!(
                        err,
                        "Aviso: se reutiliza la serie que ya existía junto al proyecto con su \
                         mismo nombre. Para usar otra, indícala con --series al crear el proyecto."
                    );
                })?
            }
            None => ImportedProject {
                project: resume_project(&self.project)?,
                outcome: ImportOutcome::Resumed,
                failed: Vec::new(),
                noticed: Vec::new(),
            },
        };
        // Ya se avisó al importarlas; `inspect` lo sigue mostrando.
        if outcome != ImportOutcome::Resumed {
            warn_notices(session, &noticed);
        }
        let pages = progress.pages.insert(project.import_slots()?).len();
        let total = count(pages, "página", "páginas");
        if failed.is_empty() {
            session.inform(format_args!(
                "{} {total}.",
                match outcome {
                    ImportOutcome::Created => "Proyecto creado con",
                    ImportOutcome::Completed => "Importación completada con",
                    ImportOutcome::Resumed => "Proyecto reanudado con",
                }
            ));
            return Ok(Some(project));
        }
        session.inform(format_args!(
            "{} {} de {total}.",
            match outcome {
                ImportOutcome::Created => "Proyecto creado con",
                _ => "El proyecto tiene",
            },
            pages - failed.len()
        ));
        show_failed_pages(session, &failed);
        Ok(None)
    }
}

/// Lo que se añade a la causa, que ya dice si hay que ejecutar `init-models`.
const fn model_advice(kind: Option<ModelFailureKind>) -> &'static str {
    match kind {
        Some(ModelFailureKind::NotInstalled | ModelFailureKind::Damaged) => {
            " Hazlo en la carpeta de Musubi, no en la del capítulo, y repite la orden desde ahí: \
             seguirá donde se quedó."
        }
        Some(ModelFailureKind::NotLocal) => {
            " Copia Musubi y su carpeta models a un disco de este equipo y repite la orden desde \
             ahí: seguirá donde se quedó."
        }
        Some(ModelFailureKind::UnsupportedPlatform) => "",
        Some(ModelFailureKind::UnsupportedLanguage) => " Lo demás quedó guardado.",
        Some(ModelFailureKind::Other) | None => {
            " Lo demás quedó guardado. Cuando lo resuelvas, repite la orden: seguirá donde se quedó."
        }
    }
}

/// Páginas que una etapa no admite por su tamaño. Repetir la orden no lo
/// resuelve.
fn show_too_large(
    session: &mut Session<'_>,
    failed: &[(StageKind, PageId)],
    slots: Option<&[ImportSlot]>,
) {
    session.warn(format_args!("Error: páginas demasiado grandes:"));
    for (stage, page) in failed {
        let slot = slots
            .unwrap_or_default()
            .iter()
            .find(|slot| slot.page_id == *page);
        let number = slot.map_or(String::new(), |slot| format!(" {}", slot.number));
        session.warn(format_args!(
            "  página{number}: supera el tamaño que admite la etapa {}",
            stage_name(*stage)
        ));
    }
    session.warn(format_args!(
        "Repetir la orden no lo resuelve. Para procesarlas, crea otro proyecto con esas páginas \
         reducidas o divididas en varias. Lo demás quedó guardado."
    ));
}

/// Un aviso por cada clase de cambio, con sus páginas.
fn warn_notices(session: &mut Session<'_>, noticed: &[NoticedPage]) {
    /// Lo que se añade a cada página, si el aviso le afecta.
    type Detail = fn(&PageNotices) -> Option<String>;
    let kinds: [(&str, Detail); 3] = [
        (
            "páginas con un perfil de color dañado, importadas como sRGB. Comprueba sus colores",
            |notices| notices.damaged_profile.then(String::new),
        ),
        (
            "páginas muy grandes, importadas con menos resolución para que quepan en el límite de \
             cada página",
            |notices| notices.reduced_dpi.map(|dpi| format!(", a {dpi} DPI")),
        ),
        (
            "páginas con anotaciones o campos de formulario, que no se importan",
            |notices| notices.annotations.then(String::new),
        ),
    ];
    for (warning, detail) in kinds {
        let mut pages = noticed
            .iter()
            .filter_map(|noticed| Some((&noticed.page, detail(&noticed.notices)?)))
            .peekable();
        if pages.peek().is_some() {
            session.warn(format_args!("Aviso: {warning}:"));
        }
        for (page, detail) in pages {
            session.warn(format_args!("  {}{detail}", input_page(page)));
        }
    }
}

fn show_failed_pages(session: &mut Session<'_>, failed: &[FailedPage]) {
    let one = failed.len() == 1;
    session.warn(format_args!(
        "Error: {} no se {} importar:",
        count(failed.len(), "página", "páginas"),
        if one { "pudo" } else { "pudieron" }
    ));
    for FailedPage { page, failure } in failed {
        let advice = if page.in_pdf {
            pdf_page_advice(*failure)
        } else {
            page_failure(*failure).1
        };
        session.warn(format_args!(
            "  {}: {}. {advice}",
            input_page(page),
            page.reason(*failure)
        ));
    }
    let retry = match (failed.iter().any(|failed| failed.page.in_pdf), one) {
        (true, true) => {
            "Repite la orden con una copia del PDF que tenga esa página bien y las demás iguales."
        }
        (true, false) => {
            "Repite la orden con una copia del PDF que tenga esas páginas bien y las demás iguales."
        }
        (false, true) => {
            "Corrige o sustituye ese archivo en la carpeta, sin cambiar los otros, y repite la \
             orden."
        }
        (false, false) => {
            "Corrige o sustituye esos archivos en la carpeta, sin cambiar los otros, y repite la \
             orden."
        }
    };
    session.warn(format_args!(
        "Lo demás quedó guardado y no se ejecutó ninguna etapa. {retry}"
    ));
}

/// La carpeta no es un enlace, que podría llevar a la base o a los recursos, o
/// todavía no existe.
fn is_real_folder(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(found) => found.is_dir(),
        Err(error) => error.kind() == ErrorKind::NotFound,
    }
}

/// Un archivo que se va a guardar no puede estar dentro de un proyecto, salvo en su
/// carpeta `exports`.
pub(crate) fn check_outside_project(
    option: &'static str,
    path: &Path,
    project: &Path,
    session: &Session<'_>,
) -> Result<(), CommandError> {
    let locations = &session.locations;
    let exports = project.join("exports");
    let exported = is_real_folder(&exports) && locations.contains(&exports, path);
    if !exported && locations.contains(project, path) {
        return Err(CommandError::InternalFile { option });
    }
    Ok(())
}

/// El informe es un archivo nuevo, o uno que se puede sustituir, en una carpeta que
/// existe.
pub(crate) fn check_report_file(report: &Path) -> Result<(), CommandError> {
    if report.file_name().is_none() || report.is_dir() {
        return Err(CommandError::ReportPath);
    }
    if report
        .parent()
        .is_some_and(|folder| !folder.as_os_str().is_empty() && !folder.is_dir())
    {
        return Err(CommandError::ReportFolder);
    }
    check_replaced("report", report)
}

/// Un archivo que ya existe no se sustituye si es una base de SQLite, un PDF que
/// no es un borrador o una imagen: podría ser la serie, que al reanudar no se
/// conoce, o el original, escrito de otra forma que [`Locations`] no reconoce.
/// Si no se puede leer, tampoco: es mejor avisar ahora que perderlo o fallar al
/// guardar, con todo ya procesado.
///
/// [`Locations`]: crate::Locations
fn check_replaced(option: &'static str, path: &Path) -> Result<(), CommandError> {
    match recognise(path) {
        Ok(Existing::Other) => Ok(()),
        Ok(Existing::Database) => Err(CommandError::DatabaseFile { option }),
        Ok(Existing::Original) => Err(CommandError::OriginalFile { option }),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(_) => Err(CommandError::UnreadableFile { option }),
    }
}

enum Existing {
    Database,
    /// Se podría importar y no lo guardó Musubi.
    Original,
    Other,
}

fn recognise(path: &Path) -> io::Result<Existing> {
    // Abrir otra cosa que un archivo podría esperar sin fin.
    if !fs::metadata(path)?.is_file() {
        return Err(ErrorKind::InvalidInput.into());
    }
    let mut file = File::open(path)?;
    let mut start = Vec::new();
    (&mut file).take(START_BYTES).read_to_end(&mut start)?;
    if start.starts_with(SQLITE_SIGNATURE) {
        return Ok(Existing::Database);
    }
    let is_image = IMAGE_SIGNATURES
        .iter()
        .any(|signature| start.starts_with(signature));
    if is_image || (contains(&start, PDF_SIGNATURE) && !is_draft(&mut file)?) {
        Ok(Existing::Original)
    } else {
        Ok(Existing::Other)
    }
}

fn is_draft(file: &mut File) -> io::Result<bool> {
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(DRAFT_END_BYTES)))?;
    let mut end = Vec::new();
    file.read_to_end(&mut end)?;
    Ok(contains(&end, DRAFT_TITLE))
}

fn contains(data: &[u8], text: &[u8]) -> bool {
    data.windows(text.len()).any(|window| window == text)
}

/// Una línea por etapa con sus contadores distintos de cero.
fn show_report(session: &mut Session<'_>, report: &RunReport) {
    for (stage, units) in report::by_stage(report) {
        let counters: Vec<String> = OUTCOMES
            .iter()
            .filter_map(|(outcome, _, (one, many))| {
                let amount = units.iter().filter(|unit| unit.outcome == *outcome).count();
                (amount > 0).then(|| count(amount, one, many))
            })
            .collect();
        session.inform(format_args!(
            "{}: {}",
            stage_name(stage),
            counters.join(", ")
        ));
    }
}

#[cfg(test)]
mod tests {
    use std::path;

    use musubi_pipeline::{CancellationToken, Orchestrator, PipelineConfig};

    use super::*;
    use crate::{Locations, command};

    /// La ruta que se abre es la que se clasificó, aunque la carpeta actual
    /// cambie después.
    #[test]
    fn the_checked_paths_are_the_ones_the_pipeline_receives() {
        let mut session = Session {
            orchestrator: Orchestrator::new(PipelineConfig::default()),
            labels: &|_| Vec::new(),
            cancel: CancellationToken::new(),
            locations: Locations::new(Vec::new(), |_| Err(ErrorKind::NotFound.into())),
            temporary: std::env::temp_dir(),
            out: &mut Vec::new(),
            err: &mut Vec::new(),
        };
        let mut checked = |series: &[&str]| {
            let create = "musubi run --project p.musubi --input paginas --lang ja --target es-419";
            let arguments = create.split(' ').chain(series.iter().copied());
            let matches = command().try_get_matches_from(arguments).unwrap();
            let mut request = Request::read(matches.subcommand().unwrap().1, &session);
            request.check(&mut session).unwrap();
            let import = request.import.unwrap();
            assert_eq!(import.project, request.project);
            (request.project, import.series)
        };
        let project = path::absolute("p.musubi").unwrap();
        // Sin `--series` sigue siendo la que corresponde al proyecto.
        assert_eq!(checked(&[]), (project.clone(), None));
        let series = path::absolute("s.sqlite").unwrap();
        assert_eq!(checked(&["--series", "s.sqlite"]), (project, Some(series)));
    }
}
