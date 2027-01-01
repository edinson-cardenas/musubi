//! Resultados propios de las unidades de trabajo, su migración desde la
//! versión anterior del esquema y las confirmaciones abandonadas (S1.4, §5).

mod common;

use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Barrier;

use common::{Fixture, asset_ref, command, fixture, hash};
use musubi_domain::{
    AssetRole, EditorialText, StageKind, StateError, UnitResult, UnitScope, UnitState, UnitStatus,
};
use musubi_store::{
    ConstraintKind, DatabaseKind, ErrorOrigin, PROJECT_DATABASE, Precondition, Project, StoreError,
};
use rusqlite::Connection;

fn budget(fixture: &Fixture, status: UnitStatus) -> UnitState {
    UnitState {
        stage: StageKind::Budget,
        scope: UnitScope::Region(fixture.content.pages[0].regions[0].id()),
        status,
        input_key: Some(hash(80)),
    }
}

fn put(fixture: &mut Fixture, state: &UnitState, result: UnitResult) -> bool {
    fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.budget"),
            |writer| {
                writer.put_unit_state(state, &[], result)?;
                // La lectura dentro de la transacción ve lo recién escrito.
                let unit = writer.unit(state.stage, &state.scope)?.unwrap();
                assert_eq!((&unit.state, unit.result), (state, result));
                assert_eq!(unit.revision, writer.revision());
                Ok(())
            },
        )
        .unwrap()
        .changed
}

#[test]
fn every_unit_result_survives_reopening() {
    for result in [
        UnitResult::None,
        UnitResult::MaxChars(None),
        UnitResult::MaxChars(NonZeroU32::new(42)),
        UnitResult::MaxChars(Some(NonZeroU32::MAX)),
        UnitResult::Digest(hash(81)),
        UnitResult::CleaningDoubt(false),
        UnitResult::CleaningDoubt(true),
        UnitResult::OutsideBubble(false),
        UnitResult::OutsideBubble(true),
    ] {
        let mut fixture = fixture();
        let state = budget(&fixture, UnitStatus::Current);
        assert!(put(&mut fixture, &state, result));
        let (_directory, _root, project, _report, _content) = fixture.reopen();
        let units = common::stage_units(&project);
        assert_eq!(units.len(), 1);
        assert_eq!(units[0].state, state);
        assert_eq!(units[0].result, result);
    }
}

#[test]
fn changing_only_the_result_is_a_change_and_replaces_the_previous_one() {
    let mut fixture = fixture();
    let state = budget(&fixture, UnitStatus::Current);
    let results = [
        UnitResult::Digest(hash(82)),
        UnitResult::MaxChars(NonZeroU32::new(12)),
        UnitResult::MaxChars(None),
        UnitResult::CleaningDoubt(false),
        UnitResult::CleaningDoubt(true),
        UnitResult::OutsideBubble(true),
        UnitResult::OutsideBubble(false),
        UnitResult::None,
    ];
    for result in results {
        assert!(put(&mut fixture, &state, result), "{result:?}");
        let units = fixture.project.unit_states().unwrap();
        assert_eq!(units[0].result, result);
        // Guardar lo mismo no crea una revisión.
        let revision = fixture.project.revision().unwrap();
        fixture
            .project
            .commit(
                Precondition::CheckedByCaller,
                &command("pipeline.budget"),
                |writer| writer.put_unit_state(&state, &[], result),
            )
            .unwrap();
        assert_eq!(fixture.project.revision().unwrap(), revision);
    }
}

#[test]
fn the_database_rejects_a_result_with_mixed_values() {
    let mut fixture = fixture();
    let state = budget(&fixture, UnitStatus::Current);
    put(&mut fixture, &state, UnitResult::None);
    let connection = Connection::open(fixture.root.join(PROJECT_DATABASE)).unwrap();
    for assignment in [
        "result_kind = 'other'",
        "result_max_chars = 3",
        "result_kind = 'max_chars', result_max_chars = 0",
        "result_kind = 'digest'",
        "result_kind = 'digest', result_digest = x'00'",
        "result_kind = 'max_chars', result_digest = zeroblob(32)",
        "result_cleaning_doubt = 0",
        "result_kind = 'cleaning_doubt'",
        "result_kind = 'cleaning_doubt', result_cleaning_doubt = 2",
        "result_kind = 'cleaning_doubt', result_cleaning_doubt = 1, result_max_chars = 3",
        "result_outside_bubble = 0",
        "result_kind = 'outside_bubble'",
        "result_kind = 'outside_bubble', result_outside_bubble = 2",
        "result_kind = 'outside_bubble', result_cleaning_doubt = 1",
        "result_kind = 'outside_bubble', result_outside_bubble = 1, result_cleaning_doubt = 1",
        "result_kind = 'cleaning_doubt', result_outside_bubble = 1",
    ] {
        let sql = format!("UPDATE work_units SET {assignment}");
        assert!(connection.execute(&sql, []).is_err(), "{assignment}");
    }
}

#[test]
fn a_project_of_the_previous_schema_keeps_its_data() {
    let mut fixture = fixture();
    let page = fixture.page_id(0);
    let clean = fixture
        .project
        .assets()
        .publish(page, b"arte limpio")
        .unwrap();
    let outputs = [asset_ref(&clean, AssetRole::CleanArt)];
    let clean_unit = UnitState {
        stage: StageKind::Clean,
        scope: UnitScope::Page(page),
        status: UnitStatus::Stale,
        input_key: Some(hash(83)),
    };
    let budget_unit = budget(&fixture, UnitStatus::Current);
    // Intento remoto incierto con las salidas de un resultado anterior.
    let uncertain_unit = UnitState {
        stage: StageKind::Translate,
        scope: UnitScope::Batch(vec![page, fixture.page_id(1)]),
        status: UnitStatus::Uncertain,
        input_key: Some(hash(87)),
    };
    fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.clean"),
            |writer| {
                writer.confirm_asset(&clean)?;
                writer.put_unit_state(&clean_unit, &outputs, UnitResult::None)?;
                writer.put_unit_state(&budget_unit, &[], UnitResult::None)?;
                writer.put_unit_state(&uncertain_unit, &outputs, UnitResult::None)
            },
        )
        .unwrap();
    let units = fixture.project.unit_states().unwrap();
    let history = fixture.project.history().unwrap();
    let revisions = fixture.project.revisions().unwrap();
    common::downgrade(&fixture.root, 1);

    let (_directory, root, mut project, report, content) = fixture.reopen();
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(project.load().unwrap(), (content, revisions));
    assert_eq!(project.history().unwrap(), history);
    // Las unidades previas conservan estado, clave, salidas y revisión, y
    // quedan sin resultado propio.
    assert_eq!(project.unit_states().unwrap(), units);
    assert!(units.iter().all(|unit| unit.result == UnitResult::None));
    // Las tres y la de importación de cada página, que crea la migración.
    assert_eq!(units.len(), 5);
    let uncertain = units
        .iter()
        .find(|unit| unit.state.stage == StageKind::Translate)
        .unwrap();
    assert_eq!(uncertain.state, uncertain_unit);
    assert_eq!(uncertain.outputs, outputs);

    let version: i64 = Connection::open(root.join(PROJECT_DATABASE))
        .unwrap()
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    // Literal a propósito: una migración nueva obliga a revisar esta prueba.
    assert_eq!(version, 9);
    assert_eq!(version, DatabaseKind::Project.schema_version());

    // La base migrada admite resultados nuevos.
    let result = UnitResult::MaxChars(NonZeroU32::new(30));
    project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.budget"),
            |writer| writer.put_unit_state(&budget_unit, &[], result),
        )
        .unwrap();
    drop(project);
    let (project, _) = Project::open(&root).unwrap();
    let units = project.unit_states().unwrap();
    assert!(
        units
            .iter()
            .any(|unit| unit.state == budget_unit && unit.result == result)
    );
}

/// La versión 7 crea de nuevo las unidades y sus salidas: no se pierde ninguna
/// fila, ni las claves foráneas, ni la protección de la importación.
#[test]
fn a_version_6_project_keeps_every_unit_and_admits_a_cleaning_doubt() {
    let mut fixture = fixture();
    let page = fixture.page_id(0);
    let detections = fixture.project.assets().publish(page, b"[]").unwrap();
    let output = asset_ref(&detections, AssetRole::Detections);
    let detect = UnitState {
        stage: StageKind::Detect,
        scope: UnitScope::Page(page),
        status: UnitStatus::Current,
        input_key: Some(hash(88)),
    };
    let classify = UnitState {
        stage: StageKind::Classify,
        ..budget(&fixture, UnitStatus::Current)
    };
    let budget = budget(&fixture, UnitStatus::Stale);
    fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.detect"),
            |writer| {
                writer.confirm_asset(&detections)?;
                writer.put_unit_state(&detect, &[output], UnitResult::Digest(hash(89)))?;
                writer.put_unit_state(&budget, &[], UnitResult::MaxChars(NonZeroU32::new(30)))
            },
        )
        .unwrap();
    let units = fixture.project.unit_states().unwrap();
    let history = fixture.project.history().unwrap();
    common::downgrade(&fixture.root, 6);
    let rows = common::rows(&fixture.root, &[]);
    assert_eq!(rows["work_units"].len(), 4);
    assert_eq!(rows["work_unit_outputs"].len(), 3);

    let (_directory, root, mut project, report, content) = fixture.reopen();
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(common::schema_version(&root), 9);
    assert_eq!(common::rows(&root, common::ADDED_COLUMNS), rows);
    assert_eq!(project.load().unwrap().0, content);
    assert_eq!(project.unit_states().unwrap(), units);
    assert_eq!(project.history().unwrap(), history);

    let doubt = UnitResult::CleaningDoubt(true);
    project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.classify"),
            |writer| writer.put_unit_state(&classify, &[], doubt),
        )
        .unwrap();
    drop(project);
    let (project, _) = Project::open(&root).unwrap();
    let stored = project.unit_states().unwrap();
    assert!(
        stored
            .iter()
            .any(|unit| unit.state == classify && unit.result == doubt)
    );
    drop(project);

    let raw = Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    raw.execute_batch("PRAGMA foreign_keys = ON").unwrap();
    for sql in [
        "DELETE FROM work_units WHERE stage = 'ingest'",
        "UPDATE work_units SET status = 'stale' WHERE stage = 'ingest'",
        "INSERT INTO work_units(stage, scope, status, revision)
         VALUES ('ingest', 'page:x', 'current', 1)",
        "UPDATE work_units SET revision = 999 WHERE stage = 'detect'",
        "UPDATE work_unit_outputs SET scope = 'page:x' WHERE stage = 'detect'",
    ] {
        assert!(raw.execute_batch(sql).is_err(), "{sql}");
    }
    // Borrar una unidad sigue borrando sus salidas.
    raw.execute_batch("DELETE FROM work_units WHERE stage = 'detect'")
        .unwrap();
    drop(raw);
    assert_eq!(common::rows(&root, &[])["work_unit_outputs"].len(), 2);
}

/// La versión 9 también crea de nuevo las unidades: conserva todos los resultados
/// que ya existían, sus salidas y el historial.
#[test]
fn a_version_8_project_keeps_every_result_and_admits_an_outside_bubble() {
    let mut fixture = fixture();
    let page = fixture.page_id(0);
    let detections = fixture.project.assets().publish(page, b"[]").unwrap();
    let output = asset_ref(&detections, AssetRole::Detections);
    let regions: Vec<_> = fixture
        .content
        .pages
        .iter()
        .flat_map(|page| &page.regions)
        .map(|region| UnitScope::Region(region.id()))
        .collect();
    let unit = |stage, scope: &UnitScope, status| UnitState {
        stage,
        scope: scope.clone(),
        status,
        input_key: Some(hash(90)),
    };
    let bubble = unit(StageKind::BubbleSeg, &regions[0], UnitStatus::Current);
    let detect = unit(
        StageKind::Detect,
        &UnitScope::Page(page),
        UnitStatus::Current,
    );
    let stored = [
        (detect, UnitResult::Digest(hash(91))),
        (bubble.clone(), UnitResult::None),
        (
            unit(StageKind::Budget, &regions[0], UnitStatus::Stale),
            UnitResult::MaxChars(NonZeroU32::new(30)),
        ),
        (
            unit(StageKind::Budget, &regions[1], UnitStatus::Current),
            UnitResult::MaxChars(None),
        ),
        (
            unit(StageKind::Classify, &regions[0], UnitStatus::Current),
            UnitResult::CleaningDoubt(false),
        ),
        (
            unit(StageKind::Classify, &regions[1], UnitStatus::Failed),
            UnitResult::CleaningDoubt(true),
        ),
    ];
    // Como edición, para que las unidades queden también en el historial.
    let region = fixture.content.pages[0].regions[0].id();
    let base = fixture.project.revisions().unwrap().expect_all();
    fixture
        .project
        .edit(base, &command("region.translate"), |writer| {
            writer.confirm_asset(&detections)?;
            writer.update_region(region, |region| {
                region
                    .translation_mut()
                    .set_by_human(EditorialText::new("otra"), None);
                Ok(())
            })?;
            for (state, result) in &stored {
                let outputs: &[_] = if state.stage == StageKind::Detect {
                    &[output]
                } else {
                    &[]
                };
                writer.put_unit_state(state, outputs, *result)?;
            }
            Ok(())
        })
        .unwrap();
    let units = fixture.project.unit_states().unwrap();
    let history = fixture.project.history().unwrap();
    let content = fixture.project.load().unwrap();
    let latest = (common::rows(&fixture.root, &[]), schema(&fixture.root));
    common::downgrade(&fixture.root, 8);
    assert_eq!(common::schema_version(&fixture.root), 8);
    let rows = common::rows(&fixture.root, &[]);
    // Las seis y la de importación de cada página.
    assert_eq!(rows["work_units"].len(), 8);
    assert_eq!(rows["work_unit_outputs"].len(), 3);
    assert_eq!(rows["unit_events"].len(), 6);

    let (_directory, root, mut project, report, _) = fixture.reopen();
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(common::schema_version(&root), 9);
    let added = ["work_units.result_outside_bubble"];
    assert_eq!(common::rows(&root, &added), rows);
    assert_eq!((common::rows(&root, &[]), schema(&root)), latest);
    assert_eq!(project.load().unwrap(), content);
    assert_eq!(project.unit_states().unwrap(), units);
    assert_eq!(project.history().unwrap(), history);

    let outside = UnitResult::OutsideBubble(true);
    project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.bubble_seg"),
            |writer| writer.put_unit_state(&bubble, &[], outside),
        )
        .unwrap();
    // Un proyecto ya migrado se abre sin cambios.
    let migrated = (common::rows(&root, &[]), schema(&root));
    drop(project);
    let (project, _) = Project::open(&root).unwrap();
    assert_eq!((common::rows(&root, &[]), schema(&root)), migrated);
    let units = project.unit_states().unwrap();
    assert!(
        units
            .iter()
            .any(|unit| unit.state == bubble && unit.result == outside)
    );
}

/// Definición completa de cada tabla, índice y disparador.
fn schema(root: &Path) -> Vec<String> {
    let raw = Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    raw.prepare(
        "SELECT concat_ws(' ', type, name, tbl_name, sql)
         FROM sqlite_schema ORDER BY type, name",
    )
    .unwrap()
    .query_map([], |row| row.get(0))
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

/// Las migraciones 7 y 9 fallan al copiar una salida sin recurso, cuando ya han borrado
/// las dos tablas: la base queda como estaba (§6.2).
#[test]
fn a_failed_migration_of_the_units_changes_nothing() {
    for version in [6, 8] {
        check_failed_migration(version);
    }
}

fn check_failed_migration(version: i64) {
    let mut fixture = fixture();
    let state = budget(&fixture, UnitStatus::Stale);
    put(
        &mut fixture,
        &state,
        UnitResult::MaxChars(NonZeroU32::new(30)),
    );
    let Fixture {
        project,
        root,
        directory,
        ..
    } = fixture;
    drop(project);
    common::downgrade(&root, version);
    let raw = Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    raw.execute_batch(
        "PRAGMA foreign_keys = OFF;
         INSERT INTO work_unit_outputs(stage, scope, position, page_id, fingerprint, role)
         SELECT unit.stage, unit.scope, 0, output.page_id, zeroblob(32), output.role
         FROM work_units AS unit, work_unit_outputs AS output
         WHERE unit.stage = 'budget' LIMIT 1;",
    )
    .unwrap();
    drop(raw);
    let (rows, schema_before) = (common::rows(&root, &[]), schema(&root));
    assert_eq!(rows["work_units"].len(), 3);

    assert_eq!(Project::open(&root).unwrap_err(), StoreError::Migration);
    assert_eq!(common::schema_version(&root), version);
    assert_eq!(common::rows(&root, &[]), rows);
    assert_eq!(schema(&root), schema_before);

    // Sin esa salida, la misma base se migra.
    let raw = Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    raw.execute_batch("DELETE FROM work_unit_outputs WHERE stage = 'budget'")
        .unwrap();
    drop(raw);
    Project::open(&root).unwrap();
    assert_eq!(common::schema_version(&root), 9);
    drop(directory);
}

/// La tabla que crean las migraciones 7 y 9 rechaza los mismos valores que la
/// original.
#[test]
fn a_migrated_project_still_rejects_invalid_units() {
    let fixture = fixture();
    common::downgrade(&fixture.root, 6);
    let (_directory, root, project, _report, _content) = fixture.reopen();
    drop(project);
    assert_eq!(common::schema_version(&root), 9);
    let raw = Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    let insert = |scope: &str, stage: &str, status: &str, key: &str| {
        raw.execute_batch(&format!(
            "INSERT INTO work_units(stage, scope, status, input_key, revision)
             VALUES ('{stage}', '{scope}', '{status}', {key}, 1)"
        ))
        .map_err(StoreError::from)
    };
    insert("chapter:a", "budget", "current", "zeroblob(32)").unwrap();
    insert("chapter:b", "budget", "pending", "NULL").unwrap();
    let rejected = Err(StoreError::Constraint {
        constraint: ConstraintKind::Check,
    });
    for (stage, status, key) in [
        ("other", "current", "zeroblob(32)"),
        ("budget", "other", "zeroblob(32)"),
        ("budget", "current", "zeroblob(31)"),
        ("budget", "current", "zeroblob(33)"),
    ] {
        let result = insert("chapter:c", stage, status, key);
        assert_eq!(result, rejected, "{stage} {status} {key}");
    }
}

/// Varias primeras aperturas simultáneas de una base v1: todas la abren y
/// ninguna pierde datos (§4.5, §6.2).
#[test]
fn simultaneous_first_openings_migrate_the_project_once() {
    const OPENINGS: usize = 4;
    let mut fixture = fixture();
    let state = budget(&fixture, UnitStatus::Uncertain);
    put(&mut fixture, &state, UnitResult::None);
    let units = fixture.project.unit_states().unwrap();
    let history = fixture.project.history().unwrap();
    common::downgrade(&fixture.root, 1);
    let Fixture {
        project,
        root,
        directory,
        ..
    } = fixture;
    drop(project);

    let barrier = Barrier::new(OPENINGS);
    std::thread::scope(|scope| {
        let openings: Vec<_> = (0..OPENINGS)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    Project::open(&root).map(|(project, _)| project)
                })
            })
            .collect();
        for opening in openings {
            let project = opening.join().unwrap().unwrap();
            assert_eq!(project.unit_states().unwrap(), units);
            assert_eq!(project.history().unwrap(), history);
        }
    });
    drop(directory);
}

#[test]
fn an_abandoned_commit_writes_nothing() {
    let mut fixture = fixture();
    let page = fixture.page_id(0);
    let region = fixture.content.pages[1].regions[0].id();
    let state = budget(&fixture, UnitStatus::Current);
    let clean = fixture
        .project
        .assets()
        .publish(page, b"arte limpio")
        .unwrap();
    let before = fixture.project.load().unwrap();
    let history = fixture.project.history().unwrap();
    let base = fixture.project.revisions().unwrap().expect_all_pipeline();
    let error = fixture
        .project
        .commit(
            base.clone(),
            &command("pipeline.budget"),
            |writer| -> Result<(), StoreError> {
                writer.confirm_asset(&clean)?;
                writer.update_region(region, |region| {
                    let _ = region.translation_mut().propose(common::model(
                        EditorialText::new("Otra propuesta"),
                        0.9,
                        84,
                    ));
                    Ok(())
                })?;
                writer.put_unit_state(&state, &[], UnitResult::Digest(hash(85)))?;
                Err(StoreError::Abandoned)
            },
        )
        .unwrap_err();
    assert_eq!(error, StoreError::Abandoned);
    assert_eq!(error.origin(), ErrorOrigin::Abandoned);
    assert_eq!(fixture.project.load().unwrap(), before);
    assert_eq!(fixture.project.history().unwrap(), history);
    assert!(common::stage_units(&fixture.project).is_empty());
    // El recurso publicado queda como huérfano, sin referencia.
    let report = fixture
        .project
        .check_assets(musubi_store::CheckDepth::Quick)
        .unwrap();
    assert_eq!(report.orphans, [clean.key()]);

    // La misma condición sigue siendo válida: nada avanzó.
    fixture
        .project
        .commit(base, &command("pipeline.budget"), |writer| {
            writer.put_unit_state(&state, &[], UnitResult::None)
        })
        .unwrap();
}

#[test]
fn errors_tell_rejected_content_from_a_damaged_database() {
    let mut fixture = fixture();
    let page = fixture.page_id(0);
    let state = budget(&fixture, UnitStatus::Current);
    // Una salida sin confirmar es un fallo de lo que se propone.
    let unconfirmed = musubi_domain::AssetRef {
        page_id: page,
        role: AssetRole::CleanArt,
        fingerprint: hash(86),
    };
    let rejected = fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.budget"),
            |writer| writer.put_unit_state(&state, &[unconfirmed], UnitResult::None),
        )
        .unwrap_err();
    assert_eq!(rejected.origin(), ErrorOrigin::Content);

    // Un estado incoherente leído de la base es un fallo del almacén aunque
    // aparezca dentro de una confirmación.
    let region = fixture.content.pages[1].regions[0].id();
    let connection = Connection::open(fixture.root.join(PROJECT_DATABASE)).unwrap();
    let tamper = |from: &str, to: &str| {
        let changed = connection
            .execute(
                "UPDATE regions SET data = replace(data, ?1, ?2)
                 WHERE id = ?3 AND instr(data, ?1) > 0",
                [from, to, &region.to_string()],
            )
            .unwrap();
        assert_eq!(changed, 1, "{from}");
    };
    // Solo el editor puede fijar `Ignore`.
    tamper(r#""v":"BackgroundText""#, r#""v":"Ignore""#);
    let damaged = fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.ocr"),
            |writer| writer.update_region(region, |_| Ok(())),
        )
        .unwrap_err();
    assert_eq!(
        damaged,
        StoreError::CorruptState(StateError::EditorOnlyValue)
    );
    assert_eq!(damaged.origin(), ErrorOrigin::Store);
    tamper(r#""v":"Ignore""#, r#""v":"BackgroundText""#);

    // Una geometría que ya no cabe en la página.
    tamper("[50.0,50.0,300.0,80.0]", "[950.0,50.0,300.0,80.0]");
    let damaged = fixture.project.load().unwrap_err();
    assert!(
        matches!(damaged, StoreError::CorruptReference(_)),
        "{damaged:?}"
    );
    assert_eq!(damaged.origin(), ErrorOrigin::Store);
}
