use lopdf::{Document, ObjectId};
use musubi_cli::{DraftLabel, command, run_local_draft};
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
    let matches = command()
        .try_get_matches_from(run_args(&project, &input, &requested_pdf))
        .unwrap();
    let pdf_path = run_local_draft(&matches, |image_path| {
        let (_, label, _, _) = expected
            .iter()
            .find(|(name, _, _, _)| image_path.file_name() == Some(OsStr::new(name)))
            .expect("the pipeline must request proposals for an input PNG");
        vec![DraftLabel {
            text: (*label).to_owned(),
            x: 34.0,
            y: 120.0,
        }]
    })
    .unwrap()
    .unwrap();

    assert!(project.is_dir());
    assert_eq!(pdf_path, workspace.path().join(DRAFT_NAME));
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
    assert!(String::from_utf8_lossy(&response.stdout).contains(DRAFT_NAME));

    let pdf = Document::load(workspace.path().join(DRAFT_NAME)).unwrap();
    let pages = pdf.get_pages();
    assert_eq!(pages.len(), 1);
    assert_eq!(pdf.get_page_images(pages[&1]).unwrap().len(), 1);
    assert_eq!(pdf.extract_text(&[1]).unwrap().trim(), "BORRADOR");
    assert!(has_visible_draft(&pdf, pages[&1]));
}

#[test]
fn binary_requires_local_only_and_draft_before_writing() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    let input = workspace.path().join("input");
    let requested_pdf = workspace.path().join("s0-draft.pdf");
    fs::create_dir(&input).unwrap();
    write_png(&input.join("2.png"), 320, 240);

    for flag in ["--local-only", "--draft"] {
        let response = Command::new(env!("CARGO_BIN_EXE_musubi"))
            .args(
                run_args(&project, &input, &requested_pdf)
                    .into_iter()
                    .skip(1)
                    .filter(|arg| arg != OsStr::new(flag)),
            )
            .output()
            .unwrap();
        assert!(!response.status.success());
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
