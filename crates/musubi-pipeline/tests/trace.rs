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
    // Para todo el proceso: también cuentan los hilos que leen las páginas.
    tracing::subscriber::set_global_default(capture.clone()).unwrap();
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.failed, 3);
    // Una página que no se puede leer: sus bytes no son un PNG.
    let mut unreadable = fixture();
    let mut detection = Orchestrator::new(PipelineConfig::default());
    detection.register_shared(TestDriver::new(StageKind::Detect, |input| {
        match input.unit.scope {
            UnitScope::Page(page) => input.page_image(page).and_then(|_| noop()),
            _ => noop(),
        }
    }));
    let report = detection
        .run_blocking(unreadable.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!((report.failed, report.blocked), (2, 2));
    // La importación, el resumen y el borrador identifican el capítulo y la
    // página.
    let folder = tempfile::Builder::new()
        .prefix("carpeta-secreta-")
        .tempdir()
        .unwrap();
    let damaged = folder.path().join("Secreto-1.png");
    std::fs::write(&damaged, "roto secreto").unwrap();
    let request = ImportRequest {
        project: folder.path().join("Secreto.musubi"),
        input: folder.path().to_owned(),
        series: None,
        source_language: SourceLanguage::Japanese,
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    };
    let before = capture.0.lock().unwrap().len();
    let cancel = CancellationToken::new();
    // Primero falla una página y después se corrige.
    let imported = import_project(&request, &cancel).unwrap();
    assert_eq!(imported.failed.len(), 1);
    let shown = format!("{imported:?} {imported:#?}");
    assert!(!shown.contains("ecreto"), "{shown}");
    drop(imported);
    let trace = capture.0.lock().unwrap()[before..].to_owned();
    assert!(trace.contains("la imagen está dañada"), "{trace}");
    std::fs::write(&damaged, png(40, 60, 10)).unwrap();
    let before = capture.0.lock().unwrap().len();
    let project = import_project(&request, &cancel).unwrap().project;
    orchestrator
        .summary(&project, musubi_store::CheckDepth::Full)
        .unwrap();
    let output = folder.path().join("Secreto.pdf");
    musubi_pipeline::export_draft(&project, &output, &cancel, |_| Vec::new()).unwrap();
    let content = project.load().unwrap().0;
    let trace = capture.0.lock().unwrap()[before..].to_owned();
    // La importación, también en su hilo de lectura, el resumen y el borrador.
    let chapter = format!("chapter={}", content.chapter.id);
    assert_eq!(trace.matches(&chapter).count(), 4, "{trace}");
    let page = format!("page={}", content.pages[0].page.id());
    assert_eq!(trace.matches(&page).count(), 3, "{trace}");

    let trace = capture.0.lock().unwrap().clone();
    assert!(trace.contains("Unavailable"), "{trace}");
    assert!(trace.contains("no es un PNG"), "{trace}");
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
