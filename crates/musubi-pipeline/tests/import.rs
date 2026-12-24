//! Importación, reapertura y borrador de un proyecto (S1.6; §4.5, §6.3, §6.8).

mod support;

use std::fs;

use musubi_pipeline::{
    DraftLabel, ImportedProject, OpenFailure, ProjectMismatch, check_draft_output,
    default_series_path, draft_output_path, export_draft, open_project, resume_project,
};
use musubi_store::{PROJECT_DATABASE, SystemIdGenerator, sha256};
use support::*;

/// Carpeta de trabajo con tres páginas de entrada.
struct Desk {
    directory: tempfile::TempDir,
    request: ImportRequest,
}

impl Desk {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("entrada");
        fs::create_dir(&input).unwrap();
        for (name, gray) in [("1.png", 10), ("2.png", 20), ("10.png", 30)] {
            fs::write(input.join(name), png(40, 60, gray)).unwrap();
        }
        let request = ImportRequest {
            project: directory.path().join("cap01.musubi"),
            input,
            series: None,
            source_language: SourceLanguage::Japanese,
            target_language: TargetLanguage::LatinAmericanSpanish,
            from: None,
        };
        Self { directory, request }
    }

    fn import(&self) -> Result<(Project, ImportOutcome), PipelineError> {
        let imported = self.import_with_notice()?;
        Ok((imported.project, imported.outcome))
    }

    fn import_with_notice(&self) -> Result<ImportedProject, PipelineError> {
        import_project(&self.request, &CancellationToken::new())
    }

    fn page(&self, name: &str) -> PathBuf {
        self.request.input.join(name)
    }

    /// Proyecto y serie recién creados, sin páginas.
    fn interrupted(&self) {
        let project = self.import().unwrap().0;
        let chapter = project.chapter().unwrap();
        let series = project.applied_series().unwrap();
        drop(project);
        remove_project(&self.request.project);
        Project::create(&self.request.project, &chapter, &series).unwrap();
    }

    /// Nombres de la carpeta de trabajo.
    fn files(&self) -> Vec<String> {
        names(self.directory.path())
    }
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Borra un proyecto, cuyos recursos son de solo lectura.
fn remove_project(root: &Path) {
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                make_writable(&path);
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
}

fn failure<T>(result: Result<T, PipelineError>) -> PipelineError {
    match result {
        Ok(_) => panic!("se esperaba un error"),
        Err(error) => error,
    }
}

#[test]
fn importing_creates_the_project_its_series_and_its_pages_in_natural_order() {
    let desk = Desk::new();
    let (project, outcome) = desk.import().unwrap();
    assert_eq!(outcome, ImportOutcome::Created);
    assert_eq!(
        desk.files(),
        ["cap01.musubi", "cap01.series.sqlite", "entrada"]
    );

    let (content, revisions) = project.load().unwrap();
    assert_eq!(content.chapter.source_language, SourceLanguage::Japanese);
    let series = project.applied_series().unwrap();
    let style = series.series().style.for_chapter(&content.chapter.style);
    assert_eq!(style.target, TargetLanguage::LatinAmericanSpanish);
    assert_eq!(series.series().name, "cap01");

    let sources: Vec<Vec<u8>> = content
        .pages
        .iter()
        .map(|page| project.read_asset(page.page.source()).unwrap())
        .collect();
    let expected = ["1.png", "2.png", "10.png"].map(|name| fs::read(desk.page(name)).unwrap());
    assert_eq!(sources, expected);
    let numbers: Vec<u32> = content
        .pages
        .iter()
        .map(|page| page.page.number().get())
        .collect();
    assert_eq!(numbers, [1, 2, 3]);

    // Repetir la orden no cambia nada.
    drop(project);
    let (project, outcome) = desk.import().unwrap();
    assert_eq!(outcome, ImportOutcome::Resumed);
    assert_eq!(project.revisions().unwrap(), revisions);
    drop(project);
    resume_project(&desk.request.project).unwrap();
}

#[test]
fn a_different_import_never_changes_an_existing_project() {
    let mut desk = Desk::new();
    let (project, _) = desk.import().unwrap();
    let before = project.load().unwrap();
    drop(project);
    let other_series = desk.directory.path().join("otra.sqlite");
    let mut mismatch = |expected: ProjectMismatch, change: &dyn Fn(&mut ImportRequest)| {
        let original = desk.request.clone();
        change(&mut desk.request);
        let error = failure(desk.import());
        assert!(
            matches!(error, PipelineError::Mismatch(found) if found == expected),
            "{error}"
        );
        desk.request = original;
    };

    let input = |name: &str, files: [(&str, u8); 3], take: usize| {
        let folder = other_series.with_file_name(name);
        fs::create_dir(&folder).unwrap();
        for (file, gray) in files.into_iter().take(take) {
            fs::write(folder.join(file), png(40, 60, gray)).unwrap();
        }
        folder
    };
    let shorter = input("menos", [("1.png", 10), ("2.png", 20), ("3.png", 30)], 2);
    let swapped = input("orden", [("1.png", 10), ("2.png", 30), ("3.png", 20)], 3);
    let renamed = input("nombres", [("a.png", 10), ("b.png", 20), ("c.png", 30)], 3);

    mismatch(
        ProjectMismatch::PageCount {
            project: 3,
            input: 2,
        },
        &|r| {
            r.input = shorter.clone();
        },
    );
    mismatch(ProjectMismatch::Page { page: 2 }, &|r| {
        r.input = swapped.clone();
    });
    mismatch(ProjectMismatch::SourceLanguage, &|r| {
        r.source_language = SourceLanguage::English;
    });
    mismatch(ProjectMismatch::TargetLanguage, &|r| {
        r.target_language = TargetLanguage::EuropeanSpanish;
    });

    // Una serie que no existe no se crea al reanudar; otra existente no vale.
    desk.request.series = Some(other_series.clone());
    let error = failure(desk.import());
    assert!(matches!(
        error,
        PipelineError::OpenSeries(OpenFailure::Missing)
    ));
    assert!(!other_series.exists());
    let second = ImportRequest {
        project: desk.directory.path().join("cap02.musubi"),
        ..desk.request.clone()
    };
    import_project(&second, &CancellationToken::new()).unwrap();
    let error = failure(desk.import());
    assert!(matches!(
        error,
        PipelineError::Mismatch(ProjectMismatch::Series)
    ));

    // Los nombres de los archivos no forman parte de la comparación.
    desk.request.series = None;
    desk.request.input = renamed;
    let (project, outcome) = desk.import().unwrap();
    assert_eq!(outcome, ImportOutcome::Resumed);
    let after = project.load().unwrap();
    assert_eq!(before.1, after.1);
    assert_eq!(before.0.pages.len(), after.0.pages.len());
}

#[test]
fn an_unusable_input_creates_nothing() {
    let desk = Desk::new();
    let expect = |expected: IngestFailure| {
        let error = failure(desk.import());
        assert!(
            matches!(error, PipelineError::Ingest(found) if found == expected),
            "{error}"
        );
        assert_eq!(desk.files(), ["entrada"]);
    };
    // La página dañada es la última: las anteriores tampoco se publican.
    let last = desk.page("10.png");
    let whole = fs::read(&last).unwrap();
    fs::write(&last, &whole[..whole.len() / 2]).unwrap();
    expect(IngestFailure::DecodePage { page: 3 });
    fs::remove_file(&last).unwrap();
    fs::remove_file(desk.page("2.png")).unwrap();
    fs::remove_file(desk.page("1.png")).unwrap();
    expect(IngestFailure::NoPngPages);
    fs::remove_dir(&desk.request.input).unwrap();
    let error = failure(desk.import());
    assert!(matches!(
        error,
        PipelineError::Ingest(IngestFailure::ReadFolder)
    ));
    assert!(desk.files().is_empty());
}

#[test]
fn unsupported_images_are_counted_and_nothing_is_imported_or_changed() {
    let desk = Desk::new();
    let expect = |formats: usize, links: usize, files: &[&str]| {
        let error = failure(desk.import());
        assert!(
            matches!(
                error,
                PipelineError::Ingest(IngestFailure::UnsupportedImages {
                    formats: found_formats,
                    links: found_links,
                }) if (found_formats, found_links) == (formats, links)
            ),
            "{error}"
        );
        assert_eq!(desk.files(), files);
        error.to_string()
    };
    // El recuento va antes que las páginas: una está dañada.
    let damaged = desk.page("3.png");
    fs::write(&damaged, "roto").unwrap();
    fs::write(desk.page("4.tiff"), "").unwrap();
    let text = expect(1, 0, &["entrada"]);
    assert!(text.contains("1 archivo TIFF, GIF, BMP o AVIF"), "{text}");
    fs::write(desk.page("5.gif"), "").unwrap();
    link_folder(&desk.page("6.png"), desk.directory.path());
    let text = expect(2, 1, &["entrada"]);
    assert!(
        text.contains("2 archivos TIFF, GIF, BMP o AVIF y 1 enlace"),
        "{text}"
    );

    // Con solo imágenes no admitidas tampoco es una carpeta sin páginas.
    let pages = ["1.png", "2.png", "3.png", "10.png"].map(|name| {
        let bytes = fs::read(desk.page(name)).unwrap();
        fs::remove_file(desk.page(name)).unwrap();
        (name, bytes)
    });
    expect(2, 1, &["entrada"]);

    // Al comparar con un proyecto que ya tiene esas páginas.
    fs::remove_file(desk.page("4.tiff")).unwrap();
    fs::remove_file(desk.page("5.gif")).unwrap();
    // Un enlace basta para rechazarla.
    let text = expect(0, 1, &["entrada"]);
    assert!(text.ends_with(": 1 enlace"), "{text}");
    remove_link(&desk.page("6.png"));
    for (name, bytes) in pages.iter().filter(|(name, _)| *name != "3.png") {
        fs::write(desk.page(name), bytes).unwrap();
    }
    // Los demás archivos se ignoran.
    fs::write(desk.page("notas.txt"), "").unwrap();
    let (project, _) = desk.import().unwrap();
    let before = project.revisions().unwrap();
    drop(project);
    fs::write(desk.page("4.avif"), "").unwrap();
    expect(1, 0, &["cap01.musubi", "cap01.series.sqlite", "entrada"]);
    let project = open_project(&desk.request.project).unwrap();
    assert_eq!(project.revisions().unwrap(), before);
}

/// Enlace a una carpeta: unión en Windows, porque no requiere privilegios.
fn link_folder(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let created = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([link, target])
            .output()
            .unwrap();
        assert!(created.status.success(), "{created:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// Quita solo el enlace.
fn remove_link(link: &Path) {
    #[cfg(windows)]
    fs::remove_dir(link).unwrap();
    #[cfg(unix)]
    fs::remove_file(link).unwrap();
}

#[test]
fn a_new_project_cannot_start_after_detection() {
    let mut desk = Desk::new();
    for from in [StageKind::BubbleSeg, StageKind::Ocr, StageKind::Typeset] {
        desk.request.from = Some(from);
        let error = failure(desk.import());
        assert!(
            matches!(
                error,
                PipelineError::InvalidOptions(OptionsError::DetectionRequired { from: found })
                    if found == from
            ),
            "{error}"
        );
        assert_eq!(desk.files(), ["entrada"]);
    }

    // Tampoco se completa así una importación que se cortó.
    desk.request.from = None;
    desk.interrupted();
    desk.request.from = Some(StageKind::Ocr);
    let error = failure(desk.import());
    assert!(matches!(
        error,
        PipelineError::InvalidOptions(OptionsError::DetectionRequired { .. })
    ));
    let error = failure(resume_project(&desk.request.project));
    assert!(matches!(error, PipelineError::NoPages));

    desk.request.from = Some(StageKind::Detect);
    assert_eq!(desk.import().unwrap().1, ImportOutcome::Completed);
    // Con páginas lo decide la ejecución, que sabe qué está vigente.
    desk.request.from = Some(StageKind::Ocr);
    assert_eq!(desk.import().unwrap().1, ImportOutcome::Resumed);
}

#[test]
fn only_a_default_series_that_already_existed_is_announced() {
    let expect = |desk: &Desk, outcome: ImportOutcome, reused: bool| {
        let imported = desk.import_with_notice().unwrap();
        assert_eq!(imported.outcome, outcome);
        assert_eq!(imported.reused_default_series, reused, "{outcome:?}");
    };
    // Recién creada, y después al reanudar.
    let mut desk = Desk::new();
    expect(&desk, ImportOutcome::Created, false);
    expect(&desk, ImportOutcome::Resumed, false);
    // Otro proyecto con el mismo nombre la encuentra.
    remove_project(&desk.request.project);
    expect(&desk, ImportOutcome::Created, true);
    // Indicarla expresamente no se avisa.
    remove_project(&desk.request.project);
    let series = default_series_path(&desk.request.project).unwrap();
    desk.request.series = Some(series.clone());
    expect(&desk, ImportOutcome::Created, false);

    // Al completar una importación que se cortó.
    let mut desk = Desk::new();
    desk.interrupted();
    expect(&desk, ImportOutcome::Completed, true);
    // Un proyecto de otra serie no usa la que lleva su nombre.
    let other = desk.directory.path().join("otra.sqlite");
    remove_project(&desk.request.project);
    desk.request.series = Some(other);
    desk.interrupted();
    desk.request.series = None;
    expect(&desk, ImportOutcome::Completed, false);
}

#[test]
fn a_leftover_file_of_another_database_is_not_adopted_by_a_new_series() {
    let desk = Desk::new();
    let series = default_series_path(&desk.request.project).unwrap();
    let leftover = series.with_file_name("cap01.series.sqlite-wal");
    fs::write(&leftover, "resto").unwrap();
    let error = failure(desk.import());
    assert!(
        matches!(error, PipelineError::OpenSeries(OpenFailure::OrphanedFiles)),
        "{error}"
    );
    assert_eq!(desk.files(), ["cap01.series.sqlite-wal", "entrada"]);
    assert_eq!(fs::read(&leftover).unwrap(), b"resto");
}

#[test]
fn a_cancelled_import_creates_nothing_and_can_be_repeated() {
    let desk = Desk::new();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let error = failure(import_project(&desk.request, &cancel));
    assert!(matches!(error, PipelineError::Cancelled));
    assert_eq!(desk.files(), ["entrada"]);
    assert_eq!(desk.import().unwrap().1, ImportOutcome::Created);
}

#[test]
fn repeating_the_request_completes_an_import_that_was_cut_short() {
    // Corte entre crear la serie y crear el proyecto.
    let desk = Desk::new();
    drop(desk.import().unwrap());
    remove_project(&desk.request.project);
    let (project, outcome) = desk.import().unwrap();
    assert_eq!(outcome, ImportOutcome::Created);
    assert_eq!(project.load().unwrap().0.pages.len(), 3);

    // Corte entre crear el proyecto y confirmar sus páginas, con una imagen
    // ya publicada.
    let desk = Desk::new();
    desk.interrupted();
    let error = failure(resume_project(&desk.request.project));
    assert!(matches!(error, PipelineError::NoPages));
    let project = open_project(&desk.request.project).unwrap();
    let chapter = project.chapter().unwrap();
    let orphan = PageId::generate(&mut SystemIdGenerator::new().unwrap());
    project.assets().publish(orphan, b"resto").unwrap();
    drop(project);

    let (project, outcome) = desk.import().unwrap();
    assert_eq!(outcome, ImportOutcome::Completed);
    assert_eq!(project.chapter().unwrap(), chapter);
    assert_eq!(project.load().unwrap().0.pages.len(), 3);
    let pages = desk.request.project.join("pages");
    assert!(
        !asset_ref_path(
            &desk.request.project,
            &AssetRef {
                page_id: orphan,
                role: AssetRole::SourceImage,
                fingerprint: sha256(b"resto"),
            }
        )
        .exists()
    );
    assert!(names(&pages).len() >= 3);

    // Un proyecto a medias con otros idiomas tampoco se completa.
    let mut desk = Desk::new();
    desk.interrupted();
    desk.request.source_language = SourceLanguage::English;
    let error = failure(desk.import());
    assert!(matches!(
        error,
        PipelineError::Mismatch(ProjectMismatch::SourceLanguage)
    ));
}

#[test]
fn an_existing_series_is_reused_and_its_later_versions_are_not_adopted() {
    let mut desk = Desk::new();
    let series = desk.directory.path().join("series").join("mi-serie.sqlite");
    desk.request.series = Some(series.clone());
    let (project, _) = desk.import().unwrap();
    assert!(series.is_file());
    assert_eq!(names(series.parent().unwrap()), ["mi-serie.sqlite"]);
    assert_eq!(project.applied_series().unwrap().series().name, "mi-serie");
    let applied = project.applied_series().unwrap();
    drop(project);

    let mut store = SeriesStore::open(&series).unwrap();
    let version = store.version().unwrap();
    store
        .commit(version, &self::command("test.series"), |writer| {
            writer.set_name("Otro nombre")
        })
        .unwrap();
    drop(store);
    let (project, outcome) = desk.import().unwrap();
    assert_eq!(outcome, ImportOutcome::Resumed);
    assert_eq!(project.applied_series().unwrap(), applied);

    // Otro capítulo de la misma serie sí empieza con su versión actual.
    desk.request.project = desk.directory.path().join("cap02.musubi");
    let (second, _) = desk.import().unwrap();
    let snapshot = second.applied_series().unwrap();
    assert_eq!(snapshot.series().id, applied.series().id);
    assert_eq!(snapshot.series().name, "Otro nombre");
}

#[test]
fn a_series_inside_the_project_is_rejected_before_writing() {
    let mut desk = Desk::new();
    desk.request.series = Some(desk.request.project.join("serie.sqlite"));
    let error = failure(desk.import());
    assert!(matches!(
        error,
        PipelineError::InvalidOptions(OptionsError::SeriesInsideProject)
    ));
    assert_eq!(desk.files(), ["entrada"]);
}

#[test]
fn opening_distinguishes_why_a_folder_is_not_a_usable_project() {
    let desk = Desk::new();
    let expect = |path: &Path, expected: OpenFailure| {
        let error = failure(open_project(path));
        assert!(
            matches!(error, PipelineError::OpenProject(found) if found == expected),
            "{error}"
        );
    };
    let root = &desk.request.project;
    expect(root, OpenFailure::Missing);
    expect(&desk.request.input, OpenFailure::NotMusubi);
    expect(&desk.page("1.png"), OpenFailure::NotMusubi);

    // Tampoco se crea nada en una carpeta ajena que ya tiene archivos.
    let foreign = ImportRequest {
        project: desk.request.input.clone(),
        ..desk.request.clone()
    };
    let error = failure(import_project(&foreign, &CancellationToken::new()));
    assert!(matches!(
        error,
        PipelineError::OpenProject(OpenFailure::NotMusubi)
    ));
    assert_eq!(names(&desk.request.input), ["1.png", "10.png", "2.png"]);
    // Una carpeta vacía sí se puede usar.
    fs::create_dir(root).unwrap();
    drop(desk.import().unwrap());

    let database = root.join(PROJECT_DATABASE);
    let original = fs::read(&database).unwrap();
    // `user_version` está en el byte 60 y `application_id`, en el 68.
    let patch = |offset: usize, value: [u8; 4]| {
        let mut bytes = original.clone();
        bytes[offset..offset + 4].copy_from_slice(&value);
        fs::write(&database, bytes).unwrap();
    };
    patch(60, [0, 0, 0x7f, 0]);
    expect(root, OpenFailure::NewerVersion);
    patch(68, [1, 2, 3, 4]);
    expect(root, OpenFailure::NotMusubi);
    fs::write(
        &database,
        b"no es una base de datos, solo un texto cualquiera",
    )
    .unwrap();
    expect(root, OpenFailure::NotMusubi);
    let mut damaged = original.clone();
    let middle = 4096.min(damaged.len() / 2);
    damaged[middle..].fill(0xff);
    fs::write(&database, damaged).unwrap();
    expect(root, OpenFailure::Damaged);
    // Una carpeta interna que no es una carpeta.
    fs::write(&database, original).unwrap();
    fs::remove_dir(root.join("exports")).unwrap();
    fs::write(root.join("exports"), "").unwrap();
    expect(root, OpenFailure::Damaged);
}

#[test]
fn the_draft_uses_the_images_kept_in_the_project() {
    let desk = Desk::new();
    let (project, _) = desk.import().unwrap();
    // El borrador ya no necesita la carpeta de entrada.
    fs::remove_dir_all(&desk.request.input).unwrap();
    let output = desk.directory.path().join("cap01.pdf");
    let mut seen = Vec::new();
    let saved = export_draft(&project, &output, &CancellationToken::new(), |page| {
        seen.push(page.page.number().get());
        Vec::new()
    })
    .unwrap();
    assert_eq!(saved, desk.directory.path().join("cap01-BORRADOR.pdf"));
    assert!(fs::read(&saved).unwrap().starts_with(b"%PDF"));
    assert_eq!(seen, [1, 2, 3]);
    fs::remove_file(&saved).unwrap();

    // Cancelar, también en la última página, no deja ningún archivo.
    let cancel = CancellationToken::new();
    let error = failure(export_draft(&project, &output, &cancel, |page| {
        if page.page.number().get() == 3 {
            cancel.cancel();
        }
        Vec::new()
    }));
    assert!(matches!(error, PipelineError::Cancelled));
    assert_eq!(desk.files(), ["cap01.musubi", "cap01.series.sqlite"]);
    // Y no se leen las páginas siguientes.
    let mut read = 0;
    let cancel = CancellationToken::new();
    let error = failure(export_draft(&project, &output, &cancel, |_| {
        read += 1;
        cancel.cancel();
        Vec::new()
    }));
    assert!(matches!(error, PipelineError::Cancelled));
    assert_eq!(read, 1);

    // Un error dice en qué página está.
    let label = |page: &PageContent| {
        let x = if page.page.number().get() == 2 {
            f32::NAN
        } else {
            5.0
        };
        vec![DraftLabel {
            text: "etiqueta".to_owned(),
            x,
            y: 20.0,
        }]
    };
    let error = failure(export_draft(
        &project,
        &output,
        &CancellationToken::new(),
        label,
    ));
    assert!(matches!(
        error,
        PipelineError::Export(ExportFailure::InvalidLabel { page: 2 })
    ));
    let source = *project.load().unwrap().0.pages[1].page.source();
    let path = asset_ref_path(&desk.request.project, &source);
    make_writable(&path);
    fs::write(&path, png(40, 60, 99)).unwrap();
    let error = failure(export_draft(
        &project,
        &output,
        &CancellationToken::new(),
        |_| Vec::new(),
    ));
    assert!(matches!(
        error,
        PipelineError::Export(ExportFailure::SourceUnavailable { page: 2 })
    ));
    assert_eq!(desk.files(), ["cap01.musubi", "cap01.series.sqlite"]);
}

#[test]
fn a_page_too_long_for_the_draft_is_imported_and_named_in_the_error() {
    let desk = Desk::new();
    fs::write(desk.page("2.png"), png(1, 30_001, 0)).unwrap();
    let (project, _) = desk.import().unwrap();
    let before = project.load().unwrap();
    let output = desk.directory.path().join("cap01.pdf");
    let error = failure(export_draft(
        &project,
        &output,
        &CancellationToken::new(),
        |_| Vec::new(),
    ));
    assert!(matches!(
        error,
        PipelineError::Export(ExportFailure::PageTooLarge { page: 2 })
    ));
    assert!(error.to_string().contains("página 2"));
    assert_eq!(
        desk.files(),
        ["cap01.musubi", "cap01.series.sqlite", "entrada"]
    );
    assert_eq!(project.load().unwrap(), before);
    let plan = plan_project(&project, &PipelineConfig::default()).unwrap();
    assert!(!plan.is_empty());
}

#[test]
fn a_draft_path_is_checked_without_writing() {
    let folder = tempfile::tempdir().unwrap();
    let output = folder.path().join("cap01.pdf");
    check_draft_output(&output).unwrap();
    assert_eq!(
        draft_output_path(&output).unwrap(),
        folder.path().join("cap01-BORRADOR.pdf")
    );
    for (path, expected) in [
        ("cap01.txt", ExportFailure::InvalidOutput),
        ("nueva/cap01.pdf", ExportFailure::MissingFolder),
    ] {
        let error = failure(check_draft_output(&folder.path().join(path)));
        assert!(matches!(error, PipelineError::Export(found) if found == expected));
    }
    assert!(names(folder.path()).is_empty());
}

#[test]
fn the_default_series_name_is_stable_for_relative_paths() {
    let absolute = std::path::absolute("cap01.musubi").unwrap();
    assert_eq!(
        default_series_path(Path::new("cap01.musubi")).unwrap(),
        default_series_path(&absolute).unwrap()
    );
}
