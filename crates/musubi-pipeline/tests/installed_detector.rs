//! El detector instalado usa siempre los ajustes de la huella (§5.1, §6.4). El
//! recorrido completo con el modelo está en las pruebas de la CLI.

mod support;

use musubi_pipeline::{
    DetectionSettings, DetectorFiles, MAX_DETECTIONS_BYTES, ModelFailureKind, PageDetections,
};
use support::*;

const PAGE: &[u8] = include_bytes!("../../musubi-vision/src/known/color.png");

fn installed(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../models/downloads")
        .join(name);
    assert!(
        path.is_file(),
        "falta {name}: ejecuta `musubi init-models` en la raíz del repositorio"
    );
    path
}

fn files() -> DetectorFiles {
    DetectorFiles {
        library: installed("onnxruntime.dll"),
        model: installed("comic-detector"),
    }
}

fn with_confidence(min_confidence: f32) -> PipelineConfig {
    let mut config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    config.set_detection(DetectionSettings {
        min_confidence: Confidence::new(min_confidence).unwrap(),
    });
    config
}

/// Proyecto con una página que tiene dos globos con texto.
fn import(folder: &Path) -> Project {
    let input = folder.join("paginas");
    std::fs::create_dir(&input).unwrap();
    std::fs::write(input.join("1.png"), PAGE).unwrap();
    let request = ImportRequest {
        project: folder.join("cap.musubi"),
        input,
        series: None,
        source_language: SourceLanguage::Japanese,
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    };
    import_project(&request, &CancellationToken::new())
        .unwrap()
        .project
}

/// Confianzas de las cajas guardadas.
fn confidences(project: &Project) -> Vec<f32> {
    let page = &project.load().unwrap().0.pages[0].page;
    let outputs = stage_units(project)
        .into_iter()
        .find(|unit| unit.state.scope == UnitScope::Page(page.id()))
        .unwrap()
        .outputs;
    let bytes = project
        .read_asset_within(&outputs[0], MAX_DETECTIONS_BYTES)
        .unwrap();
    PageDetections::decode(&bytes, page.dimensions().work())
        .unwrap()
        .detections()
        .iter()
        .map(|found| found.confidence.value())
        .collect()
}

#[test]
fn the_settings_of_the_fingerprint_are_the_ones_of_the_detector() {
    let folder = tempfile::tempdir().unwrap();
    let mut project = import(folder.path());
    let mut run = |min_confidence| {
        let mut orchestrator = Orchestrator::new(with_confidence(min_confidence));
        orchestrator.register_detector(files());
        let report = orchestrator
            .run_blocking(&mut project, &RunOptions::default(), None)
            .unwrap();
        assert_eq!((report.failed, report.model_unavailable), (0, 0));
        let failure = orchestrator.model_failure(StageKind::Detect, SourceLanguage::Japanese);
        assert_eq!(failure, None);
        (report.executed, confidences(&project))
    };
    let (_, all) = run(0.3);
    assert_eq!(all.len(), 4);
    let (executed, some) = run(0.92);
    assert_eq!(executed, 1);
    assert_eq!(some.len(), 2);
    assert!(some.iter().all(|confidence| *confidence >= 0.92));
    assert_eq!(run(0.92).0, 0);
}

/// Compartir el ejecutor con otra configuración no puede guardar cajas con una
/// huella que no es la suya.
#[test]
fn a_detector_with_other_settings_is_rejected() {
    let folder = tempfile::tempdir().unwrap();
    let mut project = import(folder.path());
    let mut other = Orchestrator::new(with_confidence(0.5));
    other.register_detector(DetectorFiles {
        library: folder.path().join("biblioteca"),
        model: folder.path().join("modelo"),
    });
    let driver = other.registry().driver(StageKind::Detect).unwrap();
    let mut orchestrator = Orchestrator::new(with_confidence(0.3));
    orchestrator.register_shared(Arc::clone(driver));
    let report = orchestrator
        .run_blocking(&mut project, &RunOptions::default(), None)
        .unwrap();
    assert_eq!((report.failed, report.executed), (1, 0));

    // Con su configuración, lo único que falta es instalarlo.
    let report = other
        .run_blocking(&mut project, &RunOptions::default(), None)
        .unwrap();
    assert_eq!((report.failed, report.model_unavailable), (0, 1));
    let failure = other
        .model_failure(StageKind::Detect, SourceLanguage::Japanese)
        .unwrap();
    assert_eq!(failure.kind(), ModelFailureKind::NotInstalled);
}
