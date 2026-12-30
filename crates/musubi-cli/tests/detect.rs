//! `musubi run` con el detector de verdad y con sus archivos ausentes o dañados
//! (S3.2; §6.4, §6.8).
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
    AssetRole, DetectionClass, EditorialCommand, FieldEdit, MAX_DETECTIONS_BYTES, Orchestrator,
    PageDetections, PipelineConfig, PixelSize, Project, Rect, RegionEdit, RegionGeometry,
    RegionKind, StageKind, TextRegion, UnitScope, open_project, plan_project,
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
        let arguments = with_path(self.resume(), "--input", self.path("paginas"));
        with(arguments, &["--lang", "ja", "--target", "es-419"])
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
    for file in [LIBRARY, MODEL] {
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
    assert!(first.out.contains("versión: bubble_seg"), "{}", first.out);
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

    // La máscara de una caja movida tampoco lo usa.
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
    let third = musubi(desk.folder.path(), &desk.resume(), Some("info"));
    assert_eq!((third.code, third.err.as_str()), (0, ""));
    let expected = "detect: 1 procesada, 3 vigentes";
    assert!(third.out.contains(expected), "{}", third.out);
    let after = desk.regions();
    assert_eq!(after.len(), 2);
    assert_eq!(after[0].id(), before[0].id());
    assert_eq!(after[0].geometry().value().bbox(), moved);
    assert_ne!(after[0].text_mask(), before[0].text_mask());
    assert_mask(&desk.project(), &after[0]);
    assert_eq!(after[1], before[1]);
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
    let unavailable = "Etapas no disponibles en esta versión: bubble_seg, ";
    assert!(output.out.contains(unavailable), "{}", output.out);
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
