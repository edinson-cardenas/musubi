//! `musubi run`: crea o reanuda un proyecto, lo procesa y, si se pide, exporta
//! un borrador y un informe (§6.8).

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};

use clap::ArgMatches;
use musubi_pipeline::{
    FailedPage, ImportOutcome, ImportRequest, ImportedProject, InputPage, OptionsError,
    PipelineError, Project, RunOptions, RunReport, SourceLanguage, StageKind, TargetLanguage,
    check_draft_output, default_series_path, draft_output_path, export_draft, resume_project,
    stage_name,
};

use crate::Session;
use crate::error::{CommandError, Exit};
use crate::labels::{OUTCOMES, count, input_page, page_failure};
use crate::location::{Location, is_device};
use crate::report::{self, Progress};

/// Primeros bytes de cualquier base de SQLite 3.
const SQLITE_SIGNATURE: &[u8; 16] = b"SQLite format 3\0";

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
            if path.is_some_and(is_device) {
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
            if report.is_dir() {
                return Err(CommandError::ReportPath);
            }
            if report
                .parent()
                .is_some_and(|folder| !folder.as_os_str().is_empty() && !folder.is_dir())
            {
                return Err(CommandError::ReportFolder);
            }
            check_replaced("report", report)?;
        }
        Ok(())
    }

    /// Un archivo que se va a guardar no puede sustituir la base ni los
    /// recursos del proyecto, salvo en `exports`, ni la serie, ni una página de
    /// la entrada. `exports` solo exime de estar dentro del proyecto.
    fn check_destination(
        &self,
        option: &'static str,
        path: &Path,
        series: &Path,
        session: &Session<'_>,
    ) -> Result<(), CommandError> {
        let locations = &session.locations;
        let exports = self.project.join("exports");
        let exported = is_real_folder(&exports) && locations.contains(&exports, path);
        // SQLite guarda parte de la serie en estos archivos mientras se usa.
        let mut series_files = ["", "-wal", "-shm", "-journal"].into_iter().map(|suffix| {
            let mut file = series.as_os_str().to_owned();
            file.push(suffix);
            PathBuf::from(file)
        });
        if (!exported && locations.contains(&self.project, path))
            || series_files.any(|file| locations.contains(&file, path))
        {
            return Err(CommandError::InternalFile { option });
        }
        if let Some(import) = &self.import
            && locations.contains(&import.input, path)
        {
            return Err(CommandError::InsideInput { option });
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
        let (cancelled, interrupted, failed) =
            (report.cancelled, report.interrupted, report.failed > 0);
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
        if failed {
            session.warn(format_args!(
                "Algunas unidades fallaron; el resto quedó guardado. Repite la orden para \
                 reintentarlas y usa inspect para ver a qué páginas afectan."
            ));
            return Ok(Exit::Failure);
        }
        Ok(Exit::Success)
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
            reused_default_series,
            failed,
            damaged_profiles,
        } = match &self.import {
            Some(import) => session
                .orchestrator
                .import_project(import, &session.cancel)?,
            None => ImportedProject {
                project: resume_project(&self.project)?,
                outcome: ImportOutcome::Resumed,
                reused_default_series: false,
                failed: Vec::new(),
                damaged_profiles: Vec::new(),
            },
        };
        if reused_default_series {
            session.warn(format_args!(
                "Aviso: se reutiliza la serie que ya existía junto al proyecto con su mismo \
                 nombre. Para usar otra, indícala con --series al crear el proyecto."
            ));
        }
        // Ya se avisó al importarlas; `inspect` lo sigue mostrando.
        if outcome != ImportOutcome::Resumed {
            warn_damaged_profiles(session, &damaged_profiles);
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

fn warn_damaged_profiles(session: &mut Session<'_>, pages: &[InputPage]) {
    if pages.is_empty() {
        return;
    }
    session.warn(format_args!(
        "Aviso: páginas con un perfil de color dañado, importadas como sRGB. Comprueba sus \
         colores:"
    ));
    for page in pages {
        session.warn(format_args!("  {}", input_page(page)));
    }
}

fn show_failed_pages(session: &mut Session<'_>, failed: &[FailedPage]) {
    session.warn(format_args!(
        "Error: {} no se {} importar:",
        count(failed.len(), "página", "páginas"),
        if failed.len() == 1 {
            "pudo"
        } else {
            "pudieron"
        }
    ));
    for FailedPage { page, failure } in failed {
        let (_, advice) = page_failure(*failure);
        session.warn(format_args!("  {}: {failure}. {advice}", input_page(page)));
    }
    session.warn(format_args!(
        "Lo demás quedó guardado y no se ejecutó ninguna etapa. Corrige o sustituye {} en la \
         carpeta, sin cambiar los otros, y repite la orden.",
        if failed.len() == 1 {
            "ese archivo"
        } else {
            "esos archivos"
        }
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

/// Un archivo que ya existe no se sustituye si es una base de SQLite: podría
/// ser la serie, que al reanudar no se conoce. Si no se puede leer, tampoco:
/// es mejor avisar ahora que perderla o fallar al guardar, con todo ya
/// procesado.
fn check_replaced(option: &'static str, path: &Path) -> Result<(), CommandError> {
    match first_bytes(path) {
        Ok(start) if start == SQLITE_SIGNATURE => Err(CommandError::DatabaseFile { option }),
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(CommandError::UnreadableFile { option })
        }
        _ => Ok(()),
    }
}

/// Lee como mucho lo que ocupa la firma.
fn first_bytes(path: &Path) -> io::Result<Vec<u8>> {
    // Abrir otra cosa que un archivo podría esperar sin fin.
    if !fs::metadata(path)?.is_file() {
        return Err(ErrorKind::InvalidInput.into());
    }
    let mut start = Vec::with_capacity(SQLITE_SIGNATURE.len());
    File::open(path)?
        .take(SQLITE_SIGNATURE.len() as u64)
        .read_to_end(&mut start)?;
    Ok(start)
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
