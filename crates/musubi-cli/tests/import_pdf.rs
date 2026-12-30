//! `musubi run` con un PDF: mensajes, avisos, informe y rutas (S2.2; §6.3,
//! §6.8).
//!
//! Los documentos los lee un adaptador sintético, salvo en la prueba con el
//! binario. Los PDF de verdad están en `pdfium.rs`.

mod support;

#[path = "../../musubi-pipeline/tests/support/pdf.rs"]
mod pdf;

use std::ffi::OsString;
use std::fs;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use musubi_pipeline::{IngestError, PageFailure, PdfFailure, UnsupportedVariant};
use pdf::{FakePdf, Sheet};
use serde_json::{Value, json};
use support::*;

const PDF: &str = "archivo-centinela.pdf";

/// Carpeta de trabajo cuya entrada es un PDF.
struct Desk {
    workspace: Workspace,
    pdf: FakePdf,
}

impl Desk {
    fn new(sheets: Vec<Sheet>) -> Self {
        let mut workspace = Workspace::new();
        let pdf = FakePdf::default();
        workspace.ingestor = Some(Arc::new(pdf.clone()));
        let desk = Self { workspace, pdf };
        desk.save("original", sheets);
        desk
    }

    fn save(&self, mark: &str, sheets: Vec<Sheet>) {
        self.pdf.save(&self.input(), mark, Ok(sheets));
    }

    fn input(&self) -> PathBuf {
        self.workspace.path(PDF)
    }

    /// Opciones que crean el proyecto y guardan un informe.
    fn create(&self) -> Vec<OsString> {
        let mut arguments = self.workspace.create();
        let folder = OsString::from(self.workspace.input());
        let input = arguments.iter_mut().find(|value| **value == folder);
        *input.unwrap() = self.input().into();
        with_path(arguments, "--report", self.workspace.path("informe.json"))
    }

    fn inspect(&self, more: &[&str]) -> String {
        let project = self.workspace.project().into();
        let output = self
            .workspace
            .musubi(&with(vec!["inspect".into(), project], more));
        assert_eq!(output.code, 0, "{output:?}");
        output.out
    }
}

fn sheets() -> Vec<Sheet> {
    let sheets = (1..=3).map(Sheet::numbered);
    // Donde cabe la región de la detección sintética.
    sheets
        .map(|sheet| Sheet {
            width: 100 + sheet.width,
            height: 80,
            ..sheet
        })
        .collect()
}

fn damaged() -> PageFailure {
    PageFailure::Damaged(std::io::Error::other("privado").into())
}

#[test]
fn a_damaged_page_is_explained_and_a_repaired_copy_completes_the_project() {
    let mut original = sheets();
    original[1] = original[1].failing(damaged());
    let desk = Desk::new(original);
    let output = desk.workspace.musubi(&desk.create());
    assert_eq!(output.code, 1, "{output:?}");
    assert_eq!(output.out, "Proyecto creado con 2 de 3 páginas.\n");
    assert_eq!(
        output.err,
        format!(
            "Error: 1 página no se pudo importar:\n  página 2 de \"{PDF}\": está dañada o no se \
             puede interpretar. Vuelve a exportar el PDF o consigue otra copia.\nLo demás quedó \
             guardado y no se ejecutó ninguna etapa. Repite la orden con una copia del PDF que \
             tenga esa página bien y las demás iguales.\n"
        )
    );
    let shown = desk.inspect(&["--page", "2"]);
    assert!(
        shown.contains("Si es de un PDF: Vuelve a exportar el PDF o consigue otra copia."),
        "{shown}"
    );

    desk.save("reparado", sheets());
    let output = desk.workspace.musubi(&desk.create());
    assert_eq!((output.code, output.err.as_str()), (0, ""));
    assert!(
        output
            .out
            .starts_with("Importación completada con 3 páginas.\n"),
        "{output:?}"
    );
}

/// La página no está dañada: otra copia igual fallaría también.
#[test]
fn a_page_with_an_unsupported_image_is_not_called_damaged() {
    let advice = "Vuelve a exportar el PDF con las imágenes en compresión ZIP, que no pierde \
                  calidad.";
    let mut original = sheets();
    original[1] = original[1].failing(PageFailure::Unsupported(UnsupportedVariant::Format));
    let desk = Desk::new(original);
    let output = desk.workspace.musubi(&desk.create());
    assert_eq!(output.code, 1, "{output:?}");
    let expected = format!(
        "  página 2 de \"{PDF}\": una de sus imágenes usa un formato no admitido. {advice}\n"
    );
    assert!(output.err.contains(&expected), "{output:?}");
    assert_eq!(desk.workspace.report()["ingest"][1]["failure"], "format");

    // `inspect` no sabe si era un archivo suelto.
    let shown = desk.inspect(&["--page", "2"]);
    let expected =
        format!("no está admitido\nConviértela a PNG, JPG o WEBP.\nSi es de un PDF: {advice}\n");
    assert!(shown.contains(&expected), "{shown}");
    assert!(!shown.contains("dañada"), "{shown}");
}

#[test]
fn each_failure_of_a_page_speaks_of_the_pdf() {
    let failures = [
        (
            PageFailure::Unreadable(std::io::Error::other("privado").into()),
            "no se pudo leer del PDF. Comprueba que su disco siga conectado",
        ),
        (
            PageFailure::TooLarge,
            "la página o una de sus imágenes es demasiado grande. Vuelve a exportar el PDF tras \
             reducir la resolución de sus imágenes o el tamaño de la página.",
        ),
        (damaged(), "Vuelve a exportar el PDF o consigue otra copia."),
    ];
    let sheets = sheets().into_iter().zip(&failures);
    let desk = Desk::new(
        sheets
            .map(|(sheet, (failure, _))| sheet.failing(*failure))
            .collect(),
    );
    let output = desk.workspace.musubi(&desk.create());
    assert_eq!(output.code, 1);
    for (number, (_, expected)) in (1..).zip(&failures) {
        let start = format!("  página {number} de \"{PDF}\": ");
        let line = output.err.lines().find(|line| line.starts_with(&start));
        assert!(line.unwrap().contains(expected), "{output:?}");
    }
    assert!(output.err.contains("tenga esas páginas bien"), "{output:?}");
    assert!(!output.err.contains("carpeta"), "{output:?}");
}

#[test]
fn notices_are_shown_once_and_inspect_and_the_report_remember_them() {
    let mut original = sheets();
    original[1].reduced_dpi = NonZeroU32::new(212);
    original[1].annotations = true;
    original[2].annotations = true;
    let desk = Desk::new(original);
    let output = desk.workspace.musubi(&desk.create());
    assert_eq!(output.code, 0, "{output:?}");
    assert_eq!(
        output.err,
        format!(
            "Aviso: páginas muy grandes, importadas con menos resolución para que quepan en el \
             límite de cada página:\n  página 2 de \"{PDF}\", a 212 DPI\nAviso: páginas con anotaciones o campos de formulario, que \
             no se importan:\n  página 2 de \"{PDF}\"\n  página 3 de \"{PDF}\"\n"
        )
    );
    let page = |number: u32, dpi: Option<u32>, annotations: bool| {
        json!({
            "page": number,
            "state": "imported",
            "failure": null,
            "damaged_profile": false,
            "reduced_dpi": dpi,
            "annotations": annotations
        })
    };
    let expected = json!([
        page(1, None, false),
        page(2, Some(212), true),
        page(3, None, true)
    ]);
    assert_eq!(desk.workspace.report()["ingest"], expected);

    let chapter = desk.inspect(&[]);
    assert_eq!(chapter.matches("a 212 DPI").count(), 1, "{chapter}");
    assert_eq!(chapter.matches("anotaciones").count(), 2, "{chapter}");
    let shown = desk.inspect(&["--page", "2"]);
    assert!(
        shown.contains("Aviso: es muy grande y se redujo su resolución a 212 DPI\n")
            && shown
                .contains("Aviso: tenía anotaciones o campos de formulario que no se importaron\n"),
        "{shown}"
    );
    assert!(!desk.inspect(&["--page", "1"]).contains("Aviso"));

    let output = desk.workspace.musubi(&desk.create());
    assert_eq!((output.code, output.err.as_str()), (0, ""));
    assert_eq!(desk.workspace.report()["ingest"], expected);
}

#[test]
fn a_copy_that_does_not_match_is_explained() {
    let desk = Desk::new(sheets());
    assert_eq!(desk.workspace.musubi(&desk.create()).code, 0);
    let mut copy = sheets();
    copy[2].tone += 1;
    desk.save("copia", copy);
    let output = desk.workspace.musubi(&desk.create());
    assert_eq!(output.code, 1, "{output:?}");
    let named = format!(
        "la página 3 no es la misma.\n  página 3 de \"{PDF}\"\nNo se cambió nada. Si el proyecto \
         ya tiene todas sus páginas, repite la orden sin --input"
    );
    assert!(output.err.contains(&named), "{output:?}");

    let mut copy = sheets();
    copy[1] = copy[1].failing(damaged());
    desk.save("rota", copy);
    let output = desk.workspace.musubi(&desk.create());
    assert_eq!(output.code, 1, "{output:?}");
    let named = format!(
        "no se pudo comprobar la página 2 de la entrada: está dañada o no se puede interpretar.\n  \
         página 2 de \"{PDF}\"\nNo se cambió nada. Esa página ya está importada"
    );
    assert!(output.err.contains(&named), "{output:?}");
    assert!(desk.workspace.report()["ingest"].is_null());
    let report = desk.workspace.report().to_string();
    assert!(!report.contains("centinela"), "{report}");
}

#[test]
fn each_problem_of_the_document_has_its_own_solution() {
    let desk = Desk::new(sheets());
    let before = desk.workspace.tree().len();
    let mut hints = Vec::new();
    for (failure, hint) in [
        (
            PdfFailure::LibraryMissing,
            "init-models en la carpeta de Musubi, no en la del capítulo, para instalarla",
        ),
        (
            PdfFailure::LibraryInvalid,
            "init-models en la carpeta de Musubi, no en la del capítulo, para reponerla y repite la \
             orden desde ahí. Si la carpeta está en una unidad de red, copia antes Musubi y su carpeta models a un disco de este equipo",
        ),
        (
            PdfFailure::UnsupportedPlatform,
            "En este sistema Musubi no puede leer PDF",
        ),
        (PdfFailure::NotPdf, "Indica en --input un PDF o la carpeta"),
        (PdfFailure::Encrypted, "Guarda una copia sin contraseña"),
        (
            PdfFailure::Damaged,
            "Vuelve a exportarlo o consigue otra copia",
        ),
        (PdfFailure::TooLarge, "Divídelo en varios PDF"),
    ] {
        let pages = Err(IngestError::Pdf(failure));
        desk.pdf.save(&desk.input(), "inútil", pages);
        let output = desk.workspace.musubi(&desk.create());
        assert_eq!(output.code, 1, "{output:?}");
        let message = format!("Error: no se pudieron importar las páginas: {failure}.\n");
        assert!(output.err.starts_with(&message), "{output:?}");
        assert!(output.err.contains(hint), "{output:?}");
        let is_solved = hint.contains("init-models");
        assert_eq!(output.err.contains("init-models"), is_solved, "{output:?}");
        assert!(!hints.contains(&output.err));
        hints.push(output.err);
        // Solo el informe.
        assert_eq!(desk.workspace.report()["pages"], Value::Null);
        assert_eq!(desk.workspace.tree().len(), before + 1);
    }

    // Con un PDF sin páginas y con una ruta que no existe.
    desk.pdf
        .save(&desk.input(), "vacío", Err(IngestError::NoPages));
    let output = desk.workspace.musubi(&desk.create());
    assert!(
        output.err.contains("la entrada no contiene páginas"),
        "{output:?}"
    );
    fs::remove_file(desk.input()).unwrap();
    let workspace = Workspace::new();
    let missing = with_path(workspace.resume(), "--input", workspace.path("no.pdf"));
    let output = workspace.musubi(&with(missing, &["--lang", "ja", "--target", "es-419"]));
    assert_eq!(output.code, 1, "{output:?}");
    assert!(
        output.err.contains("no se pudo leer la entrada")
            && output.err.contains("la carpeta o el PDF de --input"),
        "{output:?}"
    );
}

/// También a través de una carpeta enlazada o con otra forma de escribirla.
#[test]
fn saved_files_never_replace_the_pdf() {
    let desk = Desk::new(sheets());
    let folder = desk.workspace.path("documentos");
    fs::create_dir(&folder).unwrap();
    // `--out` se guarda con -BORRADOR en su nombre.
    let input = folder.join("cap-BORRADOR.pdf");
    fs::rename(desk.input(), &input).unwrap();
    let link = desk.workspace.path("enlace");
    link_folder(&link, &folder);
    let create = with_path(desk.workspace.resume(), "--input", input.clone());
    let create = with(create, &["--lang", "ja", "--target", "es-419"]);
    let before = desk.workspace.tree();
    for folder in [
        folder.clone(),
        link.clone(),
        folder.join("..").join("documentos"),
    ] {
        let report = folder.join("cap-BORRADOR.pdf");
        let draft = with(create.clone(), &["--draft"]);
        for (option, arguments) in [
            ("report", with_path(create.clone(), "--report", report)),
            ("out", with_path(draft, "--out", folder.join("cap.pdf"))),
        ] {
            let output = desk.workspace.musubi(&arguments);
            assert_eq!(output.code, 2, "{output:?}");
            let message = format!("--{option} sustituiría la entrada de --input");
            assert!(output.err.contains(&message), "{output:?}");
        }
    }
    assert_eq!(desk.workspace.tree(), before);

    // Al lado del PDF sí se puede guardar.
    let report = folder.join("informe.json");
    let output = desk
        .workspace
        .musubi(&with_path(create, "--report", report.clone()));
    assert_eq!(output.code, 0, "{output:?}");
    assert!(report.is_file());
    remove_link(&link);
}

/// La biblioteca se busca en `models/downloads` de la carpeta actual.
#[test]
fn the_binary_asks_for_the_library_before_creating_anything() {
    let workspace = Workspace::new();
    let input = workspace.path("cap.pdf");
    fs::write(&input, "%PDF-1.7\n").unwrap();
    let create = with_path(workspace.resume(), "--input", input);
    let before = workspace.tree();
    let output = Command::new(env!("CARGO_BIN_EXE_musubi"))
        .current_dir(workspace.input())
        .args(with(create, &["--lang", "ja", "--target", "es-419"]))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("falta la biblioteca PDFium"), "{err}");
    assert!(err.contains("Ejecuta musubi init-models"), "{err}");
    assert_eq!(workspace.tree(), before);
}
