//! Resultados propios de las unidades de trabajo, su migración desde la
//! versión anterior del esquema y las confirmaciones abandonadas (S1.4, §5).

mod common;

use std::num::NonZeroU32;
use std::sync::Barrier;

use common::{Fixture, asset_ref, command, fixture, hash};
use musubi_domain::{
    AssetRole, EditorialText, StageKind, StateError, UnitResult, UnitScope, UnitState, UnitStatus,
};
use musubi_store::{
    DatabaseKind, ErrorOrigin, PROJECT_DATABASE, Precondition, Project, StoreError,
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
    ] {
        let mut fixture = fixture();
        let state = budget(&fixture, UnitStatus::Current);
        assert!(put(&mut fixture, &state, result));
        let (_directory, _root, project, _report, _content) = fixture.reopen();
        let units = project.unit_states().unwrap();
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
    ] {
        let sql = format!("UPDATE work_units SET {assignment}");
        assert!(connection.execute(&sql, []).is_err(), "{assignment}");
    }
}

/// Devuelve la base a la versión 1 del esquema. Al abrirla, el almacén exige
/// que sus tablas coincidan exactamente con las de esa versión, así que la
/// prueba parte de una base v1 auténtica.
fn downgrade_to_v1(fixture: &Fixture) {
    let connection = Connection::open(fixture.root.join(PROJECT_DATABASE)).unwrap();
    connection
        .execute_batch(
            "ALTER TABLE work_units DROP COLUMN result_digest;
             ALTER TABLE work_units DROP COLUMN result_max_chars;
             ALTER TABLE work_units DROP COLUMN result_kind;
             PRAGMA user_version = 1;",
        )
        .unwrap();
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
    downgrade_to_v1(&fixture);

    let (_directory, root, mut project, report, content) = fixture.reopen();
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(project.load().unwrap(), (content, revisions));
    assert_eq!(project.history().unwrap(), history);
    // Las unidades previas conservan estado, clave, salidas y revisión, y
    // quedan sin resultado propio.
    assert_eq!(project.unit_states().unwrap(), units);
    assert!(units.iter().all(|unit| unit.result == UnitResult::None));
    assert_eq!(units.len(), 3);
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
    assert_eq!(version, 2);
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
    downgrade_to_v1(&fixture);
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
    assert!(fixture.project.unit_states().unwrap().is_empty());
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
