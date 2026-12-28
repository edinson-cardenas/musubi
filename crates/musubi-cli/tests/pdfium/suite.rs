//! `musubi run` con PDF de verdad, PDFium y el binario (S2.2; §6.3, §6.8).
//!
//! Los documentos se generan con `lopdf` y lo que se espera de cada página se
//! calcula sin leerlos. Cada orden es un proceso nuevo, así que comparar dos
//! copias comprueba también que PDFium dibuja siempre igual.

#[path = "../support/mod.rs"]
mod support;

#[path = "../../../musubi-ingest/src/pdf/testing.rs"]
mod testing;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{self, Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use image::ImageFormat;
use lopdf::{EncryptionState, EncryptionVersion, Object, Permissions, dictionary};
use musubi_pipeline::{
    CancellationToken, Fingerprint, ImportRequest, ImportSlot, ImportState, IngestError,
    IngestRequest, IngestedPage, Ingestor, LocalIngestor, OpenedSource, Orchestrator,
    PipelineConfig, SourceLanguage, SourcePage, TargetLanguage, open_project,
};
use serde_json::{Value, json};
use support::{with, with_path};
use testing::{Page, Pdf, covering, image, jpeg_image, library, numbers, save};

pub(crate) const ARE_COMPILED: bool = true;

const PDF: &str = "cap.pdf";
/// Desde la carpeta de trabajo del binario.
const LIBRARY: &str = "models/downloads/pdfium.dll";
const CHILD: &str = "MUSUBI_TEST_PDF_CHILD";

/// Carpeta desde la que se ejecuta el binario, con PDFium en `models`.
struct Desk {
    folder: tempfile::TempDir,
}

/// Lo que se guardó de una página.
#[derive(Debug, PartialEq)]
struct Picture {
    size: [u32; 2],
    /// Uno en gris y tres en color.
    channels: u8,
    pixels: Vec<u8>,
    points: [f32; 2],
}

/// Todo lo que no puede cambiar en una página confirmada, con el momento en que
/// se escribió cada archivo.
#[derive(Debug, PartialEq)]
struct Kept {
    slots: Vec<ImportSlot>,
    /// Cada página y su unidad `ingest`, con la revisión en que se confirmó.
    pages: Vec<String>,
    units: Vec<String>,
    files: BTreeMap<PathBuf, SystemTime>,
}

impl Desk {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let installed = folder.path().join(LIBRARY);
        fs::create_dir_all(installed.parent().unwrap()).unwrap();
        fs::copy(library(), installed).unwrap();
        Self { folder }
    }

    fn with(pdf: Pdf) -> Self {
        let desk = Self::new();
        desk.save(&pdf.bytes());
        desk
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn save(&self, pdf: &[u8]) {
        fs::write(self.path(PDF), pdf).unwrap();
    }

    fn project(&self) -> PathBuf {
        self.path("cap.musubi")
    }

    fn command(&self, arguments: &[OsString]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_musubi"));
        command.current_dir(self.folder.path()).args(arguments);
        // El entorno del equipo no puede añadir avisos ni trazas.
        for name in [
            "OneDrive",
            "OneDriveConsumer",
            "OneDriveCommercial",
            "RUST_LOG",
        ] {
            command.env_remove(name);
        }
        command
    }

    fn create(&self) -> Vec<OsString> {
        let arguments = with(
            vec!["run".into()],
            &["--project", "cap.musubi", "--input", PDF],
        );
        let arguments = with(arguments, &["--lang", "ja", "--target", "es-419"]);
        with_path(arguments, "--report", self.path("informe.json"))
    }

    /// Importa y devuelve el código, la salida y los errores.
    fn import(&self) -> (i32, String, String) {
        shown(&self.command(&self.create()).output().unwrap())
    }

    fn import_well(&self, summary: &str) {
        let (code, out, err) = self.import();
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        assert!(out.starts_with(summary), "{out}");
    }

    fn inspect(&self, more: &[&str]) -> String {
        let arguments = with(vec!["inspect".into(), "cap.musubi".into()], more);
        let (code, out, err) = shown(&self.command(&arguments).output().unwrap());
        assert_eq!((code, err.as_str()), (0, ""));
        out
    }

    fn ingest_report(&self) -> Value {
        let report = fs::read(self.path("informe.json")).unwrap();
        serde_json::from_slice::<Value>(&report).unwrap()["ingest"].clone()
    }

    fn slots(&self) -> Vec<ImportSlot> {
        open_project(&self.project())
            .unwrap()
            .import_slots()
            .unwrap()
    }

    /// Lo guardado de cada página confirmada, por su número.
    fn pictures(&self) -> BTreeMap<u32, Picture> {
        let project = open_project(&self.project()).unwrap();
        let content = project.load().unwrap().0;
        let pictures = content.pages.iter().map(|page| {
            let page = &page.page;
            let bytes = project.read_asset(page.source()).unwrap();
            let image = image::load_from_memory_with_format(&bytes, ImageFormat::Png).unwrap();
            let work = page.dimensions().work();
            assert_eq!(
                [work.width(), work.height()],
                [image.width(), image.height()]
            );
            let physical = page.dimensions().physical();
            let picture = Picture {
                size: [work.width(), work.height()],
                channels: image.color().channel_count(),
                pixels: image.into_bytes(),
                points: [physical.width_pt(), physical.height_pt()],
            };
            (page.number().get(), picture)
        });
        pictures.collect()
    }

    /// Lo guardado de esas páginas, que deben estar confirmadas.
    fn kept(&self, numbers: &[u32]) -> Kept {
        let project = open_project(&self.project()).unwrap();
        let mut slots = project.import_slots().unwrap();
        slots.retain(|slot| numbers.contains(&slot.number.get()));
        assert!(slots.iter().all(|slot| slot.state.is_confirmed()));
        let ids: Vec<_> = slots.iter().map(|slot| slot.page_id).collect();
        let content = project.load().unwrap().0;
        let pages = content.pages.into_iter().map(|page| page.page);
        let pages: Vec<_> = pages.filter(|page| ids.contains(&page.id())).collect();
        let sources: Vec<_> = pages.iter().map(|page| *page.source()).collect();
        let mut units = project.unit_states().unwrap();
        units.retain(|unit| unit.outputs.iter().any(|output| sources.contains(output)));
        assert_eq!((pages.len(), units.len()), (numbers.len(), numbers.len()));
        let files = ids.iter().flat_map(|id| {
            let assets = self.project().join(format!("pages/{id}/assets"));
            let files = fs::read_dir(assets).unwrap().map(|entry| {
                let entry = entry.unwrap();
                (entry.path(), entry.metadata().unwrap().modified().unwrap())
            });
            files.collect::<Vec<_>>()
        });
        Kept {
            files: files.collect(),
            slots,
            pages: pages.iter().map(|page| format!("{page:?}")).collect(),
            units: units.iter().map(|unit| format!("{unit:?}")).collect(),
        }
    }
}

fn shown(output: &Output) -> (i32, String, String) {
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
    (
        output.status.code().unwrap(),
        text(&output.stdout),
        text(&output.stderr),
    )
}

/// Bytes sin ningún patrón, siempre los mismos para cada semilla.
fn noise(seed: u32, length: usize) -> Vec<u8> {
    let mut state = seed;
    let bytes = std::iter::repeat_with(|| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state.to_be_bytes()[0]
    });
    bytes.take(length).collect()
}

/// Página de 20×30 puntos que ocupa entera una imagen gris de 40×60: se extrae.
fn scan(seed: u32) -> Page {
    let data = noise(seed, 40 * 60);
    Page::covered(20.0, 30.0, image(40, 60, "DeviceGray", 8, data))
}

fn scan_picture(seed: u32) -> Picture {
    Picture {
        size: [40, 60],
        channels: 1,
        pixels: noise(seed, 40 * 60),
        points: [20.0, 30.0],
    }
}

/// Página de 72×36 puntos, 300×150 píxeles, con la mitad izquierda roja: se
/// renderiza.
fn drawing() -> Page {
    Page::new(72.0, 36.0, "1 0 0 rg 0 0 36 36 re f")
}

fn drawing_picture() -> Picture {
    let row = [[255, 0, 0]; 150].into_iter().chain([[255; 3]; 150]);
    Picture {
        size: [300, 150],
        channels: 3,
        pixels: row.flatten().collect::<Vec<_>>().repeat(150),
        points: [72.0, 36.0],
    }
}

/// Página que se renderiza y tiene bordes suavizados: texto, curvas y una
/// imagen girada y reducida.
fn artwork() -> Page {
    let content = "q 0.2 0.4 0.7 rg 10 10 m 40 140 120 90 130 20 c f Q \
                   q 1.3 w 5 95 m 140 60 l S Q \
                   BT /F 17.3 Tf 12.7 48.1 Td (Musubi 2.2) Tj ET \
                   q 40 13 -11 37 88 71 cm /I Do Q";
    let picture = image(90, 70, "DeviceRGB", 8, noise(77, 90 * 70 * 3));
    Page::new(147.3, 118.9, content).with_image(picture)
}

/// Página con un JPEG cortado, que no se puede importar.
fn broken() -> Page {
    let mut jpeg = Vec::new();
    let pixels = noise(5, 40 * 60 * 3);
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode(&pixels, 40, 60, image::ExtendedColorType::Rgb8)
        .unwrap();
    jpeg.truncate(jpeg.len() / 2);
    Page::covered(20.0, 30.0, jpeg_image(40, 60, "DeviceRGB", jpeg))
}

/// El mismo documento, guardado por otro programa: objetos comprimidos,
/// renumerados y con otros metadatos.
fn saved_again(pdf: Pdf) -> Vec<u8> {
    let mut document = pdf.finish();
    let info = document.add_object(dictionary! {
        "Producer" => Object::string_literal("otro programa"),
    });
    document.trailer.set("Info", info);
    document.renumber_objects_with(1_000);
    document.compress();
    save(document)
}

fn report_page(number: u32, dpi: Option<u32>, annotations: bool) -> Value {
    json!({
        "page": number,
        "state": "imported",
        "failure": null,
        "damaged_profile": false,
        "reduced_dpi": dpi,
        "annotations": annotations
    })
}

#[test]
fn extracted_and_rendered_pages_are_stored_as_they_are_seen() {
    let color = noise(9, 30 * 20 * 3);
    let photo = Page::covered(15.0, 10.0, image(30, 20, "DeviceRGB", 8, color.clone()));
    // La misma imagen con algo dibujado encima ya no se puede extraer.
    let labelled = scan(3).after("1 g 0 0 10 30 re f");
    let desk = Desk::with(Pdf::of([scan(1), drawing(), photo, labelled]));
    desk.import_well("Proyecto creado con 4 páginas.\n");
    let mut found = desk.pictures();
    assert_eq!(found[&1], scan_picture(1));
    assert_eq!(found[&2], drawing_picture());
    assert_eq!(
        found[&3],
        Picture {
            size: [30, 20],
            channels: 3,
            pixels: color,
            points: [15.0, 10.0],
        }
    );
    // 20×30 puntos a 300 DPI, con la mitad izquierda tapada de blanco.
    let labelled = found.remove(&4).unwrap();
    assert_eq!((labelled.size, labelled.channels), ([83, 125], 1));
    assert_eq!(labelled.points, [20.0, 30.0]);
    for row in labelled.pixels.chunks(83) {
        assert!(row[..41].iter().all(|value| *value == 255));
        assert!(row[42..].iter().any(|value| *value != 255));
    }
    let expected: Vec<_> = (1..=4)
        .map(|number| report_page(number, None, false))
        .collect();
    assert_eq!(desk.ingest_report(), Value::from(expected));

    // Repetir la orden no escribe nada.
    let before = desk.kept(&[1, 2, 3, 4]);
    desk.import_well("Proyecto reanudado con 4 páginas.\n");
    assert_eq!(desk.kept(&[1, 2, 3, 4]), before);
}

/// Las páginas confirmadas se renderizaron: la copia solo sirve si PDFium las
/// vuelve a dibujar exactamente igual en otro proceso.
#[test]
fn a_repaired_copy_only_imports_the_damaged_page() {
    let desk = Desk::with(Pdf::of([artwork(), broken(), drawing(), scan(4)]));
    let explained = format!(
        "Error: 1 página no se pudo importar:\n  página 2 de \"{PDF}\": está dañada o no se puede \
         interpretar. Vuelve a exportar el PDF o consigue otra copia.\nLo demás quedó guardado y \
         no se ejecutó ninguna etapa. Repite la orden con una copia del PDF que tenga esa página \
         bien y las demás iguales.\n"
    );
    for summary in ["Proyecto creado con 3 de 4", "El proyecto tiene 3 de 4"] {
        let result = desk.import();
        assert_eq!(
            result,
            (1, format!("{summary} páginas.\n"), explained.clone())
        );
    }
    assert_eq!(desk.ingest_report()[1]["failure"], "damaged");
    let before = desk.kept(&[1, 3, 4]);
    let art = &desk.pictures()[&1];
    let smooth = art.pixels.iter().filter(|value| (1..255).contains(*value));
    assert!(
        smooth.count() > 1_000,
        "la página no tiene bordes suavizados"
    );

    desk.save(&saved_again(Pdf::of([
        artwork(),
        scan(2),
        drawing(),
        scan(4),
    ])));
    desk.import_well("Importación completada con 4 páginas.\n");
    assert_eq!(desk.kept(&[1, 3, 4]), before);
    let found = desk.pictures();
    assert_eq!(found[&2], scan_picture(2));
    assert_eq!(found[&3], drawing_picture());
    assert_eq!(found[&4], scan_picture(4));

    let complete = desk.kept(&[1, 2, 3, 4]);
    let originals = complete.slots.iter().map(|slot| match slot.state {
        ImportState::Confirmed { original, .. } => original,
        _ => unreachable!(),
    });
    let originals: Vec<_> = originals.collect();
    assert_ne!(originals[0], originals[1]);
    assert_eq!([originals[2], originals[3]], [originals[0]; 2]);
    desk.import_well("Proyecto reanudado con 4 páginas.\n");
    assert_eq!(desk.kept(&[1, 2, 3, 4]), complete);
}

#[test]
fn a_copy_with_another_page_changed_is_rejected_without_changes() {
    let original = || [artwork(), broken(), drawing()];
    let desk = Desk::with(Pdf::of(original()));
    assert_eq!(desk.import().0, 1);
    let before = (desk.kept(&[1, 3]), desk.slots());
    let rejected = |copy: Vec<u8>, number: u32| {
        desk.save(&copy);
        let (code, out, err) = desk.import();
        assert_eq!((code, out.as_str()), (1, ""), "{err}");
        let named = format!(
            "la página {number} no es la misma.\n  página {number} de \"{PDF}\"\nNo se cambió nada."
        );
        assert!(err.contains(&named), "{err}");
        assert_eq!((desk.kept(&[1, 3]), desk.slots()), before);
    };
    // Un punto de color, un tamaño distinto y dos páginas cambiadas de sitio.
    let dotted = drawing().after("0 0 1 rg 70 1 0.5 0.5 re f");
    rejected(Pdf::of([artwork(), scan(2), dotted]).bytes(), 3);
    let wider = drawing().with("MediaBox", numbers(&[0.0, 0.0, 73.0, 36.0]));
    rejected(Pdf::of([artwork(), scan(2), wider]).bytes(), 3);
    rejected(Pdf::of([drawing(), scan(2), artwork()]).bytes(), 1);

    // La página confirmada está dañada en la copia: no se sabe si es la misma.
    desk.save(&Pdf::of([broken(), scan(2), drawing()]).bytes());
    let (code, _, err) = desk.import();
    assert_eq!(code, 1);
    assert!(err.contains("no se pudo comprobar la página 1"), "{err}");
    assert_eq!((desk.kept(&[1, 3]), desk.slots()), before);
}

/// Las medidas del PDF redondeadas a dos decimales.
#[test]
fn a_copy_with_rounded_sizes_completes_the_project() {
    let scan = |seed, width: f64, height: f64| {
        let picture = image(40, 60, "DeviceGray", 8, noise(seed, 40 * 60));
        Page::new(width, height, covering(width, height)).with_image(picture)
    };
    let desk = Desk::with(Pdf::of([scan(1, 515.9055, 728.5039), broken()]));
    assert_eq!(desk.import().0, 1);
    let before = desk.kept(&[1]);
    desk.save(&Pdf::of([scan(1, 515.91, 728.5), scan(2, 515.91, 728.5)]).bytes());
    desk.import_well("Importación completada con 2 páginas.\n");
    assert_eq!(desk.kept(&[1]), before);
}

#[test]
fn a_large_page_and_its_annotations_are_announced_and_remembered() {
    // En color, 3 bytes por píxel: el límite de 128 MiB admite 213 DPI, y no
    // 214.
    let [width, height] = [3_000.0_f64, 1_700.0];
    let bytes = |dpi: f64| 3.0 * (width * dpi / 72.0).round() * (height * dpi / 72.0).round();
    let limit = 128.0 * 1024.0 * 1024.0;
    assert!(bytes(213.0) <= limit && bytes(214.0) > limit);
    let stamp = || {
        dictionary! {
            "Type" => "Annot",
            "Subtype" => "Square",
            "Rect" => numbers(&[2.0, 2.0, 18.0, 28.0]),
            "C" => numbers(&[1.0, 0.0, 0.0]),
        }
    };
    let link = dictionary! {
        "Type" => "Annot",
        "Subtype" => "Link",
        "Rect" => numbers(&[2.0, 2.0, 18.0, 28.0]),
    };
    let poster = Page::new(width, height, "0 0 300 170 re f").annotated(stamp());
    let desk = Desk::with(Pdf::of([
        scan(1).annotated(link),
        poster,
        scan(3).annotated(stamp()),
    ]));
    let (code, _, err) = desk.import();
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        err,
        format!(
            "Aviso: páginas muy grandes, importadas con menos resolución para que quepan en el \
             límite de cada página:\n  página 2 de \"{PDF}\", a 213 DPI\nAviso: páginas con anotaciones o campos de formulario, que \
             no se importan:\n  página 2 de \"{PDF}\"\n  página 3 de \"{PDF}\"\n"
        )
    );
    let expected = json!([
        report_page(1, None, false),
        report_page(2, Some(213), true),
        report_page(3, None, true)
    ]);
    assert_eq!(desk.ingest_report(), expected);

    let shown = desk.inspect(&["--page", "2"]);
    assert!(
        shown.contains(
            "Aviso: es muy grande y se redujo su resolución a 213 DPI\nAviso: tenía anotaciones"
        ),
        "{shown}"
    );
    assert!(!desk.inspect(&["--page", "1"]).contains("Aviso"));
    let chapter = desk.inspect(&[]);
    assert_eq!(chapter.matches("anotaciones").count(), 2, "{chapter}");

    // La anotación no está en la imagen, y el tamaño físico no cambia.
    let mut found = desk.pictures();
    assert_eq!(found[&3], scan_picture(3));
    let poster = found.remove(&2).unwrap();
    let side = |points: f64| (points * 213.0 / 72.0).round() as u32;
    assert_eq!(poster.size, [side(width), side(height)]);
    assert_eq!(poster.points, [3_000.0, 1_700.0]);
    assert_eq!(poster.channels, 1);
    let columns = poster.size[0] as usize;
    let corners = [0, columns - 1, poster.pixels.len() - columns];
    assert_eq!(corners.map(|index| poster.pixels[index]), [255, 255, 0]);

    // Al reanudar ya no se avisa, pero el informe lo conserva.
    let before = desk.kept(&[1, 2, 3]);
    desk.import_well("Proyecto reanudado con 3 páginas.\n");
    assert_eq!(desk.ingest_report(), expected);
    assert_eq!(desk.kept(&[1, 2, 3]), before);
}

/// Lee con PDFium las dos primeras páginas. Al llegar a cualquier otra, espera
/// a que se confirmen y termina el proceso.
struct Dying {
    pdfium: LocalIngestor,
    project: PathBuf,
}

struct DyingSource {
    pdf: Box<dyn OpenedSource>,
    project: PathBuf,
}

impl Ingestor for Dying {
    fn open(
        &self,
        request: &IngestRequest,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn OpenedSource>, IngestError> {
        Ok(Box::new(DyingSource {
            pdf: self.pdfium.open(request, cancelled)?,
            project: self.project.clone(),
        }))
    }
}

impl OpenedSource for DyingSource {
    fn pages(&self) -> &[SourcePage] {
        self.pdf.pages()
    }

    fn document_fingerprint(&self) -> Option<Fingerprint> {
        self.pdf.document_fingerprint()
    }

    fn load(&self, page: &SourcePage) -> Result<IngestedPage, IngestError> {
        if page.index >= 2 {
            wait_for_two_pages(&self.project);
            std::process::abort();
        }
        self.pdf.load(page)
    }
}

fn wait_for_two_pages(project: &Path) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let slots = open_project(project).unwrap().import_slots().unwrap();
        if slots
            .iter()
            .filter(|slot| slot.state.is_confirmed())
            .count()
            == 2
        {
            return;
        }
        assert!(Instant::now() < deadline, "no se confirmaron dos páginas");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Proceso hijo de la prueba siguiente, que se ejecuta en la carpeta del PDF.
/// Sin su variable de entorno no hace nada.
#[test]
#[ignore = "proceso hijo de la prueba de interrupción; lo lanza el padre"]
fn child_that_dies_during_the_import() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let project = PathBuf::from("cap.musubi");
    let mut orchestrator = Orchestrator::new(PipelineConfig::default());
    orchestrator.register_ingestor(Arc::new(Dying {
        pdfium: LocalIngestor::with_pdfium(path::absolute(LIBRARY).unwrap()),
        project: project.clone(),
    }));
    let request = ImportRequest {
        project,
        input: PDF.into(),
        series: None,
        source_language: SourceLanguage::Japanese,
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    };
    let _ = orchestrator.import_project(&request, &CancellationToken::new(), || {});
    unreachable!("el proceso termina antes");
}

#[test]
fn a_process_killed_between_pages_is_resumed_with_the_same_command() {
    let desk = Desk::with(Pdf::of([scan(1), drawing(), artwork(), scan(4)]));
    let folder = desk.folder.path();
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "suite::child_that_dies_during_the_import",
            "--ignored",
        ])
        .current_dir(folder)
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(!child.status.success());
    let reserved = desk.slots();
    let confirmed: Vec<_> = reserved
        .iter()
        .map(|slot| slot.state.is_confirmed())
        .collect();
    assert_eq!(confirmed, [true, true, false, false], "{child:?}");
    let before = desk.kept(&[1, 2]);

    desk.import_well("Importación completada con 4 páginas.\n");
    assert_eq!(desk.kept(&[1, 2]), before);
    let ids =
        |slots: Vec<ImportSlot>| -> Vec<_> { slots.into_iter().map(|slot| slot.page_id).collect() };
    assert_eq!(ids(desk.slots()), ids(reserved));
    let found = desk.pictures();
    assert_eq!(found[&1], scan_picture(1));
    assert_eq!(found[&2], drawing_picture());
    assert_eq!(found[&4], scan_picture(4));
    assert_eq!(found.len(), 4);
}

/// Ni un proyecto ni una serie: solo el informe.
#[test]
fn a_document_that_cannot_be_opened_creates_nothing() {
    let mut document = Pdf::of([scan(1)]).finish();
    let id = Object::string_literal("0123456789abcdef");
    document.trailer.set("ID", vec![id.clone(), id]);
    let state = EncryptionState::try_from(EncryptionVersion::V2 {
        document: &document,
        owner_password: "propietario",
        user_password: "secreta",
        key_length: 128,
        permissions: Permissions::PRINTABLE,
    })
    .unwrap();
    document.encrypt(&state).unwrap();
    let locked = save(document);
    let good = Pdf::of([scan(1)]).bytes();

    let desk = Desk::new();
    let library = desk.path(LIBRARY);
    let rejected = |pdf: &[u8], reason: &str, hint: &str| {
        desk.save(pdf);
        let (code, out, err) = desk.import();
        assert_eq!((code, out.as_str()), (1, ""), "{err}");
        assert!(err.contains(reason) && err.contains(hint), "{err}");
        let mut names: Vec<_> = fs::read_dir(desk.folder.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, [PDF, "informe.json", "models"]);
    };
    rejected(&locked, "protegido con contraseña", "sin contraseña");
    rejected(b"no es un PDF", "no es un PDF", "Indica en --input");
    rejected(b"%PDF-1.7\nroto", "está dañado", "consigue otra copia");
    fs::write(&library, "otra biblioteca").unwrap();
    rejected(&good, "no es la esperada", "init-models");
    fs::remove_file(&library).unwrap();
    rejected(&good, "falta la biblioteca PDFium", "init-models");

    fs::copy(testing::library(), &library).unwrap();
    desk.import_well("Proyecto creado con 1 página.\n");
}
