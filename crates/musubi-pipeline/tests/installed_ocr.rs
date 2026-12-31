//! La página dibujada, leída con los modelos instalados (§6.4). Lo demás de la etapa se
//! prueba con un lector falso en `ocr.rs`.

mod support;

use musubi_domain::Provenance;
use musubi_pipeline::{DetectorFiles, EditorialCommand, MangaOcrFiles, OcrFiles};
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

fn orchestrator() -> Orchestrator {
    let library = installed("onnxruntime.dll");
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_detector(DetectorFiles {
        library: library.clone(),
        model: installed("comic-detector"),
    });
    orchestrator.register_ocr(OcrFiles {
        library,
        japanese: MangaOcrFiles {
            encoder: installed("manga-ocr-encoder"),
            cross_kv: installed("manga-ocr-cross-kv"),
            decoder_step: installed("manga-ocr-decoder-step"),
            vocabulary: installed("manga-ocr-vocabulary"),
        },
    });
    orchestrator
}

/// Textos de la página, de arriba abajo.
fn texts(project: &Project) -> Vec<String> {
    let mut regions = project.load().unwrap().0.pages.remove(0).regions;
    let top = |region: &TextRegion| region.geometry().value().bbox().y();
    regions.sort_by(|a, b| top(a).total_cmp(&top(b)));
    let text = |region: TextRegion| {
        let text = region.source_text().tracked().expect("se leyó");
        assert_eq!(text.provenance(), Provenance::Model);
        assert!(text.confidence().is_some());
        // La anchura de los signos la decide el lector.
        text.value().as_str().replace('?', "？")
    };
    regions.into_iter().map(text).collect()
}

#[test]
fn the_drawn_page_is_read_once() {
    let folder = tempfile::tempdir().unwrap();
    let input = folder.path().join("paginas");
    std::fs::create_dir(&input).unwrap();
    std::fs::write(input.join("1.png"), PAGE).unwrap();
    let request = ImportRequest {
        project: folder.path().join("cap.musubi"),
        input,
        series: None,
        source_language: SourceLanguage::Japanese,
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    };
    let mut project = import_project(&request, &CancellationToken::new())
        .unwrap()
        .project;
    let run = |project: &mut Project| {
        let orchestrator = orchestrator();
        let report = orchestrator
            .run_blocking(project, &RunOptions::default(), None)
            .unwrap();
        assert_eq!((report.failed, report.model_unavailable), (0, 0));
        let failure = orchestrator.model_failure(StageKind::Ocr, SourceLanguage::Japanese);
        assert_eq!(failure, None);
        report.executed
    };
    run(&mut project);
    assert_eq!(texts(&project), ["今日はいい天気ですね", "どこへ行くの？"]);
    assert_eq!(run(&mut project), 0);

    // La onomatopeya, que la detección no encuentra y dibuja el editor.
    let page = project.load().unwrap().0.pages[0].page.id();
    let sound = EditorialCommand::CreateRegion {
        page,
        geometry: RegionGeometry::from_bbox(rect(245.0, 520.0, 155.0, 90.0)),
        kind: RegionKind::SfxFloating,
    };
    let seen = project.revisions().unwrap();
    orchestrator().edit(&mut project, &sound, &seen).unwrap();
    run(&mut project);
    assert_eq!(texts(&project)[1..], ["どこへ行くの？", "ドン"]);
}
