//! Una página dibujada en cada idioma, leída con los modelos instalados (§6.4). Lo demás
//! de la etapa se prueba con un lector falso en `ocr.rs`.

/// Las letras con las que se dibujan los textos ingleses en las pruebas del lector.
#[allow(dead_code)]
#[path = "../../musubi-vision/src/tests/strokes.rs"]
mod strokes;
mod support;

use std::io::Cursor;

use musubi_domain::Provenance;
use musubi_pipeline::EditorialCommand;
use support::*;

const JAPANESE_PAGE: &[u8] = include_bytes!("../../musubi-vision/src/known/color.png");

/// Dos globos con texto y, abajo, una onomatopeya sin globo, que también se detecta.
fn english_page() -> Vec<u8> {
    const SIZE: (u32, u32) = (700, 1000);
    let mut page = strokes::Page::new(SIZE.0 as usize, SIZE.1 as usize);
    for (x, y) in [(470.0, 200.0), (230.0, 560.0)] {
        let point = |step: u32| {
            let angle = f64::from(step) * std::f64::consts::TAU / 90.0;
            (x + 200.0 * angle.cos(), y + 130.0 * angle.sin())
        };
        for step in 0..90 {
            page.segment(point(step), point(step + 1), 4.0);
        }
    }
    let page = page
        .write("WAIT, HE IS", (344.0, 160.0), 24.0, 0.0)
        .write("A GHOST!", (376.0, 210.0), 24.0, 0.0)
        .write("WHERE DID", (124.0, 520.0), 24.0, 0.0)
        .write("HE GO?", (164.0, 570.0), 24.0, 0.0)
        .write("BAM!", (300.0, 800.0), 90.0, 0.0);
    let image = image::GrayImage::from_raw(SIZE.0, SIZE.1, page.levels().to_vec()).unwrap();
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

/// Textos de la página, de arriba abajo.
fn texts(project: &Project) -> Vec<String> {
    let mut regions = project.load().unwrap().0.pages.remove(0).regions;
    let top = |region: &TextRegion| region.geometry().value().bbox().y();
    regions.sort_by(|a, b| top(a).total_cmp(&top(b)));
    let text = |region: TextRegion| {
        let text = region.source_text().tracked().expect("se leyó");
        assert_eq!(text.provenance(), Provenance::Model);
        assert!(text.confidence().unwrap().value() > 0.5);
        // La anchura de los signos la decide el lector.
        text.value().as_str().replace('?', "？")
    };
    regions.into_iter().map(text).collect()
}

/// Lee la página con `files` y la repite. `missed` es una onomatopeya que no se detecta y
/// marca el editor, con su texto.
#[track_caller]
fn check(
    language: SourceLanguage,
    page: &[u8],
    files: &ModelFiles,
    expected: &[&str],
    missed: Option<(Rect, &str)>,
) {
    let folder = tempfile::tempdir().unwrap();
    let input = folder.path().join("paginas");
    std::fs::create_dir(&input).unwrap();
    std::fs::write(input.join("1.png"), page).unwrap();
    let request = ImportRequest {
        project: folder.path().join("cap.musubi"),
        input,
        series: None,
        source_language: language,
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    };
    let mut project = import_project(&request, &CancellationToken::new())
        .unwrap()
        .project;
    let orchestrator = || {
        let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
        let mut orchestrator = Orchestrator::new(config);
        orchestrator.register_models(files.clone());
        orchestrator
    };
    let run = |project: &mut Project| {
        let orchestrator = orchestrator();
        let report = orchestrator
            .run_blocking(project, &RunOptions::default(), None)
            .unwrap();
        assert_eq!((report.failed, report.model_unavailable), (0, 0));
        assert_eq!(orchestrator.model_failure(StageKind::Ocr, language), None);
        report.executed
    };
    run(&mut project);
    assert_eq!(texts(&project), expected);
    assert_eq!(run(&mut project), 0);

    let Some((bbox, sound)) = missed else {
        return;
    };
    let page = project.load().unwrap().0.pages[0].page.id();
    let create = EditorialCommand::CreateRegion {
        page,
        geometry: RegionGeometry::from_bbox(bbox),
        kind: RegionKind::SfxFloating,
    };
    let seen = project.revisions().unwrap();
    orchestrator().edit(&mut project, &create, &seen).unwrap();
    run(&mut project);
    assert_eq!(texts(&project), [expected, &[sound]].concat());
}

#[test]
fn a_japanese_page_is_read_once_without_the_english_models() {
    let mut files = installed_models();
    files.ocr.english = model_files(Path::new("no/existe")).ocr.english;
    check(
        SourceLanguage::Japanese,
        JAPANESE_PAGE,
        &files,
        &["今日はいい天気ですね", "どこへ行くの？"],
        Some((rect(245.0, 520.0, 155.0, 90.0), "ドン")),
    );
}

#[test]
fn an_english_page_is_read_once_without_the_japanese_models() {
    let mut files = installed_models();
    files.ocr.japanese = model_files(Path::new("no/existe")).ocr.japanese;
    check(
        SourceLanguage::English,
        &english_page(),
        &files,
        &["WAIT, HE IS A GHOST!", "WHERE DID HE GO？", "BAM!"],
        None,
    );
}
