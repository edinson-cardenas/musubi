//! Exportación, relectura y validación del corpus (S2.4, `docs/anotacion.md`).

use std::collections::BTreeMap;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use musubi_cli::corpus::{
    CorpusError, CorpusSplit, LoadedCorpus, MAX_ELEMENTS, MAX_MANIFEST_BYTES, MAX_PAGE_JSON_BYTES,
    MAX_PAGES, MAX_POLYGON_POINTS, MaskState, TextState, WireRect, WireResolutionOrigin,
    export_annotations, read_corpus_chapter, validate_alias, verify_corpus_page_image,
};
use musubi_pipeline::{
    BackgroundTreatment, BalloonMask, CancellationToken, EditorialCommand, EditorialText,
    ElementRef, FieldEdit, ImportRequest, MaskError, OptionalFieldEdit, Orchestrator, PageContent,
    PageEdit, PageId, PipelineConfig, PixelSize, Point, Polygon, Project, Rect, RegionEdit,
    RegionGeometry, RegionId, RegionKind, SourceLanguage, TargetLanguage, locate_page_image,
    open_project, validate_mask_png,
};
use png::{BitDepth, ColorType};
use serde_json::{Value, json};
use tempfile::TempDir;

/// Texto que ningún error puede mostrar.
const SECRET: &str = "秘密の台詞";
const PAGE: &str = "pages/001.json";
const MANIFEST: &str = "manifest.json";
/// Tamaño de las páginas de prueba.
const SIZE: (u32, u32) = (200, 300);

fn encode(size: (u32, u32), color: ColorType, depth: BitDepth, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(Cursor::new(&mut out), size.0, size.1);
    encoder.set_color(color);
    encoder.set_depth(depth);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(data).unwrap();
    writer.finish().unwrap();
    out
}

fn gray(size: (u32, u32), pixels: &[u8]) -> Vec<u8> {
    encode(size, ColorType::Grayscale, BitDepth::Eight, pixels)
}

/// Página lisa, con 300 PPP declarados o sin resolución.
fn write_page(path: &Path, fill: u8, declared: bool) {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(Cursor::new(&mut out), SIZE.0, SIZE.1);
    encoder.set_color(ColorType::Grayscale);
    if declared {
        encoder.set_pixel_dims(Some(png::PixelDimensions {
            xppu: 11_811,
            yppu: 11_811,
            unit: png::Unit::Meter,
        }));
    }
    let mut writer = encoder.write_header().unwrap();
    let pixels = vec![fill; (SIZE.0 * SIZE.1) as usize];
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    fs::write(path, out).unwrap();
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::new(x, y, width, height).unwrap()
}

fn plain(x: f32, y: f32, width: f32, height: f32) -> RegionGeometry {
    RegionGeometry::from_bbox(rect(x, y, width, height))
}

fn edit(project: &mut Project, command: EditorialCommand) -> Option<ElementRef> {
    let (_, revisions) = project.load().unwrap();
    Orchestrator::new(PipelineConfig::default())
        .edit(project, &command, &revisions)
        .unwrap()
        .activated
        .first()
        .copied()
}

fn edit_region(project: &mut Project, region: RegionId, edit_region: RegionEdit) {
    let edit_region = EditorialCommand::EditRegion {
        region,
        edit: edit_region,
    };
    edit(project, edit_region);
}

fn create_region(
    project: &mut Project,
    page: PageId,
    geometry: RegionGeometry,
    kind: RegionKind,
) -> RegionId {
    let command = EditorialCommand::CreateRegion {
        page,
        geometry,
        kind,
    };
    match edit(project, command) {
        Some(ElementRef::Region(id)) => id,
        other => panic!("esperaba una región: {other:?}"),
    }
}

/// Proyecto con dos páginas anotadas, en `<temp>/privado.musubi`.
///
/// En la primera, el orden de lectura fijado a mano no es el de creación ni el
/// que tendrían las regiones por su posición.
fn annotated_project(temp: &TempDir, source: SourceLanguage, target: TargetLanguage) -> PathBuf {
    let input = temp.path().join("entrada");
    fs::create_dir(&input).unwrap();
    write_page(&input.join("1.png"), 240, false);
    write_page(&input.join("2.png"), 200, true);
    let path = temp.path().join("privado.musubi");
    let mut project = import(&path, input, source, target).0;
    let (content, _) = project.load().unwrap();
    let [first, second] = [0, 1].map(|index: usize| content.pages[index].page.id());

    let panels = [
        plain(10.0, 10.0, 180.0, 90.0),
        plain(10.0, 105.5, 180.0, 180.0),
    ]
    .map(|geometry| {
        let command = EditorialCommand::CreatePanel {
            page: first,
            geometry,
        };
        match edit(&mut project, command) {
            Some(ElementRef::Panel(id)) => id,
            other => panic!("esperaba una viñeta: {other:?}"),
        }
    });
    let contour = [(20.5, 20.25), (100.5, 20.25), (100.5, 90.0), (20.5, 80.75)]
        .map(|(x, y)| Point::new(x, y).unwrap());
    let geometry = RegionGeometry::new(
        rect(20.5, 20.25, 80.0, 69.75),
        Some(Polygon::new(contour.to_vec()).unwrap()),
    )
    .unwrap();
    let dialogue = create_region(&mut project, first, geometry, RegionKind::DialogueBubble);
    edit_region(
        &mut project,
        dialogue,
        RegionEdit::Panel(OptionalFieldEdit::Set(panels[0])),
    );
    edit_region(
        &mut project,
        dialogue,
        RegionEdit::SourceText(OptionalFieldEdit::Set(EditorialText::new("こんにちは"))),
    );
    let sfx = create_region(
        &mut project,
        first,
        plain(20.0, 110.0, 70.0, 50.0),
        RegionKind::SfxFloating,
    );
    edit_region(
        &mut project,
        sfx,
        RegionEdit::SourceText(OptionalFieldEdit::Clear),
    );
    let background = create_region(
        &mut project,
        first,
        plain(110.0, 110.0, 60.0, 40.0),
        RegionKind::BackgroundText,
    );
    edit_region(
        &mut project,
        background,
        RegionEdit::Background(OptionalFieldEdit::Set(BackgroundTreatment::Label)),
    );
    for order in [
        PageEdit::PanelSequence(vec![panels[1], panels[0]]),
        PageEdit::RegionSequence(vec![sfx, dialogue, background]),
    ] {
        edit(
            &mut project,
            EditorialCommand::EditPage {
                page: first,
                edit: order,
            },
        );
    }
    create_region(
        &mut project,
        second,
        plain(1.0, 2.0, 30.0, 40.0),
        RegionKind::NarrationBox,
    );
    path
}

fn import(
    project: &Path,
    input: PathBuf,
    source_language: SourceLanguage,
    target_language: TargetLanguage,
) -> (Project, usize) {
    let request = ImportRequest {
        project: project.to_owned(),
        input,
        series: None,
        source_language,
        target_language,
        from: None,
    };
    let imported = Orchestrator::new(PipelineConfig::default())
        .import_project(&request, &CancellationToken::new(), || {})
        .unwrap();
    (imported.project, imported.failed.len())
}

fn project(temp: &TempDir) -> PathBuf {
    annotated_project(
        temp,
        SourceLanguage::Japanese,
        TargetLanguage::LatinAmericanSpanish,
    )
}

/// Exporta el proyecto anotado y devuelve la carpeta del corpus.
fn exported(temp: &TempDir) -> PathBuf {
    let project = open_project(&project(temp)).unwrap();
    let out = temp.path().join("corpus");
    export_annotations(&project, &out, "cap-01", CorpusSplit::Calibration).unwrap();
    out
}

fn musubi(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_musubi"))
        .args(arguments)
        .output()
        .unwrap()
}

fn export_cli(project: &Path, out: &str, split: &str) -> Output {
    let project = project.to_str().unwrap();
    musubi(&[
        "export-annotations",
        project,
        "--out",
        out,
        "--alias",
        "cap-01",
        "--split",
        split,
    ])
}

/// Todo lo que hay en una carpeta. Los archivos, con su contenido.
fn files(folder: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![folder.to_owned()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path.clone());
                found.insert(path, None);
            } else {
                let content = fs::read(&path).unwrap();
                found.insert(path, Some(content));
            }
        }
    }
    found
}

/// Lee el corpus con un cambio en un archivo JSON, y después lo restaura.
fn read_with(
    out: &Path,
    file: &str,
    change: impl FnOnce(&mut Value),
) -> Result<LoadedCorpus, CorpusError> {
    let path = out.join(file);
    let original = fs::read(&path).unwrap();
    let mut value = serde_json::from_slice(&original).unwrap();
    change(&mut value);
    fs::write(&path, value.to_string()).unwrap();
    let result = read_corpus_chapter(out);
    fs::write(&path, original).unwrap();
    result
}

/// Los errores no pueden enseñar el guion ni rutas del equipo.
fn assert_private(error: &CorpusError, temp: &TempDir) {
    let shown = format!("{error} {error:?}");
    let folder = temp.path().file_name().unwrap().to_str().unwrap();
    assert!(
        !shown.contains(SECRET) && !shown.contains(folder),
        "{shown}"
    );
}

fn assert_same_page(exported: &musubi_cli::corpus::LoadedPage, page: &PageContent) {
    let (entry, annotation) = (&exported.entry, &exported.annotation);
    assert_eq!(annotation.page_id, page.page.id().to_string());
    assert_eq!(annotation.number, page.page.number().get());
    assert_eq!(
        annotation.image_sha256,
        page.page.source().fingerprint.to_hex()
    );
    let dimensions = page.page.dimensions();
    assert_eq!(
        (annotation.work_size.width, annotation.work_size.height),
        (dimensions.work().width(), dimensions.work().height())
    );
    let physical = annotation.physical_size_pt;
    assert_eq!(
        (physical.width, physical.height),
        (
            dimensions.physical().width_pt(),
            dimensions.physical().height_pt()
        )
    );
    assert_eq!(
        (
            entry.work_size,
            entry.physical_size_pt,
            entry.resolution_origin
        ),
        (annotation.work_size, physical, annotation.resolution_origin)
    );

    let same_shape = |bbox: WireRect,
                      polygon: &Option<Vec<musubi_cli::corpus::WirePoint>>,
                      geometry: &RegionGeometry| {
        let expected = geometry.bbox();
        assert_eq!(
            (bbox.x, bbox.y, bbox.width, bbox.height),
            (
                expected.x(),
                expected.y(),
                expected.width(),
                expected.height()
            )
        );
        let points = |polygon: &Polygon| -> Vec<_> {
            let points = polygon.points().iter();
            points.map(|point| (point.x(), point.y())).collect()
        };
        assert_eq!(
            polygon
                .as_ref()
                .map(|points| points.iter().map(|point| (point.x, point.y)).collect()),
            geometry.polygon().map(points)
        );
    };
    let mut panels: Vec<_> = page.panels.iter().collect();
    panels.sort_by_key(|panel| panel.reading_order());
    assert_eq!(annotation.panels.len(), panels.len());
    for (found, expected) in annotation.panels.iter().zip(panels) {
        assert_eq!(found.id, expected.id().to_string());
        same_shape(found.bbox, &found.polygon, expected.geometry().value());
    }
    let mut regions: Vec<_> = page.regions.iter().collect();
    regions.sort_by_key(|region| region.reading_order());
    assert_eq!(annotation.regions.len(), regions.len());
    for (found, expected) in annotation.regions.iter().zip(regions) {
        assert_eq!(found.id, expected.id().to_string());
        assert_eq!(found.kind, expected.kind().value().wire_name());
        assert_eq!(
            found.panel_id,
            expected.panel_id().value().map(ToString::to_string)
        );
        same_shape(found.bbox, &found.polygon, expected.geometry().value());
    }
}

#[test]
fn an_exported_chapter_is_read_back_identical_to_the_project() {
    let temp = TempDir::new().unwrap();
    let path = project(&temp);
    let before = files(&path);
    let out = temp.path().join("corpus-cap-01");
    let output = export_cli(&path, out.to_str().unwrap(), "calibration");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(files(&path), before, "la exportación cambió el proyecto");

    let corpus = read_corpus_chapter(&out).unwrap();
    let manifest = &corpus.manifest;
    assert_eq!(
        (manifest.schema_version, manifest.alias.as_str()),
        (1, "cap-01")
    );
    assert_eq!(manifest.split, CorpusSplit::Calibration);
    assert_eq!(
        (
            manifest.source_language.as_str(),
            manifest.target_language.as_str()
        ),
        ("ja", "es-419")
    );
    let (content, _) = open_project(&path).unwrap().load().unwrap();
    assert_eq!(corpus.pages.len(), 2);
    for (exported, page) in corpus.pages.iter().zip(&content.pages) {
        assert_same_page(exported, page);
        let entry = &exported.entry;
        assert!(!entry.complete);
        assert_eq!(entry.text_mask.state, MaskState::Todo);
        assert_eq!(entry.balloon_mask.state, MaskState::Todo);
        assert_eq!((exported.text_mask, &exported.balloons), (None, &None));
    }
    assert_eq!(
        corpus
            .pages
            .iter()
            .map(|page| page.entry.resolution_origin)
            .collect::<Vec<_>>(),
        [
            WireResolutionOrigin::Assumed,
            WireResolutionOrigin::Declared
        ]
    );

    // El orden fijado a mano, y los tres estados del texto.
    let first = &corpus.pages[0].annotation;
    assert!(first.panels[0].bbox.y > first.panels[1].bbox.y);
    let regions: Vec<_> = first
        .regions
        .iter()
        .map(|region| {
            let text = &region.source_text;
            (
                region.kind.as_str(),
                text.state,
                text.value.as_deref(),
                region.background.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        regions,
        [
            ("SfxFloating", TextState::Cleared, None, None),
            ("DialogueBubble", TextState::Set, Some("こんにちは"), None),
            ("BackgroundText", TextState::Unset, None, Some("Label")),
        ]
    );
    assert_eq!(first.regions[1].bbox.x, 20.5);
}

#[test]
fn split_and_languages_are_the_requested_ones() {
    let temp = TempDir::new().unwrap();
    let path = annotated_project(
        &temp,
        SourceLanguage::English,
        TargetLanguage::EuropeanSpanish,
    );
    let out = temp.path().join("corpus");
    let output = export_cli(&path, out.to_str().unwrap(), "evaluation");
    assert!(output.status.success());
    let manifest = read_corpus_chapter(&out).unwrap().manifest;
    assert_eq!(manifest.split, CorpusSplit::Evaluation);
    assert_eq!(
        (
            manifest.source_language.as_str(),
            manifest.target_language.as_str()
        ),
        ("en", "es-ES")
    );

    let (path, other) = (path.to_str().unwrap(), temp.path().join("otro"));
    let other = other.to_str().unwrap();
    for arguments in [
        &["--alias", "cap-01"][..],
        &["--split", "evaluation"],
        &["--alias", "cap-01", "--split", "otra"],
    ] {
        let arguments = [&["export-annotations", path, "--out", other], arguments].concat();
        assert_eq!(musubi(&arguments).status.code(), Some(2), "{arguments:?}");
    }
    assert!(!Path::new(other).exists());
}

#[test]
fn inspect_shows_the_image_of_a_page_without_absolute_paths() {
    let temp = TempDir::new().unwrap();
    let path = project(&temp);
    let project = open_project(&path).unwrap();
    let page = project.load().unwrap().0.pages[0].page.clone();
    let output = musubi(&["inspect", path.to_str().unwrap(), "--page", "1"]);
    assert!(output.status.success());
    let shown = String::from_utf8(output.stdout).unwrap();
    let id = page.id();
    let image = format!("pages/{id}/assets/{}", page.source().fingerprint.to_hex());
    assert!(shown.contains(&format!("ID: {id}")), "{shown}");
    assert!(shown.contains(&format!("Imagen: {image}")), "{shown}");
    assert!(!shown.contains(r":\"), "{shown}");

    // Se usa en otros programas, y muchos no admiten `\\?\`.
    let located = locate_page_image(&project, id).unwrap();
    assert!(!located.to_str().unwrap().starts_with(r"\\?\"));
    let bytes = fs::read(&located).unwrap();
    assert_eq!(bytes, project.read_asset(page.source()).unwrap());
}

#[test]
fn an_image_is_recognized_by_its_fingerprint() {
    let temp = TempDir::new().unwrap();
    let corpus = read_corpus_chapter(&exported(&temp)).unwrap();
    let project = open_project(&temp.path().join("privado.musubi")).unwrap();
    let (content, _) = project.load().unwrap();
    let mut image = project.read_asset(content.pages[0].page.source()).unwrap();
    let entry = &corpus.pages[0].entry;
    verify_corpus_page_image(entry, &image).unwrap();
    *image.last_mut().unwrap() ^= 1;
    assert!(matches!(
        verify_corpus_page_image(entry, &image),
        Err(CorpusError::ImageChanged { page: 1 })
    ));
}

#[test]
fn an_unknown_version_is_rejected() {
    let temp = TempDir::new().unwrap();
    let out = exported(&temp);
    for name in [MANIFEST, PAGE] {
        let error = read_with(&out, name, |value| value["schema_version"] = json!(2)).unwrap_err();
        assert!(
            matches!(
                &error,
                CorpusError::UnsupportedSchemaVersion { file, found: 2, expected: 1 } if file == name
            ),
            "{error}"
        );
    }
}

#[test]
fn fields_can_be_neither_added_nor_omitted_nor_change_type() {
    let temp = TempDir::new().unwrap();
    let out = exported(&temp);
    // (archivo, objeto, campos que admiten `null`)
    for (file, object, nullable) in [
        (MANIFEST, "", &[][..]),
        (MANIFEST, "/pages/0", &[]),
        (MANIFEST, "/pages/0/work_size", &[]),
        (MANIFEST, "/pages/0/physical_size_pt", &[]),
        (MANIFEST, "/pages/0/text_mask", &["file"]),
        (MANIFEST, "/pages/0/balloon_mask", &["file"]),
        (PAGE, "", &[]),
        (PAGE, "/panels/0", &["polygon"]),
        (PAGE, "/panels/0/bbox", &[]),
        (PAGE, "/regions/0", &["polygon", "panel_id", "background"]),
        (PAGE, "/regions/1/polygon/0", &[]),
        (PAGE, "/regions/0/source_text", &[]),
    ] {
        let rejected = |change: &dyn Fn(&mut Value)| {
            let error = read_with(&out, file, |value| {
                change(value.pointer_mut(object).unwrap());
            })
            .unwrap_err();
            assert!(
                matches!(&error, CorpusError::InvalidJson { file: shown, .. } if shown == file),
                "{file} {object}: {error}"
            );
            assert_private(&error, &temp);
        };
        rejected(&|value| value[SECRET] = json!(1));
        rejected(&|value| *value = json!(SECRET));
        for field in nullable {
            rejected(&|value| {
                assert!(value.as_object_mut().unwrap().remove(*field).is_some());
            });
        }
    }
}

#[test]
fn values_from_outside_are_checked_and_never_quoted() {
    let temp = TempDir::new().unwrap();
    let out = exported(&temp);
    macro_rules! rejected {
        ($file:expr, $($pointer:expr => $value:expr),+; $error:pat) => {{
            let error = read_with(&out, $file, |value| {
                $(*value.pointer_mut($pointer).expect($pointer) = json!($value);)+
            })
            .unwrap_err();
            assert!(matches!(error, $error), "{}", error);
            assert_private(&error, &temp);
        }};
    }
    let other_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    let hash = "0".repeat(64);

    rejected!(MANIFEST, "/alias" => SECRET; CorpusError::InvalidAlias);
    rejected!(MANIFEST, "/source_language" => SECRET; CorpusError::InvalidSourceLanguage);
    rejected!(MANIFEST, "/source_language" => "ko"; CorpusError::InvalidSourceLanguage);
    rejected!(MANIFEST, "/target_language" => SECRET; CorpusError::InvalidTargetLanguage);
    rejected!(MANIFEST, "/pages" => Vec::<u8>::new(); CorpusError::EmptyChapter);
    rejected!(MANIFEST, "/pages/1/number" => 3; CorpusError::InvalidPageSequence { position: 2 });
    rejected!(MANIFEST, "/pages/0/page_id" => SECRET; CorpusError::InvalidId { page: 1, .. });
    rejected!(MANIFEST, "/pages/0/image_sha256" => SECRET; CorpusError::InvalidSha256 { page: 1 });
    rejected!(MANIFEST, "/pages/0/image_sha256" => "A".repeat(64); CorpusError::InvalidSha256 { page: 1 });
    rejected!(MANIFEST, "/pages/0/work_size/width" => 0; CorpusError::InvalidDimensions { page: 1 });
    rejected!(MANIFEST, "/pages/0/physical_size_pt/width" => -1.0; CorpusError::InvalidDimensions { page: 1 });
    rejected!(PAGE, "/page_id" => other_id; CorpusError::ManifestMismatch { page: 1, field: "page_id" });
    rejected!(PAGE, "/number" => 2; CorpusError::ManifestMismatch { page: 1, field: "number" });
    rejected!(PAGE, "/work_size/width" => 201; CorpusError::ManifestMismatch { page: 1, field: "work_size" });
    rejected!(PAGE, "/physical_size_pt/height" => 1.0; CorpusError::ManifestMismatch { page: 1, field: "physical_size_pt" });
    rejected!(PAGE, "/resolution_origin" => "declared"; CorpusError::ManifestMismatch { page: 1, field: "resolution_origin" });
    rejected!(PAGE, "/image_sha256" => hash; CorpusError::ManifestMismatch { page: 1, field: "image_sha256" });
    rejected!(PAGE, "/panels/1/reading_order" => 1; CorpusError::InvalidReadingOrder { page: 1, element: "viñeta", position: 2 });
    rejected!(PAGE, "/regions/1/reading_order" => 3; CorpusError::InvalidReadingOrder { page: 1, element: "región", position: 2 });
    rejected!(PAGE, "/panels/0/id" => SECRET; CorpusError::InvalidId { page: 1, .. });
    rejected!(PAGE, "/regions/0/id" => SECRET; CorpusError::InvalidId { page: 1, .. });
    rejected!(PAGE, "/panels/0/bbox/width" => 0.0; CorpusError::InvalidGeometry { page: 1, element: "viñeta", position: 1 });
    rejected!(PAGE, "/regions/0/bbox/width" => 190.0; CorpusError::InvalidGeometry { page: 1, element: "región", position: 1 });
    rejected!(PAGE, "/regions/0/bbox/x" => -1.0; CorpusError::InvalidGeometry { page: 1, .. });
    // El contorno se sale de su caja.
    rejected!(PAGE, "/regions/1/bbox/height" => 60.0; CorpusError::InvalidGeometry { page: 1, .. });
    rejected!(PAGE, "/regions/0/kind" => SECRET; CorpusError::InvalidRegionKind { page: 1, position: 1 });
    rejected!(PAGE, "/regions/2/background" => SECRET; CorpusError::InvalidBackground { page: 1, position: 3 });
    // Solo lo lleva un texto de fondo.
    rejected!(PAGE, "/regions/0/background" => "Note"; CorpusError::InvalidBackground { page: 1, position: 1 });
    rejected!(PAGE, "/regions/0/panel_id" => SECRET; CorpusError::UnknownPanel { page: 1, position: 1 });
    rejected!(PAGE, "/regions/0/panel_id" => other_id; CorpusError::UnknownPanel { page: 1, position: 1 });
    // El valor acompaña a `set`, y solo a él.
    rejected!(PAGE, "/regions/1/source_text/state" => "cleared"; CorpusError::InvalidSourceText { page: 1, position: 2 });
    rejected!(PAGE, "/regions/0/source_text" => json!({ "state": "cleared", "value": null }); CorpusError::InvalidJson { .. });
    rejected!(PAGE, "/regions/0/source_text/state" => "set"; CorpusError::InvalidSourceText { page: 1, position: 1 });

    for (file, list, page) in [
        (MANIFEST, "pages", 2),
        (PAGE, "panels", 1),
        (PAGE, "regions", 1),
    ] {
        let field = if list == "pages" { "page_id" } else { "id" };
        let error = read_with(&out, file, |value| {
            value[list][1][field] = value[list][0][field].clone();
        })
        .unwrap_err();
        assert!(
            matches!(error, CorpusError::DuplicateId { page: found, .. } if found == page),
            "{list}: {error}"
        );
    }
}

#[test]
fn only_the_file_named_after_its_page_is_read() {
    let temp = TempDir::new().unwrap();
    let out = exported(&temp);
    fs::write(
        temp.path().join("001.json"),
        fs::read(out.join(PAGE)).unwrap(),
    )
    .unwrap();
    fs::copy(out.join(PAGE), out.join("pages/1.json")).unwrap();
    let read = |name: &str| {
        read_with(&out, MANIFEST, |value| {
            value["pages"][0]["annotation_file"] = json!(name);
        })
    };
    read("pages/1.json").unwrap();
    for name in [
        "",
        "001.json",
        "../001.json",
        "/pages/001.json",
        "pages/../../001.json",
        "pages\\001.json",
        "pages//001.json",
        "pages/002.json",
        "pages/.json",
        "pages/+1.json",
        "pages/001.png",
        "pages/001.json ",
        "pages/001.json:otro",
        "pages/00000000001.json",
        "masks/001.json",
        "C:/001.json",
        SECRET,
    ] {
        let error = read(name).unwrap_err();
        assert!(
            matches!(
                error,
                CorpusError::FileName {
                    page: 1,
                    field: "annotation_file",
                    ..
                }
            ),
            "{name}: {error}"
        );
        assert_private(&error, &temp);
    }
}

#[test]
fn aliases_cannot_be_paths_or_devices() {
    for bad in [
        "",
        ".oculto",
        "-opcion",
        "cap.",
        "cap..01",
        "con espacios",
        "cap/01",
        "título",
        "CON",
        "nul.txt",
        "Com1",
        "lpt9.a",
    ] {
        assert!(validate_alias(bad).is_err(), "{bad:?}");
    }
    assert!(validate_alias(&"a".repeat(65)).is_err());
    for good in ["cap-01_a.2", "COMICS", "com10", &"a".repeat(64)] {
        assert!(validate_alias(good).is_ok(), "{good:?}");
    }
}

#[test]
fn a_complete_page_has_every_text() {
    let temp = TempDir::new().unwrap();
    let out = exported(&temp);
    let manifest = out.join(MANIFEST);
    let mut value: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    value["pages"][0]["complete"] = json!(true);
    fs::write(&manifest, value.to_string()).unwrap();
    assert!(matches!(
        read_corpus_chapter(&out),
        Err(CorpusError::PendingText {
            page: 1,
            position: 3
        })
    ));
    let text = |text: Value| {
        read_with(&out, PAGE, |value| {
            value["regions"][2]["source_text"] = text;
        })
    };
    text(json!({ "state": "cleared" })).unwrap();
    text(json!({ "state": "set", "value": "駅" })).unwrap();
    assert!(matches!(
        text(json!({ "state": "set", "value": " \n" })),
        Err(CorpusError::PendingText {
            page: 1,
            position: 3
        })
    ));
    // Lo descartado no tiene texto que leer.
    let corpus = read_with(&out, PAGE, |value| {
        value["regions"][2]["kind"] = json!("Ignore");
        value["regions"][2]["background"] = Value::Null;
    })
    .unwrap();
    assert!(corpus.pages[0].entry.complete);
}

#[test]
fn a_contour_must_be_simple_and_have_few_points() {
    let temp = TempDir::new().unwrap();
    let out = exported(&temp);
    let read = |points: Vec<(f64, f64)>| {
        read_with(&out, PAGE, |page| {
            page["regions"][1]["polygon"] = points
                .iter()
                .map(|(x, y)| json!({ "x": x, "y": y }))
                .collect();
        })
    };
    // Dentro de la caja de 80 × 69,75 de esa región.
    let round = |count: usize| -> Vec<(f64, f64)> {
        (0..count)
            .map(|index| std::f64::consts::TAU * index as f64 / count as f64)
            .map(|angle| (60.0 + 35.0 * angle.cos(), 55.0 + 30.0 * angle.sin()))
            .collect()
    };
    read(round(3)).unwrap();
    read(round(MAX_POLYGON_POINTS)).unwrap();
    assert!(matches!(
        read(round(MAX_POLYGON_POINTS + 1)),
        Err(CorpusError::TooManyPoints {
            page: 1,
            position: 2,
            ..
        })
    ));
    for bad in [
        round(2),
        // Los lados se cruzan.
        vec![(21.0, 21.0), (100.0, 90.0), (100.0, 21.0), (21.0, 90.0)],
    ] {
        assert!(matches!(
            read(bad),
            Err(CorpusError::InvalidGeometry {
                page: 1,
                position: 2,
                ..
            })
        ));
    }
}

#[test]
fn oversized_chapters_are_rejected() {
    let temp = TempDir::new().unwrap();
    let out = exported(&temp);
    let error = read_with(&out, MANIFEST, |value| {
        let page = value["pages"][0].clone();
        value["pages"] = vec![page; MAX_PAGES + 1].into();
    })
    .unwrap_err();
    assert!(matches!(error, CorpusError::TooManyPages { .. }), "{error}");
    for list in ["panels", "regions"] {
        let error = read_with(&out, PAGE, |value| {
            let element = value[list][0].clone();
            value[list] = vec![element; MAX_ELEMENTS + 1].into();
        })
        .unwrap_err();
        assert!(
            matches!(error, CorpusError::TooManyElements { page: 1, .. }),
            "{list}: {error}"
        );
    }
    for (name, limit) in [(PAGE, MAX_PAGE_JSON_BYTES), (MANIFEST, MAX_MANIFEST_BYTES)] {
        let path = out.join(name);
        let original = fs::read(&path).unwrap();
        let mut content = original.clone();
        // Los espacios del final no cambian el JSON.
        content.resize(usize::try_from(limit).unwrap(), b' ');
        fs::write(&path, &content).unwrap();
        read_corpus_chapter(&out).unwrap();
        content.push(b' ');
        fs::write(&path, &content).unwrap();
        let error = read_corpus_chapter(&out).unwrap_err();
        assert!(
            matches!(&error, CorpusError::FileTooLarge { file, .. } if file == name),
            "{error}"
        );
        fs::write(&path, original).unwrap();
    }
}

/// Muchas páginas dentro de su límite no pueden ocupar toda la memoria.
#[test]
fn the_annotations_of_a_chapter_have_a_total_limit() {
    let temp = TempDir::new().unwrap();
    let out = exported(&temp);
    let manifest = out.join(MANIFEST);
    let mut value: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    let page: Value =
        serde_json::from_slice(&fs::read(out.join("pages/002.json")).unwrap()).unwrap();
    let entry = value["pages"][1].clone();
    let pages: Vec<Value> = (1..=17)
        .map(|number| {
            let id = format!("01ARZ3NDEKTSV4RRFFQ69G5F{number:02}");
            let name = format!("pages/{number:03}.json");
            let (mut page, mut entry) = (page.clone(), entry.clone());
            for value in [&mut page, &mut entry] {
                value["page_id"] = json!(id);
                value["number"] = json!(number);
            }
            entry["annotation_file"] = json!(name);
            let mut content = page.to_string().into_bytes();
            content.resize(usize::try_from(MAX_PAGE_JSON_BYTES).unwrap(), b' ');
            fs::write(out.join(name), content).unwrap();
            entry
        })
        .collect();
    value["pages"] = pages[..16].into();
    fs::write(&manifest, value.to_string()).unwrap();
    read_corpus_chapter(&out).unwrap();
    value["pages"] = pages.into();
    fs::write(&manifest, value.to_string()).unwrap();
    let error = read_corpus_chapter(&out).unwrap_err();
    assert!(
        matches!(error, CorpusError::ChapterTooLarge { .. }),
        "{error}"
    );
}

#[test]
fn text_masks_only_have_text_and_background() {
    let size = PixelSize::new(4, 3).unwrap();
    let mut pixels = [0; 12];
    pixels[1] = 255;
    pixels[5] = 255;
    let validate = |bytes: &[u8]| validate_mask_png(bytes, size);
    assert_eq!(
        validate(&gray((4, 3), &pixels)).unwrap().foreground_pixels,
        2
    );
    assert_eq!(
        validate(&gray((4, 3), &[0; 12])).unwrap().foreground_pixels,
        0
    );
    pixels[6] = 128;
    let blurred = MaskError::InvalidPixel {
        x: 2,
        y: 1,
        value: 128,
    };
    assert_eq!(validate(&gray((4, 3), &pixels)), Err(blurred));

    // Lo demás vale para las dos clases de máscara.
    let mut animated = Vec::new();
    let mut encoder = png::Encoder::new(Cursor::new(&mut animated), 4, 3);
    encoder.set_color(ColorType::Grayscale);
    encoder.set_animated(1, 0).unwrap();
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[0; 12]).unwrap();
    writer.finish().unwrap();
    let mut indexed = Vec::new();
    let mut encoder = png::Encoder::new(Cursor::new(&mut indexed), 4, 3);
    encoder.set_color(ColorType::Indexed);
    encoder.set_palette(vec![0, 0, 0, 255, 255, 255]);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[0; 12]).unwrap();
    writer.finish().unwrap();
    let whole = gray((4, 3), &[0; 12]);
    let wrong_size = MaskError::WrongSize {
        expected_width: 4,
        expected_height: 3,
        actual_width: 3,
        actual_height: 4,
    };
    for (bytes, expected) in [
        (gray((3, 4), &[0; 12]), wrong_size),
        (animated, MaskError::Animated),
        (b"otra cosa".to_vec(), MaskError::NotPng),
        (whole[..whole.len() - 24].to_vec(), MaskError::NotPng),
        (
            encode((4, 3), ColorType::Rgb, BitDepth::Eight, &[0; 36]),
            MaskError::InvalidFormat,
        ),
        (
            encode((4, 3), ColorType::GrayscaleAlpha, BitDepth::Eight, &[0; 24]),
            MaskError::InvalidFormat,
        ),
        (
            encode((4, 3), ColorType::Grayscale, BitDepth::Sixteen, &[0; 24]),
            MaskError::InvalidFormat,
        ),
        (indexed, MaskError::InvalidFormat),
        // El formato interno de Musubi.
        (
            encode((4, 3), ColorType::Grayscale, BitDepth::One, &[0; 3]),
            MaskError::InvalidFormat,
        ),
    ] {
        assert_eq!(validate(&bytes), Err(expected.clone()));
        assert_eq!(BalloonMask::read(&bytes, size), Err(expected));
    }
}

/// Declara revisada una máscara de la primera página, lee y restaura.
fn read_mask(out: &Path, field: &str, file: &str) -> Result<LoadedCorpus, CorpusError> {
    read_with(out, MANIFEST, |value| {
        value["pages"][0][field] = json!({ "state": "reviewed", "file": file });
    })
}

#[test]
fn a_reviewed_mask_is_read_and_a_wrong_one_is_an_error() {
    let temp = TempDir::new().unwrap();
    let out = exported(&temp);
    let mut pixels = vec![0; (SIZE.0 * SIZE.1) as usize];
    pixels[..3].fill(255);
    let path = out.join("masks/001.png");
    fs::write(&path, gray(SIZE, &pixels)).unwrap();
    let read = || read_mask(&out, "text_mask", "masks/001.png");
    let corpus = read().unwrap();
    assert_eq!(corpus.pages[0].text_mask.unwrap().foreground_pixels, 3);
    assert_eq!(corpus.pages[1].text_mask, None);

    pixels[9] = 7;
    for wrong in [gray(SIZE, &pixels), gray((2, 2), &[0; 4]), b"nada".to_vec()] {
        fs::write(&path, wrong).unwrap();
        assert!(matches!(
            read(),
            Err(CorpusError::InvalidMask {
                page: 1,
                field: "text_mask",
                ..
            })
        ));
    }
    fs::remove_file(&path).unwrap();
    assert!(matches!(read(), Err(CorpusError::Read { file, .. }) if file == "masks/001.png"));

    for (field, folder) in [("text_mask", "masks"), ("balloon_mask", "balloons")] {
        for name in [
            format!("{folder}/002.png"),
            "pages/001.png".into(),
            "../001.png".into(),
        ] {
            let error = read_mask(&out, field, &name).unwrap_err();
            assert!(
                matches!(error, CorpusError::FileName { page: 1, field: found, .. } if found == field)
            );
        }
        let state = |value: Value| {
            read_with(&out, MANIFEST, |manifest| {
                manifest["pages"][0][field] = value
            })
        };
        state(json!({ "state": "not_applicable", "file": null })).unwrap();
        for wrong in [
            json!({ "state": "reviewed", "file": null }),
            json!({ "state": "todo", "file": format!("{folder}/001.png") }),
            json!({ "state": "not_applicable", "file": format!("{folder}/001.png") }),
        ] {
            assert!(matches!(
                state(wrong),
                Err(CorpusError::InvalidMaskState { page: 1, field: found }) if found == field
            ));
        }
    }
}

#[test]
fn each_balloon_is_the_gray_that_fills_the_box_of_its_text() {
    let temp = TempDir::new().unwrap();
    let out = exported(&temp);
    // Dos diálogos comparten globo; un pensamiento y una narración, los suyos.
    let path = out.join(PAGE);
    let mut page: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let region = |order: u32, kind: &str, x: u32, y: u32| {
        json!({
            "id": format!("01ARZ3NDEKTSV4RRFFQ69G5F{order:02}"),
            "panel_id": null,
            "reading_order": order,
            "kind": kind,
            "background": null,
            "bbox": { "x": x, "y": y, "width": 40, "height": 40 },
            "polygon": null,
            "source_text": { "state": "unset" },
        })
    };
    page["regions"] = json!([
        region(1, "DialogueBubble", 10, 10),
        region(2, "DialogueBubble", 60, 10),
        region(3, "ThoughtBubble", 10, 100),
        region(4, "NarrationBox", 100, 100),
        region(5, "NarrationBox", 10, 200),
        region(6, "SfxFloating", 100, 200),
    ]);
    fs::write(&path, page.to_string()).unwrap();
    // (x inicial, x final, y inicial, y final, gris)
    type Area = (u32, u32, u32, u32, u8);
    let paint = |areas: &[Area]| {
        let mut pixels = vec![0; (SIZE.0 * SIZE.1) as usize];
        for &(left, right, top, bottom, value) in areas {
            for y in top..bottom {
                for x in left..right {
                    pixels[(y * SIZE.0 + x) as usize] = value;
                }
            }
        }
        fs::write(out.join("balloons/001.png"), gray(SIZE, &pixels)).unwrap();
        read_mask(&out, "balloon_mask", "balloons/001.png")
    };
    let shared = (5, 110, 5, 60, 40);
    let thought = (5, 60, 95, 145, 1);
    let narration = (95, 145, 95, 145, 255);
    let all = [shared, thought, narration];
    let expected = [Some(40), Some(40), Some(1), Some(255), None, None];
    let corpus = paint(&all).unwrap();
    assert_eq!(corpus.pages[0].balloons.as_deref(), Some(&expected[..]));
    assert_eq!(corpus.pages[1].balloons, None);
    // Otros globos entran por dos lados de la caja del pensamiento, y su centro
    // queda fuera porque el globo no es convexo.
    let intruders = [
        (10, 50, 100, 106, 40),
        (10, 16, 106, 140, 255),
        (24, 36, 114, 126, 0),
    ];
    let corpus = paint(&[&all[..], &intruders].concat()).unwrap();
    assert_eq!(corpus.pages[0].balloons.as_deref(), Some(&expected[..]));

    assert!(matches!(
        paint(&[shared, narration]),
        Err(CorpusError::MissingBalloon {
            page: 1,
            position: 3
        })
    ));
    // Un borde suavizado, y un globo sobre una onomatopeya.
    for stray in [(4, 5, 5, 60, 20), (95, 145, 195, 245, 80)] {
        assert!(matches!(
            paint(&[&all[..], &[stray]].concat()),
            Err(CorpusError::StrayBalloon { page: 1, value }) if value == stray.4
        ));
    }
}

#[test]
fn the_sample_fingerprint_changes_with_any_annotation() {
    let temp = TempDir::new().unwrap();
    let out = exported(&temp);
    let sample = read_corpus_chapter(&out).unwrap().sample;
    assert_eq!(read_corpus_chapter(&out).unwrap().sample, sample);
    let edited = read_with(&out, PAGE, |page| {
        page["regions"][1]["source_text"]["value"] = json!("こんばんは");
    });
    assert_ne!(edited.unwrap().sample, sample);
    let split = read_with(&out, MANIFEST, |value| value["split"] = json!("evaluation"));
    assert_ne!(split.unwrap().sample, sample);
    let mut pixels = vec![0; (SIZE.0 * SIZE.1) as usize];
    let mut masked = |value| {
        pixels[0] = value;
        fs::write(out.join("masks/001.png"), gray(SIZE, &pixels)).unwrap();
        read_mask(&out, "text_mask", "masks/001.png")
            .unwrap()
            .sample
    };
    assert_ne!(masked(0), masked(255));
    let balloon = |value| {
        let pixels = vec![value; (SIZE.0 * SIZE.1) as usize];
        fs::write(out.join("balloons/001.png"), gray(SIZE, &pixels)).unwrap();
        let corpus = read_mask(&out, "balloon_mask", "balloons/001.png");
        corpus.unwrap().sample
    };
    assert_ne!(balloon(1), balloon(2));
}

#[test]
fn a_refused_export_writes_nothing() {
    let temp = TempDir::new().unwrap();
    let path = project(&temp);
    let refused = |out: &Path, message: &str| {
        let before = files(temp.path());
        let existed = out.exists();
        let output = export_cli(&path, out.to_str().unwrap(), "calibration");
        let error = String::from_utf8_lossy(&output.stderr).into_owned();
        assert_eq!(output.status.code(), Some(2), "{error}");
        assert!(error.contains(message), "{error}");
        assert!(
            files(temp.path()) == before,
            "{message}: cambió algún archivo"
        );
        assert_eq!(out.exists(), existed);
    };
    refused(&path.join("anotaciones"), "dentro de un proyecto");
    // Otro proyecto, aunque no tenga la extensión.
    fs::create_dir(temp.path().join("otro.MUSUBI")).unwrap();
    refused(&temp.path().join("otro.MUSUBI"), "dentro de un proyecto");
    let renamed = temp.path().join("renombrado");
    fs::create_dir(&renamed).unwrap();
    fs::write(renamed.join("project.sqlite"), "").unwrap();
    refused(&renamed.join("a/b"), "dentro de un proyecto");

    // `.git` es una carpeta, o un archivo en un árbol de trabajo adicional.
    let [clone, worktree] = ["clon", "arbol"].map(|name| temp.path().join(name));
    fs::create_dir_all(clone.join(".git")).unwrap();
    fs::create_dir(&worktree).unwrap();
    fs::write(worktree.join(".git"), "gitdir: x").unwrap();
    refused(&clone, "repositorio de Git");
    refused(&clone.join("corpus/cap-01"), "repositorio de Git");
    refused(&worktree.join("corpus"), "repositorio de Git");

    let file = temp.path().join("archivo");
    fs::write(&file, "mío").unwrap();
    refused(&file, "no una carpeta");
    for existing in [MANIFEST, "pages/002.json"] {
        let out = temp.path().join(existing.replace('/', "-"));
        fs::create_dir_all(out.join(existing).parent().unwrap()).unwrap();
        fs::write(out.join(existing), "mío").unwrap();
        refused(&out, "ya contiene un corpus");
    }
}

#[cfg(windows)]
#[test]
fn a_device_path_is_rejected() {
    let temp = TempDir::new().unwrap();
    let path = project(&temp);
    let out = temp.path().join("corpus");
    let shown = out.display();
    for device in [format!(r"\\.\{shown}"), format!("//?/{shown}")] {
        let output = export_cli(&path, &device, "calibration");
        let error = String::from_utf8_lossy(&output.stderr).into_owned();
        assert_eq!(output.status.code(), Some(2), "{error}");
        assert!(
            error.contains("--out es una ruta de dispositivo"),
            "{error}"
        );
    }
    assert!(!out.exists());
}

/// Crea una unión de directorios, que no pide permisos de administrador.
#[cfg(windows)]
fn junction(link: &Path, target: &Path) {
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([link, target])
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
}

#[cfg(windows)]
#[test]
fn links_are_neither_read_nor_written_through() {
    let temp = TempDir::new().unwrap();
    let out = exported(&temp);
    let link = temp.path().join("enlace");
    junction(&link, &out);
    let is_link = |error: CorpusError| {
        assert!(matches!(error, CorpusError::Link { .. }), "{error}");
        assert_private(&error, &temp);
    };
    is_link(read_corpus_chapter(&link).unwrap_err());
    let outside = temp.path().join("fuera");
    fs::create_dir(&outside).unwrap();
    for entry in fs::read_dir(out.join("pages")).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), outside.join(entry.file_name())).unwrap();
    }
    fs::remove_dir_all(out.join("pages")).unwrap();
    junction(&out.join("pages"), &outside);
    is_link(read_corpus_chapter(&out).unwrap_err());

    let project = open_project(&temp.path().join("privado.musubi")).unwrap();
    let export = |out: &Path| {
        export_annotations(&project, out, "cap-01", CorpusSplit::Calibration).unwrap_err()
    };
    let empty = temp.path().join("vacia");
    fs::create_dir(&empty).unwrap();
    let direct = temp.path().join("directo");
    junction(&direct, &empty);
    is_link(export(&direct));
    for folder in ["pages", "masks", "balloons"] {
        let other = temp.path().join(format!("otro-{folder}"));
        fs::create_dir(&other).unwrap();
        junction(&other.join(folder), &empty);
        is_link(export(&other));
        // Se comprueba todo antes de crear nada.
        assert_eq!(fs::read_dir(&other).unwrap().count(), 1);
    }
    assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
    // Una unión hacia una subcarpeta de un repositorio o de un proyecto: lo que
    // los delata solo está en la ruta real.
    let clone = temp.path().join("clon");
    fs::create_dir_all(clone.join(".git")).unwrap();
    fs::create_dir(clone.join("datos")).unwrap();
    let hidden = temp.path().join("disimulado");
    junction(&hidden, &clone.join("datos"));
    let error = export(&hidden.join("corpus"));
    assert!(matches!(error, CorpusError::OutputInRepository), "{error}");
    let inside = temp.path().join("dentro");
    junction(&inside, &temp.path().join("privado.musubi").join("pages"));
    let error = export(&inside.join("corpus"));
    assert!(matches!(error, CorpusError::OutputInsideProject), "{error}");
}

#[test]
fn a_region_that_is_no_longer_background_exports_without_treatment() {
    let temp = TempDir::new().unwrap();
    let mut project = open_project(&project(&temp)).unwrap();
    let (content, _) = project.load().unwrap();
    let region = content.pages[0]
        .regions
        .iter()
        .find(|region| *region.kind().value() == RegionKind::BackgroundText)
        .unwrap()
        .id();
    edit_region(
        &mut project,
        region,
        RegionEdit::Kind(FieldEdit::Set(RegionKind::NarrationBox)),
    );
    let out = temp.path().join("corpus");
    export_annotations(&project, &out, "cap-01", CorpusSplit::Calibration).unwrap();
    let corpus = read_corpus_chapter(&out).unwrap();
    let region = &corpus.pages[0].annotation.regions[2];
    assert_eq!(
        (region.kind.as_str(), &region.background),
        ("NarrationBox", &None)
    );
}

#[test]
fn a_file_in_place_of_a_folder_is_found_before_writing() {
    let temp = TempDir::new().unwrap();
    let project = open_project(&project(&temp)).unwrap();
    let out = temp.path().join("corpus");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("balloons"), "un archivo").unwrap();
    let error = export_annotations(&project, &out, "cap-01", CorpusSplit::Calibration).unwrap_err();
    assert!(
        matches!(&error, CorpusError::OutputNotFolder { name } if name == "balloons"),
        "{error}"
    );
    assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
}

#[test]
fn a_damaged_or_incomplete_project_is_not_exported() {
    let temp = TempDir::new().unwrap();
    let path = project(&temp);
    let project = open_project(&path).unwrap();
    let out = temp.path().join("corpus");
    let export = |project: &Project| {
        let error =
            export_annotations(project, &out, "cap-01", CorpusSplit::Calibration).unwrap_err();
        assert!(!out.exists());
        error
    };
    let (content, _) = project.load().unwrap();
    let image = locate_page_image(&project, content.pages[1].page.id()).unwrap();
    // Un byte distinto, con el mismo tamaño. El archivo es de solo lectura.
    let mut altered = fs::read(&image).unwrap();
    *altered.last_mut().unwrap() ^= 1;
    let replacement = temp.path().join("alterada");
    fs::write(&replacement, altered).unwrap();
    fs::rename(&image, temp.path().join("aparte")).unwrap();
    assert!(matches!(
        export(&project),
        CorpusError::SourceUnavailable { page: 2 }
    ));
    fs::rename(&replacement, &image).unwrap();
    assert!(matches!(
        export(&project),
        CorpusError::SourceUnavailable { page: 2 }
    ));
    let output = export_cli(&path, out.to_str().unwrap(), "calibration");
    let error = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(1), "{error}");
    assert!(error.contains("la imagen de la página 2"), "{error}");

    let input = temp.path().join("incompleto");
    fs::create_dir(&input).unwrap();
    write_page(&input.join("1.png"), 255, false);
    fs::write(input.join("2.png"), b"no es un png").unwrap();
    let (project, failed) = import(
        &temp.path().join("incompleto.musubi"),
        input,
        SourceLanguage::Japanese,
        TargetLanguage::LatinAmericanSpanish,
    );
    assert_eq!(failed, 1);
    assert!(matches!(export(&project), CorpusError::IncompleteImport));
}

/// Volver a exportar tras corregir una anotación conserva lo declarado en el
/// manifiesto si solo se sustituyen los archivos de `pages/`.
#[test]
fn pages_can_be_replaced_with_those_of_a_later_export() {
    let temp = TempDir::new().unwrap();
    let out = exported(&temp);
    let manifest = out.join(MANIFEST);
    let mut value: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    value["pages"][0]["balloon_mask"]["state"] = json!("not_applicable");
    value["pages"][1]["text_mask"] = json!({ "state": "reviewed", "file": "masks/002.png" });
    fs::write(&manifest, value.to_string()).unwrap();
    let mask = gray(SIZE, &vec![255; (SIZE.0 * SIZE.1) as usize]);
    fs::write(out.join("masks/002.png"), mask).unwrap();
    let before = read_corpus_chapter(&out).unwrap();

    let mut project = open_project(&temp.path().join("privado.musubi")).unwrap();
    let page = project.load().unwrap().0.pages[1].page.id();
    create_region(
        &mut project,
        page,
        plain(5.0, 200.0, 20.0, 20.0),
        RegionKind::Ignore,
    );
    let later = temp.path().join("corregido");
    export_annotations(&project, &later, "cap-01", CorpusSplit::Calibration).unwrap();
    fs::copy(later.join("pages/002.json"), out.join("pages/002.json")).unwrap();
    let after = read_corpus_chapter(&out).unwrap();
    assert_eq!(after.manifest, before.manifest);
    assert_eq!(after.pages[0], before.pages[0]);
    assert_eq!(after.pages[1].text_mask, before.pages[1].text_mask);
    assert_eq!(before.pages[1].annotation.regions.len(), 1);
    assert_eq!(after.pages[1].annotation.regions.len(), 2);
}
