//! Importación por páginas desde `musubi run` (S2.1; §6.3, §6.8).

mod support;

use std::ffi::OsString;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::{DynamicImage, GrayImage, ImageFormat, Luma, Rgb, RgbImage};
use musubi_pipeline::{
    CancellationToken, Fingerprint, ImportState, IngestError, IngestRequest, IngestedPage,
    Ingestor, LocalIngestor, OpenedSource, PageFailure, PageId, ProfileOutcome, SourcePage,
    StageKind, UnsupportedVariant, open_project,
};
use serde_json::{Value, json};
use support::*;

const CHILD_FOLDER: &str = "MUSUBI_TEST_IMPORT_FOLDER";

type Load = dyn Fn(u32, Result<IngestedPage, IngestError>) -> Result<IngestedPage, IngestError>
    + Send
    + Sync;

/// Adaptador de carpetas que permite actuar tras leer cada página, por su
/// índice, y cambiar el resultado.
struct Edited(Arc<Load>);

struct EditedSource(Arc<Load>, Box<dyn OpenedSource>);

impl Ingestor for Edited {
    fn open(
        &self,
        request: &IngestRequest,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn OpenedSource>, IngestError> {
        let folder = LocalIngestor::default().open(request, cancelled)?;
        Ok(Box::new(EditedSource(Arc::clone(&self.0), folder)))
    }
}

impl OpenedSource for EditedSource {
    fn pages(&self) -> &[SourcePage] {
        self.1.pages()
    }

    fn document_fingerprint(&self) -> Option<Fingerprint> {
        self.1.document_fingerprint()
    }

    fn load(&self, page: &SourcePage) -> Result<IngestedPage, IngestError> {
        (self.0)(page.index, self.1.load(page))
    }
}

fn edited(
    load: impl Fn(u32, Result<IngestedPage, IngestError>) -> Result<IngestedPage, IngestError>
    + Send
    + Sync
    + 'static,
) -> Option<Arc<dyn Ingestor>> {
    Some(Arc::new(Edited(Arc::new(load))))
}

fn file(workspace: &Workspace, page: usize) -> PathBuf {
    workspace.input().join(format!("{FILE}-{page}.png"))
}

fn inspect(workspace: &Workspace, page: Option<&str>) -> String {
    let mut arguments: Vec<OsString> = vec!["inspect".into(), workspace.project().into()];
    if let Some(page) = page {
        arguments.extend(["--page".into(), page.into()]);
    }
    let output = workspace.musubi(&arguments);
    assert_eq!(output.code, 0, "{output:?}");
    output.out
}

/// ID de cada plaza y si está confirmada.
fn slots(project: &Path) -> Vec<(PageId, bool)> {
    let slots = open_project(project).unwrap().import_slots().unwrap();
    slots
        .iter()
        .map(|slot| (slot.page_id, slot.state.is_confirmed()))
        .collect()
}

fn wait_for_confirmed(project: &Path, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if slots(project).iter().filter(|slot| slot.1).count() >= count {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no se confirmaron {count} páginas");
}

fn with_report(workspace: &Workspace, arguments: Vec<OsString>) -> Vec<OsString> {
    with_path(arguments, "--report", workspace.path("informe.json"))
}

fn page(number: u32, state: &str, failure: Option<&str>) -> Value {
    json!({
        "page": number,
        "state": state,
        "failure": failure,
        "damaged_profile": false,
        "reduced_dpi": null,
        "annotations": false
    })
}

fn encoded(width: u32, color: bool, format: ImageFormat) -> Vec<u8> {
    let image = if color {
        DynamicImage::ImageRgb8(RgbImage::from_pixel(width, 16, Rgb([200, 40, 20])))
    } else {
        DynamicImage::ImageLuma8(GrayImage::from_pixel(width, 16, Luma([90])))
    };
    let mut bytes = Cursor::new(Vec::new());
    image.write_to(&mut bytes, format).unwrap();
    bytes.into_inner()
}

/// Con el binario: todos los formatos, con huecos en los números, y el
/// contenido de cada página en su sitio.
#[test]
fn the_binary_imports_every_format_in_natural_order() {
    let workspace = Workspace::new();
    for number in 1..=PAGES {
        fs::remove_file(file(&workspace, number)).unwrap();
    }
    // Cada página se reconoce por su ancho.
    let files = [
        ("pag 1.png", 16, false, ImageFormat::Png),
        ("pag 2.JPG", 24, true, ImageFormat::Jpeg),
        ("pag 07.jpeg", 32, false, ImageFormat::Jpeg),
        ("pag 10.webp", 40, true, ImageFormat::WebP),
        ("pag 030.png", 48, true, ImageFormat::Png),
        ("pag 100.jfif", 56, false, ImageFormat::Jpeg),
        ("pag 101.jpe", 64, true, ImageFormat::Jpeg),
    ];
    for (name, width, color, format) in files.into_iter().rev() {
        let bytes = encoded(width, color, format);
        fs::write(workspace.input().join(name), bytes).unwrap();
    }
    // Lo que no es una imagen se ignora.
    fs::write(workspace.input().join("notas.txt"), "").unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_musubi"));
    // En otra podría estar instalado el detector.
    command.current_dir(workspace.input());
    command.args(with_report(&workspace, workspace.create()));
    // El entorno del equipo no puede añadir avisos ni trazas.
    for name in [
        "OneDrive",
        "OneDriveConsumer",
        "OneDriveCommercial",
        "RUST_LOG",
    ] {
        command.env_remove(name);
    }
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let out = String::from_utf8(output.stdout).unwrap();
    assert!(out.starts_with("Proyecto creado con 7 páginas.\n"), "{out}");

    let project = open_project(&workspace.project()).unwrap();
    let content = project.load().unwrap().0;
    let found: Vec<_> = content
        .pages
        .iter()
        .map(|page| {
            let page = &page.page;
            let source = project.read_asset(page.source()).unwrap();
            let image = image::load_from_memory_with_format(&source, ImageFormat::Png).unwrap();
            let color = image.color().channel_count() == 3;
            (page.number().get(), image.width(), color)
        })
        .collect();
    let expected: Vec<_> = (1..)
        .zip(files)
        .map(|(number, (_, width, color, _))| (number, width, color))
        .collect();
    assert_eq!(found, expected);
    let report = workspace.report();
    assert_eq!(report["result"], "completed");
    assert_eq!(report["pages"], 7);
    let imported: Vec<_> = (1..=7)
        .map(|number| page(number, "imported", None))
        .collect();
    assert_eq!(report["ingest"], Value::from(imported));
    assert!(inspect(&workspace, None).contains("ingest: 7 vigentes"));
}

/// El mensaje solo lleva el número de la página; la línea siguiente, su
/// archivo.
#[test]
fn a_confirmed_page_that_changed_is_named() {
    let workspace = Workspace::new();
    let arguments = with_report(&workspace, workspace.create());
    assert_eq!(workspace.musubi(&arguments).code, 0);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let mut options = fs::OpenOptions::new();
        let busy = options.read(true).share_mode(0);
        let busy = busy.open(file(&workspace, 2)).unwrap();
        let output = workspace.musubi(&arguments);
        assert_eq!(output.code, 1, "{output:?}");
        assert_eq!(
            output.err,
            format!(
                "Error: no se pudieron importar las páginas: no se pudo comprobar la página 2 de \
                 la entrada: no se pudo leer el archivo.\n  página 2, \"{FILE}-2.png\"\nNo se \
                 cambió nada. Comprueba que ningún programa tenga abierto ese archivo y que \
                 puedas leerlo, y repite la orden.\n"
            )
        );
        drop(busy);
    }
    write_png(&file(&workspace, 3), 50, 50);
    let output = workspace.musubi(&arguments);
    assert_eq!(output.code, 1, "{output:?}");
    let named =
        format!("la página 3 no es la misma.\n  página 3, \"{FILE}-3.png\"\nNo se cambió nada.");
    assert!(output.err.contains(&named), "{output:?}");
    let report = fs::read_to_string(workspace.path("informe.json")).unwrap();
    assert!(!report.contains(FILE), "{report}");
}

#[test]
fn a_damaged_page_is_explained_and_only_it_is_retried() {
    let workspace = Workspace::new();
    let whole = fs::read(file(&workspace, 2)).unwrap();
    fs::write(file(&workspace, 2), "roto").unwrap();
    let arguments = with_report(&workspace, workspace.create());
    let arguments = with_path(
        with(arguments, &["--draft"]),
        "--out",
        workspace.path("a.pdf"),
    );
    let explained = format!(
        "Error: 1 página no se pudo importar:\n  página 2, \"{FILE}-2.png\": la imagen está dañada \
         o no se puede decodificar. Vuelve a exportarla o recupérala de una copia.\nLo demás quedó \
         guardado y no se ejecutó ninguna etapa. Corrige o sustituye ese archivo en la carpeta, \
         sin cambiar los otros, y repite la orden.\n"
    );
    // Repetir la orden con el mismo archivo dice lo mismo.
    for summary in ["Proyecto creado con 2 de 3", "El proyecto tiene 2 de 3"] {
        let output = workspace.musubi(&arguments);
        assert_eq!(output.code, 1, "{output:?}");
        assert_eq!(output.out, format!("{summary} páginas.\n"));
        assert_eq!(output.err, explained);
        assert!(workspace.take_log().is_empty());
        assert!(!workspace.path("a-BORRADOR.pdf").exists());
        let report = workspace.report();
        assert_eq!(report["result"], "failed_units");
        assert_eq!(report["pages"], PAGES);
        assert_eq!(
            report["ingest"],
            json!([
                page(1, "imported", None),
                page(2, "failed", Some("damaged")),
                page(3, "imported", None)
            ])
        );
        for empty in ["units", "stages"] {
            assert!(report[empty].is_null(), "{report}");
        }
    }
    let before = slots(&workspace.project());

    // Sin `--input` no se puede seguir, y se explica cómo hacerlo.
    let resumed = workspace.musubi(&with_report(&workspace, workspace.resume()));
    assert_eq!(resumed.code, 1);
    assert_eq!(
        resumed.err,
        "Error: la importación no terminó: falta 1 de 3 páginas.\nRepite la orden con la que lo \
         creaste, con --input, --lang y --target.\n"
    );
    assert!(workspace.report()["ingest"].is_null());

    fs::write(file(&workspace, 2), whole).unwrap();
    let completed = workspace.musubi(&arguments);
    assert_eq!(completed.code, 0, "{completed:?}");
    assert!(
        completed
            .out
            .starts_with("Importación completada con 3 páginas.\n"),
        "{completed:?}"
    );
    assert!(workspace.path("a-BORRADOR.pdf").is_file());
    let after = slots(&workspace.project());
    assert!(after.iter().all(|slot| slot.1));
    let ids = |slots: &[(PageId, bool)]| slots.iter().map(|slot| slot.0).collect::<Vec<_>>();
    assert_eq!(ids(&after), ids(&before));
    let states = workspace.report()["ingest"].clone();
    assert_eq!(states[1], page(2, "imported", None));
}

#[test]
fn each_reason_has_its_own_advice_and_key() {
    let failures = [
        (
            PageFailure::Unreadable(std::io::Error::other("privado").into()),
            "unreadable",
            "ningún programa lo tenga abierto",
        ),
        (
            PageFailure::TooLarge,
            "too_large",
            "divídela en varias imágenes. Si no, vuelve a guardarla como PNG sin metadatos",
        ),
        (
            PageFailure::Unsupported(UnsupportedVariant::Animated),
            "animated",
            "imagen fija",
        ),
        (
            PageFailure::Unsupported(UnsupportedVariant::Cmyk),
            "cmyk",
            "Conviértela a RGB",
        ),
        (
            PageFailure::Unsupported(UnsupportedVariant::Format),
            "format",
            "Conviértela a PNG, JPG o WEBP",
        ),
    ];
    let mut workspace = Workspace::new();
    for number in PAGES + 1..=failures.len() {
        write_png(&file(&workspace, number), 100, 80);
    }
    workspace.ingestor = edited(move |index, _| {
        let failure = failures[index as usize].0;
        Err(IngestError::Page { index, failure })
    });
    let output = workspace.musubi(&with_report(&workspace, workspace.create()));
    assert_eq!(output.code, 1);
    assert_eq!(output.out, "Proyecto creado con 0 de 5 páginas.\n");
    assert!(
        output.err.contains("5 páginas no se pudieron importar"),
        "{output:?}"
    );
    assert!(output.err.contains("esos archivos"), "{output:?}");
    let chapter = inspect(&workspace, None);
    for (index, (failure, key, advice)) in failures.into_iter().enumerate() {
        let number = index + 1;
        let line = output
            .err
            .lines()
            .find(|line| line.starts_with(&format!("  página {number}, \"{FILE}-{number}.png\"")))
            .unwrap();
        assert!(line.contains(&failure.to_string()), "{line}");
        assert!(line.contains(advice), "{line}");
        let saved = &workspace.report()["ingest"][index];
        assert_eq!(
            *saved,
            page(u32::try_from(number).unwrap(), "failed", Some(key))
        );
        // El motivo y el consejo siguen disponibles después.
        assert!(
            chapter.contains(&format!("  {number}: sin importar, {failure}\n")),
            "{chapter}"
        );
        let shown = inspect(&workspace, Some(&number.to_string()));
        assert!(shown.contains(&failure.to_string()), "{shown}");
        assert!(shown.contains(advice), "{shown}");
    }
    assert!(chapter.contains("faltan 5 de 5 páginas"), "{chapter}");
    assert!(chapter.contains("ingest: 5 con error"), "{chapter}");
}

#[test]
fn a_damaged_profile_is_a_warning_that_inspect_remembers() {
    let mut workspace = Workspace::new();
    workspace.ingestor = edited(|index, page| {
        page.map(|mut page| {
            if index == 1 {
                page.profile = ProfileOutcome::Damaged;
            }
            page
        })
    });
    let arguments = with_report(&workspace, workspace.create());
    let warning = format!(
        "Aviso: páginas con un perfil de color dañado, importadas como sRGB. Comprueba sus \
         colores:\n  página 2, \"{FILE}-2.png\"\n"
    );
    let output = workspace.musubi(&arguments);
    assert_eq!(output.code, 0, "{output:?}");
    assert_eq!(output.err, warning);
    assert!(!workspace.take_log().is_empty(), "las etapas se ejecutan");
    let report = workspace.report();
    let damaged: Vec<_> = (0..PAGES)
        .map(|index| report["ingest"][index]["damaged_profile"].clone())
        .collect();
    assert_eq!(damaged, [false, true, false]);
    let chapter = inspect(&workspace, None);
    assert_eq!(chapter.matches("perfil de color").count(), 1, "{chapter}");
    assert!(inspect(&workspace, Some("2")).contains("perfil de color"));
    assert!(!inspect(&workspace, Some("1")).contains("perfil de color"));

    // Al reanudar ya no se importa nada.
    let output = workspace.musubi(&arguments);
    assert_eq!((output.code, output.err.as_str()), (0, ""));
    assert_eq!(workspace.report()["ingest"][1]["damaged_profile"], true);
}

#[test]
fn ingest_is_a_valid_limit() {
    let workspace = Workspace::new();
    let only = with_report(&workspace, with(workspace.create(), &["--until", "ingest"]));
    for summary in ["Proyecto creado", "Proyecto reanudado"] {
        let output = workspace.musubi(&only);
        assert_eq!(output.code, 0, "{output:?}");
        assert!(output.out.contains(summary), "{output:?}");
        assert!(workspace.take_log().is_empty());
        assert_eq!(workspace.report()["result"], "completed");
    }
    let output = workspace.musubi(&with(workspace.resume(), &["--from", "ingest"]));
    assert_eq!(output.code, 0, "{output:?}");
    let log = workspace.take_log();
    let complete = Workspace::new();
    assert_eq!(complete.musubi(&complete.create()).code, 0);
    assert_eq!(log.len(), complete.take_log().len());

    // Una etapa que necesita la detección no se salta la página que falta.
    let workspace = Workspace::new();
    fs::write(file(&workspace, 2), "roto").unwrap();
    assert_eq!(workspace.musubi(&workspace.create()).code, 1);
    let before = workspace.tree();
    let output = workspace.musubi(&with(workspace.create(), &["--from", "ocr"]));
    assert_eq!(output.code, 2, "{output:?}");
    assert!(
        output.err.contains("quedan páginas por importar"),
        "{output:?}"
    );
    let shown = |tree: Vec<(PathBuf, u64)>| -> Vec<PathBuf> {
        tree.into_iter().map(|(path, _)| path).collect()
    };
    assert_eq!(shown(workspace.tree()), shown(before));
}

/// Un nombre puede llevar caracteres que cambian cómo se ve el mensaje.
#[test]
fn a_file_name_cannot_alter_the_message() {
    let workspace = Workspace::new();
    let name = "4\u{202e}gnp.png";
    fs::write(workspace.input().join(name), "roto").unwrap();
    let output = workspace.musubi(&workspace.create());
    assert_eq!(output.code, 1);
    assert!(!output.err.contains('\u{202e}'), "{output:?}");
    assert!(output.err.contains(r"4\u{202e}gnp.png"), "{output:?}");
}

#[test]
fn cancelling_between_pages_exits_with_130_and_is_resumed() {
    let mut workspace = Workspace::new();
    let (cancel, project) = (workspace.cancel.clone(), workspace.project());
    workspace.ingestor = edited(move |index, page| {
        if index == 2 {
            wait_for_confirmed(&project, 2);
            cancel.cancel();
        }
        page
    });
    let arguments = with_report(&workspace, workspace.create());
    let output = workspace.musubi(&arguments);
    assert_eq!(output.code, 130, "{output:?}");
    assert!(output.err.contains("Repite la orden"), "{output:?}");
    assert_eq!(workspace.report()["result"], "cancelled");
    let before = slots(&workspace.project());
    let confirmed: Vec<_> = before.iter().map(|slot| slot.1).collect();
    assert_eq!(confirmed, [true, true, false]);
    let chapter = inspect(&workspace, None);
    assert!(chapter.contains("falta 1 de 3 páginas"), "{chapter}");
    assert!(chapter.contains("  3: sin importar, la importación se interrumpió"));

    workspace.cancel = CancellationToken::new();
    workspace.ingestor = None;
    let output = workspace.musubi(&arguments);
    assert_eq!(output.code, 0, "{output:?}");
    assert!(output.out.contains("Importación completada con 3 páginas"));
    let after = slots(&workspace.project());
    assert_eq!(after[..2], before[..2]);
    assert_eq!(after[2], (before[2].0, true));
}

/// El aviso no puede esperar al final: al repetir la orden ya no sale.
#[test]
fn a_reused_series_is_announced_before_importing_the_pages() {
    let notice = "Aviso: se reutiliza la serie que ya existía";
    let mut workspace = Workspace::new();
    assert_eq!(workspace.musubi(&workspace.create()).code, 0);
    remove_project(&workspace.project());

    let cancel = workspace.cancel.clone();
    workspace.ingestor = edited(move |_, page| {
        cancel.cancel();
        page
    });
    let output = workspace.musubi(&workspace.create());
    assert_eq!(output.code, 130, "{output:?}");
    assert!(output.err.starts_with(notice), "{output:?}");
    assert_eq!(output.err.matches(notice).count(), 1, "{output:?}");

    workspace.cancel = CancellationToken::new();
    workspace.ingestor = None;
    let output = workspace.musubi(&workspace.create());
    assert_eq!(output.code, 0, "{output:?}");
    assert!(!output.err.contains(notice), "{output:?}");
}

fn create_in(folder: &Path) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = vec![
        "run".into(),
        "--project".into(),
        folder.join(format!("{FOLDER}.musubi")).into(),
        "--input".into(),
        folder.join(FOLDER).into(),
    ];
    let rest = ["--lang", "ja", "--target", "es-419", "--until", "detect"];
    arguments.extend(rest.map(OsString::from));
    arguments
}

/// Proceso hijo de la prueba siguiente: muere al leer la tercera página, con
/// dos confirmadas. Sin su variable de entorno no hace nada.
#[test]
#[ignore = "proceso hijo de la prueba de interrupción; lo lanza el padre"]
fn child_that_dies_during_the_import() {
    let Some(folder) = std::env::var_os(CHILD_FOLDER).map(PathBuf::from) else {
        return;
    };
    let mut workspace = Workspace::new();
    let project = folder.join(format!("{FOLDER}.musubi"));
    workspace.ingestor = edited(move |index, page| {
        if index == 2 {
            wait_for_confirmed(&project, 2);
            std::process::abort();
        }
        page
    });
    workspace.musubi(&create_in(&folder));
    unreachable!("el proceso termina antes");
}

#[test]
fn a_process_killed_between_pages_is_resumed_with_the_same_command() {
    let workspace = Workspace::new();
    let folder = workspace.project().parent().unwrap().to_owned();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_that_dies_during_the_import", "--ignored"])
        .env(CHILD_FOLDER, &folder)
        // Los temporales del hijo, que no llega a borrarlos, quedan dentro.
        .envs(["TMP", "TEMP", "TMPDIR"].map(|name| (name, &folder)))
        .output()
        .unwrap();
    assert!(!child.status.success());
    let before = slots(&workspace.project());
    let confirmed: Vec<_> = before.iter().map(|slot| slot.1).collect();
    assert_eq!(confirmed, [true, true, false], "{child:?}");
    let sources = |workspace: &Workspace| -> Vec<_> {
        let content = open_project(&workspace.project()).unwrap().load().unwrap();
        let pages = content.0.pages;
        pages.iter().map(|page| page.page.clone()).collect()
    };
    let kept = sources(&workspace);

    let resumed = workspace.musubi(&create_in(&folder));
    assert_eq!(resumed.code, 0, "{resumed:?}");
    assert!(
        resumed.out.contains("Importación completada con 3 páginas"),
        "{resumed:?}"
    );
    let after = slots(&workspace.project());
    assert_eq!(after[..2], before[..2]);
    assert_eq!(after[2], (before[2].0, true));
    assert_eq!(sources(&workspace)[..2], kept[..]);
    let log = workspace.take_log();
    assert!(log.iter().all(|(stage, _)| *stage == StageKind::Detect));
    let project = open_project(&workspace.project()).unwrap();
    assert!(
        project
            .import_slots()
            .unwrap()
            .iter()
            .all(|slot| matches!(slot.state, ImportState::Confirmed { .. }))
    );
}
