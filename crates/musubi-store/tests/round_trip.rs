//! Crear, cerrar y reabrir un proyecto reproduce el mismo estado (S1.2).

mod common;

use common::{command, fixture, hash};
use musubi_domain::{
    AssetRole, AutomaticProvenance, Proposal, ProposalOutcome, Provenance, RegionKind, StageKind,
    UnitScope, UnitState, UnitStatus,
};
use musubi_store::{
    CACHE_DIRECTORY, ConstraintKind, DatabaseKind, EXPORTS_DIRECTORY, EntityKind, EntitySnapshot,
    PAGES_DIRECTORY, PROJECT_DATABASE, Precondition, Project, ProjectRevision, RevisionScope,
    StoreError,
};

#[test]
fn creates_the_musubi_layout() {
    let fixture = fixture();
    for directory in [PAGES_DIRECTORY, CACHE_DIRECTORY, EXPORTS_DIRECTORY] {
        assert!(fixture.root.join(directory).is_dir());
    }
    assert!(fixture.root.join(PROJECT_DATABASE).is_file());
    // El bloqueo entre aperturas acompaña a la base en la raíz.
    assert!(fixture.root.join("project.lock").is_file());
    assert!(
        !fixture
            .root
            .join(CACHE_DIRECTORY)
            .join("project.lock")
            .exists()
    );
    let source = fixture.asset("source-1");
    let path = common::asset_path(&fixture.root, &source);
    assert!(path.is_file());
    assert!(std::fs::metadata(&path).unwrap().permissions().readonly());
    assert_eq!(
        fixture.project.cache_directory(),
        fixture.root.canonicalize().unwrap().join(CACHE_DIRECTORY)
    );
}

#[test]
fn a_two_page_chapter_survives_closing_and_reopening() {
    let fixture = fixture();
    let series = fixture.series.clone();
    let (_directory, _root, project, report, content) = fixture.reopen();
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(report.checked, 8);

    let (loaded, loaded_revisions) = project.load().unwrap();
    assert_eq!(loaded, content);
    assert_eq!(loaded_revisions.commit(), revision(2));
    // La importación creó las páginas y no cambió los ajustes del capítulo.
    assert_eq!(loaded_revisions.chapter(), Some(revision(1)));
    for page in &content.pages {
        assert_eq!(loaded_revisions.page(page.page.id()), Some(revision(2)));
    }
    assert_eq!(loaded_revisions, project.revisions().unwrap());
    assert_eq!(project.revision().unwrap(), revision(2));
    let page_id = content.pages[1].page.id();
    let (page, page_revisions) = project.page(page_id).unwrap();
    assert_eq!(page, content.pages[1]);
    assert_eq!(page_revisions.page(page_id), Some(revision(2)));
    assert_eq!(project.chapter().unwrap(), content.chapter);
    assert_eq!(project.applied_series().unwrap(), series);

    // Las decisiones humanas siguen protegidas tras reabrir.
    let mut region = loaded.pages[0].regions[0].clone();
    assert_eq!(
        region
            .translation_mut()
            .propose(Proposal::new("máquina".into(), AutomaticProvenance::Llm)),
        ProposalOutcome::RejectedHumanValue
    );
    assert_eq!(
        region.background_mut().propose(Proposal::new(
            musubi_domain::BackgroundTreatment::Label,
            AutomaticProvenance::Llm
        )),
        ProposalOutcome::RejectedClearedByHuman
    );
    // El valor humano reactivado sigue visible y acepta la propuesta.
    let register = region.register().tracked().unwrap();
    assert_eq!(register.provenance(), Provenance::Human);
    assert!(register.is_released());
    assert!(
        region
            .register_mut()
            .propose(Proposal::new(
                musubi_domain::Register::Tu,
                AutomaticProvenance::Llm
            ))
            .is_applied()
    );
    let mut ignored = loaded.pages[0].regions[1].clone();
    assert_eq!(
        ignored.kind_mut().propose(Proposal::new(
            RegionKind::DialogueBubble,
            AutomaticProvenance::Model
        )),
        ProposalOutcome::RejectedHumanValue
    );
}

#[test]
fn reopening_is_idempotent_and_keeps_the_schema_version() {
    let fixture = fixture();
    let root = fixture.root.clone();
    let content = fixture.content.clone();
    let (_directory, _root, project, _report, _content) = fixture.reopen();
    drop(project);
    for _ in 0..3 {
        let (project, report) = Project::open(&root).unwrap();
        assert!(report.is_clean());
        assert_eq!(project.load().unwrap().0, content);
    }
    let connection = rusqlite::Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, DatabaseKind::Project.schema_version());
    let mode: String = connection
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
}

#[test]
fn history_revisions_and_unit_states_are_reproduced_after_restart() {
    let mut fixture = fixture();
    let page_id = fixture.page_id(0);
    let mut region = fixture.content.pages[0].regions[0].clone();
    let original = region.clone();
    region
        .translation_mut()
        .set_by_human("¡Otra vez tarde, senpai!".into(), Some(hash(70)));
    let clean = fixture
        .project
        .assets()
        .publish(page_id, b"arte limpio 1")
        .unwrap();
    let unit = UnitState {
        stage: StageKind::Clean,
        scope: UnitScope::Page(page_id),
        status: UnitStatus::Current,
        input_key: Some(hash(71)),
    };
    let committed = fixture
        .project
        .commit(
            Precondition::expected([(RevisionScope::Page(page_id), revision(2))]),
            &command("region.set-translation"),
            |writer| {
                writer.put_region(&region)?;
                writer.confirm_asset(&clean)?;
                writer.put_unit_state(
                    &unit,
                    &[common::asset_ref(&clean, AssetRole::CleanArt)],
                    musubi_domain::UnitResult::None,
                )
            },
        )
        .unwrap();
    assert_eq!(committed.version.get(), 3);

    // Una confirmación sin cambios no crea revisión.
    let unchanged = fixture
        .project
        .commit(
            Precondition::expected([(RevisionScope::Page(page_id), committed.version)]),
            &command("region.set-translation"),
            |writer| writer.put_region(&region),
        )
        .unwrap();
    assert!(!unchanged.changed);
    assert_eq!(unchanged.version, committed.version);

    let history_before = fixture.project.history().unwrap();
    let units_before = fixture.project.unit_states().unwrap();
    let (_directory, _root, project, report, _content) = fixture.reopen();
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(project.history().unwrap(), history_before);
    assert_eq!(project.unit_states().unwrap(), units_before);
    assert_eq!(project.revision().unwrap().get(), 3);

    let history = project.history().unwrap();
    let commands: Vec<&str> = history
        .iter()
        .map(|record| record.command.as_str())
        .collect();
    assert_eq!(
        commands,
        ["project.create", "chapter.import", "region.set-translation"]
    );
    assert_eq!(history[0].parent, None);
    assert_eq!(history[2].parent, Some(history[1].revision));

    // La creación registra el capítulo y la versión de serie aplicada.
    assert!(matches!(
        history[0].changes[0].after,
        Some(EntitySnapshot::Chapter(_))
    ));
    assert!(matches!(
        history[0].changes[1].after,
        Some(EntitySnapshot::Series(_))
    ));

    // La importación registra cada entidad en orden de dependencias.
    let kinds: Vec<EntityKind> = history[1]
        .changes
        .iter()
        .map(|change| change.entity)
        .collect();
    use EntityKind::{Note, Page, Panel, Patch, Region};
    assert_eq!(
        kinds,
        [
            Page, Panel, Panel, Region, Region, Page, Region, Note, Note, Patch, Patch
        ]
    );
    assert!(
        history[1]
            .changes
            .iter()
            .all(|change| change.before.is_none())
    );

    // El cambio de la región conserva el estado anterior para deshacer.
    let change = &history[2].changes[0];
    assert_eq!(change.entity, EntityKind::Region);
    assert_eq!(
        change.before,
        Some(EntitySnapshot::Region(Box::new(original)))
    );
    assert_eq!(change.after, Some(EntitySnapshot::Region(Box::new(region))));

    let units = project.unit_states().unwrap();
    assert_eq!(units.len(), 1);
    assert_eq!(units[0].state, unit);
    assert_eq!(units[0].revision.get(), 3);
    assert_eq!(
        project.read_asset(&units[0].outputs[0]).unwrap(),
        b"arte limpio 1"
    );
}

#[test]
fn creating_over_an_existing_project_is_rejected() {
    let fixture = fixture();
    let chapter = fixture.content.chapter.clone();
    assert_eq!(
        Project::create(&fixture.root, &chapter, &fixture.series).unwrap_err(),
        StoreError::AlreadyExists
    );
    let other = common::series_snapshot(
        &mut musubi_domain::SequentialIdGenerator::new(1),
        &fixture.directory.path().join("otra.sqlite"),
    );
    let empty = fixture.directory.path().join("otro.musubi");
    assert_eq!(
        Project::create(&empty, &chapter, &other).unwrap_err(),
        StoreError::IdentityMismatch
    );
    assert_eq!(
        Project::open(fixture.directory.path().join("no-existe")).unwrap_err(),
        StoreError::NotFound {
            entity: "el proyecto"
        }
    );
}

#[test]
fn a_future_schema_and_a_foreign_database_are_rejected() {
    let fixture = fixture();
    let root = fixture.root.clone();
    let (_directory, _root, project, _report, _content) = fixture.reopen();
    drop(project);

    let connection = rusqlite::Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    connection.pragma_update(None, "user_version", 99).unwrap();
    drop(connection);
    assert_eq!(
        Project::open(&root).unwrap_err(),
        StoreError::SchemaTooNew {
            found: 99,
            supported: DatabaseKind::Project.schema_version()
        }
    );

    let foreign = tempfile::tempdir().unwrap();
    let connection = rusqlite::Connection::open(foreign.path().join(PROJECT_DATABASE)).unwrap();
    connection
        .execute_batch("CREATE TABLE ajena(x INTEGER);")
        .unwrap();
    drop(connection);
    assert_eq!(
        Project::open(foreign.path()).unwrap_err(),
        StoreError::WrongDatabase {
            expected: DatabaseKind::Project
        }
    );

    let garbage = tempfile::tempdir().unwrap();
    std::fs::write(garbage.path().join(PROJECT_DATABASE), vec![7_u8; 4096]).unwrap();
    assert_eq!(
        Project::open(garbage.path()).unwrap_err(),
        StoreError::WrongDatabase {
            expected: DatabaseKind::Project
        }
    );

    // Una base de serie no se abre como proyecto.
    let series_directory = tempfile::tempdir().unwrap();
    let series_path = series_directory.path().join(PROJECT_DATABASE);
    let template = common::series_snapshot(
        &mut musubi_domain::SequentialIdGenerator::new(3),
        &series_directory.path().join("plantilla.sqlite"),
    );
    musubi_store::SeriesStore::create(&series_path, template.series()).unwrap();
    assert_eq!(
        Project::open(series_directory.path()).unwrap_err(),
        StoreError::WrongDatabase {
            expected: DatabaseKind::Project
        }
    );
}

#[test]
fn history_rows_are_immutable() {
    let fixture = fixture();
    let root = fixture.root.clone();
    let (_directory, _root, project, _report, _content) = fixture.reopen();
    drop(project);
    let connection = rusqlite::Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    for statement in [
        "DELETE FROM project_events",
        "UPDATE revisions SET command = 'x'",
        "DELETE FROM assets",
        "DELETE FROM event_assets",
        "UPDATE chapter SET id = '01ARZ3NDEKTSV4RRFFQ69G5FAV'",
    ] {
        let error = connection.execute(statement, []).unwrap_err();
        // La conversión pública del error identifica la inmutabilidad.
        assert_eq!(
            StoreError::from(error),
            StoreError::Constraint {
                constraint: ConstraintKind::Immutable
            },
            "{statement}"
        );
    }
}

#[test]
fn a_creation_without_an_empty_destination_leaves_nothing_behind() {
    let directory = tempfile::tempdir().unwrap();
    // Un archivo en el destino impide crear el proyecto.
    let occupied = directory.path().join("ocupado.musubi");
    std::fs::write(&occupied, b"").unwrap();
    let mut ids = musubi_domain::SequentialIdGenerator::new(5);
    let series = common::series_snapshot(&mut ids, &directory.path().join("serie.sqlite"));
    let chapter = musubi_domain::Chapter {
        id: musubi_domain::ChapterId::generate(&mut ids),
        series_id: series.series().id,
        source_language: musubi_domain::SourceLanguage::Japanese,
        style: musubi_domain::ChapterStyle { target: None },
    };
    assert_eq!(
        Project::create(&occupied, &chapter, &series).unwrap_err(),
        StoreError::AlreadyExists
    );
    // Un directorio vacío sí se admite.
    let empty = directory.path().join("vacio.musubi");
    std::fs::create_dir(&empty).unwrap();
    let project = Project::create(&empty, &chapter, &series).unwrap();
    drop(project);
    // No quedan directorios de preparación junto al destino.
    let leftovers: Vec<_> = std::fs::read_dir(directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".musubi-create-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    let (project, report) = Project::open(&empty).unwrap();
    assert!(report.is_clean());
    assert_eq!(project.chapter().unwrap(), chapter);
}

#[test]
fn history_keeps_the_order_of_notes_and_patches() {
    let fixture = fixture();
    let history = fixture.project.history().unwrap();
    let import = &history[1];
    let positions = |kind: EntityKind| -> Vec<Option<u64>> {
        import
            .changes
            .iter()
            .filter(|change| change.entity == kind)
            .map(|change| change.after_position)
            .collect()
    };
    assert_eq!(positions(EntityKind::Note), [Some(0), Some(1)]);
    assert_eq!(positions(EntityKind::Patch), [Some(0), Some(1)]);
    assert_eq!(positions(EntityKind::Region), [Some(0), Some(1), Some(0)]);
    assert_eq!(positions(EntityKind::Panel), [Some(0), Some(1)]);
    assert!(
        import
            .changes
            .iter()
            .filter(|change| change.entity == EntityKind::Page)
            .all(|change| change.after_position.is_none())
    );
}

fn revision(value: u64) -> ProjectRevision {
    ProjectRevision::new(value).unwrap()
}
