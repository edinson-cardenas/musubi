//! Detección desde Desktop: ejecuta en el proyecto abierto las mismas etapas
//! locales que `musubi run` (§6.8).
//!
//! No envía nada a ningún proveedor ni descarga modelos: si faltan, lo explica y la
//! pantalla ofrece instalarlos.
//! Todo aquí bloquea. Abre el proyecto por su cuenta, así que no ocupa el que se
//! está viendo.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use std::{env, io};

use musubi_pipeline::{
    CallbackProgress, CancellationToken, ModelFailure, ModelFailureKind, ModelFolder, Orchestrator,
    PageId, PipelineConfig, PipelineError, ProgressEvent, Project, RunOptions, RunReport,
    StageKind, UnitOutcome, UnitProgress, UnitScope, open_project,
};

use crate::dto::{DetectStage, DetectStep};
use crate::error::CommandError;

/// En una compilación de depuración, carpeta de los modelos. La usan las pruebas
/// de extremo a extremo.
#[cfg(debug_assertions)]
const DEBUG_MODELS: &str = "MUSUBI_DESKTOP_MODELS";
/// Carpeta de los modelos y de su manifiesto.
const MODELS: &str = "models";
/// Tiempo mínimo entre dos avisos de la misma etapa.
const PACE: Duration = Duration::from_millis(50);

/// Lo que hay que contar de una detección. Lo que dio tiempo a hacer está
/// guardado, aunque se cancelara o fallara.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub cancelled: bool,
    /// Hizo algo. Si no, ya estaba todo al día.
    pub changed: bool,
    /// Páginas en las que algo falló, y repetir puede resolverlo.
    pub failed: Vec<u32>,
    /// Páginas que alguna etapa no admite por su tamaño.
    pub too_large: Vec<u32>,
    /// Por qué no terminó o qué no se pudo hacer.
    pub problems: Vec<CommandError>,
}

/// Detecta en el proyecto de `directory` lo que falte o haya quedado atrasado.
pub fn detect(
    directory: &Path,
    cancel: &CancellationToken,
    on_progress: impl Fn(DetectStep) + Send + Sync,
) -> Report {
    // Se crea cada vez: así se suelta la memoria de los modelos al terminar, y
    // los que se instalen después de un fallo se encuentran sin reiniciar.
    let mut orchestrator = Orchestrator::new(PipelineConfig::default());
    match model_folder() {
        Ok(models) => orchestrator.register_local_stages(&models),
        Err(_) => return failed(CommandError::internal()),
    };
    detect_with(&orchestrator, directory, cancel, on_progress)
}

fn detect_with(
    orchestrator: &Orchestrator,
    directory: &Path,
    cancel: &CancellationToken,
    on_progress: impl Fn(DetectStep) + Send + Sync,
) -> Report {
    let run = || {
        let mut project = open_project(directory)?;
        // Limpiar no es detectar, y la pantalla no sabría contarlo (§6.9).
        let until = Some(StageKind::EffectiveClassification);
        let mut options = RunOptions::local_only().between(None, until);
        options.cancel = cancel.clone();
        let counter = Mutex::new(Counter::default());
        let progress = CallbackProgress(|event: ProgressEvent| {
            let mut counter = counter.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(step) = counter.count(&event, Instant::now()) {
                on_progress(step);
            }
        });
        let report = orchestrator.run_blocking(&mut project, &options, Some(&progress))?;
        Ok(explain(orchestrator, &project, &report))
    };
    run().unwrap_or_else(|error: PipelineError| failed(error.into()))
}

fn failed(problem: CommandError) -> Report {
    Report {
        problems: vec![problem],
        ..Report::default()
    }
}

/// Carpeta `models` de Musubi. El programa solo abre los modelos y la biblioteca
/// con la huella que lleva fijada, pero eso no protege de quien pueda cambiar la
/// carpeta mientras se abren: solo se busca donde está Musubi, nunca más arriba.
pub fn model_folder() -> io::Result<ModelFolder> {
    #[cfg(debug_assertions)]
    if let Some(models) = env::var_os(DEBUG_MODELS) {
        return ModelFolder::new(Path::new(&models));
    }
    ModelFolder::new(&find_models(&env::current_exe()?))
}

/// Junto al ejecutable o, si se compiló en el repositorio, en su raíz, que es la
/// que contiene la carpeta `target` más cercana.
fn find_models(executable: &Path) -> PathBuf {
    let beside = executable.with_file_name(MODELS);
    let in_repository = executable
        .ancestors()
        .find(|folder| folder.file_name().is_some_and(|name| name == "target"))
        .map(|target| target.with_file_name(MODELS));
    let is_installed = |models: &PathBuf| models.join("manifest.toml").is_file();
    if is_installed(&beside) {
        return beside;
    }
    in_repository.filter(is_installed).unwrap_or(beside)
}

fn explain(orchestrator: &Orchestrator, project: &Project, report: &RunReport) -> Report {
    let mut explained = Report {
        cancelled: report.cancelled,
        changed: report.executed > 0,
        ..Report::default()
    };
    let content = match project.load() {
        Ok((content, _)) => content,
        Err(error) => {
            explained.problems.push(error.into());
            return explained;
        }
    };
    let page_number = |scope: &UnitScope| {
        let page = content.pages.iter().find(|page| match scope {
            UnitScope::Page(id) => page.page.id() == *id,
            UnitScope::Region(id) => page.regions.iter().any(|region| region.id() == *id),
            _ => false,
        });
        page.map(|page| page.page.number().get())
    };
    let pages = |too_large: bool| -> Vec<u32> {
        let units = report
            .units
            .iter()
            .filter(|unit| unit.outcome == UnitOutcome::Failed && unit.too_large == too_large);
        let pages: BTreeSet<u32> = units
            .filter_map(|unit| page_number(&unit.key.scope))
            .collect();
        pages.into_iter().collect()
    };
    let without_model: BTreeSet<StageKind> = report
        .units
        .iter()
        .filter(|unit| unit.outcome == UnitOutcome::ModelUnavailable)
        .map(|unit| unit.key.stage)
        .collect();
    let language = content.chapter.source_language;
    for stage in without_model {
        let failure = orchestrator.model_failure(stage, language);
        // No es un fallo: la pantalla ya dice qué idiomas se leen.
        if failure.as_ref().map(ModelFailure::kind) != Some(ModelFailureKind::UnsupportedLanguage) {
            let problem = CommandError::model(stage, failure.as_ref());
            explained.problems.push(problem);
        }
    }
    if report.interrupted {
        explained.problems.push(CommandError::internal());
    } else if !report.cancelled
        && report
            .units
            .iter()
            .any(|unit| unit.outcome == UnitOutcome::Discarded)
    {
        explained.problems.push(CommandError::overtaken());
    }
    explained.failed = pages(false);
    explained.too_large = pages(true);
    explained
}

/// Lleva la cuenta de lo que se muestra: páginas al buscar los globos, y lo que
/// procese cada una de las demás etapas.
#[derive(Default)]
struct Counter {
    pages: BTreeSet<PageId>,
    settled: BTreeSet<PageId>,
    last: Option<(DetectStep, Instant)>,
}

impl Counter {
    /// Lo que hay que contar de `event`, si no se acaba de contar algo parecido.
    /// El final de cada etapa se cuenta siempre.
    fn count(&mut self, event: &ProgressEvent, now: Instant) -> Option<DetectStep> {
        let stage = shown(event.stage)?;
        let mut amounts = [event.completed, event.total];
        if stage == DetectStage::Balloons {
            // Las máscaras de los textos no se saben hasta detectar su página.
            // Contadas aparte, el total no crece mientras avanza.
            if let UnitScope::Page(page) = event.unit.scope {
                self.pages.insert(page);
                if !matches!(event.state, UnitProgress::Planned | UnitProgress::Started) {
                    self.settled.insert(page);
                }
            }
            amounts = [self.settled.len(), self.pages.len()];
        }
        // Se anuncian todas seguidas, antes de empezar: hasta la última, el total
        // no se sabe. Y sin modelo no se está haciendo nada.
        if matches!(
            event.state,
            UnitProgress::Planned | UnitProgress::ModelUnavailable
        ) {
            return None;
        }
        let [settled, total] = amounts.map(|units| u32::try_from(units).unwrap_or(u32::MAX));
        let step = DetectStep {
            stage,
            settled,
            total,
        };
        if let Some((last, at)) = self.last {
            let too_soon = last.stage == stage && settled < total && now - at < PACE;
            if last == step || too_soon {
                return None;
            }
        }
        self.last = Some((step, now));
        Some(step)
    }
}

/// `None` si la etapa es instantánea o no hace nada todavía.
const fn shown(stage: StageKind) -> Option<DetectStage> {
    match stage {
        StageKind::Detect => Some(DetectStage::Balloons),
        StageKind::BubbleSeg => Some(DetectStage::Outlines),
        StageKind::PanelsOrder => Some(DetectStage::Panels),
        StageKind::Classify => Some(DetectStage::Kinds),
        StageKind::Ocr => Some(DetectStage::Texts),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
