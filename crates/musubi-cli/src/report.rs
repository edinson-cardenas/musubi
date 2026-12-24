//! Informe JSON de una ejecución (§6.8). No contiene rutas, nombres de
//! archivo, identificadores ni contenido editorial.
//!
//! `null` significa que no hay datos: el proyecto no se abrió, no se ejecutó
//! ninguna etapa o un error del almacén detuvo la ejecución sin sus contadores.
//! Cero significa que se contó y no había.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use musubi_pipeline::{RunReport, StageKind, UnitReport, stage_name};
use serde::Serialize;
use tempfile::NamedTempFile;

use crate::error::{CommandError, Exit};
use crate::labels::OUTCOMES;

const FORMAT_VERSION: u32 = 1;

/// Identifica el temporal que puede dejar un corte junto al informe.
const TEMPORARY_PREFIX: &str = ".musubi-report-";

/// Lo que se sabe de una ejecución, haya terminado o no.
#[derive(Default)]
pub(crate) struct Progress {
    pub(crate) pages: Option<usize>,
    pub(crate) report: Option<RunReport>,
    pub(crate) draft: bool,
}

#[derive(Serialize)]
struct Report {
    format_version: u32,
    result: &'static str,
    pages: Option<usize>,
    /// Se guardó un PDF borrador.
    draft: bool,
    units: Option<Units>,
    stages: Option<Vec<Stage>>,
    unavailable_stages: Vec<&'static str>,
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
    match exit {
        Exit::Success => "completed",
        Exit::Cancelled => "cancelled",
        _ if !finished => "error",
        _ if progress
            .report
            .as_ref()
            .is_some_and(|report| report.interrupted) =>
        {
            "interrupted"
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
        pages: progress.pages,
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
    write(path, &report).map_err(|error| CommandError::SaveReport { kind: error.kind() })
}

fn write(path: &Path, report: &Report) -> std::io::Result<()> {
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
fn write_temporary(folder: &Path, report: &Report) -> std::io::Result<NamedTempFile> {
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
