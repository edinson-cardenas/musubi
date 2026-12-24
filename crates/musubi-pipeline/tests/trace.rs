//! Contenido de las trazas de una ejecución (§8).
//!
//! Este binario tiene una sola prueba a propósito: `tracing` recuerda para
//! todo el proceso si un punto de traza interesa a alguien, y otra prueba sin
//! suscriptor podría desactivarlo mientras esta captura.

mod support;

use support::*;

/// Suscriptor que guarda los campos de cada evento y tramo.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<String>>);

impl tracing::field::Visit for Capture {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0
            .lock()
            .unwrap()
            .push_str(&format!("{field}={value:?} "));
    }
}

impl tracing::Subscriber for Capture {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        span.record(&mut self.clone());
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, values: &tracing::span::Record<'_>) {
        values.record(&mut self.clone());
    }

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        event.record(&mut self.clone());
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

#[test]
fn a_failure_leaves_its_cause_in_the_trace_without_content() {
    let mut fx = fixture();
    let r2 = fx.region_ids[1];
    let failing = TestDriver::new(StageKind::ResolveNotes, move |_| {
        Ok(Box::new(ProposeAndFailOutcome {
            region_id: r2,
            text: "texto secreto".to_owned(),
        }))
    });
    let classify = TestDriver::new(StageKind::Classify, |_| {
        Err(StageError::Adapter(AdapterFailure::Unavailable))
    });
    let capture = Capture::default();
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(failing);
    orchestrator.register_shared(classify);
    let report = tracing::subscriber::with_default(capture.clone(), || {
        orchestrator
            .run_blocking(fx.project_mut(), &RunOptions::default(), None)
            .unwrap()
    });
    assert_eq!(report.failed, 3);
    // La importación, el resumen y el borrador identifican el capítulo y la
    // página.
    let folder = tempfile::Builder::new()
        .prefix("carpeta-secreta-")
        .tempdir()
        .unwrap();
    std::fs::write(folder.path().join("Secreto-1.png"), png(40, 60, 10)).unwrap();
    let request = ImportRequest {
        project: folder.path().join("Secreto.musubi"),
        input: folder.path().to_owned(),
        series: None,
        source_language: SourceLanguage::Japanese,
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    };
    let before = capture.0.lock().unwrap().len();
    let content = tracing::subscriber::with_default(capture.clone(), || {
        let cancel = CancellationToken::new();
        let project = import_project(&request, &cancel).unwrap().project;
        orchestrator
            .summary(&project, musubi_store::CheckDepth::Full)
            .unwrap();
        let output = folder.path().join("Secreto.pdf");
        musubi_pipeline::export_draft(&project, &output, &cancel, |_| Vec::new()).unwrap();
        project.load().unwrap().0
    });
    let trace = capture.0.lock().unwrap()[before..].to_owned();
    let chapter = format!("chapter={}", content.chapter.id);
    assert_eq!(trace.matches(&chapter).count(), 3, "{trace}");
    let page = format!("page={}", content.pages[0].page.id());
    assert_eq!(trace.matches(&page).count(), 2, "{trace}");

    let trace = capture.0.lock().unwrap().clone();
    assert!(trace.contains("Unavailable"), "{trace}");
    assert!(trace.contains("no existe fallo de prueba"), "{trace}");
    for private in [
        "secret",
        "Secret",
        "humano",
        "traducción",
        "texto fuente",
        "Serie_cap01",
    ] {
        assert!(!trace.contains(private), "{private}: {trace}");
    }
}
