//! `musubi inspect` (§6.8).

mod support;

use std::fs;
use std::path::Path;

use musubi_pipeline::{
    EditorialCommand, FieldEdit, OptionalFieldEdit, Orchestrator, PipelineConfig, RegionEdit,
    RegionKind,
};
use support::*;

fn inspect(workspace: &Workspace, path: &Path, page: Option<&str>) -> Output {
    let mut arguments = vec!["inspect".into(), path.into()];
    if let Some(page) = page {
        arguments.extend(["--page".into(), page.into()]);
    }
    workspace.musubi(&arguments)
}

#[test]
fn it_shows_the_chapter_and_each_page_without_changing_them() {
    let workspace = Workspace::new();
    let arguments = with(workspace.create(), &["--until", "ocr"]);
    assert_eq!(workspace.musubi(&arguments).code, 0);
    workspace.take_log();
    let revisions = || {
        let project = musubi_pipeline::open_project(&workspace.project()).unwrap();
        project.revisions().unwrap()
    };
    let before = revisions();

    let chapter = inspect(&workspace, &workspace.project(), None);
    assert_eq!(chapter.code, 0, "{chapter:?}");
    for expected in [
        "Capítulo de 3 páginas, de ja a es-419",
        "Contenido: 3 regiones, 0 viñetas, 3 notas",
        "ocr: 3 vigentes",
        "effective_classification: 3 pendientes",
        // Las etapas de prueba no proponen ninguna máscara.
        "Incidencias: sin máscara de globo (3), sin máscara de texto (3)",
        "página 1, región 1: pendiente, sin máscara de globo, sin máscara de texto",
        "Conflictos: ninguno",
        "Revisión: pendiente (6)",
        "Recursos: completos",
        "página 1, nota de la región 1: pendiente",
        "  2: 1 región, 0 viñetas, 1 nota, 7 de 13 unidades al día, 2 en la cola",
    ] {
        assert!(chapter.out.contains(expected), "{expected}: {chapter:?}");
    }
    let page = inspect(&workspace, &workspace.project(), Some("3"));
    assert_eq!(page.code, 0);
    assert!(page.out.starts_with("Página 3 de 3"), "{page:?}");
    assert!(page.out.contains("Contenido: 1 región"), "{page:?}");
    assert!(page.out.contains("ocr: 1 vigente\n"), "{page:?}");
    assert!(!page.out.contains("página 1,"), "{page:?}");

    assert!(workspace.take_log().is_empty(), "no ejecuta etapas");
    assert_eq!(revisions(), before);
}

/// Una onomatopeya que nadie confirmó. Su texto no se muestra.
#[test]
fn a_doubtful_reading_is_shown_without_its_text() {
    let workspace = Workspace::new();
    let arguments = with(workspace.create(), &["--until", "ocr"]);
    assert_eq!(workspace.musubi(&arguments).code, 0);
    let shown = || inspect(&workspace, &workspace.project(), None).out;
    let doubtful = "lectura dudosa";
    assert!(!shown().contains(doubtful));
    let edit = |edit| {
        let mut project = musubi_pipeline::open_project(&workspace.project()).unwrap();
        let region = project.load().unwrap().0.pages[0].regions[0].id();
        let command = EditorialCommand::EditRegion { region, edit };
        let seen = project.revisions().unwrap();
        Orchestrator::new(PipelineConfig::default())
            .edit(&mut project, &command, &seen)
            .unwrap();
    };
    edit(RegionEdit::Kind(FieldEdit::Set(RegionKind::SfxFloating)));
    let found = shown();
    assert!(found.contains("lectura dudosa (1)"), "{found}");
    assert!(
        found.contains("página 1, región 1: pendiente, lectura dudosa"),
        "{found}"
    );
    assert!(!found.contains(SCRIPT), "{found}");
    edit(RegionEdit::SourceText(OptionalFieldEdit::Confirm));
    assert!(!shown().contains(doubtful));
}

#[test]
fn each_problem_has_its_own_diagnosis() {
    let workspace = Workspace::new();
    let project = workspace.project();
    let missing = inspect(&workspace, &project, None);
    assert_eq!(missing.code, 1);
    assert!(missing.err.contains("no existe"), "{missing:?}");
    assert!(!project.exists());
    let foreign = inspect(&workspace, &workspace.input(), None);
    assert_eq!(foreign.code, 1);
    assert!(foreign.err.contains("no es de Musubi"), "{foreign:?}");

    assert_eq!(workspace.musubi(&workspace.create()).code, 0);
    let page = inspect(&workspace, &project, Some("4"));
    assert_eq!(page.code, 1);
    assert!(page.err.contains("las páginas 1 a 3"), "{page:?}");
    assert_eq!(inspect(&workspace, &project, Some("0")).code, 2);

    let sources: Vec<_> = {
        let project = musubi_pipeline::open_project(&project).unwrap();
        let content = project.load().unwrap().0;
        content
            .pages
            .iter()
            .map(|page| *page.page.source())
            .collect()
    };
    let path = |index: usize| {
        let source = &sources[index];
        project
            .join("pages")
            .join(source.page_id.to_string())
            .join("assets")
            .join(source.fingerprint.to_hex())
    };
    make_writable(&path(0));
    fs::remove_file(path(0)).unwrap();
    make_writable(&path(1));
    fs::write(path(1), "roto").unwrap();
    let damaged = inspect(&workspace, &project, None);
    assert_eq!(damaged.code, 0, "{damaged:?}");
    assert!(damaged.out.contains("página 1: un recurso falta"));
    assert!(damaged.out.contains("página 2: un recurso está dañado"));

    let database = project.join("project.sqlite");
    let original = fs::read(&database).unwrap();
    let mut newer = original.clone();
    newer[60..64].copy_from_slice(&[0, 0, 0x7f, 0]);
    fs::write(&database, newer).unwrap();
    let newer = inspect(&workspace, &project, None);
    assert_eq!(newer.code, 1);
    assert!(newer.err.contains("versión posterior"), "{newer:?}");
    assert!(newer.err.contains("Actualiza Musubi"), "{newer:?}");

    let mut corrupt = original;
    let middle = 4096.min(corrupt.len() / 2);
    corrupt[middle..].fill(0xff);
    fs::write(&database, corrupt).unwrap();
    let corrupt = inspect(&workspace, &project, None);
    assert_eq!(corrupt.code, 1);
    assert!(corrupt.err.contains("está dañada"), "{corrupt:?}");
    assert!(corrupt.err.contains("copia de seguridad"), "{corrupt:?}");
}
