use lopdf::{Document, ObjectId};
use musubi_cli::{Exit, Locations, Session, command, execute};
use musubi_pipeline::{CancellationToken, DraftLabel, Orchestrator, PageContent, PipelineConfig};
use serde_json::json;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::path::Path;
use std::process::Command;

const FIRST_LABEL: &str = "Primera propuesta local";
const SECOND_LABEL: &str = "Segunda propuesta local";
const DRAFT_NAME: &str = "s0-draft-BORRADOR.pdf";

#[test]
fn exports_synthetic_pages_with_local_proposals_in_natural_order() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    let input = workspace.path().join("input");
    let requested_pdf = workspace.path().join("s0-draft.pdf");
    fs::create_dir(&input).unwrap();
    write_png(&input.join("10.png"), 360, 260);
    write_png(&input.join("2.png"), 320, 240);

    let expected = [
        ("2.png", FIRST_LABEL, 320, 240),
        ("10.png", SECOND_LABEL, 360, 260),
    ];
    // La página se reconoce por su tamaño: el proyecto no guarda los nombres
    // de los archivos.
    let labels = |page: &PageContent| {
        let size = page.page.dimensions().work();
        let size = (i64::from(size.width()), i64::from(size.height()));
        let (_, label, _, _) = expected
            .iter()
            .find(|(_, _, width, height)| size == (*width, *height))
            .expect("the pipeline must request proposals for an input PNG");
        vec![DraftLabel {
            text: (*label).to_owned(),
            x: 34.0,
            y: 120.0,
        }]
    };
    assert_eq!(
        run(&run_args(&project, &input, &requested_pdf), &labels),
        Exit::Success
    );
    let pdf_path = workspace.path().join(DRAFT_NAME);

    assert!(project.is_dir());
    assert!(!requested_pdf.exists());

    let pdf = Document::load(&pdf_path).unwrap();
    let page_ids = pdf.get_pages();
    assert_eq!(page_ids.len(), expected.len());
    let mut pages = Vec::new();
    for ((page_number, page_id), (input_name, label, width, height)) in
        page_ids.into_iter().zip(expected)
    {
        let images = pdf.get_page_images(page_id).unwrap();
        assert_eq!(images.len(), 1);
        let image = &images[0];
        assert_eq!((image.width, image.height), (width, height));

        let text = pdf.extract_text(&[page_number]).unwrap();
        assert!(text.contains(label), "PDF page {page_number}: {text:?}");
        let other_label = if label == FIRST_LABEL {
            SECOND_LABEL
        } else {
            FIRST_LABEL
        };
        assert!(!text.contains(other_label));
        assert!(text.contains("BORRADOR"));
        let visible_draft = has_visible_draft(&pdf, page_id);
        assert!(
            visible_draft,
            "PDF page {page_number} requires painted text"
        );
        pages.push(json!({
            "page": page_number,
            "input": input_name,
            "image_width": image.width,
            "image_height": image.height,
            "extracted_text": text.trim(),
            "visible_draft": visible_draft,
        }));
    }

    let info = pdf
        .get_dictionary(pdf.trailer.get(b"Info").unwrap().as_reference().unwrap())
        .unwrap();
    let title = String::from_utf8_lossy(info.get(b"Title").unwrap().as_str().unwrap());
    let subject = String::from_utf8_lossy(info.get(b"Subject").unwrap().as_str().unwrap());
    assert!(title.contains("BORRADOR"));
    assert!(subject.contains("BORRADOR"));

    if let Some(artifact_dir) = std::env::var_os("MUSUBI_S0_DRAFT_ARTIFACT_DIR") {
        let artifact_dir = Path::new(&artifact_dir);
        fs::create_dir_all(artifact_dir).unwrap();
        fs::copy(pdf_path, artifact_dir.join(DRAFT_NAME)).unwrap();
        let evidence = json!({
            "pdf": DRAFT_NAME,
            "page_count": pages.len(),
            "title": title,
            "subject": subject,
            "pages": pages,
        });
        serde_json::to_writer_pretty(
            File::create(artifact_dir.join("s0-draft-evidence.json")).unwrap(),
            &evidence,
        )
        .unwrap();
    }

    // El proyecto basta para repetir el borrador, sin `--input`.
    fs::remove_file(workspace.path().join(DRAFT_NAME)).unwrap();
    fs::remove_dir_all(&input).unwrap();
    let mut resume = run_args(&project, &input, &requested_pdf);
    resume.drain(4..10);
    assert_eq!(run(&resume, &labels), Exit::Success);
    let again = Document::load(workspace.path().join(DRAFT_NAME)).unwrap();
    for ((page_number, _), (_, label, _, _)) in again.get_pages().into_iter().zip(expected) {
        assert!(again.extract_text(&[page_number]).unwrap().contains(label));
    }
    assert_eq!(again.get_pages().len(), expected.len());
}

/// Ejecuta la orden por la misma entrada que el binario, con etiquetas.
fn run(arguments: &[OsString], labels: &dyn Fn(&PageContent) -> Vec<DraftLabel>) -> Exit {
    let matches = command().try_get_matches_from(arguments).unwrap();
    let mut err = Vec::new();
    let exit = execute(
        &matches,
        &mut Session {
            orchestrator: Orchestrator::new(PipelineConfig::default()),
            labels,
            cancel: CancellationToken::new(),
            // Sin las carpetas de OneDrive del equipo: el aviso no es de esta
            // prueba.
            locations: Locations::new(Vec::new(), |path| fs::canonicalize(path)),
            temporary: std::env::temp_dir(),
            out: &mut Vec::new(),
            err: &mut err,
        },
    )
    .unwrap();
    assert!(err.is_empty(), "{}", String::from_utf8_lossy(&err));
    exit
}

#[test]
fn binary_exports_only_art_and_watermark_without_local_proposals() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    let input = workspace.path().join("input");
    let requested_pdf = workspace.path().join("s0-draft.pdf");
    fs::create_dir(&input).unwrap();
    write_png(&input.join("2.png"), 320, 240);

    let response = Command::new(env!("CARGO_BIN_EXE_musubi"))
        .current_dir(workspace.path())
        .args(
            run_args(&project, &input, &requested_pdf)
                .into_iter()
                .skip(1),
        )
        .output()
        .unwrap();
    assert!(
        response.status.success(),
        "{}",
        String::from_utf8_lossy(&response.stderr)
    );
    let shown = String::from_utf8_lossy(&response.stdout);
    assert!(shown.contains(DRAFT_NAME));
    // El binario no simula las etapas que todavía no tiene, ni `detect` sin su
    // modelo, que en esta carpeta no está instalado.
    assert!(shown.contains("Etapas no disponibles en esta versión: bible"));
    assert!(shown.contains("panels_order: 1 procesada"));
    assert!(shown.contains("La etapa detect no está disponible: falta"));
    let inspected = Command::new(env!("CARGO_BIN_EXE_musubi"))
        .arg("inspect")
        .arg(&project)
        .output()
        .unwrap();
    assert!(inspected.status.success());
    assert!(String::from_utf8_lossy(&inspected.stdout).contains("detect: 1 pendiente\n"));

    let pdf = Document::load(workspace.path().join(DRAFT_NAME)).unwrap();
    let pages = pdf.get_pages();
    assert_eq!(pages.len(), 1);
    assert_eq!(pdf.get_page_images(pages[&1]).unwrap().len(), 1);
    assert_eq!(pdf.extract_text(&[1]).unwrap().trim(), "BORRADOR");
    assert!(has_visible_draft(&pdf, pages[&1]));
}

#[test]
fn binary_requires_draft_and_out_together_before_writing() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    let input = workspace.path().join("input");
    let requested_pdf = workspace.path().join("s0-draft.pdf");
    fs::create_dir(&input).unwrap();
    write_png(&input.join("2.png"), 320, 240);

    for (flag, values) in [("--draft", 1), ("--out", 2)] {
        let mut arguments = run_args(&project, &input, &requested_pdf);
        let index = arguments
            .iter()
            .position(|arg| arg == OsStr::new(flag))
            .unwrap();
        arguments.drain(index..index + values);
        let response = Command::new(env!("CARGO_BIN_EXE_musubi"))
            .args(arguments.into_iter().skip(1))
            .output()
            .unwrap();
        assert_eq!(response.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&response.stderr).contains(flag));
        assert!(!project.exists());
        assert!(!requested_pdf.exists());
        assert!(!workspace.path().join(DRAFT_NAME).exists());
    }
}

fn run_args(project: &Path, input: &Path, out: &Path) -> Vec<OsString> {
    vec![
        "musubi".into(),
        "run".into(),
        "--project".into(),
        project.as_os_str().into(),
        "--input".into(),
        input.as_os_str().into(),
        "--lang".into(),
        "ja".into(),
        "--target".into(),
        "es-419".into(),
        "--local-only".into(),
        "--draft".into(),
        "--out".into(),
        out.as_os_str().into(),
    ]
}

fn write_png(path: &Path, width: u32, height: u32) {
    let pixels: Vec<_> = (0..height)
        .flat_map(|y| {
            (0..width).flat_map(move |x| {
                if (24..300).contains(&x) && (95..160).contains(&y) {
                    [255, 255, 255]
                } else {
                    [180, 180, 180]
                }
            })
        })
        .collect();
    let mut encoder = png::Encoder::new(File::create(path).unwrap(), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
}

fn has_visible_draft(pdf: &Document, page_id: ObjectId) -> bool {
    let mut text_mode = 0;
    for operation in pdf.get_and_decode_page_content(page_id).unwrap().operations {
        match operation.operator.as_str() {
            "Tr" => text_mode = operation.operands[0].as_i64().unwrap(),
            "Tj" if !matches!(text_mode, 3 | 7)
                && operation.operands[0].as_str().unwrap() == b"BORRADOR" =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}
