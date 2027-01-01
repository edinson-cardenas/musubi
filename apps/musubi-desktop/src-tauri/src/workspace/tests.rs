use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use musubi_pipeline::{
    AutomaticProvenance, CancellationToken, CulturalNote, ImportRequest, NoteAnchor,
    NoteDisposition, PageImageFailure, PanelDetection, PipelineError, Proposal, RegionDetection,
    SourceLanguage, SystemIdGenerator, TargetLanguage, Tracked,
};
use tauri::http::{Request, StatusCode};

use super::*;
use crate::dto::{RegionKind, Resolution};
use crate::error::ErrorCode;

/// Archivo que no se puede importar.
pub const DAMAGED: &[u8] = b"esto no es un PNG";

/// Carpeta temporal que se borra al terminar la prueba.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("musubi-desktop-{}-{unique}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// Proyecto con una página por elemento de `pages`. `None` es un archivo
    /// que no se puede importar.
    pub fn project(&self, name: &str, pages: &[Option<(u32, u32)>]) -> PathBuf {
        let pages: Vec<Vec<u8>> = pages
            .iter()
            .map(|size| match size {
                Some((width, height)) => png(*width, *height),
                None => DAMAGED.to_vec(),
            })
            .collect();
        self.project_with(name, &pages)
    }

    /// Carpeta con esas imágenes, en orden.
    pub fn images(&self, name: &str, pages: &[Vec<u8>]) -> PathBuf {
        let input = self.0.join(name);
        fs::create_dir_all(&input).unwrap();
        for (index, bytes) in pages.iter().enumerate() {
            fs::write(input.join(format!("{:03}.png", index + 1)), bytes).unwrap();
        }
        input
    }

    pub fn project_with(&self, name: &str, pages: &[Vec<u8>]) -> PathBuf {
        let input = self.images(&format!("{name}-paginas"), pages);
        let project = self.0.join(format!("{name}.musubi"));
        let request = ImportRequest {
            project: project.clone(),
            input,
            series: None,
            source_language: SourceLanguage::Japanese,
            target_language: TargetLanguage::default(),
            from: None,
        };
        Orchestrator::new(PipelineConfig::default())
            .import_project(&request, &CancellationToken::new(), || ())
            .unwrap();
        project
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// PNG gris de 8 bits sin comprimir.
pub fn png(width: u32, height: u32) -> Vec<u8> {
    let mut rows = Vec::new();
    for row in 0..height {
        rows.push(0);
        rows.extend((0..width).map(|column| ((row + column) % 256) as u8));
    }
    let mut data = vec![0x78, 0x01];
    let mut blocks = rows.chunks(0xffff).peekable();
    while let Some(block) = blocks.next() {
        let length = block.len() as u16;
        data.push(u8::from(blocks.peek().is_none()));
        data.extend(length.to_le_bytes());
        data.extend((!length).to_le_bytes());
        data.extend(block);
    }
    let (low, high) = rows.iter().fold((1_u32, 0_u32), |(low, high), byte| {
        let low = (low + u32::from(*byte)) % 65_521;
        (low, (high + low) % 65_521)
    });
    data.extend((high << 16 | low).to_be_bytes());

    let mut header = Vec::new();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([8, 0, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for (name, body) in [(b"IHDR", &header), (b"IDAT", &data), (b"IEND", &Vec::new())] {
        let chunk = [name.as_slice(), body].concat();
        png.extend((body.len() as u32).to_be_bytes());
        png.extend(&chunk);
        png.extend(crc(&chunk).to_be_bytes());
    }
    png
}

fn crc(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
            (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg())
        })
    })
}

fn open(project: &Path) -> (Workspace, ProjectView) {
    let mut workspace = Workspace::default();
    let view = workspace.open(project).unwrap();
    (workspace, view)
}

/// Un cambio guardado que se pudo leer.
#[derive(Debug)]
struct Saved {
    page: PageView,
    created: Option<String>,
}

fn read(result: EditResult) -> Saved {
    let page = result.page.expect("la página se puede leer");
    assert_eq!(page.id, result.page_id);
    Saved {
        page,
        created: result.created,
    }
}

fn edit(workspace: &mut Workspace, page: &PageView, edit: PageEdit) -> Result<Saved> {
    let request = EditRequest {
        page: page.id.clone(),
        seen: page.revisions.clone(),
        edit,
    };
    workspace.edit(request).map(read)
}

fn travel(
    workspace: &mut Workspace,
    travel: Travel,
    step: &HistoryStep,
    shown: &str,
) -> Result<Saved> {
    workspace.travel(travel, step, shown).map(read)
}

fn bounds(x: f32, y: f32, width: f32, height: f32) -> Shape {
    Shape::Box {
        bbox: Bounds {
            x,
            y,
            width,
            height,
        },
    }
}

fn outline(points: &[(f32, f32)]) -> Shape {
    Shape::Contour {
        points: points.iter().map(|&(x, y)| Point { x, y }).collect(),
    }
}

fn region(shape: Shape) -> PageEdit {
    PageEdit::CreateRegion {
        kind: RegionKind::DialogueBubble,
        shape,
    }
}

fn get(workspace: &Workspace, url: &str) -> (StatusCode, usize) {
    let request = Request::get(url).body(Vec::new()).unwrap();
    let response = images::respond(workspace, &request);
    (response.status(), response.body().len())
}

const MISSING: (StatusCode, usize) = (StatusCode::NOT_FOUND, 0);

#[test]
fn an_annotated_page_is_the_same_after_reopening() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((400, 600)), Some((400, 600))]);
    let (mut workspace, view) = open(&project);
    assert_eq!((view.name.as_str(), view.pages.len()), ("cap01", 2));
    let mut page = workspace.read_page(&view.pages[0].id).unwrap();
    assert_eq!((page.width, page.height), (400, 600));
    assert_eq!(
        page.history,
        HistoryView {
            undo: None,
            redo: None
        }
    );

    let mut created = Vec::new();
    for shape in [
        bounds(10.0, 10.0, 100.0, 80.0),
        outline(&[(200.5, 40.25), (300.0, 60.0), (250.0, 160.75)]),
        bounds(20.0, 300.0, 60.0, 60.0),
    ] {
        let result = edit(&mut workspace, &page, region(shape)).unwrap();
        created.push(result.created.unwrap());
        page = result.page;
    }
    let [first, second, third] = [&created[0], &created[1], &created[2]].map(String::clone);
    for change in [
        PageEdit::SetSourceText {
            region: first.clone(),
            text: Some("先輩、\n遅いですよ！".to_owned()),
        },
        PageEdit::SetSourceText {
            region: third.clone(),
            text: None,
        },
        PageEdit::SetRegionKind {
            region: second.clone(),
            kind: RegionKind::SfxFloating,
        },
        PageEdit::SetRegionShape {
            region: third.clone(),
            shape: bounds(24.0, 310.0, 70.0, 64.0),
        },
        PageEdit::OrderRegions {
            regions: vec![third.clone(), first.clone(), second.clone()],
        },
        PageEdit::CreatePanel {
            shape: bounds(0.0, 0.0, 400.0, 280.0),
        },
        PageEdit::CreatePanel {
            shape: bounds(0.0, 290.0, 400.0, 310.0),
        },
    ] {
        page = edit(&mut workspace, &page, change).unwrap().page;
    }
    let panels: Vec<String> = page.panels.iter().rev().map(|p| p.id.clone()).collect();
    page = edit(&mut workspace, &page, PageEdit::OrderPanels { panels })
        .unwrap()
        .page;

    let ids: Vec<&String> = page.regions.iter().map(|region| &region.id).collect();
    assert_eq!(ids, [&third, &first, &second]);
    assert_eq!(page.regions[0].source_text, SourceText::Cleared);
    assert_eq!(page.regions[2].source_text, SourceText::Unset);
    assert_eq!(page.regions[2].kind, RegionKind::SfxFloating);
    assert_eq!(
        page.regions[2].geometry,
        Geometry {
            bbox: Bounds {
                x: 200.5,
                y: 40.25,
                width: 99.5,
                height: 120.5
            },
            contour: Some(vec![
                Point { x: 200.5, y: 40.25 },
                Point { x: 300.0, y: 60.0 },
                Point {
                    x: 250.0,
                    y: 160.75
                },
            ]),
        }
    );
    assert_eq!(page.panels[0].geometry.bbox.y, 290.0);

    workspace.close();
    drop(workspace);
    let (mut workspace, view) = open(&project);
    assert_eq!((view.pages[0].regions, view.pages[0].panels), (3, 2));
    let reopened = workspace.read_page(&view.pages[0].id).unwrap();
    assert_eq!(reopened, page);

    // El historial sigue ahí.
    let step = reopened.history.undo.clone().unwrap();
    assert_eq!(step.label, "cambiar el orden de las viñetas");
    let undone = travel(&mut workspace, Travel::Undo, &step, &reopened.id)
        .unwrap()
        .page;
    assert_eq!(undone.panels[0].geometry.bbox.y, 0.0);
    let step = undone.history.redo.clone().unwrap();
    let redone = travel(&mut workspace, Travel::Redo, &step, &undone.id)
        .unwrap()
        .page;
    assert_eq!(redone.panels, page.panels);
}

#[test]
fn an_edit_over_an_outdated_page_is_stale_and_changes_nothing() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((200, 200)), Some((200, 200))]);
    let (mut workspace, view) = open(&project);
    let seen = workspace.read_page(&view.pages[0].id).unwrap();
    let other_page = workspace.read_page(&view.pages[1].id).unwrap();

    let (mut other, _) = open(&project);
    edit(&mut other, &seen, region(bounds(1.0, 1.0, 9.0, 9.0))).unwrap();

    let late = region(bounds(50.0, 50.0, 10.0, 10.0));
    let error = edit(&mut workspace, &seen, late.clone()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Stale);
    let current = workspace.read_page(&seen.id).unwrap();
    assert_eq!(current.regions.len(), 1);
    // El cambio de una página no estorba en otra, y repetirlo funciona.
    edit(&mut workspace, &other_page, late.clone()).unwrap();
    let saved = edit(&mut workspace, &current, late).unwrap().page;
    assert_eq!(saved.regions.len(), 2);

    // Tampoco se deshace algo que ya no es lo último.
    let step = saved.history.undo.clone().unwrap();
    edit(&mut other, &saved, region(bounds(90.0, 90.0, 9.0, 9.0))).unwrap();
    let error = travel(&mut workspace, Travel::Undo, &step, &seen.id).unwrap_err();
    assert_eq!(error.code, ErrorCode::Stale);
}

#[test]
fn an_edit_must_send_the_revision_of_its_page() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((200, 200)), Some((200, 200))]);
    let (mut workspace, view) = open(&project);
    let first = workspace.read_page(&view.pages[0].id).unwrap();
    let second = workspace.read_page(&view.pages[1].id).unwrap();
    let first = edit(&mut workspace, &first, region(bounds(1.0, 1.0, 9.0, 9.0)))
        .unwrap()
        .page;

    let unseen = PageView {
        revisions: second.revisions.clone(),
        ..first.clone()
    };
    let error = edit(&mut workspace, &unseen, region(bounds(1.0, 1.0, 9.0, 9.0))).unwrap_err();
    assert_eq!(error.code, ErrorCode::Stale);

    // Ni se edita desde una página un elemento de otra.
    let foreign = PageEdit::ArchiveRegion {
        region: first.regions[0].id.clone(),
    };
    let error = edit(&mut workspace, &second, foreign).unwrap_err();
    assert_eq!(error.code, ErrorCode::Missing);
}

#[test]
fn invalid_shapes_are_rejected_with_a_reason() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((200, 200))]);
    let (mut workspace, view) = open(&project);
    let page = workspace.read_page(&view.pages[0].id).unwrap();
    for (shape, reason) in [
        (
            outline(&[(0.0, 0.0), (50.0, 50.0), (50.0, 0.0), (0.0, 40.0)]),
            "se cruzan",
        ),
        (outline(&[(0.0, 0.0), (50.0, 50.0)]), "al menos 3"),
        (outline(&[(0.0, 0.0), (5.0, 5.0), (9.0, 9.0)]), "área"),
        (bounds(10.0, 10.0, 0.0, 5.0), "tamaño"),
        (bounds(150.0, 10.0, 60.0, 5.0), "se sale de la página"),
        (bounds(f32::INFINITY, 10.0, 60.0, 5.0), "tamaño"),
    ] {
        let error = edit(&mut workspace, &page, region(shape)).unwrap_err();
        assert_eq!(error.code, ErrorCode::Rejected);
        assert!(error.message.contains(reason), "{}", error.message);
    }
    assert_eq!(workspace.read_page(&page.id).unwrap(), page);
}

#[test]
fn the_box_of_a_contour_always_contains_it() {
    // Con estos valores, `low + (high - low)` se queda corto en `f32`.
    for (low, high) in [(152.8_f32, 499.4), (154.1, 882.2), (95.8, 414.9)] {
        assert!(low + (high - low) < high, "{low} {high}");
        let shape = outline(&[(low, low), (high, low), (high, high)]);
        let bbox = geometry(&shape).unwrap().bbox();
        assert!(bbox.right() >= high && bbox.bottom() >= high, "{bbox:?}");
    }
}

#[test]
fn undoing_a_change_of_another_page_returns_that_page() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((200, 200)), Some((200, 200))]);
    let (mut workspace, view) = open(&project);
    let first = workspace.read_page(&view.pages[0].id).unwrap();
    edit(&mut workspace, &first, region(bounds(1.0, 1.0, 9.0, 9.0))).unwrap();
    let second = workspace.read_page(&view.pages[1].id).unwrap();
    let step = second.history.undo.clone().unwrap();
    let result = travel(&mut workspace, Travel::Undo, &step, &second.id).unwrap();
    assert_eq!(result.page.id, first.id);
    assert!(result.page.regions.is_empty());
}

#[test]
fn a_project_with_missing_pages_opens_and_explains_them() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((20, 30)), None, Some((20, 30))]);
    let (workspace, view) = open(&project);
    let available: Vec<bool> = view.pages.iter().map(|p| p.unavailable.is_none()).collect();
    assert_eq!(available, [true, false, true]);
    // Cada miniatura es la de su página, y la que falta no tiene.
    let expected = |index: usize| images::url(1, view.pages[index].id.parse().unwrap());
    let shown: Vec<_> = view.pages.iter().map(|p| p.image.clone()).collect();
    assert_eq!(shown, [Some(expected(0)), None, Some(expected(2))]);
    let size = Some(PageSize {
        width: 20,
        height: 30,
    });
    let sizes: Vec<_> = view.pages.iter().map(|page| page.size).collect();
    assert_eq!(sizes, [size, None, size]);
    let missing = view.pages[1].unavailable.as_ref().unwrap();
    assert!(
        missing.reason.starts_with("No se pudo importar: "),
        "{missing:?}"
    );
    assert_eq!(missing.recovery, Recovery::Replace);
    let error = workspace.read_page(&view.pages[1].id).unwrap_err();
    assert_eq!(error.code, ErrorCode::Missing);
    let url = images::url(1, view.pages[1].id.parse().unwrap());
    assert_eq!(get(&workspace, &url), MISSING);
}

#[test]
fn a_folder_that_is_not_a_project_keeps_the_open_one() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((20, 20))]);
    let (mut workspace, view) = open(&project);
    for wrong in [folder.0.clone(), folder.0.join("no-existe.musubi")] {
        let error = workspace.open(&wrong).unwrap_err();
        assert_eq!(error.code, ErrorCode::Open);
        let path = folder.0.to_string_lossy().into_owned();
        assert!(!format!("{error:?}").contains(&path));
    }
    assert!(workspace.read_page(&view.pages[0].id).is_ok());
}

#[test]
fn a_recent_project_that_was_moved_is_explained() {
    let folder = Folder::new();
    let mut workspace = Workspace::default();
    let path = folder.0.join("no-existe.musubi");
    let error = workspace.open(&path).unwrap_err().recent();
    assert_eq!(error.message, "El proyecto ya no está donde estaba.");
    assert!(!format!("{error:?}").contains("no-existe"));

    // Los demás motivos ya se entienden.
    fs::create_dir(&path).unwrap();
    fs::write(path.join("project.sqlite"), "esto no es una base").unwrap();
    for error in [
        workspace.open(&path).unwrap_err(),
        CommandError::network(),
        CommandError::busy(),
    ] {
        assert_eq!(error.clone().recent(), error);
    }
}

#[test]
fn the_image_protocol_only_serves_pages_of_the_open_project() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((40, 60))]);
    let other = folder.project("cap02", &[Some((30, 30))]);
    let (mut workspace, view) = open(&project);
    let page = workspace.read_page(&view.pages[0].id).unwrap();
    let request = Request::get(&page.image).body(Vec::new()).unwrap();
    let response = images::respond(&workspace, &request);
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "image/png");
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(response.body().starts_with(b"\x89PNG"));

    let base = page.image.trim_end_matches(&page.id).to_owned();
    let (_, foreign) = open(&other);
    for wrong in [
        format!("{base}{}", foreign.pages[0].id),
        format!("{base}{}", page.id.to_lowercase()),
        format!("{base}../project.sqlite"),
        format!("{base}..%2Fproject.sqlite"),
        format!("{base}{}/assets", page.id),
        format!("{base}{}?x=1", page.id),
        format!("{base}C:/Windows/win.ini"),
        base.clone(),
        page.image.replace("/1/", "/01/"),
        page.image.replace("/1/", "/2/"),
        page.image.replace("/1/", "/"),
    ] {
        assert_eq!(get(&workspace, &wrong), MISSING, "{wrong}");
    }
    let post = Request::post(&page.image).body(Vec::new()).unwrap();
    assert_eq!(
        images::respond(&workspace, &post).status(),
        StatusCode::NOT_FOUND
    );

    // Al cambiar de proyecto, o al volver a él, la dirección anterior no vale.
    let opened = workspace.open(&other).unwrap();
    assert_eq!(get(&workspace, &page.image), MISSING);
    let shown = workspace.read_page(&opened.pages[0].id).unwrap();
    assert_eq!(get(&workspace, &shown.image).0, StatusCode::OK);
    workspace.open(&project).unwrap();
    assert_eq!(get(&workspace, &page.image), MISSING);
    let current = workspace.read_page(&page.id).unwrap();
    assert_eq!(get(&workspace, &current.image).0, StatusCode::OK);
    workspace.close();
    assert_eq!(get(&workspace, &current.image), MISSING);
}

#[test]
fn a_damaged_image_is_not_served() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((40, 60))]);
    let (workspace, view) = open(&project);
    let page = workspace.read_page(&view.pages[0].id).unwrap();
    let assets = project.join("pages").join(&page.id).join("assets");
    for entry in fs::read_dir(assets).unwrap() {
        let path = entry.unwrap().path();
        let mut bytes = fs::read(&path).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        // El original es de solo lectura.
        fs::remove_file(&path).unwrap();
        fs::write(&path, bytes).unwrap();
    }
    assert_eq!(get(&workspace, &page.image), MISSING);
}

#[test]
fn nothing_works_without_a_project() {
    let mut workspace = Workspace::default();
    let id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    let error = workspace.read_page(id).unwrap_err();
    assert_eq!(error.code, ErrorCode::NoProject);
    let step = HistoryStep {
        target: "1".to_owned(),
        seen: String::new(),
        label: String::new(),
    };
    let error = travel(&mut workspace, Travel::Undo, &step, id).unwrap_err();
    assert_eq!(error.code, ErrorCode::NoProject);
    assert_eq!(
        get(&workspace, &images::url(0, id.parse().unwrap())),
        MISSING
    );
}

#[test]
fn panels_and_regions_can_be_moved_and_removed() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((400, 600))]);
    let (mut workspace, view) = open(&project);
    let mut page = workspace.read_page(&view.pages[0].id).unwrap();
    for new in [
        PageEdit::CreatePanel {
            shape: bounds(0.0, 0.0, 200.0, 100.0),
        },
        PageEdit::CreatePanel {
            shape: bounds(0.0, 200.0, 200.0, 100.0),
        },
        region(bounds(10.0, 10.0, 30.0, 30.0)),
        region(bounds(10.0, 210.0, 30.0, 30.0)),
    ] {
        page = edit(&mut workspace, &page, new).unwrap().page;
    }
    let panel = page.panels[0].id.clone();
    let moved = PageEdit::SetPanelShape {
        panel: panel.clone(),
        shape: bounds(5.0, 6.0, 250.0, 120.0),
    };
    page = edit(&mut workspace, &page, moved).unwrap().page;
    assert_eq!(
        page.panels[0].geometry,
        Geometry {
            bbox: Bounds {
                x: 5.0,
                y: 6.0,
                width: 250.0,
                height: 120.0
            },
            contour: None,
        }
    );
    page = edit(&mut workspace, &page, PageEdit::ArchivePanel { panel })
        .unwrap()
        .page;
    let removed = page.regions[0].id.clone();
    let gone = PageEdit::ArchiveRegion {
        region: removed.clone(),
    };
    page = edit(&mut workspace, &page, gone.clone()).unwrap().page;
    assert_eq!((page.panels.len(), page.regions.len()), (1, 1));
    assert_eq!(page.panels[0].geometry.bbox.y, 200.0);
    assert_eq!(page.regions[0].geometry.bbox.y, 210.0);
    let error = edit(&mut workspace, &page, gone).unwrap_err();
    assert_eq!(error.code, ErrorCode::Missing);

    let (workspace, _) = open(&project);
    assert_eq!(workspace.read_page(&page.id).unwrap().panels, page.panels);
    assert_eq!(workspace.read_page(&page.id).unwrap().regions, page.regions);
}

#[test]
fn a_source_text_is_stale_if_the_chapter_changed() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((200, 200))]);
    let (mut workspace, view) = open(&project);
    let page = workspace.read_page(&view.pages[0].id).unwrap();
    let created = edit(&mut workspace, &page, region(bounds(1.0, 1.0, 9.0, 9.0))).unwrap();
    let mut outdated = created.page;
    outdated.revisions.chapter = "0".to_owned();
    let text = PageEdit::SetSourceText {
        region: created.created.unwrap(),
        text: Some("hola".to_owned()),
    };
    let error = edit(&mut workspace, &outdated, text).unwrap_err();
    assert_eq!(error.code, ErrorCode::Stale);
    // La forma no depende del capítulo.
    edit(
        &mut workspace,
        &outdated,
        region(bounds(20.0, 1.0, 9.0, 9.0)),
    )
    .unwrap();
}

#[test]
fn a_page_linked_by_a_note_is_part_of_what_was_seen() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((200, 200)), Some((200, 200))]);
    let (mut workspace, view) = open(&project);
    let mut regions = Vec::new();
    for page in &view.pages {
        let page = workspace.read_page(&page.id).unwrap();
        let new = region(bounds(1.0, 1.0, 9.0, 9.0));
        let created = edit(&mut workspace, &page, new).unwrap().created.unwrap();
        regions.push(created.parse::<RegionId>().unwrap());
    }
    add_note(&mut workspace, regions[0], regions[1]);

    let [first, second] = [0, 1].map(|index| workspace.read_page(&view.pages[index].id).unwrap());
    assert!(first.revisions.pages.contains_key(&second.id));
    edit(&mut workspace, &second, region(bounds(50.0, 1.0, 9.0, 9.0))).unwrap();
    let archive = PageEdit::ArchiveRegion {
        region: regions[0].to_string(),
    };
    let error = edit(&mut workspace, &first, archive.clone()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Stale);
    let current = workspace.read_page(&first.id).unwrap();
    edit(&mut workspace, &current, archive).unwrap();
}

/// Nota que nace en una región y se ancla en otra. La interfaz aún no las crea.
fn add_note(workspace: &mut Workspace, origin: RegionId, anchor: RegionId) {
    let (next, revisions) = {
        let open = workspace.open.as_ref().unwrap();
        workspace.orchestrator.next_edits(&open.project).unwrap()
    };
    let project = &mut workspace.open.as_mut().unwrap().project;
    let note = CulturalNote::new(
        "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap(),
        project.chapter().unwrap().id,
        origin,
        Tracked::human(EditorialText::new("senpai"), None),
        Tracked::human(EditorialText::new("alguien mayor"), None),
        Tracked::human(NoteAnchor::Background { region_id: anchor }, None),
        Tracked::human(NoteDisposition::Included, None),
    )
    .unwrap();
    // El nombre de la orden no importa aquí.
    let command = next.undo.unwrap().command;
    project
        .commit(revisions.expect_all(), &command, |writer| {
            writer.put_note(&note)
        })
        .unwrap();
}

/// Lo que haría el detector con esas cajas en una página.
fn detect(workspace: &mut Workspace, page: &str, regions: &[[f32; 4]], panels: &[[f32; 4]]) {
    let page: PageId = page.parse().unwrap();
    let geometry = |[x, y, width, height]: [f32; 4]| {
        let bbox = Rect::new(x, y, width, height).unwrap();
        Proposal::new(RegionGeometry::from_bbox(bbox), AutomaticProvenance::Model)
    };
    let kind = musubi_pipeline::RegionKind::DialogueBubble;
    let regions = regions.iter().map(|bbox| RegionDetection {
        geometry: geometry(*bbox),
        kind: Proposal::new(kind, AutomaticProvenance::Model),
    });
    let regions: Vec<_> = regions.collect();
    let panels = panels.iter().map(|bbox| PanelDetection {
        geometry: geometry(*bbox),
    });
    let panels: Vec<_> = panels.collect();
    let (next, revisions) = {
        let open = workspace.open.as_ref().unwrap();
        workspace.orchestrator.next_edits(&open.project).unwrap()
    };
    // El nombre de la orden no importa aquí.
    let command = next.undo.unwrap().command;
    let project = &mut workspace.open.as_mut().unwrap().project;
    project
        .commit(revisions.expect_all(), &command, |writer| {
            let mut ids = SystemIdGenerator::new()?;
            writer.reconcile_regions(page, regions, &mut ids)?;
            writer.reconcile_panels(page, panels, &mut ids)?;
            Ok(())
        })
        .unwrap();
}

fn boxes<'a>(geometries: impl IntoIterator<Item = &'a Geometry>) -> Vec<[f32; 4]> {
    let mut boxes: Vec<_> = geometries
        .into_iter()
        .map(|Geometry { bbox, .. }| [bbox.x, bbox.y, bbox.width, bbox.height])
        .collect();
    boxes.sort_by(|a, b| a.partial_cmp(b).unwrap());
    boxes
}

/// El editor marcó los textos 1 y 2 y el detector divide el segundo.
fn disputed(folder: &Folder) -> (Workspace, PageView) {
    let project = folder.project("cap01", &[Some((400, 600)), Some((400, 600))]);
    let (mut workspace, view) = open(&project);
    let mut page = workspace.read_page(&view.pages[0].id).unwrap();
    for y in [20.0, 200.0] {
        page = edit(&mut workspace, &page, region(bounds(20.0, y, 200.0, 100.0)))
            .unwrap()
            .page;
    }
    assert!(page.conflicts.is_empty());
    detect(&mut workspace, &page.id, &[FIRST, LEFT, RIGHT], &[]);
    let page = workspace.read_page(&page.id).unwrap();
    (workspace, page)
}

const FIRST: [f32; 4] = [20.0, 20.0, 200.0, 100.0];
const SECOND: [f32; 4] = [20.0, 200.0, 200.0, 100.0];
const LEFT: [f32; 4] = [20.0, 200.0, 90.0, 100.0];
const RIGHT: [f32; 4] = [130.0, 200.0, 90.0, 100.0];

fn counts(workspace: &Workspace) -> Vec<u32> {
    let view = workspace.open.as_ref().unwrap().view().unwrap();
    view.pages.iter().map(|page| page.conflicts).collect()
}

#[test]
fn a_conflict_is_shown_and_accepting_it_can_be_undone() {
    let folder = Folder::new();
    let (mut workspace, page) = disputed(&folder);
    assert_eq!(counts(&workspace), [1, 0]);
    let [conflict] = &page.conflicts[..] else {
        panic!("{:?}", page.conflicts);
    };
    assert_eq!(conflict.existing, [page.regions[1].id.clone()]);
    assert_eq!(boxes(&conflict.proposals), [LEFT, RIGHT]);

    let accept = PageEdit::ResolveRegionConflict {
        region: page.regions[1].id.clone(),
        resolution: Resolution::Accept,
    };
    let accepted = edit(&mut workspace, &page, accept.clone()).unwrap().page;
    assert_eq!(accepted.conflicts, []);
    let shown = accepted.regions.iter().map(|region| &region.geometry);
    assert_eq!(boxes(shown), [FIRST, LEFT, RIGHT]);
    assert_eq!(accepted.regions[0].id, page.regions[0].id);
    assert_eq!(counts(&workspace), [0, 0]);
    let undo = accepted.history.undo.clone().unwrap();
    assert_eq!(undo.label, "aplicar la detección a las regiones");
    // Ya no hay nada que resolver.
    let error = edit(&mut workspace, &accepted, accept).unwrap_err();
    assert_eq!(error.code, ErrorCode::Missing);

    let undone = travel(&mut workspace, Travel::Undo, &undo, &page.id)
        .unwrap()
        .page;
    assert_eq!(undone.regions, page.regions);
    assert_eq!(undone.conflicts, page.conflicts);
}

#[test]
fn keeping_what_was_marked_ends_the_conflict() {
    let folder = Folder::new();
    let (mut workspace, page) = disputed(&folder);
    let keep = PageEdit::ResolveRegionConflict {
        region: page.regions[1].id.clone(),
        resolution: Resolution::Keep,
    };
    let kept = edit(&mut workspace, &page, keep).unwrap().page;
    assert_eq!(kept.conflicts, []);
    assert_eq!(kept.regions, page.regions);
    assert_eq!(
        boxes(kept.regions.iter().map(|region| &region.geometry)),
        [FIRST, SECOND]
    );
    assert_eq!(kept.history.undo.unwrap().label, "dejar tus regiones");
    assert_eq!(counts(&workspace), [0, 0]);
}

/// Los conflictos van en el orden de lectura, primero los de regiones, y uno
/// puede no tener propuestas o reunir varios elementos.
#[test]
fn conflicts_follow_the_reading_order() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((400, 600))]);
    let (mut workspace, view) = open(&project);
    let mut page = workspace.read_page(&view.pages[0].id).unwrap();
    for y in [400.0, 200.0, 20.0] {
        page = edit(&mut workspace, &page, region(bounds(20.0, y, 200.0, 100.0)))
            .unwrap()
            .page;
    }
    for y in [300.0, 0.0] {
        let new = PageEdit::CreatePanel {
            shape: bounds(0.0, y, 400.0, 290.0),
        };
        page = edit(&mut workspace, &page, new).unwrap().page;
    }
    let ids = |page: &PageView| -> (Vec<String>, Vec<String>) {
        (
            page.regions
                .iter()
                .map(|region| region.id.clone())
                .collect(),
            page.panels.iter().map(|panel| panel.id.clone()).collect(),
        )
    };
    let (regions, panels) = ids(&page);
    // El último texto no se detecta, y una sola viñeta ocupa las dos.
    let whole = [0.0, 0.0, 400.0, 600.0];
    detect(&mut workspace, &page.id, &[LEFT, RIGHT, FIRST], &[whole]);
    let page = workspace.read_page(&page.id).unwrap();
    assert_eq!(ids(&page), (regions.clone(), panels.clone()));
    let shown: Vec<_> = page
        .conflicts
        .iter()
        .map(|conflict| (conflict.existing.clone(), boxes(&conflict.proposals)))
        .collect();
    let position = |y: f32| {
        let found = page
            .regions
            .iter()
            .find(|region| region.geometry.bbox.y == y);
        found.unwrap().id.clone()
    };
    let expected = [
        (vec![position(200.0)], vec![LEFT, RIGHT]),
        (vec![position(400.0)], vec![]),
        (panels.clone(), vec![whole]),
    ];
    assert_eq!(shown, expected);
    assert_eq!(counts(&workspace), [3]);

    let resolve = |resolution| PageEdit::ResolvePanelConflict {
        panel: panels[1].clone(),
        resolution,
    };
    let kept = edit(&mut workspace, &page, resolve(Resolution::Keep))
        .unwrap()
        .page;
    assert_eq!((kept.panels.len(), kept.conflicts.len()), (2, 2));
    let undo = kept.history.undo.unwrap();
    assert_eq!(undo.label, "dejar tus viñetas");
    let page = travel(&mut workspace, Travel::Undo, &undo, &page.id)
        .unwrap()
        .page;
    let page = edit(&mut workspace, &page, resolve(Resolution::Accept))
        .unwrap()
        .page;
    assert_eq!(
        page.history.undo.as_ref().unwrap().label,
        "aplicar la detección a las viñetas"
    );
    assert_eq!(
        boxes(page.panels.iter().map(|panel| &panel.geometry)),
        [whole]
    );
    let remove = PageEdit::ResolveRegionConflict {
        region: position(400.0),
        resolution: Resolution::Accept,
    };
    let page = edit(&mut workspace, &page, remove).unwrap().page;
    assert_eq!((page.regions.len(), page.conflicts.len()), (2, 1));
}

#[test]
fn an_outdated_history_step_is_stale_in_both_directions() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((200, 200))]);
    let (mut workspace, view) = open(&project);
    let mut page = workspace.read_page(&view.pages[0].id).unwrap();
    for x in [1.0, 50.0] {
        let new = region(bounds(x, 1.0, 9.0, 9.0));
        page = edit(&mut workspace, &page, new).unwrap().page;
    }
    let id = page.id.clone();
    let last = page.history.undo.clone().unwrap();
    let undone = travel(&mut workspace, Travel::Undo, &last, &id)
        .unwrap()
        .page;
    // Ya no es lo siguiente que se puede deshacer.
    let error = travel(&mut workspace, Travel::Undo, &last, &id).unwrap_err();
    assert_eq!(error.code, ErrorCode::Stale);

    let next = undone.history.redo.clone().unwrap();
    for outdated in [
        HistoryStep {
            seen: String::new(),
            ..next.clone()
        },
        HistoryStep {
            target: "1".to_owned(),
            ..next.clone()
        },
    ] {
        let error = travel(&mut workspace, Travel::Redo, &outdated, &id).unwrap_err();
        assert_eq!(error.code, ErrorCode::Stale);
    }
    assert_eq!(workspace.read_page(&id).unwrap().regions.len(), 1);
    travel(&mut workspace, Travel::Redo, &next, &id).unwrap();
    // Una edición nueva vacía lo que se podía rehacer.
    let error = travel(&mut workspace, Travel::Redo, &next, &id).unwrap_err();
    assert_eq!(error.code, ErrorCode::Stale);
}

#[test]
fn a_saved_change_that_cannot_be_read_is_not_an_error() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((200, 200))]);
    let (mut workspace, view) = open(&project);
    let page = workspace.read_page(&view.pages[0].id).unwrap();
    let request = EditRequest {
        page: page.id.clone(),
        seen: page.revisions,
        edit: region(bounds(1.0, 1.0, 9.0, 9.0)),
    };
    let unreadable = |_: &OpenProject, _: &Orchestrator, _| Err(CommandError::busy());
    workspace.read = unreadable;
    let result = workspace.edit(request).unwrap();
    assert_eq!((&result.page_id, result.page), (&page.id, None));

    workspace.read = OpenProject::page;
    let current = workspace.read_page(&page.id).unwrap();
    assert_eq!(result.created.as_ref(), Some(&current.regions[0].id));

    workspace.read = unreadable;
    let step = current.history.undo.unwrap();
    let result = workspace.travel(Travel::Undo, &step, &page.id).unwrap();
    assert_eq!((&result.page_id, result.page), (&page.id, None));
    workspace.read = OpenProject::page;
    assert!(workspace.read_page(&page.id).unwrap().regions.is_empty());
}

#[test]
fn the_page_is_read_again_until_it_is_coherent() {
    let mut left = 3;
    let value = coherent(|| {
        left -= 1;
        Ok((left == 0).then_some("leída"))
    });
    assert_eq!(value, Ok("leída"));
    let error = coherent::<()>(|| Ok(None)).unwrap_err();
    assert_eq!(error.code, ErrorCode::Busy);
    let error = coherent::<()>(|| Err(CommandError::stale())).unwrap_err();
    assert_eq!(error.code, ErrorCode::Stale);
}

#[test]
fn a_network_folder_is_rejected_without_asking_its_server() {
    let mut workspace = Workspace {
        locations: Locations::new(Vec::new(), |path| panic!("no debe consultarse {path:?}")),
        ..Workspace::default()
    };
    for path in [
        r"\\servidor\manga\cap01.musubi",
        r"\\?\UNC\servidor\manga\cap01.musubi",
        "cap01.musubi",
    ] {
        let error = workspace.open(Path::new(path)).unwrap_err();
        assert_eq!(error, CommandError::network(), "{path}");
    }
}

#[test]
fn a_project_in_onedrive_opens_with_a_notice() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((20, 20))]);
    assert!(!open(&project).1.synced);
    let mut workspace = Workspace {
        locations: Locations::new(vec![folder.0.clone()], |path| Ok(path.to_owned())),
        ..Workspace::default()
    };
    assert!(workspace.open(&project).unwrap().synced);
}

#[test]
fn each_image_failure_is_explained_as_what_it_is() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((40, 60))]);
    let (workspace, view) = open(&project);
    let id = &view.pages[0].id;
    assert_eq!(workspace.explain_image(id), Ok(()));
    fs::remove_dir_all(project.join("pages").join(id).join("assets")).unwrap();
    let error = workspace.explain_image(id).unwrap_err();
    assert_eq!(error.code, ErrorCode::Storage);
    assert!(error.message.contains("Falta"), "{}", error.message);

    let large = CommandError::from(PipelineError::PageImage(PageImageFailure::TooLarge));
    assert!(large.message.contains("demasiado grande"));
    let large = CommandError::from(StoreError::AssetTooLarge {
        byte_len: 2,
        max_bytes: 1,
    });
    assert!(large.message.contains("demasiado grande"));
    // Un proyecto ocupado no es una imagen dañada.
    let busy = images::failed(&CommandError::busy());
    assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
    let missing = images::failed(&CommandError::missing_page());
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[test]
fn the_page_and_its_history_are_from_the_same_moment() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((200, 200))]);
    let (mut writer, view) = open(&project);
    let (reader, _) = open(&project);
    let id = view.pages[0].id.clone();
    let mut page = writer.read_page(&id).unwrap();
    page = edit(&mut writer, &page, region(bounds(1.0, 1.0, 9.0, 9.0)))
        .unwrap()
        .page;
    // Cada edición avanza uno la revisión de la página y la del historial.
    let distance = |page: &PageView| {
        let revision: i64 = page.revisions.pages[&page.id].parse().unwrap();
        page.history
            .undo
            .as_ref()
            .unwrap()
            .target
            .parse::<i64>()
            .unwrap()
            - revision
    };
    let expected = distance(&page);
    std::thread::scope(|scope| {
        let writing = scope.spawn(move || {
            for index in 0..40_u8 {
                let change = PageEdit::SetRegionShape {
                    region: page.regions[0].id.clone(),
                    shape: bounds(f32::from(index), 1.0, 9.0, 9.0),
                };
                page = edit(&mut writer, &page, change).unwrap().page;
            }
        });
        while !writing.is_finished() {
            match reader.read_page(&id) {
                Ok(page) => assert_eq!(distance(&page), expected),
                Err(error) => assert_eq!(error.code, ErrorCode::Busy),
            }
        }
    });
}

#[test]
fn a_page_that_could_not_be_read_is_imported_again_and_a_damaged_one_is_replaced() {
    let failure = || std::io::Error::other("prueba");
    assert_eq!(
        recovery(&PageFailure::Unreadable(failure().into())),
        Recovery::Repeat
    );
    assert_eq!(
        recovery(&PageFailure::Damaged(failure().into())),
        Recovery::Replace
    );
    assert_eq!(recovery(&PageFailure::TooLarge), Recovery::Replace);
}

#[test]
fn a_project_in_use_is_busy_and_not_damaged() {
    // SQLITE_BUSY, SQLITE_LOCKED y SQLITE_BUSY_RECOVERY.
    let database = [5, 6, 261].map(|code| StoreError::Database { code });
    for error in [StoreError::ProjectInUse].into_iter().chain(database) {
        assert_eq!(CommandError::from(error), CommandError::busy());
    }
    // SQLITE_CORRUPT.
    let damaged = CommandError::from(StoreError::Database { code: 11 });
    assert_eq!(damaged.code, ErrorCode::Storage);
}

/// Mide una edición en un capítulo grande. No es una prueba de rendimiento:
/// `cargo test -p musubi-desktop -- --ignored --nocapture one_edit`.
#[test]
#[ignore = "solo para medir"]
fn one_edit_in_a_long_chapter() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((60, 60)); 40]);
    let (mut workspace, view) = open(&project);
    for item in &view.pages {
        let mut page = workspace.read_page(&item.id).unwrap();
        for index in 0..12_u8 {
            let corner = f32::from(index) * 4.0;
            let shape = outline(&[
                (corner, corner),
                (corner + 9.0, corner),
                (corner + 9.0, corner + 9.0),
                (corner, corner + 9.0),
            ]);
            let created = edit(&mut workspace, &page, region(shape)).unwrap();
            let text = PageEdit::SetSourceText {
                region: created.created.unwrap(),
                text: Some("先輩、遅いですよ！".to_owned()),
            };
            page = edit(&mut workspace, &created.page, text).unwrap().page;
        }
    }
    let mut page = workspace.read_page(&view.pages[20].id).unwrap();
    let mut time = |name: &str, run: &mut dyn FnMut(&mut Workspace)| {
        let mut times: Vec<_> = (0..30)
            .map(|_| {
                let start = std::time::Instant::now();
                run(&mut workspace);
                start.elapsed()
            })
            .collect();
        times.sort();
        println!("{name}: mediana {:?}, máximo {:?}", times[15], times[29]);
    };
    let id = page.id.clone();
    time("leer la página", &mut |workspace| {
        workspace.read_page(&id).unwrap();
    });
    let mut kinds = [RegionKind::Ignore, RegionKind::DialogueBubble]
        .into_iter()
        .cycle();
    time("cambiar un tipo", &mut |workspace| {
        let change = PageEdit::SetRegionKind {
            region: page.regions[3].id.clone(),
            kind: kinds.next().unwrap(),
        };
        page = edit(workspace, &page, change).unwrap().page;
    });
}

#[test]
fn page_image_path_returns_the_exact_asset_file() {
    let folder = Folder::new();
    let project = folder.project("cap01", &[Some((24, 32)), None]);
    let (workspace, view) = open(&project);
    let page_id = &view.pages[0].id;
    let path = workspace.page_image_path(page_id).unwrap();
    let file = std::path::Path::new(&path);
    assert!(
        file.is_file(),
        "la ruta debe apuntar a un archivo real: {path}"
    );
    // Se pega en otros programas, y muchos no admiten `\\?\`.
    assert!(!path.starts_with(r"\\?\"), "ruta inesperada: {path}");
    let normalized = path.replace('\\', "/");
    assert!(
        normalized.contains(&format!("/pages/{page_id}/assets/")),
        "ruta inesperada: {path}"
    );
    // Una página sin importar no tiene imagen.
    let missing = &view.pages[1].id;
    for error in [
        workspace.page_image_path(missing).unwrap_err(),
        workspace.explain_image(missing).unwrap_err(),
    ] {
        assert_eq!(error.code, ErrorCode::Missing);
        assert!(error.message.contains("página"), "{}", error.message);
    }
}

/// Lo que cambió al importar se avisa también al abrir el proyecto (§6.3).
#[test]
fn what_changed_when_importing_a_page_is_always_announced() {
    assert_eq!(page_notice(PageNotices::default()), None);
    let notice = page_notice(PageNotices {
        damaged_profile: true,
        reduced_dpi: 200.try_into().ok(),
        annotations: true,
    })
    .unwrap();
    for expected in ["perfil de color", "200 DPI", "anotaciones"] {
        assert!(notice.contains(expected), "{notice}");
    }
    let folder = Folder::new();
    // Un trozo `iCCP` que no es un perfil.
    let mut page = png(20, 20);
    let chunk = [b"iCCP".as_slice(), b"perfil\0\0basura"].concat();
    let mut profile = (chunk.len() as u32 - 4).to_be_bytes().to_vec();
    profile.extend(&chunk);
    profile.extend(crc(&chunk).to_be_bytes());
    page.splice(33..33, profile);
    let project = folder.project_with("cap01", &[page, png(20, 20)]);
    let (_, view) = open(&project);
    let notices: Vec<bool> = view.pages.iter().map(|p| p.notice.is_some()).collect();
    assert_eq!(notices, [true, false]);
}
