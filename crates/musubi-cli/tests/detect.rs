//! `musubi run` con las etapas de visión de verdad, y con los archivos de los
//! modelos ausentes o dañados (S3.2–S3.5; §6.4, §6.8).
//!
//! Las pruebas con el modelo ejecutan el binario en la raíz del repositorio, que
//! es donde `init-models` lo instala, y no escriben allí.

mod support;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use musubi_pipeline::{
    AssetRole, CancellationToken, DetectionClass, EditorialCommand, FieldEdit, ImportRequest,
    MAX_DETECTIONS_BYTES, MaskExtent, OptionalFieldEdit, Orchestrator, PageDetections, PageEdit,
    PipelineConfig, PixelSize, Project, Rect, RegionEdit, RegionGeometry, RegionKind,
    SourceLanguage, StageKind, TargetLanguage, TextRegion, UnitScope, open_project, plan_project,
};
use serde_json::Value;
use support::{with, with_path, write_png};

/// Página en color, no cuadrada y con dos globos.
const PAGE: &[u8] = include_bytes!("../../musubi-vision/src/known/color.png");
const PAGE_SIZE: (u32, u32) = (440, 760);
/// Nombre del archivo de la página. No puede aparecer en el registro.
const PAGE_FILE: &str = "pagina-privada.png";
const LIBRARY: &str = "models/downloads/onnxruntime.dll";
const MODEL: &str = "models/downloads/comic-detector";
const FILL_MODEL: &str = "models/downloads/lama-manga";
const JAPANESE_FILES: [&str; 4] = [
    "models/downloads/manga-ocr-encoder",
    "models/downloads/manga-ocr-cross-kv",
    "models/downloads/manga-ocr-decoder-step",
    "models/downloads/manga-ocr-vocabulary",
];
const ENGLISH_FILES: [&str; 3] = [
    "models/downloads/paddle-ocr-line-detector",
    "models/downloads/paddle-ocr-recognizer",
    "models/downloads/paddle-ocr-recognizer-config",
];

/// Proyecto en una carpeta temporal.
struct Desk {
    folder: tempfile::TempDir,
}

struct Output {
    code: i32,
    out: String,
    err: String,
}

impl Desk {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let input = folder.path().join("paginas");
        fs::create_dir(&input).unwrap();
        fs::write(input.join(PAGE_FILE), PAGE).unwrap();
        Self { folder }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn resume(&self) -> Vec<OsString> {
        with_path(vec!["run".into()], "--project", self.path("cap.musubi"))
    }

    fn create(&self) -> Vec<OsString> {
        self.create_in("ja")
    }

    fn create_in(&self, language: &str) -> Vec<OsString> {
        let arguments = with_path(self.resume(), "--input", self.path("paginas"));
        with(arguments, &["--lang", language, "--target", "es-419"])
    }

    fn project(&self) -> Project {
        open_project(&self.path("cap.musubi")).unwrap()
    }

    /// Regiones de la página con globos, de arriba abajo.
    fn regions(&self) -> Vec<TextRegion> {
        let mut regions: Vec<_> = self
            .project()
            .load()
            .unwrap()
            .0
            .pages
            .into_iter()
            .flat_map(|page| page.regions)
            .collect();
        regions.sort_by(|a, b| top(a).total_cmp(&top(b)));
        regions
    }

    fn write(&self, file: &str, bytes: &[u8]) {
        let path = self.path(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}

fn top(region: &TextRegion) -> f32 {
    region.geometry().value().bbox().y()
}

/// Raíz del repositorio, con los recursos instalados.
fn repository() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in [LIBRARY, MODEL, FILL_MODEL]
        .into_iter()
        .chain(JAPANESE_FILES)
        .chain(ENGLISH_FILES)
    {
        assert!(
            root.join(file).is_file(),
            "falta {file}: ejecuta `musubi init-models` en la raíz del repositorio"
        );
    }
    root
}

fn musubi(folder: &Path, arguments: &[OsString], log: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_musubi"));
    command.current_dir(folder).args(arguments);
    // El entorno del equipo no puede añadir avisos ni trazas.
    for name in [
        "OneDrive",
        "OneDriveConsumer",
        "OneDriveCommercial",
        "RUST_LOG",
    ] {
        command.env_remove(name);
    }
    if let Some(log) = log {
        command.env("RUST_LOG", log).env("NO_COLOR", "1");
    }
    let output = command.output().unwrap();
    Output {
        code: output.status.code().unwrap(),
        out: String::from_utf8(output.stdout).unwrap(),
        err: String::from_utf8(output.stderr).unwrap(),
    }
}

/// La caja coincide con la de referencia, en píxeles de la página.
#[track_caller]
fn assert_box(found: Rect, [left, top, right, bottom]: [f32; 4]) {
    for (found, expected) in [
        (found.x(), left),
        (found.y(), top),
        (found.right(), right),
        (found.bottom(), bottom),
    ] {
        assert!((found - expected).abs() < 1.0, "{found} y {expected}");
    }
}

/// La máscara guardada tiene el tamaño de la caja, y trazos y fondo.
#[track_caller]
fn assert_mask(project: &Project, region: &TextRegion) {
    let mask = region.text_mask().value().expect("la región tiene máscara");
    assert_eq!(mask.asset.role, AssetRole::TextMask);
    let png = project.read_asset(&mask.asset).unwrap();
    let image = image::load_from_memory(&png).unwrap().into_luma8();
    let bbox = region.geometry().value().bbox();
    for (side, length) in [
        (image.width(), bbox.width()),
        (image.height(), bbox.height()),
    ] {
        assert!((side as f32 - length).abs() <= 2.0, "{side} y {length}");
    }
    let values: BTreeSet<u8> = image.pixels().map(|pixel| pixel.0[0]).collect();
    assert_eq!(values, BTreeSet::from([0, 255]));
}

#[test]
fn a_chapter_is_detected_once_and_a_moved_box_only_repeats_its_mask() {
    let root = repository();
    let desk = Desk::new();
    // Una segunda página, sin nada que detectar.
    write_png(&desk.path("paginas/vacia.png"), 300, 200);

    let first = musubi(&root, &desk.create(), Some("info"));
    assert_eq!(first.code, 0, "{}", first.err);
    assert!(first.out.contains("detect: 4 procesadas"), "{}", first.out);
    assert!(first.out.contains("ocr: 2 procesadas"), "{}", first.out);
    assert!(first.out.contains("versión: bible, "), "{}", first.out);
    // El registro dice con qué proveedor se ejecuta, y nada privado.
    assert!(first.err.contains("modelo cargado"), "{}", first.err);
    assert!(first.err.contains("active=cpu"), "{}", first.err);
    let folder = desk.folder.path().file_name().unwrap().to_str().unwrap();
    for private in [folder, "models", "pagina", "cap.musubi", "\\", ":/"] {
        assert!(!first.err.contains(private), "{private}: {}", first.err);
    }

    // Referencia calculada con PyTorch sobre la misma imagen.
    let reference = include_str!("../../musubi-vision/src/known/reference.json");
    let reference: Value = serde_json::from_str(reference).unwrap();
    let expected: Vec<(u64, [f32; 4])> = reference["detector"]["color"]["detections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|found| {
            let bbox = serde_json::from_value(found["box"].clone()).unwrap();
            (found["class"].as_u64().unwrap(), bbox)
        })
        .collect();
    let mut texts: Vec<_> = expected.iter().filter(|(class, _)| *class == 1).collect();
    texts.sort_by(|a, b| a.1[1].total_cmp(&b.1[1]));
    let before = desk.regions();
    assert_eq!(before.len(), texts.len());
    let project = desk.project();
    for (region, (_, bbox)) in before.iter().zip(texts) {
        assert_box(region.geometry().value().bbox(), *bbox);
        assert_eq!(*region.kind().value(), RegionKind::DialogueBubble);
        assert_mask(&project, region);
    }
    let stored = project
        .unit_states()
        .unwrap()
        .into_iter()
        .find(|unit| {
            unit.state.stage == StageKind::Detect
                && unit.state.scope == UnitScope::Page(before[0].page_id())
        })
        .unwrap()
        .outputs;
    let bytes = project
        .read_asset_within(&stored[0], MAX_DETECTIONS_BYTES)
        .unwrap();
    let size = PixelSize::new(PAGE_SIZE.0, PAGE_SIZE.1).unwrap();
    let stored = PageDetections::decode(&bytes, size).unwrap();
    assert_eq!(stored.detections().len(), expected.len());
    // Se guardan de arriba abajo.
    let mut expected = expected;
    expected.sort_by(|a, b| a.1[1].total_cmp(&b.1[1]));
    for (found, (class, bbox)) in stored.detections().iter().zip(expected) {
        assert_eq!(found.class == DetectionClass::Bubble, class == 0);
        assert_box(found.bbox, bbox);
    }

    // Desktop, que no registra el detector, calcula las mismas huellas.
    let plan = plan_project(&project, &PipelineConfig::default()).unwrap();
    let detected: Vec<_> = plan
        .iter()
        .filter(|unit| unit.unit.key.stage == StageKind::Detect)
        .collect();
    assert_eq!(detected.len(), 4);
    assert!(detected.iter().all(|unit| unit.state.is_reusable()));
    drop(project);

    // No queda nada que detectar: ni se carga el modelo ni hace falta.
    let second = musubi(&root, &desk.resume(), Some("info"));
    assert_eq!((second.code, second.err.as_str()), (0, ""));
    assert!(second.out.contains("detect: 4 vigentes"), "{}", second.out);
    let requested = with(desk.resume(), &["--from", "detect", "--until", "detect"]);
    let without_models = musubi(desk.folder.path(), &requested, Some("info"));
    assert_eq!((without_models.code, without_models.err.as_str()), (0, ""));

    // La máscara de una caja movida tampoco lo usa; leer su texto, sí.
    let bbox = before[0].geometry().value().bbox();
    let moved = Rect::new(
        bbox.x() + 10.0,
        bbox.y() + 5.0,
        bbox.width() - 20.0,
        bbox.height() - 40.0,
    )
    .unwrap();
    let mut project = desk.project();
    let seen = project.revisions().unwrap();
    let command = EditorialCommand::EditRegion {
        region: before[0].id(),
        edit: RegionEdit::Geometry(FieldEdit::Set(RegionGeometry::from_bbox(moved))),
    };
    Orchestrator::new(PipelineConfig::default())
        .edit(&mut project, &command, &seen)
        .unwrap();
    drop(project);
    let third = musubi(desk.folder.path(), &desk.resume(), None);
    assert_eq!((third.code, third.err.as_str()), (0, ""));
    let expected = "detect: 1 procesada, 3 vigentes";
    assert!(third.out.contains(expected), "{}", third.out);
    let expected = "ocr: 1 vigente, 1 a la espera de su modelo";
    assert!(third.out.contains(expected), "{}", third.out);
    let after = desk.regions();
    assert_eq!(after.len(), 2);
    assert_eq!(after[0].id(), before[0].id());
    assert_eq!(after[0].geometry().value().bbox(), moved);
    assert_ne!(after[0].text_mask(), before[0].text_mask());
    assert_mask(&desk.project(), &after[0]);
    assert_eq!(after[1], before[1]);
}

/// Los dos globos de la página son elipses dibujadas, así que se sabe qué
/// píxeles son su interior.
#[test]
fn the_bubbles_are_segmented_after_the_detection_and_only_once() {
    let root = repository();
    let desk = Desk::new();
    let until = |arguments| with(arguments, &["--until", "bubble_seg"]);
    let inspect = || {
        musubi(
            &root,
            &["inspect".into(), desk.path("cap.musubi").into()],
            None,
        )
    };
    let first = musubi(&root, &until(desk.create()), None);
    assert_eq!((first.code, first.err.as_str()), (0, ""));
    assert!(
        first.out.contains("bubble_seg: 2 procesadas"),
        "{}",
        first.out
    );

    let project = desk.project();
    let regions = desk.regions();
    // Centro y radios de la elipse, sin su línea.
    let ellipses = [[320.0, 170.0, 88.0, 128.0], [120.0, 560.0, 78.0, 128.0]];
    assert_eq!(regions.len(), ellipses.len());
    for (region, [x, y, width, height]) in regions.iter().zip(ellipses) {
        let mask = region.bubble_mask().value().expect("tiene globo");
        assert_eq!(mask.asset.role, AssetRole::BubbleMask);
        assert!(region.bubble_mask().tracked().unwrap().allows_cleaning());
        let png = project.read_asset(&mask.asset).unwrap();
        let image = image::load_from_memory(&png).unwrap().into_luma8();
        let MaskExtent::Crop(area) = mask.extent else {
            panic!("la máscara solo cubre el globo");
        };
        let (left, top) = (area.origin().x, area.origin().y);
        let mut inside = 0;
        for (column, row, _) in image
            .enumerate_pixels()
            .filter(|(.., value)| value.0[0] == 255)
        {
            let across = ((left + column) as f32 - x) / (width + 1.5);
            let down = ((top + row) as f32 - y) / (height + 1.5);
            assert!(across.hypot(down) <= 1.0, "({column}, {row}) queda fuera");
            inside += 1;
        }
        let whole = std::f32::consts::PI * width * height;
        assert!(inside as f32 > 0.95 * whole, "{inside} de {whole}");
    }
    drop(project);
    let shown = inspect().out;
    assert!(shown.contains("bubble_seg: 2 vigentes"), "{shown}");
    assert!(shown.contains("Incidencias: ninguna"), "{shown}");

    // Ni la segunda ejecución ni segmentar otra vez necesitan los modelos.
    let folder = desk.folder.path();
    let second = musubi(folder, &until(desk.resume()), None);
    assert_eq!((second.code, second.err.as_str()), (0, ""));
    assert!(
        second.out.contains("bubble_seg: 2 vigentes"),
        "{}",
        second.out
    );
    let edit = |region: &TextRegion, edit| {
        let mut project = desk.project();
        let seen = project.revisions().unwrap();
        let region = region.id();
        let command = EditorialCommand::EditRegion { region, edit };
        Orchestrator::new(PipelineConfig::default())
            .edit(&mut project, &command, &seen)
            .unwrap();
    };
    let bbox = regions[1].geometry().value().bbox();
    let wider = Rect::new(bbox.x() - 4.0, bbox.y(), bbox.width() + 8.0, bbox.height()).unwrap();
    let wider = RegionGeometry::from_bbox(wider);
    edit(&regions[1], RegionEdit::Geometry(FieldEdit::Set(wider)));
    let third = musubi(folder, &until(desk.resume()), None);
    assert_eq!((third.code, third.err.as_str()), (0, ""));
    assert!(
        third.out.contains("bubble_seg: 2 procesadas"),
        "{}",
        third.out
    );
    assert_eq!(desk.regions()[0], regions[0], "el otro globo sale igual");

    edit(
        &regions[1],
        RegionEdit::BubbleMask(OptionalFieldEdit::Clear),
    );
    let shown = inspect().out;
    for expected in [
        "Incidencias: sin máscara de globo (1)",
        "página 1, región 2: pendiente, sin máscara de globo\n",
    ] {
        assert!(shown.contains(expected), "{expected}: {shown}");
    }
}

/// La viñeta de arriba en blanco y negro. Con `open`, sin un tramo de la línea del
/// globo, por el que el interior se une al fondo.
fn ink_page(open: bool) -> Vec<u8> {
    let color = image::load_from_memory(PAGE).unwrap().into_luma8();
    let page = image::GrayImage::from_fn(color.width(), color.height(), |x, y| {
        let gap = open && (395..415).contains(&x) && (110..230).contains(&y);
        let ink = y < 390 && color.get_pixel(x, y).0[0] < 100 && !gap;
        image::Luma([if ink { 0 } else { 255 }])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    page.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

#[test]
fn an_open_bubble_ends_up_as_an_issue_of_its_region() {
    let root = repository();
    for (open, issues, item) in [
        (false, "Incidencias: ninguna", "pendiente\n"),
        (
            true,
            "Incidencias: sin máscara de globo (1)",
            "pendiente, sin máscara de globo\n",
        ),
    ] {
        let desk = Desk::new();
        desk.write(&format!("paginas/{PAGE_FILE}"), &ink_page(open));
        let run = with(desk.create(), &["--until", "bubble_seg"]);
        let output = musubi(&root, &run, None);
        assert_eq!((output.code, output.err.as_str()), (0, ""));
        assert!(
            output.out.contains("bubble_seg: 1 procesada"),
            "{}",
            output.out
        );
        let inspect = ["inspect".into(), desk.path("cap.musubi").into()];
        let shown = musubi(&root, &inspect, None).out;
        assert!(shown.contains(issues), "{shown}");
        let item = format!("página 1, región 1: {item}");
        assert!(shown.contains(&item), "{shown}");
    }
}

/// Lo que muestra `inspect`.
fn inspect(desk: &Desk) -> String {
    let arguments = ["inspect".into(), desk.path("cap.musubi").into()];
    let output = musubi(desk.folder.path(), &arguments, None);
    assert_eq!((output.code, output.err.as_str()), (0, ""));
    output.out
}

fn edit(desk: &Desk, command: &EditorialCommand) {
    let mut project = desk.project();
    let seen = project.revisions().unwrap();
    Orchestrator::new(PipelineConfig::default())
        .edit(&mut project, command, &seen)
        .unwrap();
}

/// Las dos viñetas del dibujo, su orden, los tipos y lo que se puede limpiar. Después
/// de detectar no hace falta ningún modelo.
#[test]
fn panels_are_ordered_and_bubbles_are_classified() {
    let root = repository();
    let desk = Desk::new();
    let folder = desk.folder.path();
    let run = |arguments: Vec<OsString>, expected: &[&str]| {
        let output = musubi(folder, &arguments, None);
        assert_eq!((output.code, output.err.as_str()), (0, ""));
        for line in expected {
            assert!(output.out.contains(line), "{line}: {}", output.out);
        }
    };
    let detected = musubi(
        &root,
        &with(desk.create(), &["--until", "bubble_seg"]),
        None,
    );
    assert_eq!((detected.code, detected.err.as_str()), (0, ""));

    let until = with(
        desk.resume(),
        &["--until", "classify", "--report", "informe.json"],
    );
    run(
        until,
        &["panels_order: 1 procesada\n", "classify: 2 procesadas\n"],
    );
    let saved: Value =
        serde_json::from_slice(&fs::read(desk.path("informe.json")).unwrap()).unwrap();
    let stages: Vec<_> = saved["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|stage| {
            let executed = stage["units"]["executed"].as_u64().unwrap();
            (stage["stage"].as_str().unwrap(), executed)
        })
        .collect();
    assert_eq!(
        stages,
        [
            ("detect", 0),
            ("bubble_seg", 0),
            ("panels_order", 1),
            ("classify", 2)
        ]
    );
    // Falta la clasificación efectiva.
    let shown = inspect(&desk);
    assert!(
        shown.contains("Listas para limpiar: 0 de 2 regiones"),
        "{shown}"
    );
    run(
        with(desk.resume(), &["--from", "effective_classification"]),
        // Los globos son lisos: tampoco hace falta el modelo de relleno.
        &[
            "effective_classification: 2 procesadas\n",
            "clean: 1 procesada\n",
        ],
    );
    let shown = inspect(&desk);
    for expected in [
        "Contenido: 2 regiones, 2 viñetas, 0 notas",
        "Incidencias: ninguna",
        "Listas para limpiar: 2 de 2 regiones",
    ] {
        assert!(shown.contains(expected), "{expected}: {shown}");
    }

    let page = || desk.project().load().unwrap().0.pages.remove(0);
    let content = page();
    let mut panels = content.panels.clone();
    panels.sort_by_key(|panel| panel.reading_order());
    let frames = [[14.0, 14.0, 427.0, 381.0], [14.0, 396.0, 427.0, 747.0]];
    assert_eq!(panels.len(), frames.len());
    let regions = desk.regions();
    for (index, (panel, [left, top, right, bottom])) in panels.iter().zip(frames).enumerate() {
        let found = panel.geometry().value().bbox();
        for (found, expected) in [
            (found.x(), left),
            (found.y(), top),
            (found.right(), right),
            (found.bottom(), bottom),
        ] {
            // Las viñetas tienen la precisión de unas celdas de pocos píxeles.
            assert!((found - expected).abs() < 6.0, "{found} y {expected}");
        }
        let region = &regions[index];
        assert_eq!(region.panel_id().value(), Some(&panel.id()));
        assert_eq!(region.reading_order(), index as u32);
        assert_eq!(*region.kind().value(), RegionKind::DialogueBubble);
        assert!(!region.kind().is_protected());
    }

    // Lo que decide el editor sigue después de repetirlo todo.
    edit(
        &desk,
        &EditorialCommand::EditPage {
            page: content.page.id(),
            edit: PageEdit::PanelSequence(vec![panels[1].id(), panels[0].id()]),
        },
    );
    edit(
        &desk,
        &EditorialCommand::EditRegion {
            region: regions[0].id(),
            edit: RegionEdit::Kind(FieldEdit::Set(RegionKind::NarrationBox)),
        },
    );
    let decided = page();
    run(
        desk.resume(),
        &[
            "panels_order: 1 procesada\n",
            "classify: 1 vigente, 1 omitida\n",
        ],
    );
    assert_eq!(page(), decided);
    let order: Vec<_> = desk
        .regions()
        .iter()
        .map(|region| region.reading_order())
        .collect();
    assert_eq!(order, [1, 0]);
    let nothing_left = [
        "panels_order: 1 vigente\n",
        "effective_classification: 2 vigentes\n",
        "clean: 1 vigente\n",
    ];
    run(desk.resume(), &nothing_left);
}

/// Una región dibujada sobre un trozo liso de la viñeta: sin texto ni globo no se sabe
/// qué es, y la duda impide limpiarla hasta que decide el editor.
#[test]
fn a_doubtful_kind_waits_for_the_editor() {
    let desk = Desk::new();
    let detected = musubi(&repository(), &desk.create(), None);
    assert_eq!((detected.code, detected.err.as_str()), (0, ""));
    let page = desk.regions()[0].page_id();
    let blank = Rect::new(180.0, 330.0, 40.0, 30.0).unwrap();
    edit(
        &desk,
        &EditorialCommand::CreateRegion {
            page,
            geometry: RegionGeometry::from_bbox(blank),
            kind: RegionKind::DialogueBubble,
        },
    );
    let region = || {
        let mut regions = desk.regions().into_iter();
        regions
            .find(|region| region.geometry().value().bbox() == blank)
            .unwrap()
    };
    let decide = |kind| {
        let region = region().id();
        let edit_kind = RegionEdit::Kind(kind);
        edit(
            &desk,
            &EditorialCommand::EditRegion {
                region,
                edit: edit_kind,
            },
        );
    };
    let doubtful = "tipo dudoso (1)";
    assert!(!inspect(&desk).contains(doubtful));
    decide(FieldEdit::Reactivate);
    let output = musubi(desk.folder.path(), &desk.resume(), None);
    assert_eq!((output.code, output.err.as_str()), (0, ""));
    let shown = inspect(&desk);
    assert!(shown.contains(doubtful), "{shown}");
    let ready = "Listas para limpiar: 2 de 3 regiones";
    assert!(shown.contains(ready), "{shown}");
    assert!(!region().kind().is_protected());

    decide(FieldEdit::Set(RegionKind::Ignore));
    let shown = inspect(&desk);
    assert!(!shown.contains(doubtful), "{shown}");
    assert!(shown.contains(ready), "{shown}");
}

/// Sin instalar nada se importa y se exporta el borrador igual que siempre. Solo
/// es un error si se piden etapas concretas.
#[test]
fn without_the_model_the_chapter_is_imported_and_the_message_says_how_to_install_it() {
    let desk = Desk::new();
    let folder = desk.folder.path();
    let report = || -> Value {
        serde_json::from_slice(&fs::read(desk.path("informe.json")).unwrap()).unwrap()
    };
    let arguments = with(desk.create(), &["--draft", "--out", "cap.pdf"]);
    let arguments = with(arguments, &["--report", "informe.json"]);
    let output = musubi(folder, &arguments, None);
    assert_eq!((output.code, output.err.as_str()), (0, ""));
    let explained = "La etapa detect no está disponible: falta la biblioteca ONNX Runtime. \
                     Ejecuta `musubi init-models` para instalarla. Hazlo en la carpeta de Musubi, \
                     no en la del capítulo, y repite la orden desde ahí: seguirá donde se \
                     quedó.\n";
    assert!(output.out.contains(explained), "{}", output.out);
    let unavailable = "Etapas no disponibles en esta versión: bible, ";
    assert!(output.out.contains(unavailable), "{}", output.out);
    // Las viñetas no necesitan el modelo; se repiten cuando haya regiones.
    let ordered = "panels_order: 1 procesada\n";
    assert!(output.out.contains(ordered), "{}", output.out);
    assert!(desk.path("cap-BORRADOR.pdf").is_file());
    let saved = report();
    assert_eq!(saved["result"], "completed");
    assert_eq!(saved["units"]["model_unavailable"], 1);

    // El intervalo que no incluye la etapa no la necesita.
    let ingest = with(desk.resume(), &["--until", "ingest"]);
    let output = musubi(folder, &ingest, None);
    assert_eq!((output.code, output.err.as_str()), (0, ""));
    assert!(!output.out.contains("init-models"), "{}", output.out);

    for option in ["--from", "--until"] {
        let requested = with(desk.resume(), &[option, "detect"]);
        let requested = with(requested, &["--report", "informe.json"]);
        let output = musubi(folder, &requested, None);
        assert_eq!((output.code, output.err.as_str()), (1, explained));
        assert_eq!(report()["result"], "model_unavailable");
    }

    // Con la biblioteca, lo que falta es el modelo.
    desk.write(LIBRARY, b"no se llega a abrir");
    let output = musubi(folder, &desk.resume(), None);
    assert_eq!((output.code, output.err.as_str()), (0, ""));
    let missing = "falta el recurso comic-detector. Ejecuta `musubi init-models`";
    assert!(output.out.contains(missing), "{}", output.out);

    // Instalado, la misma orden sigue donde se quedó.
    let output = musubi(&repository(), &desk.resume(), None);
    assert_eq!((output.code, output.err.as_str()), (0, ""));
    assert!(
        output.out.contains("detect: 3 procesadas"),
        "{}",
        output.out
    );
    assert!(output.out.contains(ordered), "{}", output.out);
}

/// Un archivo que no es el esperado sí es un error, y no se carga.
#[test]
fn a_damaged_file_is_an_error_that_says_how_to_replace_it() {
    let desk = Desk::new();
    let folder = desk.folder.path();
    let check = |cause: &str| {
        let output = musubi(folder, &desk.create(), Some("off"));
        let expected = format!(
            "La etapa detect no está disponible: {cause}. Hazlo en la carpeta de Musubi, no \
             en la del capítulo, y repite la orden desde ahí: seguirá donde se quedó.\n"
        );
        assert_eq!((output.code, output.err), (1, expected));
    };
    desk.write(MODEL, b"no es un modelo");
    desk.write(LIBRARY, b"no es una biblioteca");
    check(
        "la biblioteca ONNX Runtime no es la esperada: su SHA-256 no coincide. Ejecuta \
         `musubi init-models` para reponerla",
    );
    desk.write(LIBRARY, &fs::read(repository().join(LIBRARY)).unwrap());
    check(
        "el recurso comic-detector no es el esperado: su SHA-256 no coincide. Ejecuta \
         `musubi init-models` para reponerlo",
    );
}

/// Un globo con las dos líneas en inglés del caso conocido del lector.
fn english_page() -> Vec<u8> {
    let lines = include_bytes!("../../musubi-vision/src/known/lines.png");
    let lines = image::load_from_memory(lines).unwrap().into_luma8();
    let page = image::GrayImage::from_fn(700, 900, |x, y| {
        let (across, down) = ((x as f32 - 350.0) / 220.0, (y as f32 - 250.0) / 140.0);
        let is_border = (0.98..1.02).contains(&across.hypot(down));
        let text = x.checked_sub(190).zip(y.checked_sub(202));
        let text = text.and_then(|(x, y)| lines.get_pixel_checked(x, y));
        match text {
            Some(pixel) => *pixel,
            None => image::Luma([if is_border { 0 } else { 255 }]),
        }
    });
    let mut png = std::io::Cursor::new(Vec::new());
    page.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

/// Los textos se guardan en el proyecto, y ningún mensaje los muestra. Cada capítulo solo
/// carga los modelos de su idioma.
#[test]
fn the_texts_are_read_and_never_shown() {
    // `readings` son trozos de los textos de los globos.
    let check = |language: &str, page: &[u8], models: &[&str], other: &str, readings: &[&str]| {
        let root = repository();
        let desk = Desk::new();
        desk.write(&format!("paginas/{PAGE_FILE}"), page);
        let until = |arguments| {
            let arguments = with(arguments, &["--until", "ocr"]);
            with_path(arguments, "--report", desk.path("informe.json"))
        };
        let output = musubi(&root, &until(desk.create_in(language)), Some("trace"));
        assert_eq!(output.code, 0, "{}", output.err);
        assert!(output.out.contains("ocr: "), "{}", output.out);
        for model in models {
            let model = format!("model=\"{model}\"");
            let loaded = |line: &str| line.contains(&model) && line.contains("active=cpu");
            assert!(output.err.lines().any(loaded), "{model}");
        }
        for shown in [&output.out, &output.err] {
            assert!(!shown.contains(other), "{shown}");
        }
        let texts: Vec<_> = desk
            .regions()
            .iter()
            .map(|region| {
                let text = region.source_text().value().expect("se leyó");
                text.as_str().to_owned()
            })
            .collect();
        for reading in readings {
            assert!(texts.iter().any(|text| text.contains(reading)));
        }
        let current = match texts.len() {
            1 => "ocr: 1 vigente".to_owned(),
            many => format!("ocr: {many} vigentes"),
        };
        let shown = inspect(&desk);
        assert!(shown.contains(&current), "{shown}");
        let report = fs::read_to_string(desk.path("informe.json")).unwrap();
        assert!(report.contains(r#""ocr""#), "{report}");
        for shown in [&output.out, &output.err, &shown, &report] {
            for reading in readings {
                assert!(!shown.contains(reading), "{shown}");
            }
        }
        // Ni el registro más detallado ni el informe dicen de qué archivos salen.
        let folder = desk.folder.path().file_name().unwrap().to_str().unwrap();
        for private in [folder, "pagina-privada", "cap.musubi", "models", "\\", ":/"] {
            for shown in [&output.out, &output.err, &report] {
                assert!(!shown.contains(private), "{private}: {shown}");
            }
        }

        // Repetirla no necesita los modelos.
        let again = musubi(desk.folder.path(), &until(desk.resume()), Some("info"));
        assert_eq!((again.code, again.err.as_str()), (0, ""));
        assert!(again.out.contains(&current), "{}", again.out);
    };
    check(
        "ja",
        PAGE,
        &[
            "manga-ocr-encoder",
            "manga-ocr-cross-kv",
            "manga-ocr-decoder-step",
        ],
        "paddle-ocr",
        &["天気", "どこ"],
    );
    check(
        "en",
        &english_page(),
        &["paddle-ocr-line-detector", "paddle-ocr-recognizer"],
        "manga-ocr",
        &["WAIT", "GHOST"],
    );
}

/// No hay nada que instalar: solo es un error si se pide la etapa.
#[test]
fn a_chapter_in_a_language_without_a_reader_ends_well_and_is_never_read() {
    let root = repository();
    let desk = Desk::new();
    // La CLI todavía no crea proyectos en coreano (§6.8), pero sí los reanuda.
    let request = ImportRequest {
        project: desk.path("cap.musubi"),
        input: desk.path("paginas"),
        series: None,
        source_language: SourceLanguage::Korean,
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    };
    let imported = Orchestrator::new(PipelineConfig::default()).import_project(
        &request,
        &CancellationToken::new(),
        || {},
    );
    drop(imported.unwrap());
    let explained = "La etapa ocr no está disponible: Musubi todavía no lee textos en coreano. \
                     Lo demás quedó guardado.\n";
    let output = musubi(&root, &desk.resume(), None);
    assert_eq!((output.code, output.err.as_str()), (0, ""));
    assert!(output.out.contains(explained), "{}", output.out);
    assert!(!output.out.contains("init-models"), "{}", output.out);
    let waiting = "ocr: 2 a la espera de su modelo\n";
    assert!(output.out.contains(waiting), "{}", output.out);

    let requested = with(desk.resume(), &["--until", "ocr"]);
    let output = musubi(&root, &requested, None);
    assert_eq!((output.code, output.err.as_str()), (1, explained));
    for region in desk.regions() {
        assert!(region.source_text().is_unset());
    }
    let shown = inspect(&desk);
    assert!(shown.contains("ocr: 2 pendientes"), "{shown}");
}

/// Los del otro idioma no están nunca, y no se mencionan.
#[test]
fn a_missing_or_damaged_reader_is_explained_like_the_detector() {
    for (language, files, name, other) in [
        ("ja", &JAPANESE_FILES[..], "manga-ocr-", "paddle-ocr"),
        ("en", &ENGLISH_FILES[..], "paddle-ocr-", "manga-ocr"),
    ] {
        let desk = Desk::new();
        let folder = desk.folder.path();
        let detected = with(desk.create_in(language), &["--until", "classify"]);
        assert_eq!(musubi(&repository(), &detected, None).code, 0);
        desk.write(LIBRARY, &fs::read(repository().join(LIBRARY)).unwrap());
        // Falta cada archivo, uno detrás de otro.
        for file in files {
            let id = file.rsplit('/').next().unwrap();
            let missing = format!(
                "La etapa ocr no está disponible: falta el recurso {id}. Ejecuta \
                 `musubi init-models`"
            );
            let output = musubi(folder, &desk.resume(), None);
            assert_eq!((output.code, output.err.as_str()), (0, ""));
            assert!(output.out.contains(&missing), "{}", output.out);
            assert!(!output.out.contains(other), "{}", output.out);
            // Es un error si se pide la etapa.
            let output = musubi(folder, &with(desk.resume(), &["--until", "ocr"]), None);
            assert_eq!(output.code, 1);
            assert!(output.err.starts_with(&missing), "{}", output.err);
            desk.write(file, b"no es el esperado");
        }
        let output = musubi(folder, &desk.resume(), Some("off"));
        assert_eq!(output.code, 1);
        let damaged = format!("La etapa ocr no está disponible: el recurso {name}");
        assert!(output.err.starts_with(&damaged), "{}", output.err);
        let cause = "su SHA-256 no coincide";
        assert!(output.err.contains(cause), "{}", output.err);
        assert!(!output.err.contains(other), "{}", output.err);
    }
}
