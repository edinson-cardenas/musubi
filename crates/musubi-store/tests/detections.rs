//! Recurso con las detecciones de una página (S3.2): su rol en la base y en el
//! historial, su conservación y la migración que lo admite.

mod common;

use std::path::Path;

use common::{Fixture, asset_path, asset_ref, command, fixture, hash, make_writable};
use musubi_domain::{
    AssetRef, AssetRole, EditorialText, StageKind, UnitResult, UnitScope, UnitState, UnitStatus,
};
use musubi_store::{
    AssetProblem, AssetProblemKind, CheckDepth, DatabaseKind, PROJECT_DATABASE, Precondition,
    Project, PublishedAsset, RevisionScope, StoreError,
};
use rusqlite::Connection;

const EVERY_ROLE: [AssetRole; 7] = [
    AssetRole::SourceImage,
    AssetRole::CleanArt,
    AssetRole::TextMask,
    AssetRole::BubbleMask,
    AssetRole::PatchMask,
    AssetRole::PatchPaint,
    AssetRole::Detections,
];

fn page_unit(fixture: &Fixture, stage: StageKind, status: UnitStatus) -> UnitState {
    UnitState {
        stage,
        scope: UnitScope::Page(fixture.page_id(0)),
        status,
        input_key: Some(hash(80)),
    }
}

/// Confirma la unidad `detect` de la primera página con `content` como sus
/// detecciones.
fn detect(fixture: &mut Fixture, content: &[u8]) -> PublishedAsset {
    let page = fixture.page_id(0);
    let unit = page_unit(fixture, StageKind::Detect, UnitStatus::Current);
    let project = &mut fixture.project;
    let asset = project.assets().publish(page, content).unwrap();
    project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.detect"),
            |writer| {
                writer.confirm_asset(&asset)?;
                let output = asset_ref(&asset, AssetRole::Detections);
                writer.put_unit_state(&unit, &[output], UnitResult::None)
            },
        )
        .unwrap();
    asset
}

fn outputs(project: &Project, stage: StageKind) -> Vec<AssetRef> {
    let units = common::stage_units(project);
    let unit = units.into_iter().find(|unit| unit.state.stage == stage);
    unit.unwrap().outputs
}

#[test]
fn every_role_survives_reopening_as_a_unit_output() {
    let mut fixture = fixture();
    let unit = page_unit(&fixture, StageKind::Clean, UnitStatus::Current);
    let asset = fixture.asset("source-1");
    let every = EVERY_ROLE.map(|role| asset_ref(&asset, role));
    fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.clean"),
            |writer| writer.put_unit_state(&unit, &every, UnitResult::None),
        )
        .unwrap();
    let (_directory, root, project, _, _) = fixture.reopen();
    assert_eq!(outputs(&project, StageKind::Clean), every);

    let raw = Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    let stored: String = raw
        .query_row(
            "SELECT role FROM work_unit_outputs WHERE stage = 'clean' AND position = 6",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, "detections");
}

#[test]
fn an_editorial_command_keeps_the_detections_in_the_history() {
    let mut fixture = fixture();
    let detections = asset_ref(&detect(&mut fixture, b"[]"), AssetRole::Detections);
    let page = fixture.page_id(0);
    let region = fixture.content.pages[0].regions[0].id();
    let stale = page_unit(&fixture, StageKind::Detect, UnitStatus::Stale);
    let base = |project: &Project| {
        let revisions = project.revisions().unwrap();
        revisions.expect([RevisionScope::Page(page)]).unwrap()
    };
    let edited = fixture
        .project
        .edit(
            base(&fixture.project),
            &command("region.translate"),
            |writer| {
                writer.update_region(region, |region| {
                    region
                        .translation_mut()
                        .set_by_human(EditorialText::new("otra"), None);
                    Ok(())
                })?;
                writer.put_unit_state(&stale, &[], UnitResult::None)
            },
        )
        .unwrap();
    assert!(outputs(&fixture.project, StageKind::Detect).is_empty());
    let history = fixture.project.history().unwrap();
    let change = &history.last().unwrap().units[0];
    assert_eq!(change.before.as_ref().unwrap().outputs, [detections]);

    let undo = command("history.undo");
    fixture
        .project
        .undo(base(&fixture.project), &undo, edited.version, |_| Ok(()))
        .unwrap();
    assert_eq!(outputs(&fixture.project, StageKind::Detect), [detections]);
}

/// Mientras no exista la compactación, un derivado sustituido se conserva
/// porque sigue registrado, pero ya no cuenta como en uso.
#[test]
fn detections_are_retained_like_any_other_derivative() {
    let mut fixture = fixture();
    let first = detect(&mut fixture, b"[\"primera\"]");
    let second = detect(&mut fixture, b"[\"segunda\"]");
    let unconfirmed = fixture
        .project
        .assets()
        .publish(fixture.page_id(0), b"[\"sin confirmar\"]")
        .unwrap();
    let cleanup = fixture.project.remove_orphans().unwrap();
    assert_eq!(cleanup.removed, [unconfirmed.key()]);
    let report = fixture.project.check_assets(CheckDepth::Full).unwrap();
    assert!(report.is_clean(), "{report:?}");

    for asset in [&first, &second] {
        let path = asset_path(&fixture.root, asset);
        make_writable(&path);
        std::fs::remove_file(path).unwrap();
    }
    let mut expected = [(first, false), (second, true)].map(|(asset, in_use)| AssetProblem {
        asset: asset.key(),
        kind: AssetProblemKind::Missing,
        in_use,
    });
    expected.sort_by_key(|problem| problem.asset);
    let report = fixture.project.check_assets(CheckDepth::Quick).unwrap();
    assert_eq!(report.problems, expected);
}

// ---------------------------------------------------------------------------
// Migración desde la versión 5

/// Tipo, nombre, tabla y SQL de cada objeto del esquema. Sin el SQL de
/// `work_unit_outputs`, `work_units` y `regions`, lo único que cambian las
/// versiones 6, 7 y 8.
fn objects(root: &Path) -> Vec<(String, String, String, Option<String>)> {
    let raw = Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    raw.prepare(
        "SELECT type, name, tbl_name,
                CASE WHEN type = 'table' AND name IN ('work_unit_outputs', 'work_units', 'regions')
                     THEN NULL ELSE sql END
         FROM sqlite_schema ORDER BY type, name",
    )
    .unwrap()
    .query_map([], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
    })
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

/// Claves foráneas de `work_unit_outputs`: tabla, columnas y borrado.
fn foreign_keys(root: &Path) -> Vec<String> {
    let raw = Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    raw.prepare(
        "SELECT concat_ws(' ', id, seq, \"table\", \"from\", \"to\", on_update, on_delete)
         FROM pragma_foreign_key_list('work_unit_outputs')",
    )
    .unwrap()
    .query_map([], |row| row.get(0))
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

#[test]
fn a_version_5_project_keeps_every_row_and_guarantee() {
    let mut fixture = fixture();
    // Unidades con varias salidas, y una de ellas en el historial.
    let outputs_1 = ["text-mask-1", "bubble-mask-1", "source-1"].map(|name| {
        let asset = fixture.asset(name);
        asset_ref(&asset, AssetRole::CleanArt)
    });
    let clean = page_unit(&fixture, StageKind::Clean, UnitStatus::Current);
    let stale = UnitState {
        status: UnitStatus::Stale,
        ..clean.clone()
    };
    let detected = page_unit(&fixture, StageKind::Detect, UnitStatus::Failed);
    fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.clean"),
            |writer| {
                writer.put_unit_state(&detected, &outputs_1[..1], UnitResult::None)?;
                writer.put_unit_state(&clean, &outputs_1, UnitResult::Digest(hash(5)))
            },
        )
        .unwrap();
    let region = fixture.content.pages[0].regions[0].id();
    let base = fixture.project.revisions().unwrap().expect_all();
    fixture
        .project
        .edit(base, &command("region.translate"), |writer| {
            writer.update_region(region, |region| {
                region
                    .translation_mut()
                    .set_by_human(EditorialText::new("otra"), None);
                Ok(())
            })?;
            writer.put_unit_state(&stale, &outputs_1, UnitResult::Digest(hash(5)))
        })
        .unwrap();
    let content = fixture.project.load().unwrap();
    let units = fixture.project.unit_states().unwrap();
    let history = fixture.project.history().unwrap();

    common::downgrade(&fixture.root, 5);
    assert_eq!(common::schema_version(&fixture.root), 5);
    let rows = common::rows(&fixture.root, &[]);
    // Las cuatro de las etapas y la de importación de cada página.
    assert_eq!(rows["work_unit_outputs"].len(), 6);
    assert_eq!(rows["unit_events"].len(), 1);
    let (before, keys) = (objects(&fixture.root), foreign_keys(&fixture.root));
    assert_eq!(keys.len(), 4);
    let reject = |raw: &Connection, sql: &str| {
        assert!(raw.execute_batch(sql).is_err(), "{sql}");
    };
    let raw = Connection::open(fixture.root.join(PROJECT_DATABASE)).unwrap();
    let use_role =
        |role: &str| format!("UPDATE work_unit_outputs SET role = '{role}' WHERE stage = 'detect'");
    reject(&raw, &use_role("detections"));
    drop(raw);

    let (_directory, root, project, report, _) = fixture.reopen();
    assert_eq!(
        common::schema_version(&root),
        DatabaseKind::Project.schema_version()
    );
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(common::rows(&root, common::ADDED_COLUMNS), rows);
    assert_eq!((objects(&root), foreign_keys(&root)), (before, keys));
    assert_eq!(project.load().unwrap(), content);
    assert_eq!(project.unit_states().unwrap(), units);
    assert_eq!(project.history().unwrap(), history);
    drop(project);

    // Las restricciones siguen en vigor y el rol nuevo es el único añadido.
    let raw = Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    raw.execute_batch("PRAGMA foreign_keys = ON").unwrap();
    raw.execute_batch(&use_role("detections")).unwrap();
    for sql in [
        use_role("otro").as_str(),
        "UPDATE work_unit_outputs SET fingerprint = zeroblob(32) WHERE stage = 'detect'",
        "UPDATE work_unit_outputs SET scope = 'page:x' WHERE stage = 'detect'",
        "UPDATE work_unit_outputs SET role = 'detections' WHERE stage = 'ingest'",
        "DELETE FROM work_unit_outputs WHERE stage = 'ingest'",
        "INSERT INTO work_unit_outputs SELECT stage, scope, 1, page_id, fingerprint, role
         FROM work_unit_outputs WHERE stage = 'ingest'",
    ] {
        reject(&raw, sql);
    }
    raw.execute_batch("DELETE FROM work_units WHERE stage = 'clean'")
        .unwrap();
    let left: i64 = raw
        .query_row("SELECT count(*) FROM work_unit_outputs", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(left, 3);
    drop(raw);
    let (project, _) = Project::open(&root).unwrap();
    let detected = outputs(&project, StageKind::Detect);
    assert_eq!(detected[0].role, AssetRole::Detections);
}

/// Una base alterada fuera de Musubi: una salida usa un recurso sin registrar.
#[test]
fn a_failed_migration_from_version_5_changes_nothing() {
    let mut fixture = fixture();
    let page = fixture.page_id(0);
    detect(&mut fixture, b"[]");
    let root = fixture.root.clone();
    drop(fixture.project);
    let raw = Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    raw.execute_batch(&format!(
        "PRAGMA foreign_keys = OFF;
         UPDATE work_unit_outputs SET role = 'text_mask', fingerprint = zeroblob(32)
         WHERE stage = 'detect' AND page_id = '{page}'"
    ))
    .unwrap();
    drop(raw);
    common::downgrade(&root, 5);
    let (rows, objects_before) = (common::rows(&root, &[]), objects(&root));

    assert_eq!(Project::open(&root).unwrap_err(), StoreError::Migration);
    assert_eq!(common::schema_version(&root), 5);
    assert_eq!(common::rows(&root, &[]), rows);
    assert_eq!(objects(&root), objects_before);
}
