use std::io;

use musubi_pipeline::default_series_path;

use super::*;
use crate::dto::{ProjectView, SourceLanguage, TargetLanguage};
use crate::workspace::Workspace;
use crate::workspace::tests::{DAMAGED, Folder, png};

fn importing() -> Importing {
    Importing::new(Locations::new(Vec::new(), |_| {
        Err(io::ErrorKind::NotFound.into())
    }))
}

fn request(name: &str) -> CreateRequest {
    CreateRequest {
        name: name.to_owned(),
        source_language: SourceLanguage::English,
        target_language: TargetLanguage::EuropeanSpanish,
    }
}

fn view(project: &Path) -> (Workspace, ProjectView) {
    let mut workspace = Workspace::default();
    let view = workspace.open(project).unwrap();
    (workspace, view)
}

/// Números de las páginas que faltan.
fn missing(view: &ProjectView) -> Vec<u32> {
    let missing = view.pages.iter().filter(|page| page.unavailable.is_some());
    missing.map(|page| page.number).collect()
}

fn names(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap();
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_project_is_created_next_to_its_images() {
    let folder = Folder::new();
    let importing = importing();
    let images = folder.images("Tren 03", &[png(20, 30), png(20, 30)]);
    let draft = importing.choose_pages(&images).unwrap();
    assert_eq!((draft.pages.as_str(), draft.count), ("Tren 03", 2));
    assert_eq!(draft.name, "Tren 03");
    let destination = draft.destination.unwrap();
    assert_eq!(destination.folder, folder_name(&folder.0));
    assert!(!destination.synced);
    // Elegir no crea nada.
    assert_eq!(names(&folder.0), ["Tren 03"]);

    let mut seen = Vec::new();
    let (project, report) = importing
        .create(&request("  cap03.musubi "), |progress| {
            seen.push((progress.settled, progress.total));
        })
        .unwrap()
        .unwrap();
    assert_eq!(report, Report::default());
    assert_eq!(seen, [(0, 2), (1, 2), (2, 2)]);
    assert_eq!(
        names(&folder.0),
        ["Tren 03", "cap03.musubi", "cap03.series.sqlite"]
    );
    let (workspace, view) = view(&project);
    assert_eq!((view.name.as_str(), view.pages.len()), ("cap03", 2));
    assert!(missing(&view).is_empty());
    let target = workspace.target().unwrap();
    assert_eq!(target.source_language.tag(), "en");
    assert_eq!(target.target_language.tag(), "es-ES");
    // El siguiente empieza de cero.
    let error = importing.create(&request("otro"), |_| ()).unwrap_err();
    assert_eq!(error, no_draft());
}

#[test]
fn a_name_that_is_taken_is_never_replaced() {
    let folder = Folder::new();
    let importing = importing();
    let images = folder.images("cap01", &[png(20, 30)]);
    let existing = folder.0.join("cap01.musubi");
    fs::create_dir(&existing).unwrap();
    // La propuesta evita el que hay.
    assert_eq!(importing.choose_pages(&images).unwrap().name, "cap01 2");
    let error = importing.create(&request("CAP01"), |_| ());
    if cfg!(windows) {
        assert_eq!(error.unwrap_err(), CommandError::taken());
        assert!(names(&existing).is_empty());
    }
    // Se corrige sin volver a elegir las carpetas.
    assert!(
        importing
            .create(&request("cap01 2"), |_| ())
            .unwrap()
            .is_some()
    );
}

#[test]
fn the_names_that_windows_does_not_admit_are_rejected() {
    for name in [
        "",
        "   ",
        ".musubi",
        ".oculto",
        "cap01.",
        "a/b",
        r"a\b",
        "..",
        r"..\cap01",
        "C:cap01",
        "a:b",
        "a\u{0}b",
        "cap\n01",
        "¿qué?",
        "con",
        "NUL.txt",
        "Com1",
        "LPT³",
        "aux .x",
    ] {
        let error = check_name(name).unwrap_err();
        assert_eq!(error.code, ErrorCode::Rejected, "{name:?}");
    }
    assert!(check_name(&"ñ".repeat(NAME_LIMIT + 1)).is_err());
    for (name, expected) in [
        (" cap01 ", "cap01"),
        ("cap01.MUSUBI", "cap01"),
        ("El último tren v1.2", "El último tren v1.2"),
        ("先輩", "先輩"),
        ("Console", "Console"),
        ("COM10", "COM10"),
    ] {
        assert_eq!(check_name(name).unwrap(), expected);
    }
    assert!(check_name(&"ñ".repeat(NAME_LIMIT)).is_ok());
}

#[test]
fn a_folder_without_valid_pages_is_explained_before_creating_anything() {
    let folder = Folder::new();
    let importing = importing();
    let empty = folder.images("vacía", &[]);
    let mixed = folder.images("mezclada", &[png(20, 30)]);
    fs::write(mixed.join("002.gif"), "GIF89a").unwrap();
    let pdf = folder.0.join("capítulo.pdf");
    fs::write(&pdf, "%PDF-1.7").unwrap();
    for wrong in [&empty, &mixed, &pdf, &folder.0.join("no-existe")] {
        let error = importing.choose_pages(wrong).unwrap_err();
        assert_eq!(error.code, ErrorCode::Import, "{error:?}");
        let shown = format!("{error:?}");
        assert!(!shown.contains(&folder_name(&folder.0)), "{shown}");
    }
    let error = importing.choose_pages(Path::new("relativa")).unwrap_err();
    assert_eq!(error.code, ErrorCode::Import);
    assert_eq!(names(&folder.0), ["capítulo.pdf", "mezclada", "vacía"]);
}

/// La carpeta pasa a estar en una red después de elegirla.
#[test]
fn the_destination_is_checked_again_when_creating() {
    let folder = Folder::new();
    let importing = Importing::new(Locations::new(Vec::new(), |path| {
        if path.join("en-red").exists() {
            return Ok(PathBuf::from(r"\\servidor\manga"));
        }
        Err(io::ErrorKind::NotFound.into())
    }));
    let images = folder.images("cap01", &[png(20, 30)]);
    let draft = importing.choose_pages(&images).unwrap();
    assert!(draft.destination.is_some());
    fs::write(folder.0.join("en-red"), "").unwrap();
    let error = importing.create(&request("cap01"), |_| ()).unwrap_err();
    assert_eq!(error, network_destination());
    assert_eq!(names(&folder.0), ["cap01", "en-red"]);
}

/// Las imágenes pueden estar en una red. El proyecto, no.
#[cfg(windows)]
#[test]
fn a_project_is_never_saved_in_a_network_folder() {
    let folder = Folder::new();
    let network = Locations::new(vec![folder.0.join("OneDrive")], |path| {
        if path.starts_with(std::env::temp_dir().join("sin-uso")) {
            return Err(io::ErrorKind::NotFound.into());
        }
        // Una unidad asignada: su ruta real es la de un servidor.
        if path.file_name().is_some_and(|name| name == "asignada") {
            return Ok(PathBuf::from(r"\\servidor\manga\asignada"));
        }
        Ok(path.to_owned())
    });
    let importing = Importing::new(network);
    let images = folder.images("asignada/cap01", &[png(20, 30)]);
    let draft = importing.choose_pages(&images).unwrap();
    assert_eq!(draft.destination, None);
    let refused = network_destination();
    let error = importing.create(&request("cap01"), |_| ()).unwrap_err();
    assert_eq!(error, refused);
    for wrong in [r"\\servidor\manga", r"\\.\C:\manga", "manga"] {
        let error = importing.choose_destination(Path::new(wrong)).unwrap_err();
        assert_eq!(error, refused, "{wrong}");
    }
    let synced = folder.0.join("OneDrive");
    fs::create_dir(&synced).unwrap();
    let draft = importing.choose_destination(&synced).unwrap();
    assert!(draft.destination.unwrap().synced);
    // Lo elegido se conserva aunque se cambien las páginas.
    let draft = importing.choose_pages(&images).unwrap();
    assert_eq!(draft.destination.unwrap().folder, "OneDrive");
    let (project, _) = importing
        .create(&request("cap01"), |_| ())
        .unwrap()
        .unwrap();
    assert!(project.starts_with(&synced));
}

#[test]
fn cancelling_keeps_the_imported_pages_and_they_can_be_completed() {
    let folder = Folder::new();
    let importing = importing();
    let images = folder.images("cap01", &[png(20, 30), png(20, 31), png(20, 32)]);
    importing.choose_pages(&images).unwrap();
    let (project, report) = importing
        .create(&request("cap01"), |progress| {
            if progress.settled == 1 {
                importing.cancel();
            }
        })
        .unwrap()
        .unwrap();
    assert_eq!(report, Report::default());
    let (workspace, before) = view(&project);
    // Se leen dos a la vez: no siempre se confirma antes la primera.
    let left = missing(&before);
    assert!((1..=2).contains(&left.len()), "{left:?}");
    let kept = (1..=3).find(|number| !left.contains(number)).unwrap();
    let kept_index = kept as usize - 1;

    // Con otra carpeta no se cambia nada, y se dice qué archivo no coincide.
    let target = workspace.target().unwrap();
    let mut pages = [png(20, 30), png(20, 31), png(20, 32)];
    pages[kept_index] = png(21, 30);
    let other = folder.images("otra", &pages);
    let report = importing.complete(&target, &other, |_| ()).unwrap();
    assert_eq!(report.problem.unwrap().code, ErrorCode::Import);
    let file = |page| InputFile {
        page,
        file: format!("{page:03}.png"),
    };
    assert_eq!(report.files, [file(kept)]);
    let short = folder.images("corta", &[png(20, 30)]);
    let report = importing.complete(&target, &short, |_| ()).unwrap();
    let message = report.problem.unwrap().message;
    assert_eq!(message, "La carpeta tiene 1 página y el proyecto, 3.");
    assert_eq!(workspace.refresh(&project).unwrap(), before);

    // Mientras se completa, el proyecto sigue abierto.
    let report = importing.complete(&target, &images, |_| {
        assert!(workspace.read_page(&before.pages[kept_index].id).is_ok());
    });
    assert_eq!(report.unwrap(), Report::default());
    let after = workspace.refresh(&project).unwrap();
    assert!(missing(&after).is_empty());
    assert_eq!(after.pages[kept_index], before.pages[kept_index]);
    assert!(workspace.refresh(&folder.0).is_err());
}

#[test]
fn cancelling_before_anything_is_created_keeps_the_draft() {
    let folder = Folder::new();
    let importing = importing();
    let images = folder.images("cap01", &[png(20, 30)]);
    importing.choose_pages(&images).unwrap();
    // Sin una importación en curso no hay nada que cancelar.
    importing.cancel();
    let running = importing.start().unwrap();
    let error = importing.create(&request("cap01"), |_| ()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Busy);
    importing.cancel();
    assert!(running.cancel.is_cancelled());
    let created = importing.create_until(&running.cancel, &request("cap01"), |_| ());
    assert_eq!(created.unwrap(), None);
    drop(running);
    assert_eq!(names(&folder.0), ["cap01"]);
    assert!(
        importing
            .create(&request("cap01"), |_| ())
            .unwrap()
            .is_some()
    );
}

/// Si algo falla con el proyecto ya creado, se abre con lo que tenga: repetir la
/// creación diría que el nombre está ocupado.
#[test]
fn a_project_that_was_created_is_returned_even_if_its_pages_fail() {
    let folder = Folder::new();
    let importing = importing();
    let images = folder.images("cap01", &[png(20, 30)]);
    importing.choose_pages(&images).unwrap();
    let directory = folder.0.join("cap01.musubi");
    let mut blocked = PathBuf::new();
    let (project, report) = importing
        .create(&request("cap01"), |progress| {
            assert_eq!(progress.settled, 0);
            // Un archivo ocupa la carpeta de la página.
            let (_, view) = view(&directory);
            blocked = directory.join("pages").join(&view.pages[0].id);
            fs::write(&blocked, "").unwrap();
        })
        .unwrap()
        .unwrap();
    assert_eq!(report.problem.unwrap().code, ErrorCode::Storage);
    let error = importing.create(&request("otro"), |_| ()).unwrap_err();
    assert_eq!(error, no_draft());
    fs::remove_file(&blocked).unwrap();
    let (workspace, before) = view(&project);
    assert_eq!(missing(&before), [1]);
    let target = workspace.target().unwrap();

    // Ni un PDF ni una ruta de dispositivo sirven para completarlo.
    let pdf = folder.0.join("capítulo.pdf");
    fs::write(&pdf, "%PDF-1.7").unwrap();
    let device = PathBuf::from(format!(r"\\.\{}", images.display()));
    for wrong in [&pdf, &device] {
        let error = importing.complete(&target, wrong, |_| ()).unwrap_err();
        assert_eq!(error.code, ErrorCode::Import);
    }
    assert_eq!(workspace.refresh(&project).unwrap(), before);
    let report = importing.complete(&target, &images, |_| ()).unwrap();
    assert_eq!(report, Report::default());
}

#[test]
fn the_error_of_a_new_project_that_does_not_open_keeps_what_to_tell() {
    let error = CommandError::busy().unopened(true, true);
    assert_eq!(error.code, ErrorCode::Unopened);
    let hint = error.hint.unwrap();
    assert!(hint.starts_with("Otro programa está usando el proyecto. "));
    assert!(hint.contains("serie") && hint.contains("Le faltan páginas"));
    let hint = CommandError::busy().unopened(false, false).hint.unwrap();
    assert!(!hint.contains("serie") && !hint.contains("faltan"));
}

#[test]
fn a_long_name_leaves_room_for_its_number() {
    let folder = Folder::new();
    let importing = importing();
    let long = "a".repeat(NAME_LIMIT);
    let images = folder.images(&long, &[png(20, 30)]);
    fs::create_dir(folder.0.join(format!("{long}.musubi"))).unwrap();
    let name = importing.choose_pages(&images).unwrap().name;
    assert!(name.ends_with("a 2"), "{name}");
    assert_eq!(check_name(&name).unwrap(), name);
}

#[cfg(windows)]
#[test]
fn a_root_is_shown_without_its_server() {
    for (folder, expected) in [
        (r"\\servidor\manga", "manga"),
        (r"\\servidor\manga\", "manga"),
        (r"\\?\UNC\servidor\manga", "manga"),
        (r"\\servidor\manga\cap01", "cap01"),
        (r"D:\", "D:"),
    ] {
        assert_eq!(folder_name(Path::new(folder)), expected, "{folder}");
    }
}

#[test]
fn a_damaged_file_is_named_so_that_it_can_be_replaced() {
    let folder = Folder::new();
    let importing = importing();
    let images = folder.images("cap01", &[png(20, 30), DAMAGED.to_vec()]);
    importing.choose_pages(&images).unwrap();
    let (project, report) = importing
        .create(&request("cap01"), |_| ())
        .unwrap()
        .unwrap();
    assert_eq!(report.problem, None);
    let damaged = InputFile {
        page: 2,
        file: "002.png".to_owned(),
    };
    assert_eq!(report.files, [damaged]);
    let (workspace, before) = view(&project);
    assert_eq!(missing(&before), [2]);
    folder.images("cap01", &[png(20, 30), png(20, 31)]);
    let target = workspace.target().unwrap();
    let report = importing.complete(&target, &images, |_| ()).unwrap();
    assert_eq!(report, Report::default());
    assert!(missing(&workspace.refresh(&project).unwrap()).is_empty());
}

/// Un proyecto nuevo con el nombre de otro que se borró usa su serie (§6.8).
#[test]
fn a_reused_series_is_announced_and_a_wrong_one_explained() {
    let folder = Folder::new();
    let importing = importing();
    let images = folder.images("cap01", &[png(20, 30)]);
    let create = |name: &str| {
        importing.choose_pages(&images).unwrap();
        importing.create(&request(name), |_| ())
    };
    let (project, report) = create("cap01").unwrap().unwrap();
    assert!(!report.reused_series);
    fs::remove_dir_all(&project).unwrap();
    let (_, report) = create("cap01").unwrap().unwrap();
    assert!(report.reused_series);

    let series = default_series_path(&folder.0.join("cap02.musubi")).unwrap();
    fs::write(&series, "esto no es una serie de Musubi").unwrap();
    let error = create("cap02").unwrap_err();
    assert_eq!(error.code, ErrorCode::Open);
    assert!(error.message.contains("serie"), "{error:?}");
    assert!(!folder.0.join("cap02.musubi").exists());
}
