//! Informe JSON de una ejecución (§6.8). No contiene rutas, nombres de
//! archivo, identificadores ni contenido editorial.
//!
//! `null` significa que no hay datos: la importación no terminó o el proyecto
//! no se abrió, no se ejecutó ninguna etapa o un error del almacén detuvo la
//! ejecución sin sus contadores. Cero significa que se contó y no había.

use std::collections::BTreeMap;
use std::io::Write;
use std::num::NonZeroU32;
use std::path::Path;

use musubi_pipeline::{
    ImportSlot, ImportState, PageNotices, RunReport, StageKind, UnitReport, stage_name,
};
use serde::Serialize;
use tempfile::NamedTempFile;

use crate::error::{CommandError, Exit};
use crate::labels::{OUTCOMES, page_failure};

const FORMAT_VERSION: u32 = 1;

/// Identifica el temporal que puede dejar un corte junto al informe.
const TEMPORARY_PREFIX: &str = ".musubi-report-";

/// Lo que se sabe de una ejecución, haya terminado o no.
#[derive(Default)]
pub(crate) struct Progress {
    /// Páginas de la entrada, importadas o no.
    pub(crate) pages: Option<Vec<ImportSlot>>,
    pub(crate) report: Option<RunReport>,
    pub(crate) draft: bool,
}

#[derive(Serialize)]
struct Report {
    format_version: u32,
    result: &'static str,
    pages: Option<usize>,
    /// Etapa `ingest` de cada página, también de las que no se importaron.
    ingest: Option<Vec<Import>>,
    /// Se guardó un PDF borrador.
    draft: bool,
    units: Option<Units>,
    stages: Option<Vec<Stage>>,
    unavailable_stages: Vec<&'static str>,
}

#[derive(Serialize)]
struct Import {
    page: u32,
    state: &'static str,
    /// Por qué no se importó.
    failure: Option<&'static str>,
    /// Su perfil de color no se pudo usar y se trató como sRGB.
    damaged_profile: bool,
    /// Resolución a la que se importó, si hubo que reducirla para que cupiera.
    reduced_dpi: Option<NonZeroU32>,
    /// Tenía anotaciones o campos de formulario, que no se importan.
    annotations: bool,
}

impl From<&ImportSlot> for Import {
    fn from(slot: &ImportSlot) -> Self {
        let none = PageNotices::default();
        let (state, failure, notices) = match slot.state {
            ImportState::Pending => ("pending", None, none),
            ImportState::Failed(failure) => ("failed", Some(page_failure(failure).0), none),
            ImportState::Confirmed { notices, .. } => ("imported", None, notices),
        };
        Self {
            page: slot.number.get(),
            state,
            failure,
            damaged_profile: notices.damaged_profile,
            reduced_dpi: notices.reduced_dpi,
            annotations: notices.annotations,
        }
    }
}

#[derive(Serialize)]
struct Units {
    total: usize,
    #[serde(flatten)]
    outcomes: BTreeMap<&'static str, usize>,
}

#[derive(Serialize)]
struct Stage {
    stage: &'static str,
    units: Units,
}

impl Units {
    /// Todos los contadores, también los que están a cero.
    fn new<'a>(units: impl Iterator<Item = &'a UnitReport> + Clone) -> Self {
        Self {
            total: units.clone().count(),
            outcomes: OUTCOMES
                .iter()
                .map(|(outcome, key, _)| {
                    let count = units.clone().filter(|unit| unit.outcome == *outcome);
                    (*key, count.count())
                })
                .collect(),
        }
    }
}

/// Unidades de un informe agrupadas por etapa, en su orden.
pub(crate) fn by_stage(report: &RunReport) -> BTreeMap<StageKind, Vec<&UnitReport>> {
    let mut stages: BTreeMap<StageKind, Vec<&UnitReport>> = BTreeMap::new();
    for unit in &report.units {
        stages.entry(unit.key.stage).or_default().push(unit);
    }
    stages
}

fn result(exit: Exit, progress: &Progress, finished: bool) -> &'static str {
    let run = |test: fn(&RunReport) -> bool| progress.report.as_ref().is_some_and(test);
    match exit {
        Exit::Success => "completed",
        Exit::Cancelled => "cancelled",
        _ if !finished => "error",
        _ if run(|report| report.interrupted) => "interrupted",
        _ if run(|report| report.failed == 0 && report.model_unavailable > 0) => {
            "model_unavailable"
        }
        _ => "failed_units",
    }
}

/// Guarda el informe en un temporal y lo publica completo. `finished` es
/// `false` si la ejecución terminó con un error.
pub(crate) fn save(
    path: &Path,
    exit: Exit,
    finished: bool,
    progress: &Progress,
    unavailable: &[StageKind],
) -> Result<(), CommandError> {
    let report = Report {
        format_version: FORMAT_VERSION,
        result: result(exit, progress, finished),
        pages: progress.pages.as_ref().map(Vec::len),
        ingest: progress
            .pages
            .as_ref()
            .map(|pages| pages.iter().map(Import::from).collect()),
        draft: progress.draft,
        units: progress
            .report
            .as_ref()
            .map(|run| Units::new(run.units.iter())),
        stages: progress.report.as_ref().map(|run| {
            by_stage(run)
                .into_iter()
                .map(|(stage, units)| Stage {
                    stage: stage_name(stage),
                    units: Units::new(units.into_iter()),
                })
                .collect()
        }),
        unavailable_stages: unavailable.iter().copied().map(stage_name).collect(),
    };
    write_json(path, &report).map_err(|error| CommandError::SaveReport { kind: error.kind() })
}

/// Guarda un informe entero o no lo guarda.
pub(crate) fn write_json(path: &Path, report: &impl Serialize) -> std::io::Result<()> {
    let folder = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    write_temporary(folder, report)?
        .persist(path)
        .map_err(|error| error.error)?;
    Ok(())
}

/// Escribe el informe completo junto a su destino.
fn write_temporary(folder: &Path, report: &impl Serialize) -> std::io::Result<NamedTempFile> {
    let mut temporary = tempfile::Builder::new()
        .prefix(TEMPORARY_PREFIX)
        .tempfile_in(folder)?;
    serde_json::to_writer_pretty(&mut temporary, report)?;
    writeln!(temporary)?;
    temporary.as_file().sync_all()?;
    Ok(temporary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_temporary_report_can_be_recognised() {
        let folder = tempfile::tempdir().unwrap();
        let report = Report {
            format_version: FORMAT_VERSION,
            result: "error",
            pages: None,
            ingest: None,
            draft: false,
            units: None,
            stages: None,
            unavailable_stages: Vec::new(),
        };
        let temporary = write_temporary(folder.path(), &report).unwrap();
        let name = temporary.path().file_name().unwrap().to_str().unwrap();
        // `.gitignore` y la documentación usan este prefijo.
        assert!(name.starts_with(".musubi-report-"), "{name}");
        assert_eq!(temporary.path().parent(), Some(folder.path()));
    }
}
