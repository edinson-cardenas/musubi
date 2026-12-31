//! Cancelaciones y errores de Musubi en puntos exactos de una importación o de una
//! lectura (§5, §6.3).
//!
//! Los tramos de traza señalan esos puntos. El suscriptor es de todo el
//! proceso, porque también cuentan los hilos que leen las páginas, así que las
//! pruebas de este binario se ejecutan de una en una.

mod support;

use std::fs;
use std::sync::{MutexGuard, OnceLock, PoisonError};

use musubi_domain::stages::vision::{OcrEngine, OcrInput, OcrOutput, VisionError};
use musubi_pipeline::{EditorialCommand, ImportState, OcrStage, open_project};
use support::*;

/// Recibe el nombre de cada tramo y si empieza o termina.
type Hook = Arc<dyn Fn(&str, bool) + Send + Sync>;

static HOOK: Mutex<Option<Hook>> = Mutex::new(None);
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Nombre de cada tramo, por su identificador.
struct Spans(Mutex<Vec<&'static str>>);

fn call(name: &str, starts: bool) {
    // Sin el bloqueo: la acción puede entrar en pánico.
    let hook = HOOK.lock().unwrap().clone();
    if let Some(hook) = hook {
        hook(name, starts);
    }
}

impl tracing::Subscriber for Spans {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.is_span()
    }

    fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        let name = span.metadata().name();
        call(name, true);
        let mut names = self.0.lock().unwrap();
        names.push(name);
        tracing::span::Id::from_u64(names.len() as u64)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, _: &tracing::Event<'_>) {}

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, id: &tracing::span::Id) {
        let name = self.0.lock().unwrap()[id.into_u64() as usize - 1];
        call(name, false);
    }
}

/// Turno de una prueba, que puede actuar en cada tramo.
struct Hooks {
    _turn: MutexGuard<'static, ()>,
}

impl Hooks {
    fn turn() -> Self {
        static SUBSCRIBER: OnceLock<()> = OnceLock::new();
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        SUBSCRIBER.get_or_init(|| {
            tracing::subscriber::set_global_default(Spans(Mutex::default())).unwrap();
        });
        Self { _turn: turn }
    }

    fn set(&self, hook: impl Fn(&str, bool) + Send + Sync + 'static) {
        *HOOK.lock().unwrap() = Some(Arc::new(hook));
    }

    fn clear(&self) {
        *HOOK.lock().unwrap() = None;
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Carpeta con tres páginas.
fn request(folder: &Path) -> ImportRequest {
    let input = folder.join("entrada");
    fs::create_dir(&input).unwrap();
    for number in 1..=3 {
        fs::write(input.join(format!("{number}.png")), png(40, 60, number)).unwrap();
    }
    ImportRequest {
        project: folder.join("cap01.musubi"),
        input,
        series: None,
        source_language: SourceLanguage::Japanese,
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    }
}

/// Importa las páginas de una en una.
fn import(
    request: &ImportRequest,
    cancel: &CancellationToken,
) -> Result<musubi_pipeline::ImportedProject, PipelineError> {
    let limits = ConcurrencyLimits::new(1, 1).unwrap();
    Orchestrator::new(PipelineConfig::new(limits)).import_project(request, cancel, || {})
}

fn confirmed(request: &ImportRequest) -> Vec<bool> {
    let slots = open_project(&request.project)
        .unwrap()
        .import_slots()
        .unwrap();
    assert!(
        slots
            .iter()
            .all(|slot| !matches!(slot.state, ImportState::Failed(_)))
    );
    slots.iter().map(|slot| slot.state.is_confirmed()).collect()
}

#[test]
fn cancelling_right_after_the_last_page_is_confirmed_is_still_a_cancellation() {
    let hooks = Hooks::turn();
    let folder = tempfile::tempdir().unwrap();
    let request = request(folder.path());
    let cancel = CancellationToken::new();
    hooks.set({
        let (cancel, saved) = (cancel.clone(), AtomicUsize::new(0));
        move |span, starts| {
            if span == "pipeline.import.page"
                && !starts
                && saved.fetch_add(1, Ordering::SeqCst) == 2
            {
                cancel.cancel();
            }
        }
    });
    let stopped = import(&request, &cancel);
    assert!(matches!(stopped, Err(PipelineError::Cancelled)));
    hooks.clear();
    assert_eq!(confirmed(&request), [true; 3]);
    let resumed = import(&request, &CancellationToken::new()).unwrap();
    assert_eq!(resumed.outcome, ImportOutcome::Resumed);
}

#[test]
fn cancelling_while_the_confirmed_pages_are_compared_stops_there() {
    let hooks = Hooks::turn();
    let folder = tempfile::tempdir().unwrap();
    let request = request(folder.path());
    let cancel = CancellationToken::new();
    drop(import(&request, &cancel).unwrap());
    // Después de la última comprobación previa a la comparación.
    hooks.set({
        let cancel = cancel.clone();
        move |span, starts| {
            if span == "pipeline.import.pages" && starts {
                cancel.cancel();
            }
        }
    });
    // Aunque la primera sea otra: no se llegó a leer.
    fs::write(request.input.join("1.png"), png(40, 60, 99)).unwrap();
    let stopped = import(&request, &cancel);
    assert!(matches!(stopped, Err(PipelineError::Cancelled)));
    hooks.clear();
    let changed = import(&request, &CancellationToken::new());
    assert!(matches!(changed, Err(PipelineError::Mismatch(_))));
}

/// Un pánico que no es de la decodificación no se atribuye al archivo.
#[test]
fn a_panic_outside_the_decoder_stops_the_import_without_blaming_the_page() {
    let hooks = Hooks::turn();
    let folder = tempfile::tempdir().unwrap();
    let request = request(folder.path());
    hooks.set({
        let loaded = AtomicUsize::new(0);
        move |span, starts| {
            let second = || loaded.fetch_add(1, Ordering::SeqCst) == 1;
            assert!(
                span != "pipeline.import.load" || !starts || !second(),
                "pánico de prueba"
            );
        }
    });
    let stopped = import(&request, &CancellationToken::new());
    assert!(matches!(stopped, Err(PipelineError::BackgroundTask)));
    hooks.clear();
    assert_eq!(confirmed(&request), [true, false, false]);
    let completed = import(&request, &CancellationToken::new()).unwrap();
    assert!(completed.failed.is_empty());
    assert_eq!(confirmed(&request), [true; 3]);
}

/// Cancelar mientras se decodifica la página no llega a llamar al lector.
#[test]
fn cancelling_while_the_image_is_decoded_reads_nothing() {
    struct Reader(AtomicUsize);
    impl OcrEngine for Reader {
        fn recognize(&self, _: &OcrInput<'_>) -> Result<OcrOutput, VisionError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(OcrOutput {
                text: EditorialText::new("leído"),
                confidence: None,
                raw_text: None,
            })
        }
    }

    let hooks = Hooks::turn();
    let folder = tempfile::tempdir().unwrap();
    let request = request(folder.path());
    let mut project = import(&request, &CancellationToken::new()).unwrap().project;
    let reader = Arc::new(Reader(AtomicUsize::new(0)));
    let engine: Arc<dyn OcrEngine> = reader.clone();
    let mut orchestrator =
        Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()));
    orchestrator.register(OcrStage::new([(SourceLanguage::Japanese, engine)]));
    let region = EditorialCommand::CreateRegion {
        page: project.load().unwrap().0.pages[0].page.id(),
        geometry: RegionGeometry::from_bbox(rect(5.0, 5.0, 20.0, 20.0)),
        kind: RegionKind::DialogueBubble,
    };
    let seen = project.revisions().unwrap();
    orchestrator.edit(&mut project, &region, &seen).unwrap();

    let options = RunOptions::default();
    let decoded = Arc::new(AtomicUsize::new(0));
    hooks.set({
        let (cancel, decoded) = (options.cancellation(), decoded.clone());
        move |span, starts| {
            if span == "pipeline.page_image" && !starts {
                decoded.fetch_add(1, Ordering::SeqCst);
                cancel.cancel();
            }
        }
    });
    let report = orchestrator
        .run_blocking(&mut project, &options, None)
        .unwrap();
    hooks.clear();
    assert!(report.cancelled);
    assert_eq!((report.executed, report.failed), (0, 0));
    assert_eq!(decoded.load(Ordering::SeqCst), 1);
    assert_eq!(reader.0.load(Ordering::SeqCst), 0);

    let report = orchestrator
        .run_blocking(&mut project, &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.executed, 1);
    assert_eq!(reader.0.load(Ordering::SeqCst), 1);
}
