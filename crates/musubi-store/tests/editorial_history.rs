//! Historial editorial: deshacer y rehacer por campos, resolución de
//! conflictos y efectos derivados (S1.5, §4.4 y §6.2).

mod common;

use std::num::NonZeroU32;

use common::{Fixture, asset_ref, command, fixture, hash, model, proptest_config, rect};
use musubi_domain::{
    AssetRole, AutomaticProvenance, ChapterContent, CleanPatch, ConflictResolution, CulturalNote,
    EditError, EditorialField, EditorialText, ElementRef, Issue, NoteAnchor, NoteBandPosition,
    NoteDisposition, NoteId, PageId, Panel, PanelChanges, PanelDetection, PanelId, PatchId,
    Proposal, Rect, RegionChanges, RegionDetection, RegionGeometry, RegionId, RegionKind, Register,
    ReviewError, ReviewStatus, SequentialIdGenerator, StageKind, TextRegion, Tracked, UnitResult,
    UnitScope, UnitState, UnitStatus,
};
use musubi_store::{
    AssetProblem, AssetProblemKind, ChapterWriter, CheckDepth, Committed, ConstraintKind,
    DatabaseKind, EditorialAction, EditorialHistory, ErrorOrigin, LostDetections, NextEdits,
    PROJECT_DATABASE, PageConflicts, Precondition, Project, ProjectRevision, RevisionScope,
    StoreError, StoredUnit,
};
use proptest::prelude::*;
use proptest::test_runner::Config as ProptestConfig;

type Commit<T> = Result<Committed<ProjectRevision, T>, StoreError>;
type BoxedWrite<'a> = Box<dyn FnMut(&mut ChapterWriter<'_>) -> Result<(), StoreError> + 'a>;
type Closure<'a, T> = &'a mut dyn FnMut(&mut ChapterWriter<'_>) -> Result<T, StoreError>;

fn text(value: &str) -> EditorialText {
    EditorialText::new(value)
}

fn llm(value: &str) -> Proposal<EditorialText> {
    Proposal::new(text(value), AutomaticProvenance::Llm).with_input_hash(hash(200))
}

fn try_edit<T>(
    project: &mut Project,
    apply: impl FnOnce(&mut ChapterWriter<'_>) -> Result<T, StoreError>,
) -> Commit<T> {
    let expected = project.revisions().unwrap().expect_all();
    project.edit(expected, &command("editor.edit"), apply)
}

fn edit<T>(
    project: &mut Project,
    apply: impl FnOnce(&mut ChapterWriter<'_>) -> Result<T, StoreError>,
) -> Committed<ProjectRevision, T> {
    let committed = try_edit(project, apply).unwrap();
    assert!(committed.changed);
    committed
}

/// Edición humana que no entra en la pila.
fn outside(
    project: &mut Project,
    apply: impl FnOnce(&mut ChapterWriter<'_>) -> Result<(), StoreError>,
) {
    let expected = project.revisions().unwrap().expect_all();
    project
        .commit(expected, &command("editor.outside"), apply)
        .unwrap();
}

fn pipeline<T>(
    project: &mut Project,
    apply: impl FnOnce(&mut ChapterWriter<'_>) -> Result<T, StoreError>,
) -> T {
    project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.stage"),
            apply,
        )
        .unwrap()
        .value
}

fn history(project: &Project) -> EditorialHistory {
    project.editorial_history(usize::MAX).unwrap().0
}

/// Deshace la siguiente edición declarando solo los alcances que indica el
/// historial.
fn undo_with<T>(project: &mut Project, derive: Closure<'_, T>) -> Commit<T> {
    let (history, revisions) = project.editorial_history(usize::MAX).unwrap();
    let next = history.next_undo().unwrap().clone();
    let expected = revisions.expect(next.scopes).unwrap();
    project.undo(expected, &command("editor.undo"), next.revision, derive)
}

fn redo_with<T>(project: &mut Project, derive: Closure<'_, T>) -> Commit<T> {
    let (history, revisions) = project.editorial_history(usize::MAX).unwrap();
    let next = history.next_redo().unwrap().clone();
    let expected = revisions.expect(next.scopes).unwrap();
    project.redo(expected, &command("editor.redo"), next.revision, derive)
}

fn undo(project: &mut Project) -> Commit<()> {
    undo_with(project, &mut |_| Ok(()))
}

fn redo(project: &mut Project) -> Commit<()> {
    redo_with(project, &mut |_| Ok(()))
}

/// Contenido, conflictos, viñetas descartadas y unidades: todo lo que un
/// comando editorial puede cambiar.
type State = (
    ChapterContent,
    Vec<PageConflicts>,
    Vec<(Vec<TextRegion>, Vec<Panel>)>,
    Vec<StoredUnit>,
);

///
/// Comprueba siempre que la incidencia `RegionConflict` coincide con los
/// conflictos registrados.
fn state(project: &Project) -> State {
    let (content, _) = project.load().unwrap();
    let conflicts: Vec<PageConflicts> = content
        .pages
        .iter()
        .map(|page| project.conflicts(page.page.id()).unwrap().0)
        .collect();
    for (page, conflicts) in content.pages.iter().zip(&conflicts) {
        for region in &page.regions {
            assert_eq!(
                region.issues().contains(&Issue::RegionConflict),
                conflicts
                    .regions
                    .iter()
                    .any(|conflict| conflict.existing.contains(&region.id()))
            );
        }
    }
    let dismissed = content
        .pages
        .iter()
        .map(|page| {
            let page = page.page.id();
            let mut regions = project.dismissed_regions(page).unwrap().0;
            let mut panels = project.dismissed_panels(page).unwrap().0;
            // Su ordinal no significa nada: se vuelve a derivar al restaurarlos (§4.3).
            regions
                .iter_mut()
                .for_each(|region| region.set_reading_order(0));
            panels
                .iter_mut()
                .for_each(|panel| panel.set_reading_order(0));
            (regions, panels)
        })
        .collect();
    (content, conflicts, dismissed, units(project))
}

/// Comprueba que `action` falla con `error` sin dejar ningún cambio.
fn assert_rejected<T: std::fmt::Debug>(
    project: &mut Project,
    error: StoreError,
    action: impl FnOnce(&mut Project) -> Commit<T>,
) {
    let before = (
        state(project),
        history(project),
        project.revisions().unwrap(),
    );
    assert_eq!(action(project).unwrap_err(), error);
    let after = (
        state(project),
        history(project),
        project.revisions().unwrap(),
    );
    assert_eq!(before, after);
}

/// Proyecto con los ordinales ya derivados, como los deja una edición.
fn ordered_fixture() -> Fixture {
    let mut fixture = fixture();
    let pages = [fixture.page_id(0), fixture.page_id(1)];
    outside(&mut fixture.project, |writer| {
        pages.iter().try_for_each(|page| writer.renumber(*page))
    });
    fixture.content = fixture.project.load().unwrap().0;
    fixture
}

/// Como [`ordered_fixture`], con la región de la segunda página despejada de su
/// viñeta por el editor: las viñetas que se detecten no la cambian.
fn detached_fixture() -> Fixture {
    let mut fixture = ordered_fixture();
    let region = fixture.content.pages[1].regions[0].id();
    outside(&mut fixture.project, |writer| {
        writer.update_region(region, |region| {
            region.panel_id_mut().clear_by_human(None);
            Ok(())
        })
    });
    fixture.content = fixture.project.load().unwrap().0;
    fixture
}

fn region(project: &Project, id: RegionId) -> Option<TextRegion> {
    let (content, _) = project.load().unwrap();
    content
        .pages
        .into_iter()
        .flat_map(|page| page.regions)
        .find(|region| region.id() == id)
}

fn set_translation(
    id: RegionId,
    value: &str,
) -> impl Fn(&mut ChapterWriter<'_>) -> Result<(), StoreError> {
    move |writer| {
        writer.update_region(id, |region| {
            region
                .translation_mut()
                .set_by_human(text(value), Some(hash(210)));
            Ok(())
        })
    }
}

fn human_region(fixture: &mut Fixture, page: PageId, y: f32) -> TextRegion {
    TextRegion::new(
        RegionId::generate(&mut fixture.ids),
        page,
        Tracked::human(
            RegionGeometry::from_bbox(rect(400.0, y, 80.0, 40.0)),
            Some(hash(211)),
        ),
        Tracked::human(RegionKind::NarrationBox, None),
        0,
    )
    .unwrap()
}

fn detection(x: f32, y: f32, width: f32, height: f32) -> RegionDetection {
    RegionDetection {
        geometry: model(
            RegionGeometry::from_bbox(rect(x, y, width, height)),
            0.9,
            212,
        ),
        kind: model(RegionKind::DialogueBubble, 0.9, 213),
    }
}

// ---------------------------------------------------------------------------
// Migración

#[test]
fn projects_of_previous_schemas_start_with_an_empty_stack_and_keep_everything() {
    for version in [1, 2] {
        let mut fixture = ordered_fixture();
        let id = fixture.content.pages[0].regions[0].id();
        // Edición anterior a la pila: sigue en el historial y no se deshace.
        outside(&mut fixture.project, set_translation(id, "previa"));
        let records = fixture.project.history().unwrap();
        let before = state(&fixture.project);
        let revisions = fixture.project.revisions().unwrap();
        common::downgrade(&fixture.root, version);

        let (_directory, root, mut project, report, _) = fixture.reopen();
        assert!(report.is_clean());
        assert_eq!(state(&project), before);
        assert_eq!(project.revisions().unwrap(), revisions);
        assert_eq!(project.history().unwrap(), records);
        assert!(records.iter().all(|record| record.action.is_none()));
        assert_eq!(history(&project), EditorialHistory::default());
        let stored: i64 = rusqlite::Connection::open(root.join(PROJECT_DATABASE))
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(stored, DatabaseKind::Project.schema_version());

        edit(&mut project, set_translation(id, "nueva"));
        undo(&mut project).unwrap();
        assert_eq!(state(&project), before);
    }
}

#[test]
fn the_history_tables_are_append_only() {
    let mut fixture = ordered_fixture();
    let unit = translated(&mut fixture);
    let id = split_region(&mut fixture, 0);
    let Fixture { project, ids, .. } = &mut fixture;
    edit(project, |writer| {
        set_status(&unit, UnitStatus::Stale)(writer);
        writer.resolve_region_conflict(id, ConflictResolution::KeepExisting, ids)
    });
    let connection = rusqlite::Connection::open(fixture.root.join(PROJECT_DATABASE)).unwrap();
    // Los disparadores actúan por fila: cada tabla debe tener alguna. El
    // cambio no altera ningún valor, así que solo puede fallar por ellos.
    for (table, column) in [
        ("editorial_actions", "action"),
        ("conflict_events", "after"),
        ("unit_events", "after"),
        ("unit_event_assets", "fingerprint"),
    ] {
        let rows: i64 = connection
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(rows > 0, "{table}");
        for sql in [
            format!("UPDATE {table} SET {column} = {column}"),
            format!("DELETE FROM {table}"),
        ] {
            assert_eq!(
                StoreError::from(connection.execute(&sql, []).unwrap_err()),
                StoreError::Constraint {
                    constraint: ConstraintKind::Immutable
                },
                "{sql}"
            );
        }
    }
    for sql in [
        "INSERT INTO editorial_actions VALUES (1, 'edit', 1)",
        "INSERT INTO editorial_actions VALUES (1, 'undo', NULL)",
        "INSERT INTO editorial_actions VALUES (1, 'other', NULL)",
    ] {
        assert!(connection.execute(sql, []).is_err(), "{sql}");
    }
}

// ---------------------------------------------------------------------------
// Pila

#[test]
fn the_stack_survives_reopening_and_a_new_edit_empties_the_redo_list() {
    let mut fixture = ordered_fixture();
    let id = fixture.content.pages[0].regions[0].id();
    let page = fixture.page_id(0);
    let initial = state(&fixture.project);
    let first = edit(&mut fixture.project, set_translation(id, "uno")).version;
    let after_first = state(&fixture.project);
    let second = edit(&mut fixture.project, set_translation(id, "dos")).version;
    let after_second = state(&fixture.project);

    let (_directory, root, project, ..) = fixture.reopen();
    let reopen = |project: Project| {
        drop(project);
        Project::open(&root).unwrap().0
    };
    let targets = |entries: &[musubi_store::HistoryEntry]| {
        entries
            .iter()
            .map(|entry| entry.revision)
            .collect::<Vec<_>>()
    };
    let mut project = project;
    let stack = history(&project);
    assert_eq!(targets(&stack.undo), [first, second]);
    let next = stack.next_undo().unwrap();
    assert_eq!(next.command.as_str(), "editor.edit");
    assert_eq!(next.scopes, [RevisionScope::Page(page)].into());

    undo(&mut project).unwrap();
    assert_eq!(state(&project), after_first);
    project = reopen(project);
    undo(&mut project).unwrap();
    assert_eq!(state(&project), initial);
    project = reopen(project);
    let stack = history(&project);
    assert!(stack.undo.is_empty());
    assert_eq!(targets(&stack.redo), [second, first]);

    redo(&mut project).unwrap();
    project = reopen(project);
    redo(&mut project).unwrap();
    assert_eq!(state(&project), after_second);
    undo(&mut project).unwrap();

    let third = edit(&mut project, set_translation(id, "tres")).version;
    project = reopen(project);
    let stack = history(&project);
    assert_eq!(targets(&stack.undo), [first, third]);
    assert!(stack.redo.is_empty());
    let actions: Vec<_> = project
        .history()
        .unwrap()
        .iter()
        .filter_map(|record| record.action)
        .collect();
    assert_eq!(
        actions,
        [
            EditorialAction::Edit,
            EditorialAction::Edit,
            EditorialAction::Undo { target: second },
            EditorialAction::Undo { target: first },
            EditorialAction::Redo { target: first },
            EditorialAction::Redo { target: second },
            EditorialAction::Undo { target: second },
            EditorialAction::Edit,
        ]
    );
}

#[test]
fn only_editorial_changes_enter_the_stack() {
    let mut fixture = fixture();
    let id = fixture.content.pages[0].regions[0].id();
    let budget = |status| UnitState {
        stage: StageKind::Budget,
        scope: UnitScope::Region(id),
        status,
        input_key: None,
    };
    // Sin cambios no hay revisión ni registro.
    let revision = fixture.project.revision().unwrap();
    let nothing = try_edit(&mut fixture.project, |writer| {
        writer.update_region(id, |_| Ok(()))
    })
    .unwrap();
    assert!(!nothing.changed);
    assert_eq!(fixture.project.revision().unwrap(), revision);
    // Unidades y efectos derivados se confirman, pero no son una edición.
    edit(&mut fixture.project, |writer| {
        writer.put_unit_state(&budget(UnitStatus::Pending), &[], UnitResult::None)?;
        writer.derive_region(id, |region| {
            region.withdraw_review();
            Ok(())
        })
    });
    pipeline(&mut fixture.project, |writer| {
        writer.put_unit_state(&budget(UnitStatus::Current), &[], UnitResult::None)?;
        writer.update_region(id, |region| {
            let _ = region.source_text_mut().propose(llm("ocr"));
            Ok(())
        })
    });
    assert_eq!(history(&fixture.project), EditorialHistory::default());
}

#[test]
fn a_target_that_is_not_the_next_one_is_a_conflict_without_effects() {
    let mut fixture = fixture();
    let id = fixture.content.pages[0].regions[0].id();
    let first = edit(&mut fixture.project, set_translation(id, "uno")).version;
    let (_, seen) = fixture.project.editorial_history(usize::MAX).unwrap();
    // Otra apertura edita antes de que el editor deshaga.
    let (mut other, _) = Project::open(&fixture.root).unwrap();
    let second = edit(&mut other, set_translation(id, "dos")).version;

    let project = &mut fixture.project;
    let conflict =
        |target: ProjectRevision, next: Option<ProjectRevision>| StoreError::HistoryConflict {
            target: target.get(),
            next: next.map(ProjectRevision::get),
        };
    for (target, next) in [
        (first, Some(second)),
        (ProjectRevision::FIRST, Some(second)),
    ] {
        assert_rejected(project, conflict(target, next), |project| {
            let expected = project.revisions().unwrap().expect_all();
            project.undo(expected, &command("editor.undo"), target, |_| Ok(()))
        });
    }
    assert_rejected(project, conflict(first, None), |project| {
        let expected = project.revisions().unwrap().expect_all();
        project.redo(expected, &command("editor.redo"), first, |_| Ok(()))
    });
    // Las revisiones que vio el editor ya no son las vigentes.
    let page = RevisionScope::Page(fixture.content.pages[0].page.id());
    assert_rejected(
        project,
        StoreError::ScopeConflict {
            scope: page,
            expected: first.get(),
            current: second.get(),
        },
        |project| {
            let expected = seen.expect([page]).unwrap();
            project.undo(expected, &command("editor.undo"), second, |_| Ok(()))
        },
    );
    // Sin declarar el alcance, o en modo pipeline, tampoco.
    assert_rejected(project, StoreError::UnguardedWrite, |project| {
        let none = Precondition::expected([]);
        project.undo(none, &command("editor.undo"), second, |_| Ok(()))
    });
    for precondition in [
        Precondition::CheckedByCaller,
        project.revisions().unwrap().expect_all_pipeline(),
    ] {
        assert_rejected(project, StoreError::UnguardedWrite, |project| {
            project.undo(
                precondition.clone(),
                &command("editor.undo"),
                second,
                |_| Ok(()),
            )
        });
        assert_rejected(project, StoreError::UnguardedWrite, |project| {
            project.edit(
                precondition,
                &command("editor.edit"),
                set_translation(id, "x"),
            )
        });
    }
}

#[test]
fn a_failure_halfway_leaves_neither_change_nor_record() {
    let mut fixture = fixture();
    let id = fixture.content.pages[0].regions[0].id();
    let project = &mut fixture.project;
    edit(project, set_translation(id, "uno"));
    assert_rejected(project, StoreError::Abandoned, |project| {
        try_edit(project, |writer| {
            set_translation(id, "dos")(writer)?;
            Err::<(), _>(StoreError::Abandoned)
        })
    });
    assert_rejected(project, EditError::NothingToConfirm.into(), |project| {
        try_edit(project, |writer| {
            set_translation(id, "dos")(writer)?;
            writer.update_region(id, |region| {
                let _ = region.background_mut().reenable_proposals();
                Ok(region.background_mut().confirm_by_human(None)?)
            })
        })
    });
    assert_rejected(project, StoreError::Abandoned, |project| {
        undo_with(project, &mut |writer| {
            // La restauración ya es visible aquí.
            assert!(!writer.changes()?.is_empty());
            Err::<(), _>(StoreError::Abandoned)
        })
    });
}

#[test]
fn an_edit_rejects_what_could_not_be_undone() {
    let mut fixture = fixture();
    let page = fixture.page_id(0);
    let content = fixture.content.clone();
    let mut chapter = content.chapter.clone();
    chapter.style.target = None;
    let series = fixture.series.clone();
    let mut moved = content.pages[0].page.clone().into_parts();
    moved.number = NonZeroU32::new(9).unwrap();
    let moved = musubi_domain::Page::from_persisted(moved);
    let mut note = content.notes[1].clone().into_parts();
    note.origin_region_id = content.pages[0].regions[0].id();
    let note = CulturalNote::from_persisted(note).unwrap();
    let mut ids = fixture.ids.clone();
    let writes: Vec<(&str, BoxedWrite<'_>)> = vec![
        ("capítulo", Box::new(move |w| w.put_chapter(&chapter))),
        ("serie", Box::new(move |w| w.adopt_series(&series))),
        ("metadatos", Box::new(move |w| w.put_page(&moved))),
        ("origen", Box::new(move |w| w.put_note(&note))),
        (
            "región",
            Box::new(|w| w.remove_region(content.pages[1].regions[0].id())),
        ),
        (
            "viñeta",
            Box::new(|w| w.remove_panel(content.pages[0].panels[1].id())),
        ),
        ("nota", Box::new(|w| w.remove_note(content.notes[0].id()))),
        (
            "parche",
            Box::new(|w| w.remove_patch(content.patches[0].id)),
        ),
        (
            "reconciliación",
            Box::new(move |w| w.reconcile_regions(page, Vec::new(), &mut ids).map(drop)),
        ),
    ];
    for (name, mut write) in writes {
        // Aunque el cierre ignore el error, no queda nada escrito.
        let committed = try_edit(&mut fixture.project, |writer| {
            assert_eq!(write(writer), Err(StoreError::NotUndoable), "{name}");
            Ok(())
        })
        .unwrap();
        assert!(!committed.changed, "{name}");
    }
}

// ---------------------------------------------------------------------------
// Campos

#[test]
fn undo_keeps_later_changes_to_other_fields() {
    let mut fixture = ordered_fixture();
    let id = fixture.content.pages[0].regions[0].id();
    let project = &mut fixture.project;
    let original = region(project, id).unwrap();
    edit(project, set_translation(id, "comando"));
    // Después, el editor cambia otro campo fuera de la pila y el pipeline
    // propone un tercero.
    outside(project, |writer| {
        writer.update_region(id, |region| {
            region
                .source_text_mut()
                .set_by_human(text("posterior"), None);
            Ok(())
        })
    });
    pipeline(project, |writer| {
        writer.update_region(id, |region| {
            let outcome = region
                .register_mut()
                .propose(Proposal::new(Register::Vosotros, AutomaticProvenance::Llm));
            assert!(outcome.is_applied());
            Ok(())
        })
    });
    let later = region(project, id).unwrap();

    undo(project).unwrap();
    let undone = region(project, id).unwrap();
    assert_eq!(undone.translation(), original.translation());
    assert_eq!(undone.source_text(), later.source_text());
    assert_eq!(undone.register(), later.register());
    redo(project).unwrap();
    assert_eq!(region(project, id).unwrap(), later);
}

#[test]
fn two_commands_on_fields_of_the_same_region_are_undone_separately() {
    let mut fixture = ordered_fixture();
    let id = fixture.content.pages[0].regions[0].id();
    let project = &mut fixture.project;
    let original = region(project, id).unwrap();
    edit(project, set_translation(id, "uno"));
    edit(project, |writer| {
        writer.update_region(id, |region| {
            region.speaker_mut().clear_by_human(None);
            Ok(())
        })
    });
    undo(project).unwrap();
    let current = region(project, id).unwrap();
    assert_eq!(current.speaker(), original.speaker());
    assert_eq!(current.translation().value(), Some(&text("uno")));
    undo(project).unwrap();
    assert_eq!(region(project, id).unwrap(), original);
}

#[test]
fn undo_replaces_a_later_automatic_value_with_the_whole_previous_field() {
    let mut fixture = ordered_fixture();
    let id = fixture.content.pages[0].regions[0].id();
    let project = &mut fixture.project;
    let original = region(project, id).unwrap();
    assert!(original.translation().is_human_decision());
    // Reactivar libera el valor humano y el pipeline lo reemplaza.
    edit(project, |writer| {
        writer.update_region(id, |region| {
            let _ = region.translation_mut().reenable_proposals();
            Ok(())
        })
    });
    pipeline(project, |writer| {
        writer.update_region(id, |region| {
            assert!(region.translation_mut().propose(llm("nueva")).is_applied());
            Ok(())
        })
    });
    undo(project).unwrap();
    // Vuelven valor, procedencia, protección y huella de entradas.
    assert_eq!(region(project, id).unwrap(), original);
    // Al rehacer, el valor humano queda otra vez liberado.
    redo(project).unwrap();
    let released = region(project, id).unwrap();
    assert!(released.translation().tracked().unwrap().is_released());
}

#[test]
fn a_later_human_decision_on_the_same_field_is_a_conflict() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(0);
    let id = fixture.content.pages[0].regions[0].id();
    let note = fixture.content.notes[0].id();
    let panel = fixture.content.pages[0].panels[0].id();
    let (mut other, _) = Project::open(&fixture.root).unwrap();
    let conflict = |element, field| StoreError::LaterChange { element, field };
    let project = &mut fixture.project;

    // El comando cambia varias entidades: si una está en conflicto no se
    // restaura ninguna.
    edit(project, |writer| {
        set_translation(id, "comando")(writer)?;
        writer.update_note(note, |note| {
            note.term_mut().set_by_human(text("comando"), None);
            Ok(())
        })?;
        writer.update_panel(panel, |panel| {
            panel.geometry_mut().confirm_by_human(Some(hash(214)));
            Ok(())
        })?;
        writer.update_page(page, |page| {
            page.note_band_mut()
                .set_by_human(NoteBandPosition::Bottom, None);
            Ok(())
        })
    });
    outside(&mut other, set_translation(id, "otra apertura"));
    let error = conflict(ElementRef::Region(id), EditorialField::Translation);
    assert_eq!(error.origin(), ErrorOrigin::Conflict);
    for shown in [error.to_string(), format!("{error:?}")] {
        assert!(!shown.contains("apertura") && !shown.contains("comando:"));
    }
    assert_rejected(project, error, undo);

    // Un descarte y un valor liberado también son del editor.
    outside(&mut other, |writer| {
        writer.update_region(id, |region| {
            region.translation_mut().clear_by_human(None);
            Ok(())
        })
    });
    assert_rejected(
        project,
        conflict(ElementRef::Region(id), EditorialField::Translation),
        undo,
    );
    outside(&mut other, |writer| {
        set_translation(id, "comando")(writer)?;
        writer.update_note(note, |note| {
            note.term_mut().set_by_human(text("posterior"), None);
            let _ = note.term_mut().reenable_proposals();
            Ok(())
        })
    });
    assert_rejected(
        project,
        conflict(ElementRef::Note(note), EditorialField::Term),
        undo,
    );
    // Cuando el campo vuelve al valor del comando se puede deshacer.
    outside(&mut other, |writer| {
        writer.update_note(note, |note| {
            note.term_mut().set_by_human(text("comando"), None);
            Ok(())
        })
    });
    undo(project).unwrap();
    assert_eq!(state(project).0, fixture.content);
}

#[test]
fn manual_sequences_are_fields_and_ordinals_are_derived_again() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(0);
    let regions = fixture.content.pages[0].page.region_sequence().to_vec();
    let mut reversed = regions.clone();
    reversed.reverse();
    let set = |sequence: Vec<RegionId>| {
        move |writer: &mut ChapterWriter<'_>| {
            writer.update_page(page, |page| {
                page.set_region_sequence_by_human(sequence);
                Ok(())
            })?;
            writer.renumber(page)
        }
    };
    let initial = state(&fixture.project);
    let project = &mut fixture.project;
    edit(project, set(reversed.clone()));
    let ordinals = |project: &Project| {
        let content = project.page(page).unwrap().0;
        let mut regions = content.regions;
        regions.sort_by_key(TextRegion::reading_order);
        regions.iter().map(TextRegion::id).collect::<Vec<_>>()
    };
    assert_eq!(ordinals(project), reversed);
    undo(project).unwrap();
    assert_eq!(state(project), initial);
    assert_eq!(ordinals(project), regions);
    redo(project).unwrap();
    assert_eq!(ordinals(project), reversed);
    // Vaciarla después es otra decisión del editor.
    outside(project, set(Vec::new()));
    assert_rejected(
        project,
        StoreError::LaterChange {
            element: ElementRef::Page(page),
            field: EditorialField::RegionSequence,
        },
        undo,
    );
}

#[test]
fn a_note_that_moves_between_pages_needs_the_scopes_of_both() {
    let mut fixture = ordered_fixture();
    let (page_a, page_b) = (fixture.page_id(0), fixture.page_id(1));
    let note = fixture.content.notes[0].id();
    let target = fixture.content.pages[1].regions[0].id();
    let initial = state(&fixture.project);
    let project = &mut fixture.project;
    edit(project, |writer| {
        writer.update_note(note, |note| {
            note.anchor_mut()
                .set_by_human(NoteAnchor::Background { region_id: target }, None);
            Ok(())
        })
    });
    let entry = history(project).next_undo().unwrap().clone();
    let both = [RevisionScope::Page(page_a), RevisionScope::Page(page_b)];
    assert_eq!(entry.scopes, both.into());
    for scope in both {
        assert_rejected(project, StoreError::UnguardedWrite, |project| {
            let expected = project.revisions().unwrap().expect([scope]).unwrap();
            project.undo(
                expected,
                &command("editor.undo"),
                entry.revision,
                |_| Ok(()),
            )
        });
    }
    undo(project).unwrap();
    assert_eq!(state(project), initial);
}

#[test]
fn the_scopes_of_a_command_include_where_its_notes_are_now() {
    let mut fixture = ordered_fixture();
    let (page_a, page_b) = (fixture.page_id(0), fixture.page_id(1));
    let note = fixture.content.notes[0].id();
    let target = fixture.content.pages[1].regions[0].id();
    let project = &mut fixture.project;
    edit(project, |writer| {
        writer.update_note(note, |note| {
            note.term_mut().set_by_human(text("comando"), None);
            Ok(())
        })
    });
    let scopes = |project: &Project| history(project).next_undo().unwrap().scopes.clone();
    assert_eq!(scopes(project), [RevisionScope::Page(page_a)].into());
    // La llamada pasa después a otra página: escribir la nota la toca.
    outside(project, |writer| {
        writer.update_note(note, |note| {
            note.anchor_mut()
                .set_by_human(NoteAnchor::Background { region_id: target }, None);
            Ok(())
        })
    });
    let both = [RevisionScope::Page(page_a), RevisionScope::Page(page_b)];
    assert_eq!(scopes(project), both.into());
    undo(project).unwrap();
    let note = &project.load().unwrap().0.notes[0];
    assert_eq!(note.term(), fixture.content.notes[0].term());
    assert_eq!(note.anchor().value().region_id(), target);
}

// ---------------------------------------------------------------------------
// Crear y archivar

#[test]
fn creating_is_undone_by_archiving_and_never_deletes_a_row() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(0);
    let new_region = human_region(&mut fixture, page, 500.0);
    let region_id = new_region.id();
    let panel = Panel::new(
        PanelId::generate(&mut fixture.ids),
        page,
        Tracked::human(
            RegionGeometry::from_bbox(rect(10.0, 1000.0, 50.0, 50.0)),
            None,
        ),
        0,
    );
    let patch = CleanPatch {
        id: PatchId::generate(&mut fixture.ids),
        ..fixture.content.patches[1]
    };
    let initial = state(&fixture.project);
    let project = &mut fixture.project;
    edit(project, |writer| {
        writer.put_panel(&panel)?;
        writer.put_region(&new_region)?;
        writer.put_patch(&patch)?;
        writer.renumber(page)
    });
    let created = state(project);
    undo(project).unwrap();
    assert_eq!(state(project), initial);
    let (archived, _) = project.archived_regions(page).unwrap();
    assert_eq!(archived[0].value.id(), region_id);
    assert_eq!(project.archived_panels(page).unwrap().0.len(), 1);
    let patches = project.archived_patches().unwrap();
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0].value, patch);
    // Un parche archivado no se puede reescribir sin restaurarlo.
    assert_rejected(
        project,
        StoreError::Archived {
            entity: "el parche",
        },
        |project| try_edit(project, |writer| writer.put_patch(&patch)),
    );
    redo(project).unwrap();
    assert_eq!(state(project), created);

    // Lo que el pipeline propuso después no impide deshacer ni se pierde al
    // rehacer; una decisión posterior del editor sí lo impide.
    pipeline(project, |writer| {
        writer.update_region(region_id, |region| {
            assert!(region.source_text_mut().propose(llm("ocr")).is_applied());
            let outcome = region
                .panel_id_mut()
                .propose(Proposal::new(panel.id(), AutomaticProvenance::Heuristic));
            assert!(outcome.is_applied());
            Ok(())
        })
    });
    undo(project).unwrap();
    assert_eq!(state(project), initial);
    redo(project).unwrap();
    let restored = region(project, region_id).unwrap();
    assert_eq!(restored.source_text().value(), Some(&text("ocr")));
    outside(project, set_translation(region_id, "posterior"));
    assert_rejected(
        project,
        StoreError::LaterChange {
            element: ElementRef::Region(region_id),
            field: EditorialField::Translation,
        },
        undo,
    );
}

#[test]
fn archiving_is_undone_by_restoring() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(1);
    let region = fixture.content.pages[1].regions[0].id();
    let note = fixture.content.notes[1].id();
    let patch = fixture.content.patches[0].id;
    let initial = state(&fixture.project);
    let project = &mut fixture.project;
    edit(project, |writer| {
        writer.archive_note(note)?;
        writer.archive_region(region)?;
        writer.archive_patch(patch)?;
        writer.renumber(page)
    });
    let archived = state(project);
    assert!(archived.0.pages[1].regions.is_empty());
    assert_eq!(archived.0.patches.len(), 1);
    for _ in 0..2 {
        undo(project).unwrap();
        assert_eq!(state(project), initial);
        redo(project).unwrap();
        assert_eq!(state(project), archived);
    }
}

#[test]
fn undoing_a_creation_takes_its_automatic_references_with_it() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(0);
    let other_region = fixture.content.pages[1].regions[0].id();
    let chapter = fixture.content.chapter.id;
    let (sfx, panel) = (
        fixture.content.pages[0].regions[1].id(),
        Panel::new(
            PanelId::generate(&mut fixture.ids),
            page,
            Tracked::human(
                RegionGeometry::from_bbox(rect(500.0, 800.0, 400.0, 300.0)),
                None,
            ),
            0,
        ),
    );
    let new_region = human_region(&mut fixture, page, 500.0);
    let region_id = new_region.id();
    // La nota nace en la región nueva y su llamada termina en otra página.
    let note = CulturalNote::new(
        NoteId::generate(&mut fixture.ids),
        chapter,
        region_id,
        Tracked::from_proposal(llm("término")),
        Tracked::from_proposal(llm("N. del T.: Explicación.")),
        Tracked::from_proposal(Proposal::new(
            NoteAnchor::Background {
                region_id: other_region,
            },
            AutomaticProvenance::Llm,
        )),
        Tracked::from_proposal(Proposal::new(
            NoteDisposition::Candidate,
            AutomaticProvenance::Llm,
        )),
    )
    .unwrap();
    let initial = state(&fixture.project);
    let project = &mut fixture.project;
    edit(project, |writer| {
        writer.put_panel(&panel)?;
        writer.put_region(&new_region)?;
        writer.renumber(page)
    });
    pipeline(project, |writer| {
        writer.put_note(&note)?;
        writer.update_region(sfx, |region| {
            let outcome = region
                .panel_id_mut()
                .propose(Proposal::new(panel.id(), AutomaticProvenance::Heuristic));
            assert!(outcome.is_applied());
            Ok(())
        })
    });
    let approve = |writer: &mut ChapterWriter<'_>| {
        writer.update_note(note.id(), |note| Ok(note.approve(hash(215), hash(215))?))
    };
    undo(project).unwrap();
    assert_eq!(state(project), initial);
    assert_eq!(project.archived_notes().unwrap().len(), 1);

    // Con una nota aprobada por el editor no se puede.
    redo(project).unwrap();
    outside(project, |writer| {
        writer.restore_note(note.id())?;
        approve(writer)
    });
    assert_rejected(
        project,
        StoreError::LaterChange {
            element: ElementRef::Note(note.id()),
            field: EditorialField::Anchor,
        },
        undo,
    );
}

#[test]
fn a_restored_reference_to_an_archived_element_is_a_conflict() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(0);
    let id = fixture.content.pages[0].regions[1].id();
    let chosen = fixture.content.pages[0].panels[0].id();
    let old = Panel::new(
        PanelId::generate(&mut fixture.ids),
        page,
        Tracked::from_proposal(model(
            RegionGeometry::from_bbox(rect(500.0, 800.0, 400.0, 300.0)),
            0.9,
            216,
        )),
        0,
    );
    let project = &mut fixture.project;
    pipeline(project, |writer| {
        writer.put_panel(&old)?;
        writer.update_region(id, |region| {
            let _ = region
                .panel_id_mut()
                .propose(Proposal::new(old.id(), AutomaticProvenance::Heuristic));
            Ok(())
        })
    });
    edit(project, |writer| {
        writer.update_region(id, |region| {
            region.panel_id_mut().set_by_human(chosen, None);
            Ok(())
        })
    });
    outside(project, |writer| writer.archive_panel(old.id()));
    assert_rejected(
        project,
        StoreError::LaterChange {
            element: ElementRef::Region(id),
            field: EditorialField::Panel,
        },
        undo,
    );
}

// ---------------------------------------------------------------------------
// Revisión y efectos derivados

#[test]
fn undo_restores_the_approval_that_the_edit_withdrew() {
    let mut fixture = ordered_fixture();
    let id = fixture.content.pages[0].regions[0].id();
    let note = fixture.content.notes[1].id();
    let project = &mut fixture.project;
    outside(project, |writer| {
        writer.update_note(note, |note| Ok(note.approve(hash(217), hash(217))?))
    });
    let approved = region(project, id).unwrap();
    assert!(approved.review().is_approved_for(hash(28)));
    let before = state(project);
    // El efecto alcanza una nota de otra página, que se declara al deshacer.
    let expected = project.revisions().unwrap();
    let page = RevisionScope::Page(fixture.content.pages[0].page.id());
    let other = fixture.content.pages[1].page.id();
    let previous = expected.page(other).unwrap();
    let committed = project
        .edit(
            expected.expect([page]).unwrap(),
            &command("region.set"),
            |writer| {
                set_translation(id, "nueva")(writer)?;
                writer.derive_region(id, |region| {
                    assert!(region.withdraw_review());
                    region.issues_mut().remove(&Issue::StaleHumanField);
                    Ok(())
                })?;
                writer.derive_note(note, |note| {
                    assert!(note.withdraw_review());
                    Ok(())
                })
            },
        )
        .unwrap();
    assert!(previous < committed.version);
    assert_eq!(
        project.revisions().unwrap().page(other),
        Some(committed.version)
    );
    assert_eq!(
        history(project).next_undo().unwrap().scopes,
        [page, RevisionScope::Page(other)].into()
    );
    assert_eq!(
        region(project, id).unwrap().review().status(),
        ReviewStatus::Pending
    );

    undo(project).unwrap();
    let restored = state(project);
    assert_eq!(restored.0.notes, before.0.notes);
    let restored = region(project, id).unwrap();
    assert_eq!(restored.review(), approved.review());
    // Las incidencias no se restauran: las recalcula el pipeline.
    assert!(!restored.issues().contains(&Issue::StaleHumanField));

    // La comprobación posterior puede volver a retirarla en la misma
    // confirmación.
    redo(project).unwrap();
    undo_with(project, &mut |writer| {
        writer.derive_region(id, |region| {
            assert!(region.withdraw_review_if_outdated(hash(218)));
            Ok(())
        })
    })
    .unwrap();
    let current = region(project, id).unwrap();
    assert_eq!(current.review().status(), ReviewStatus::Pending);
    assert_eq!(current.translation(), approved.translation());
}

#[test]
fn undoing_an_approval_already_withdrawn_still_moves_the_stack() {
    let mut fixture = ordered_fixture();
    let id = fixture.content.pages[1].regions[0].id();
    let project = &mut fixture.project;
    edit(project, set_translation(id, "uno"));
    edit(project, |writer| {
        writer.update_region(id, |region| Ok(region.approve(hash(1), hash(1))?))
    });
    pipeline(project, |writer| {
        writer.derive_region(id, |region| {
            region.withdraw_review();
            Ok(())
        })
    });
    let before = state(project);
    let committed = undo(project).unwrap();
    assert!(committed.changed);
    assert_eq!(state(project), before);
    let last = project.history().unwrap().pop().unwrap();
    assert!(last.changes.is_empty());
    // Lo siguiente que se deshace es la traducción.
    undo(project).unwrap();
    assert_eq!(state(project).0, fixture.content);
}

#[test]
fn stale_reviews_are_conflicts_of_the_editor() {
    let mut fixture = fixture();
    let id = fixture.content.pages[1].regions[0].id();
    let error = StoreError::from(ReviewError::StaleRevision {
        seen: hash(1),
        current: hash(2),
    });
    assert_eq!(error.origin(), ErrorOrigin::Conflict);
    assert_rejected(&mut fixture.project, error, |project| {
        try_edit(project, |writer| {
            writer.update_region(id, |region| Ok(region.approve(hash(1), hash(2))?))
        })
    });
}

#[test]
fn derived_effects_reject_any_other_change_in_every_mode() {
    type Change = fn(&mut TextRegion);
    let changes: [(&str, Change); 9] = [
        ("traducción", |region| {
            region.translation_mut().set_by_human(text("x"), None);
        }),
        ("propuesta", |region| {
            assert!(region.source_text_mut().propose(llm("x")).is_applied());
        }),
        ("reactivar", |region| {
            let _ = region.translation_mut().reenable_proposals();
        }),
        ("aprobar otra", |region| {
            region.approve(hash(3), hash(3)).unwrap();
        }),
        ("revisar", |region| {
            region.mark_reviewed(hash(3), hash(3)).unwrap();
        }),
        ("ordinal", |region| region.set_reading_order(7)),
        ("añadir incidencia", |region| {
            region.issues_mut().insert(Issue::Overflow);
        }),
        ("añadir conflicto", |region| {
            region.issues_mut().insert(Issue::RegionConflict);
        }),
        ("quitar incidencias", |region| region.issues_mut().clear()),
    ];
    let mut fixture = fixture();
    let page = fixture.page_id(0);
    let id = fixture.content.pages[0].regions[0].id();
    let note = fixture.content.notes[0].id();
    let project = &mut fixture.project;
    let none = Precondition::expected([]);
    let pipeline_none = Precondition::Pipeline(Default::default());
    for precondition in [Precondition::CheckedByCaller, none, pipeline_none] {
        let rejected = |project: &mut Project, name: &str, write: Closure<'_, ()>| {
            let before = state(project);
            // El cierre ignora el error y confirma: no debe quedar nada.
            let committed = project
                .commit(precondition.clone(), &command("test.derive"), |writer| {
                    assert_eq!(write(writer), Err(StoreError::UnguardedWrite), "{name}");
                    Ok(())
                })
                .unwrap();
            assert!(!committed.changed, "{name}");
            assert_eq!(state(project), before, "{name}");
        };
        for (name, change) in changes {
            rejected(project, name, &mut |writer| {
                writer.derive_region(id, |region| {
                    region.withdraw_review();
                    change(region);
                    Ok(())
                })
            });
        }
        rejected(project, "nota", &mut |writer| {
            writer.derive_note(note, |note| {
                note.set_layout_flags(false, false);
                Ok(())
            })
        });
        rejected(project, "página", &mut |writer| {
            writer.derive_page(
                page,
                |page| Ok(page.confirm_no_lettering(hash(1), hash(1))?),
            )
        });
        rejected(project, "banda", &mut |writer| {
            writer.derive_page(page, |page| {
                page.note_band_mut().clear_by_human(None);
                Ok(())
            })
        });
    }
}

#[test]
fn derived_effects_need_no_declared_scope_and_are_recorded() {
    let mut fixture = fixture();
    let (page_a, page_b) = (fixture.page_id(0), fixture.page_id(1));
    let id = fixture.content.pages[0].regions[0].id();
    let note = fixture.content.notes[0].id();
    let project = &mut fixture.project;
    let precondition = project
        .revisions()
        .unwrap()
        .expect_pipeline([RevisionScope::Page(page_b)])
        .unwrap();
    let committed = project
        .commit(precondition, &command("pipeline.typeset"), |writer| {
            writer.derive_region(id, |region| {
                region.withdraw_review();
                region.issues_mut().insert(Issue::StaleTranslation);
                region.issues_mut().remove(&Issue::StaleHumanField);
                Ok(())
            })?;
            writer.derive_note(note, |note| {
                note.withdraw_review();
                Ok(())
            })?;
            writer.derive_page(page_b, |page| {
                assert!(page.withdraw_no_lettering_if_outdated(hash(1)));
                Ok(())
            })
        })
        .unwrap();
    let (content, revisions) = project.load().unwrap();
    let mut expected = fixture.content.clone();
    let region = &mut expected.pages[0].regions[0];
    region.withdraw_review();
    region.issues_mut().insert(Issue::StaleTranslation);
    region.issues_mut().remove(&Issue::StaleHumanField);
    expected.notes[0].withdraw_review();
    expected.pages[1].page.withdraw_no_lettering();
    assert_eq!(content, expected);
    for page in [page_a, page_b] {
        assert_eq!(revisions.page(page), Some(committed.version));
    }
    let record = project.history().unwrap().pop().unwrap();
    assert_eq!(record.changes.len(), 3);
    assert_eq!(record.action, None);
}

/// Una incidencia que guarda una etapa, como `ProtectedArtOverlap`, no es un campo
/// editorial: conserva la aprobación, y deshacer o rehacer deja la que haya.
#[test]
fn an_issue_saved_by_a_stage_keeps_the_approval_and_outlives_undo_and_redo() {
    const ISSUE: Issue = Issue::ProtectedArtOverlap;
    for at_edit in [false, true] {
        let mut fixture = ordered_fixture();
        let page = fixture.page_id(0);
        let original = fixture.content.pages[0].regions[0].clone();
        let id = original.id();
        assert!(original.review().is_approved_for(hash(28)));
        let project = &mut fixture.project;
        let mark = |project: &mut Project, present: bool| {
            let precondition = project
                .revisions()
                .unwrap()
                .expect_pipeline([RevisionScope::Page(page)])
                .unwrap();
            project
                .commit(precondition, &command("pipeline.clean"), |writer| {
                    writer.update_region(id, |region| {
                        if present {
                            region.issues_mut().insert(ISSUE);
                        } else {
                            region.issues_mut().remove(&ISSUE);
                        }
                        Ok(())
                    })
                })
                .unwrap()
                .changed
        };
        // La región completa: revisión, textos y demás incidencias incluidas.
        let check = |project: &Project, base: &TextRegion, present: bool| {
            let mut expected = base.clone();
            if present {
                expected.issues_mut().insert(ISSUE);
            }
            assert_eq!(region(project, id).unwrap(), expected);
            let (content, conflicts, ..) = state(project);
            assert_eq!(content.notes, fixture.content.notes);
            assert!(conflicts.iter().all(|page| page.is_empty()));
        };

        assert!(mark(project, true));
        check(project, &original, true);
        // No entra en la pila, y guardar la misma no crea una revisión.
        assert_eq!(history(project), EditorialHistory::default());
        assert!(!mark(project, true));
        mark(project, at_edit);

        edit(project, set_translation(id, "nueva"));
        let mut edited = original.clone();
        edited
            .translation_mut()
            .set_by_human(text("nueva"), Some(hash(210)));
        check(project, &edited, at_edit);
        for present in [!at_edit, at_edit] {
            mark(project, present);
            undo(project).unwrap();
            check(project, &original, present);
            mark(project, !present);
            redo(project).unwrap();
            check(project, &edited, !present);
        }
    }
}

#[test]
fn after_restoring_only_derived_effects_are_accepted() {
    let mut fixture = fixture();
    let id = fixture.content.pages[0].regions[0].id();
    let project = &mut fixture.project;
    edit(project, set_translation(id, "uno"));
    let unit = UnitState {
        stage: StageKind::Budget,
        scope: UnitScope::Region(id),
        status: UnitStatus::Pending,
        input_key: None,
    };
    undo_with(project, &mut |writer| {
        for write in [
            set_translation(id, "otra")(writer),
            writer.archive_region(id),
            writer.put_chapter(&writer.chapter().clone()),
        ] {
            assert_eq!(write, Err(StoreError::UnguardedWrite));
        }
        writer.put_unit_state(&unit, &[], UnitResult::None)?;
        // La unidad y las de importación de las dos páginas.
        assert_eq!(writer.units()?.len(), 3);
        assert_eq!(writer.content()?.pages.len(), 2);
        writer.derive_region(id, |region| {
            region.withdraw_review();
            Ok(())
        })
    })
    .unwrap();
    assert_eq!(common::stage_units(project)[0].state, unit);
}

// ---------------------------------------------------------------------------
// Conflictos de reconciliación

/// Divide la región de la página en dos detecciones y devuelve su ID.
fn split_region(fixture: &mut Fixture, page: usize) -> RegionId {
    let region = &fixture.content.pages[page].regions[0];
    let bbox = region.geometry().value().bbox();
    let half = bbox.width() / 2.0;
    let mut detections = vec![
        detection(bbox.x(), bbox.y(), half, bbox.height()),
        detection(bbox.x() + half, bbox.y(), half, bbox.height()),
    ];
    // Las demás regiones siguen detectándose.
    detections.extend(
        fixture.content.pages[page].regions[1..]
            .iter()
            .map(|other| {
                let bbox = other.geometry().value().bbox();
                detection(bbox.x(), bbox.y(), bbox.width(), bbox.height())
            }),
    );
    let id = region.id();
    let page_id = fixture.page_id(page);
    let ids = &mut fixture.ids;
    let changes = pipeline(&mut fixture.project, |writer| {
        writer.reconcile_regions(page_id, detections, ids)
    });
    assert_eq!(changes.conflicts.len(), 1);
    assert_eq!(changes.conflicts[0].existing, [id]);
    assert_eq!(changes.conflicts[0].proposals.len(), 2);
    id
}

#[test]
fn keeping_the_existing_region_is_undone_and_redone() {
    let mut fixture = ordered_fixture();
    let id = split_region(&mut fixture, 0);
    let page = fixture.page_id(0);
    let conflicted = state(&fixture.project);
    assert_eq!(history(&fixture.project), EditorialHistory::default());
    let Fixture {
        project, ids, root, ..
    } = &mut fixture;
    // Resolver es una decisión del editor.
    for precondition in [
        Precondition::CheckedByCaller,
        project.revisions().unwrap().expect_all_pipeline(),
    ] {
        assert_rejected(project, StoreError::UnguardedWrite, |project| {
            project.commit(precondition, &command("pipeline.resolve"), |writer| {
                writer.resolve_region_conflict(id, ConflictResolution::KeepExisting, ids)
            })
        });
    }
    let resolved = edit(project, |writer| {
        writer.resolve_region_conflict(id, ConflictResolution::KeepExisting, ids)
    });
    assert!(resolved.value.created.is_empty() && resolved.value.archived.is_empty());
    let kept = state(project);
    assert!(kept.1[0].is_empty());
    assert!(
        !region(project, id)
            .unwrap()
            .issues()
            .contains(&Issue::RegionConflict)
    );
    let record = project.history().unwrap().pop().unwrap();
    assert_eq!(record.conflicts.len(), 1);
    assert_eq!(record.conflicts[0].page_id, page);
    assert_eq!(record.conflicts[0].before, conflicted.1[0]);
    assert!(record.conflicts[0].after.is_empty());
    assert_rejected(
        project,
        StoreError::NotFound {
            entity: "el conflicto",
        },
        |project| {
            try_edit(project, |writer| {
                writer.resolve_region_conflict(id, ConflictResolution::KeepExisting, ids)
            })
        },
    );

    let (mut project, _) = Project::open(&*root).unwrap();
    undo(&mut project).unwrap();
    assert_eq!(state(&project), conflicted);
    redo(&mut project).unwrap();
    assert_eq!(state(&project), kept);
}

#[test]
fn accepting_the_detections_archives_the_region_with_its_notes() {
    let mut fixture = ordered_fixture();
    let id = split_region(&mut fixture, 0);
    let page = fixture.page_id(0);
    put_detect(&mut fixture.project, page, UnitStatus::Current, true);
    let note = fixture.content.notes[0].id();
    let conflicted = state(&fixture.project);
    let reserved: Vec<RegionId> = conflicted.1[0].regions[0]
        .proposals
        .iter()
        .map(|proposal| proposal.id)
        .collect();
    let Fixture { project, ids, .. } = &mut fixture;
    let resolved = edit(project, |writer| {
        writer.resolve_region_conflict(id, ConflictResolution::AcceptDetections, ids)
    })
    .value;
    assert_eq!(resolved.created, reserved);
    assert_eq!(resolved.archived, [id]);
    assert_eq!(resolved.archived_notes, [note]);
    let accepted = state(project);
    assert!(accepted.1[0].is_empty());
    assert!(dismissed_regions(project, page).is_empty());
    let sequence = accepted.0.pages[0].page.region_sequence();
    assert!(!sequence.contains(&id) && sequence.len() == 1);
    assert!(region(project, id).is_none());
    for created in &reserved {
        assert!(region(project, *created).unwrap().is_pure_proposal());
    }

    undo(project).unwrap();
    assert_eq!(state(project), conflicted);
    redo(project).unwrap();
    assert_eq!(state(project), accepted);
    undo(project).unwrap();
    // Los ID reservados ya existen archivados: la nueva aceptación usa otros.
    let again = edit(project, |writer| {
        writer.resolve_region_conflict(id, ConflictResolution::AcceptDetections, ids)
    })
    .value;
    assert!(again.created.iter().all(|new| !reserved.contains(new)));
    undo(project).unwrap();
    assert_eq!(state(project), conflicted);
    assert_eq!(project.archived_regions(page).unwrap().0.len(), 4);
}

#[test]
fn accepting_needs_the_pages_of_the_archived_notes() {
    let mut fixture = ordered_fixture();
    let id = split_region(&mut fixture, 0);
    let note = fixture.content.notes[0].id();
    let target = fixture.content.pages[1].regions[0].id();
    let page = RevisionScope::Page(fixture.page_id(0));
    let Fixture { project, ids, .. } = &mut fixture;
    outside(project, |writer| {
        writer.update_note(note, |note| {
            note.anchor_mut()
                .set_by_human(NoteAnchor::Background { region_id: target }, None);
            Ok(())
        })
    });
    let expected = project.revisions().unwrap().expect([page]).unwrap();
    let before = state(project);
    let committed = project
        .edit(expected, &command("conflict.accept"), |writer| {
            let result =
                writer.resolve_region_conflict(id, ConflictResolution::AcceptDetections, ids);
            assert_eq!(result, Err(StoreError::UnguardedWrite));
            Ok(())
        })
        .unwrap();
    assert!(!committed.changed);
    assert_eq!(state(project), before);
}

#[test]
fn a_redetected_conflict_does_not_block_undo() {
    let mut fixture = ordered_fixture();
    let id = split_region(&mut fixture, 1);
    let page = fixture.page_id(1);
    let before = state(&fixture.project);
    let Fixture { project, ids, .. } = &mut fixture;
    edit(project, |writer| {
        writer.resolve_region_conflict(id, ConflictResolution::KeepExisting, ids)
    });
    // Otra detección encuentra el mismo conflicto con otras propuestas.
    pipeline(project, |writer| {
        writer.reconcile_regions(page, Vec::new(), ids).map(drop)
    });
    assert!(!project.conflicts(page).unwrap().0.is_empty());
    undo(project).unwrap();
    assert_eq!(state(project), before);
    redo(project).unwrap();
    assert!(project.conflicts(page).unwrap().0.is_empty());
}

#[test]
fn panel_conflicts_are_resolved_in_both_ways() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(0);
    let panel = fixture.content.pages[0].panels[0].id();
    let associated = fixture.content.pages[0].regions[0].id();
    let Fixture { project, ids, .. } = &mut fixture;
    let half = |x| PanelDetection {
        geometry: model(
            RegionGeometry::from_bbox(rect(x, 0.0, 500.0, 700.0)),
            0.9,
            219,
        ),
    };
    pipeline(project, |writer| {
        let detections = vec![half(0.0), half(500.0)];
        writer.reconcile_panels(page, detections, ids).map(drop)
    });
    let conflicted = state(project);
    let conflicts = conflicted.1[0].panels.len();
    assert!(conflicts >= 1);

    edit(project, |writer| {
        writer.resolve_panel_conflict(panel, ConflictResolution::KeepExisting, ids)
    });
    assert_eq!(state(project).1[0].panels.len(), conflicts - 1);
    undo(project).unwrap();
    assert_eq!(state(project), conflicted);

    let resolved = edit(project, |writer| {
        writer.resolve_panel_conflict(panel, ConflictResolution::AcceptDetections, ids)
    })
    .value;
    assert_eq!(resolved.archived, [panel]);
    assert_eq!(resolved.created.len(), 2);
    // La asociación humana con la viñeta archivada queda sin valor.
    assert!(region(project, associated).unwrap().panel_id().is_unset());
    let accepted = state(project);
    assert!(!accepted.0.pages[0].page.panel_sequence().contains(&panel));
    undo(project).unwrap();
    assert_eq!(state(project), conflicted);
    redo(project).unwrap();
    assert_eq!(state(project), accepted);
}

/// La viñeta que fija el editor cambia el orden de la página: deshacerla y
/// rehacerla vuelve a derivarlo.
#[test]
fn the_panel_chosen_for_a_region_reorders_the_page_and_is_undone() {
    let mut fixture = detached_fixture();
    let page = fixture.page_id(1);
    let first = fixture.content.pages[1].regions[0].id();
    let Fixture { project, ids, .. } = &mut fixture;
    let boxes = [
        rect(0.0, 0.0, 1000.0, 600.0),
        rect(0.0, 700.0, 1000.0, 600.0),
    ];
    let bottom = draw_panels(project, ids, page, &boxes)[1];
    let second = TextRegion::new(
        RegionId::generate(ids),
        page,
        Tracked::human(
            RegionGeometry::from_bbox(rect(100.0, 750.0, 100.0, 100.0)),
            None,
        ),
        Tracked::human(RegionKind::DialogueBubble, None),
        0,
    )
    .unwrap();
    edit(project, |writer| {
        writer.put_region(&second)?;
        writer.renumber(page)
    });
    let order = |project: &Project| {
        let mut regions = project.page(page).unwrap().0.regions;
        regions.sort_by_key(TextRegion::reading_order);
        regions.iter().map(TextRegion::id).collect::<Vec<_>>()
    };
    let before = state(project);
    assert_eq!(order(project), [first, second.id()]);
    // `second` pasa a leerse suelta y `first`, con la viñeta de abajo.
    edit(project, |writer| {
        writer.update_region(first, |region| {
            region.panel_id_mut().set_by_human(bottom, None);
            Ok(())
        })?;
        writer.update_region(second.id(), |region| {
            region.geometry_mut().set_by_human(
                RegionGeometry::from_bbox(rect(100.0, 620.0, 100.0, 40.0)),
                None,
            );
            region.panel_id_mut().clear_by_human(None);
            Ok(())
        })?;
        writer.renumber(page)
    });
    let after = state(project);
    assert_eq!(order(project), [second.id(), first]);
    undo(project).unwrap();
    assert_eq!(state(project), before);
    redo(project).unwrap();
    assert_eq!(state(project), after);
    // Solo la viñeta, sin cambiar ninguna geometría.
    edit(project, |writer| {
        writer.update_region(first, |region| {
            region.panel_id_mut().clear_by_human(None);
            Ok(())
        })?;
        writer.renumber(page)
    });
    assert_eq!(order(project), [first, second.id()]);
    undo(project).unwrap();
    assert_eq!(state(project), after);
}

// ---------------------------------------------------------------------------
// Viñetas descartadas

fn panel_detection(x: f32, y: f32, width: f32, height: f32) -> PanelDetection {
    PanelDetection {
        geometry: model(
            RegionGeometry::from_bbox(rect(x, y, width, height)),
            0.9,
            220,
        ),
    }
}

fn detect_panels(
    project: &mut Project,
    ids: &mut SequentialIdGenerator,
    page: PageId,
    detections: &[PanelDetection],
) -> PanelChanges {
    pipeline(project, |writer| {
        let changes = writer.reconcile_panels(page, detections.to_vec(), ids)?;
        // Una reconciliación sustituye las propuestas: nunca las pierde.
        assert_eq!(writer.lost_detections(), &LostDetections::default());
        Ok(changes)
    })
}

fn panel_ids(project: &Project, page: PageId) -> Vec<PanelId> {
    let content = project.page(page).unwrap().0;
    content.panels.iter().map(Panel::id).collect()
}

fn dismissed(project: &Project, page: PageId) -> Vec<PanelId> {
    let panels = project.dismissed_panels(page).unwrap().0;
    panels.iter().map(Panel::id).collect()
}

#[test]
fn a_panel_archived_by_the_editor_does_not_come_back() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(1);
    let associated = fixture.content.pages[1].regions[0].id();
    let detections = [
        panel_detection(0.0, 0.0, 1000.0, 600.0),
        panel_detection(0.0, 700.0, 1000.0, 600.0),
    ];
    let Fixture {
        project, ids, root, ..
    } = &mut fixture;
    let created = detect_panels(project, ids, page, &detections).created;
    let [wrong, kept] = [created[0].id(), created[1].id()];
    outside(project, |writer| {
        writer.update_page(page, |page| {
            page.set_panel_sequence_by_human(vec![kept, wrong]);
            Ok(())
        })?;
        writer.update_region(associated, |region| {
            region.panel_id_mut().set_by_human(wrong, None);
            Ok(())
        })?;
        writer.renumber(page)
    });
    let before = state(project);

    edit(project, |writer| writer.discard_panel(wrong));
    let discarded = state(project);
    let check = |project: &Project| {
        assert_eq!(panel_ids(project, page), [kept]);
        assert_eq!(dismissed(project, page), [wrong]);
        let content = project.page(page).unwrap().0;
        assert_eq!(content.page.panel_sequence(), [kept]);
        assert_eq!(content.panels[0].reading_order(), 0);
        assert!(region(project, associated).unwrap().panel_id().is_unset());
    };
    let change = |project: &Project| {
        let record = project.history().unwrap().pop().unwrap();
        let changes = record.changes.into_iter();
        changes
            .filter(|change| change.entity_id == wrong.to_string())
            .map(|change| {
                let before = (change.before_archived, change.before_dismissed);
                (before, (change.after_archived, change.after_dismissed))
            })
            .collect::<Vec<_>>()
    };
    check(project);
    assert_eq!(change(project).last().unwrap().1, (true, true));
    // Tras reabrir, repetir la detección dos veces no cambia nada.
    for _ in 0..2 {
        let (mut reopened, _) = Project::open(&*root).unwrap();
        let revision = reopened.revision().unwrap();
        let changes = detect_panels(&mut reopened, ids, page, &detections);
        assert!(changes.created.is_empty() && changes.conflicts.is_empty());
        assert_eq!(reopened.revision().unwrap(), revision);
        check(&reopened);
    }
    // No puede recibir regiones ni volver a la secuencia.
    let associate = project.commit(
        Precondition::CheckedByCaller,
        &command("pipeline.stage"),
        |writer| {
            writer.update_region(associated, |region| {
                let _ = region
                    .panel_id_mut()
                    .propose(Proposal::new(wrong, AutomaticProvenance::Heuristic));
                Ok(())
            })
        },
    );
    assert!(matches!(associate, Err(StoreError::InvalidReference(_))));
    assert!(matches!(
        try_edit(project, |writer| {
            writer.update_page(page, |page| {
                page.set_panel_sequence_by_human(vec![wrong]);
                Ok(())
            })
        }),
        Err(StoreError::InvalidReference(_))
    ));

    // Deshacer retira el descarte y rehacer lo repone.
    for _ in 0..2 {
        undo(project).unwrap();
        assert_eq!(state(project), before);
        assert!(dismissed(project, page).is_empty());
        let changes = detect_panels(project, ids, page, &detections);
        assert!(changes.created.is_empty() && changes.archived.is_empty());
        redo(project).unwrap();
        assert_eq!(state(project), discarded);
        check(project);
    }
    // Restaurarla también lo retira.
    outside(project, |writer| writer.restore_panel(wrong));
    assert_eq!(change(project)[0], ((true, true), (false, false)));
    assert!(dismissed(project, page).is_empty());
    let changes = detect_panels(project, ids, page, &detections);
    assert!(changes.created.is_empty() && changes.archived.is_empty());
    assert_eq!(panel_ids(project, page).len(), 2);
}

#[test]
fn a_reconciliation_that_archives_a_panel_in_conflict_loses_nothing() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(1);
    let Fixture { project, ids, .. } = &mut fixture;
    let whole = [panel_detection(0.0, 0.0, 1000.0, 600.0)];
    let halves = [
        panel_detection(0.0, 0.0, 500.0, 600.0),
        panel_detection(500.0, 0.0, 500.0, 600.0),
    ];
    let panel = detect_panels(project, ids, page, &whole).created[0].id();
    let pin = |project: &mut Project, sequence: Vec<PanelId>| {
        outside(project, |writer| {
            writer.update_page(page, |page| {
                page.set_panel_sequence_by_human(sequence);
                Ok(())
            })
        });
    };
    // Fijada, la división es un conflicto; al soltarla ya se puede archivar.
    pin(project, vec![panel]);
    let conflicts = detect_panels(project, ids, page, &halves).conflicts;
    assert_eq!(conflicts.len(), 1);
    pin(project, Vec::new());
    // `detect_panels` comprueba que no se anota ninguna pérdida.
    assert_eq!(detect_panels(project, ids, page, &[]).archived, [panel]);
}

#[test]
fn stages_and_undone_creations_do_not_dismiss_panels() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(1);
    let detections = [panel_detection(0.0, 0.0, 1000.0, 600.0)];
    let Fixture { project, ids, .. } = &mut fixture;
    let first = detect_panels(project, ids, page, &detections).created[0].id();
    assert_eq!(detect_panels(project, ids, page, &[]).archived, [first]);
    assert!(dismissed(project, page).is_empty());
    let second = detect_panels(project, ids, page, &detections).created[0].id();
    assert_eq!(detect_panels(project, ids, page, &[]).archived, [second]);

    let drawn = Panel::new(
        PanelId::generate(ids),
        page,
        Tracked::human(
            RegionGeometry::from_bbox(rect(0.0, 0.0, 1000.0, 600.0)),
            None,
        ),
        0,
    );
    edit(project, |writer| {
        writer.put_panel(&drawn)?;
        writer.renumber(page)
    });
    undo(project).unwrap();
    assert!(dismissed(project, page).is_empty());
    assert_eq!(project.archived_panels(page).unwrap().0.len(), 3);
    let changes = detect_panels(project, ids, page, &detections);
    assert_eq!(changes.created.len(), 1);
}

#[test]
fn accepted_detections_are_not_absorbed_by_the_panels_they_replace() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(0);
    let panel = fixture.content.pages[0].panels[0].id();
    let detections = [
        panel_detection(0.0, 0.0, 500.0, 700.0),
        panel_detection(500.0, 0.0, 500.0, 700.0),
        panel_detection(0.0, 710.0, 1000.0, 790.0),
    ];
    let Fixture { project, ids, .. } = &mut fixture;
    detect_panels(project, ids, page, &detections);
    let created = edit(project, |writer| {
        writer.resolve_panel_conflict(panel, ConflictResolution::AcceptDetections, ids)
    })
    .value
    .created;
    assert!(dismissed(project, page).is_empty());
    for _ in 0..2 {
        let changes = detect_panels(project, ids, page, &detections);
        assert!(changes.created.is_empty() && changes.archived.is_empty());
        assert!(changes.conflicts.is_empty());
    }
    assert!(
        created
            .iter()
            .all(|id| panel_ids(project, page).contains(id))
    );
}

/// Página con una viñeta descartada y otra que el editor dibujó con la misma
/// caja: la detección repetida empata y es un conflicto. Devuelve ambas y las
/// detecciones.
fn dismissed_conflict(fixture: &mut Fixture) -> (PanelId, PanelId, Vec<PanelDetection>) {
    let page = fixture.page_id(1);
    let Fixture { project, ids, .. } = fixture;
    let first = [
        panel_detection(0.0, 0.0, 1000.0, 700.0),
        panel_detection(0.0, 900.0, 300.0, 300.0),
    ];
    let created = detect_panels(project, ids, page, &first).created;
    let wrong = created[0].id();
    edit(project, |writer| writer.discard_panel(wrong));
    let drawn = Panel::new(
        PanelId::generate(ids),
        page,
        Tracked::human(
            RegionGeometry::from_bbox(rect(0.0, 0.0, 1000.0, 700.0)),
            None,
        ),
        0,
    );
    edit(project, |writer| {
        writer.put_panel(&drawn)?;
        writer.renumber(page)
    });
    let detections = first.to_vec();
    let conflicts = detect_panels(project, ids, page, &detections).conflicts;
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].existing, [drawn.id()]);
    (wrong, drawn.id(), detections)
}

fn assert_no_changes(changes: &PanelChanges) {
    assert!(
        changes.updated.is_empty()
            && changes.created.is_empty()
            && changes.archived.is_empty()
            && changes.updated_regions.is_empty()
            && changes.conflicts.is_empty(),
        "{changes:?}"
    );
}

/// Dibuja viñetas del editor en la página.
fn draw_panels(
    project: &mut Project,
    ids: &mut SequentialIdGenerator,
    page: PageId,
    boxes: &[Rect],
) -> Vec<PanelId> {
    let drawn: Vec<Panel> = boxes
        .iter()
        .map(|bbox| {
            let geometry = Tracked::human(RegionGeometry::from_bbox(*bbox), None);
            Panel::new(PanelId::generate(ids), page, geometry, 0)
        })
        .collect();
    edit(project, |writer| {
        for panel in &drawn {
            writer.put_panel(panel)?;
        }
        writer.renumber(page)
    });
    drawn.iter().map(Panel::id).collect()
}

#[test]
fn drawn_panels_survive_the_repeated_detection_of_the_dismissed_one() {
    let mut fixture = detached_fixture();
    let page = fixture.page_id(1);
    let Fixture {
        project, ids, root, ..
    } = &mut fixture;
    let whole = [panel_detection(0.0, 0.0, 1000.0, 1400.0)];
    let wrong = detect_panels(project, ids, page, &whole).created[0].id();
    edit(project, |writer| writer.discard_panel(wrong));
    let boxes = [
        rect(0.0, 0.0, 1000.0, 690.0),
        rect(0.0, 710.0, 1000.0, 690.0),
    ];
    let drawn = draw_panels(project, ids, page, &boxes);
    let before = state(project);

    // El detector repite la viñeta descartada: ni conflicto ni cambios.
    for _ in 0..2 {
        let (mut reopened, _) = Project::open(&*root).unwrap();
        let revision = reopened.revision().unwrap();
        let changes = detect_panels(&mut reopened, ids, page, &whole);
        assert_no_changes(&changes);
        assert_eq!(reopened.revision().unwrap(), revision);
        assert_eq!(state(&reopened), before);
    }
    // Cuando acierta, las detecciones se emparejan con las dibujadas.
    let better = [
        panel_detection(0.0, 5.0, 1000.0, 685.0),
        panel_detection(0.0, 712.0, 1000.0, 688.0),
    ];
    for _ in 0..2 {
        let (mut reopened, _) = Project::open(&*root).unwrap();
        let changes = detect_panels(&mut reopened, ids, page, &better);
        assert_no_changes(&changes);
        assert_eq!(panel_ids(&reopened, page), drawn);
        assert_eq!(dismissed(&reopened, page), [wrong]);
        assert_eq!(state(&reopened), before);
    }
}

#[test]
fn a_new_neighbour_does_not_bring_back_a_dismissed_panel() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(1);
    let Fixture {
        project, ids, root, ..
    } = &mut fixture;
    let whole = [panel_detection(0.0, 0.0, 1000.0, 700.0)];
    let wrong = detect_panels(project, ids, page, &whole).created[0].id();
    edit(project, |writer| writer.discard_panel(wrong));
    // La primera se absorbe; la segunda la solapa más que la descartada.
    let detections = [
        panel_detection(0.0, 500.0, 200.0, 400.0),
        panel_detection(0.0, 600.0, 1000.0, 700.0),
    ];
    assert_eq!(
        detect_panels(project, ids, page, &detections).created.len(),
        1
    );
    let before = state(project);
    for _ in 0..2 {
        let (mut reopened, _) = Project::open(&*root).unwrap();
        let revision = reopened.revision().unwrap();
        assert_no_changes(&detect_panels(&mut reopened, ids, page, &detections));
        assert_eq!(reopened.revision().unwrap(), revision);
        assert_eq!(state(&reopened), before);
    }
}

#[test]
fn accepting_detections_keeps_the_dismissals_that_do_not_intervene() {
    let mut fixture = detached_fixture();
    let page = fixture.page_id(1);
    let Fixture { project, ids, .. } = &mut fixture;
    let whole = [panel_detection(0.0, 0.0, 1000.0, 1400.0)];
    let wrong = detect_panels(project, ids, page, &whole).created[0].id();
    edit(project, |writer| writer.discard_panel(wrong));
    let drawn = draw_panels(project, ids, page, &[rect(0.0, 0.0, 1000.0, 700.0)]);
    // División de la dibujada, dentro también de la descartada.
    let halves = [
        panel_detection(0.0, 0.0, 500.0, 700.0),
        panel_detection(500.0, 0.0, 500.0, 700.0),
    ];
    let conflicts = detect_panels(project, ids, page, &halves).conflicts;
    assert_eq!(conflicts.len(), 1);
    let created = edit(project, |writer| {
        writer.resolve_panel_conflict(drawn[0], ConflictResolution::AcceptDetections, ids)
    })
    .value
    .created;
    let accepted = state(project);
    assert_eq!(dismissed(project, page), [wrong]);
    for _ in 0..2 {
        let changes = detect_panels(project, ids, page, &halves);
        assert_no_changes(&changes);
        assert_eq!(state(project), accepted);
    }
    assert_eq!(panel_ids(project, page), created);
    // La descartada sigue sin volver.
    assert!(detect_panels(project, ids, page, &whole).created.is_empty());
}

/// Sin decisión del editor sobre su viñeta, las regiones se ordenan con las
/// viñetas aceptadas y la siguiente detección se las asocia. Deshacer y rehacer
/// restauran viñeta y ordinales.
#[test]
fn accepting_panels_moves_the_regions_that_follow_the_geometry() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(1);
    let left = fixture.content.pages[1].regions[0].id();
    let Fixture { project, ids, .. } = &mut fixture;
    // Más abajo que `left` (50, 50), pero en la mitad derecha.
    let second = TextRegion::new(
        RegionId::generate(ids),
        page,
        Tracked::human(
            RegionGeometry::from_bbox(rect(700.0, 400.0, 100.0, 100.0)),
            None,
        ),
        Tracked::human(RegionKind::DialogueBubble, None),
        0,
    )
    .unwrap();
    let right = second.id();
    edit(project, |writer| {
        writer.put_region(&second)?;
        writer.renumber(page)
    });
    let whole = draw_panels(project, ids, page, &[rect(0.0, 0.0, 1000.0, 700.0)])[0];
    // Viñeta, nunca del editor, y ordinal de cada región.
    let placed = |project: &Project| {
        [left, right].map(|id| {
            let region = region(project, id).unwrap();
            assert!(region.panel_id().is_pure_proposal());
            (region.panel_id().value().copied(), region.reading_order())
        })
    };
    let together = [(Some(whole), 0), (Some(whole), 1)];
    detect_panels(
        project,
        ids,
        page,
        &[panel_detection(0.0, 0.0, 1000.0, 700.0)],
    );
    assert_eq!(placed(project), together);

    let halves = [
        panel_detection(0.0, 0.0, 490.0, 700.0),
        panel_detection(510.0, 0.0, 490.0, 700.0),
    ];
    let conflicts = detect_panels(project, ids, page, &halves).conflicts;
    assert_eq!(conflicts.len(), 1);
    assert_eq!(placed(project), together);
    let conflicted = state(project);

    edit(project, |writer| {
        writer.resolve_panel_conflict(whole, ConflictResolution::AcceptDetections, ids)
    });
    let accepted = state(project);
    // La viñeta archivada se retira y el orden ya es el de las nuevas.
    let loose = [(None, 1), (None, 0)];
    assert_eq!(placed(project), loose);
    undo(project).unwrap();
    assert_eq!(placed(project), together);
    assert_eq!(state(project), conflicted);
    redo(project).unwrap();
    assert_eq!(placed(project), loose);
    assert_eq!(state(project), accepted);

    detect_panels(project, ids, page, &halves);
    let panel_at = |x: f32| {
        let panels = &accepted.0.pages[1].panels;
        let found = panels
            .iter()
            .find(|panel| panel.geometry().value().bbox().x() == x);
        Some(found.unwrap().id())
    };
    assert_eq!(placed(project), [(panel_at(0.0), 1), (panel_at(510.0), 0)]);
}

#[test]
fn accepting_a_detection_withdraws_the_dismissal_that_would_absorb_it() {
    let mut fixture = detached_fixture();
    let page = fixture.page_id(1);
    let (wrong, drawn, detections) = dismissed_conflict(&mut fixture);
    let Fixture { project, ids, .. } = &mut fixture;
    let conflicted = state(project);
    edit(project, |writer| {
        writer.resolve_panel_conflict(drawn, ConflictResolution::AcceptDetections, ids)
    });
    let accepted = state(project);
    let check = |project: &mut Project, ids: &mut SequentialIdGenerator| {
        assert!(dismissed(project, page).is_empty());
        let changes = detect_panels(project, ids, page, &detections);
        assert!(changes.created.is_empty() && changes.conflicts.is_empty());
        assert_eq!(state(project), accepted);
    };
    check(project, ids);
    undo(project).unwrap();
    assert_eq!(state(project), conflicted);
    assert_eq!(dismissed(project, page), [wrong]);
    redo(project).unwrap();
    check(project, ids);

    // Con la viñeta descartada ya restaurada no se puede reponer su descarte.
    outside(project, |writer| writer.restore_panel(wrong));
    assert_rejected(
        project,
        StoreError::LaterChange {
            element: ElementRef::Panel(wrong),
            field: EditorialField::Existence,
        },
        undo,
    );
}

#[test]
fn undoing_a_panel_with_a_later_human_association_is_a_conflict() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(1);
    let associated = fixture.content.pages[1].regions[0].id();
    let panel = Panel::new(
        PanelId::generate(&mut fixture.ids),
        page,
        Tracked::human(
            RegionGeometry::from_bbox(rect(0.0, 0.0, 1000.0, 600.0)),
            None,
        ),
        0,
    );
    let project = &mut fixture.project;
    edit(project, |writer| {
        writer.put_panel(&panel)?;
        writer.renumber(page)
    });
    outside(project, |writer| {
        writer.update_region(associated, |region| {
            region.panel_id_mut().set_by_human(panel.id(), None);
            Ok(())
        })
    });
    assert_rejected(
        project,
        StoreError::LaterChange {
            element: ElementRef::Region(associated),
            field: EditorialField::Panel,
        },
        undo,
    );
}

// ---------------------------------------------------------------------------
// Regiones descartadas

fn detect_regions(
    project: &mut Project,
    ids: &mut SequentialIdGenerator,
    page: PageId,
    detections: &[RegionDetection],
) -> RegionChanges {
    pipeline(project, |writer| {
        let changes = writer.reconcile_regions(page, detections.to_vec(), ids)?;
        assert_eq!(writer.lost_detections(), &LostDetections::default());
        Ok(changes)
    })
}

fn human_box(ids: &mut SequentialIdGenerator, page: PageId, bbox: Rect) -> TextRegion {
    TextRegion::new(
        RegionId::generate(ids),
        page,
        Tracked::human(RegionGeometry::from_bbox(bbox), None),
        Tracked::human(RegionKind::NarrationBox, None),
        0,
    )
    .unwrap()
}

fn region_ids(project: &Project, page: PageId) -> Vec<RegionId> {
    let content = project.page(page).unwrap().0;
    content.regions.iter().map(TextRegion::id).collect()
}

fn dismissed_regions(project: &Project, page: PageId) -> Vec<RegionId> {
    let regions = project.dismissed_regions(page).unwrap().0;
    regions.iter().map(TextRegion::id).collect()
}

/// Guarda la unidad `detect` de la página. `with_result` indica si conserva el
/// resultado de una ejecución, como hace el pipeline tras un fallo.
fn put_detect(project: &mut Project, page: PageId, status: UnitStatus, with_result: bool) {
    let unit = UnitState {
        stage: StageKind::Detect,
        scope: UnitScope::Page(page),
        status,
        input_key: (status != UnitStatus::Pending).then(|| hash(240)),
    };
    let result = if with_result {
        UnitResult::Digest(hash(241))
    } else {
        UnitResult::None
    };
    pipeline(project, |writer| writer.put_unit_state(&unit, &[], result));
}

/// Añade a la página 1 dos regiones detectadas. Las detecciones repiten también
/// las regiones que ya tenía.
fn detected_page(fixture: &mut Fixture) -> (PageId, [RegionId; 2], Vec<RegionDetection>) {
    let page = fixture.page_id(1);
    let Fixture { project, ids, .. } = fixture;
    let previous = project.page(page).unwrap().0.regions;
    let boxes = previous
        .iter()
        .map(|region| region.geometry().value().bbox());
    let detections: Vec<_> = [
        rect(100.0, 900.0, 200.0, 100.0),
        rect(100.0, 1100.0, 200.0, 100.0),
    ]
    .into_iter()
    .chain(boxes)
    .map(|bbox| detection(bbox.x(), bbox.y(), bbox.width(), bbox.height()))
    .collect();
    let changes = detect_regions(project, ids, page, &detections);
    assert!(changes.archived.is_empty() && changes.conflicts.is_empty());
    put_detect(project, page, UnitStatus::Current, true);
    let created: Vec<_> = changes.created.iter().map(TextRegion::id).collect();
    (page, created.try_into().unwrap(), detections)
}

fn is_unchanged(changes: &RegionChanges) -> bool {
    changes.updated.is_empty()
        && changes.created.is_empty()
        && changes.archived.is_empty()
        && changes.archived_notes.is_empty()
        && changes.conflicts.is_empty()
}

/// Decisión del usuario del 2026-12-31 (§4.4).
#[test]
fn a_region_archived_by_the_editor_does_not_come_back() {
    let mut fixture = detached_fixture();
    let (page, [wrong, kept], detections) = detected_page(&mut fixture);
    let Fixture {
        project, ids, root, ..
    } = &mut fixture;
    // Tampoco corregida a mano.
    outside(project, |writer| {
        writer.update_region(wrong, |region| {
            let geometry = region.geometry().value().clone();
            region.geometry_mut().set_by_human(geometry, None);
            region
                .kind_mut()
                .set_by_human(RegionKind::NarrationBox, None);
            Ok(())
        })
    });
    let before = state(project);

    edit(project, |writer| writer.discard_region(wrong));
    let discarded = state(project);
    let check = |project: &Project| {
        assert!(region_ids(project, page).contains(&kept));
        assert!(!region_ids(project, page).contains(&wrong));
        assert_eq!(dismissed_regions(project, page), [wrong]);
    };
    check(project);
    let record = project.history().unwrap().pop().unwrap();
    let mut changes = record.changes.iter();
    let change = changes
        .rfind(|change| change.entity_id == wrong.to_string())
        .unwrap();
    assert!(change.after_archived && change.after_dismissed);
    // Tras reabrir, repetir la detección dos veces no cambia nada.
    for _ in 0..2 {
        let (mut reopened, _) = Project::open(&*root).unwrap();
        let revision = reopened.revision().unwrap();
        let changes = detect_regions(&mut reopened, ids, page, &detections);
        assert!(is_unchanged(&changes), "{changes:?}");
        assert_eq!(reopened.revision().unwrap(), revision);
        check(&reopened);
    }

    // Deshacer retira el descarte y rehacer lo repone.
    for _ in 0..2 {
        undo(project).unwrap();
        assert_eq!(state(project), before);
        assert!(dismissed_regions(project, page).is_empty());
        redo(project).unwrap();
        assert_eq!(state(project), discarded);
        check(project);
    }
    // Restaurarla también lo retira.
    outside(project, |writer| writer.restore_region(wrong));
    assert!(dismissed_regions(project, page).is_empty());
    let changes = detect_regions(project, ids, page, &detections);
    assert!(changes.created.is_empty() && changes.archived.is_empty());
    assert!(region_ids(project, page).contains(&wrong));
}

/// Cuenta que la página se haya detectado alguna vez, no el estado de la
/// unidad: tras un fallo o si hay que repetirla, conserva el resultado anterior.
#[test]
fn a_drawn_region_is_dismissed_only_if_its_page_was_detected() {
    use UnitStatus::{Current, Failed, Pending, Stale};
    let cases = [
        (None, false),
        (Some((Pending, false)), false),
        (Some((Failed, false)), false),
        (Some((Pending, true)), true),
        (Some((Failed, true)), true),
        (Some((Stale, false)), true),
        (Some((Current, true)), true),
    ];
    for (detect, expected) in cases {
        let mut fixture = detached_fixture();
        let page = fixture.page_id(1);
        let other = fixture.page_id(0);
        let drawn = human_region(&mut fixture, page, 1000.0);
        let project = &mut fixture.project;
        // La otra página no cuenta.
        put_detect(project, other, Current, true);
        if let Some((status, with_result)) = detect {
            put_detect(project, page, status, with_result);
        }
        edit(project, |writer| {
            writer.put_region(&drawn)?;
            writer.renumber(page)
        });
        edit(project, |writer| writer.discard_region(drawn.id()));
        let dismissed = dismissed_regions(project, page);
        assert_eq!(dismissed == [drawn.id()], expected, "{detect:?}");
        assert_eq!(dismissed.is_empty(), !expected, "{detect:?}");
    }
}

/// Las etapas y deshacer una creación archivan sin descartar.
#[test]
fn stages_and_undone_creations_do_not_dismiss_regions() {
    let mut fixture = detached_fixture();
    let (page, detected, detections) = detected_page(&mut fixture);
    let undone = human_region(&mut fixture, page, 1300.0);
    let Fixture { project, ids, .. } = &mut fixture;
    let archived = detect_regions(project, ids, page, &detections[2..]).archived;
    assert_eq!(archived, detected);
    assert!(dismissed_regions(project, page).is_empty());
    let created = detect_regions(project, ids, page, &detections).created;
    assert_eq!(created.len(), 2);

    edit(project, |writer| {
        writer.put_region(&undone)?;
        writer.renumber(page)
    });
    undo(project).unwrap();
    assert!(dismissed_regions(project, page).is_empty());
    let mut detections = detections;
    detections.push(detection(400.0, 1300.0, 80.0, 40.0));
    let created = detect_regions(project, ids, page, &detections).created;
    assert_eq!(created.len(), 1);
}

/// Aceptar las detecciones no descarta la región que sustituyen, y conserva los
/// descartes que no intervienen en ellas.
#[test]
fn accepting_region_detections_only_withdraws_the_dismissals_in_their_way() {
    let mut fixture = detached_fixture();
    let (page, [wrong, other], detections) = detected_page(&mut fixture);
    let Fixture { project, ids, .. } = &mut fixture;
    edit(project, |writer| writer.discard_region(wrong));
    edit(project, |writer| writer.discard_region(other));
    // Más estrecha que la descartada, y el detector la divide en dos.
    let drawn = TextRegion::new(
        RegionId::generate(ids),
        page,
        Tracked::human(
            RegionGeometry::from_bbox(rect(100.0, 900.0, 200.0, 60.0)),
            None,
        ),
        Tracked::human(RegionKind::NarrationBox, None),
        0,
    )
    .unwrap();
    edit(project, |writer| {
        writer.put_region(&drawn)?;
        writer.renumber(page)
    });
    let mut halves = vec![
        detection(100.0, 900.0, 100.0, 60.0),
        detection(200.0, 900.0, 100.0, 60.0),
    ];
    halves.extend_from_slice(&detections[2..]);
    let conflicts = detect_regions(project, ids, page, &halves).conflicts;
    assert_eq!(conflicts.len(), 1);
    let resolved = edit(project, |writer| {
        writer.resolve_region_conflict(drawn.id(), ConflictResolution::AcceptDetections, ids)
    })
    .value;
    assert_eq!(resolved.archived, [drawn.id()]);
    assert_eq!(dismissed_regions(project, page), [wrong, other]);
    for _ in 0..2 {
        let changes = detect_regions(project, ids, page, &halves);
        assert!(is_unchanged(&changes), "{changes:?}");
    }
    // Las descartadas siguen sin volver.
    let changes = detect_regions(project, ids, page, &detections);
    assert!(changes.created.is_empty());
}

#[test]
fn accepted_region_detections_are_not_absorbed_by_dismissed_ones() {
    let mut fixture = detached_fixture();
    let (page, [wrong, _], detections) = detected_page(&mut fixture);
    let Fixture { project, ids, .. } = &mut fixture;
    edit(project, |writer| writer.discard_region(wrong));
    // Dibujada justo encima de la descartada: el empate es un conflicto.
    let drawn = TextRegion::new(
        RegionId::generate(ids),
        page,
        Tracked::human(
            RegionGeometry::from_bbox(rect(100.0, 900.0, 200.0, 100.0)),
            None,
        ),
        Tracked::human(RegionKind::NarrationBox, None),
        0,
    )
    .unwrap();
    edit(project, |writer| {
        writer.put_region(&drawn)?;
        writer.renumber(page)
    });
    let conflicts = detect_regions(project, ids, page, &detections).conflicts;
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].existing, [drawn.id()]);
    let conflicted = state(project);

    let accepted = edit(project, |writer| {
        writer.resolve_region_conflict(drawn.id(), ConflictResolution::AcceptDetections, ids)
    });
    let after = state(project);
    let check = |project: &mut Project, ids: &mut SequentialIdGenerator| {
        // Ni la que estorbaba ni la que sustituyen las detecciones.
        assert!(dismissed_regions(project, page).is_empty());
        assert!(region_ids(project, page).contains(&accepted.value.created[0]));
        let changes = detect_regions(project, ids, page, &detections);
        assert!(is_unchanged(&changes), "{changes:?}");
        assert_eq!(state(project), after);
    };
    check(project, ids);
    undo(project).unwrap();
    assert_eq!(state(project), conflicted);
    assert_eq!(dismissed_regions(project, page), [wrong]);
    redo(project).unwrap();
    check(project, ids);

    // Con la región descartada ya restaurada no se puede reponer su descarte.
    outside(project, |writer| writer.restore_region(wrong));
    assert_rejected(
        project,
        StoreError::LaterChange {
            element: ElementRef::Region(wrong),
            field: EditorialField::Existence,
        },
        undo,
    );
}

/// Decisión del usuario del 2026-12-31 (§4.4): al borrar una caja que el detector
/// había dividido aparecen los textos que encontró dentro.
#[test]
fn archiving_a_split_region_lets_its_parts_appear() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(0);
    let id = split_region(&mut fixture, 0);
    put_detect(&mut fixture.project, page, UnitStatus::Current, true);
    let conflicts = fixture.project.conflicts(page).unwrap().0.regions;
    let mut detections: Vec<_> = conflicts[0]
        .proposals
        .iter()
        .map(|proposal| proposal.detection.clone())
        .collect();
    detections.extend(fixture.content.pages[0].regions[1..].iter().map(|other| {
        let bbox = other.geometry().value().bbox();
        detection(bbox.x(), bbox.y(), bbox.width(), bbox.height())
    }));
    let Fixture { project, ids, .. } = &mut fixture;
    let conflicted = state(project);
    edit(project, |writer| writer.discard_region(id));
    let archived = state(project);
    assert!(dismissed_regions(project, page).is_empty());
    undo(project).unwrap();
    assert_eq!(state(project), conflicted);
    redo(project).unwrap();
    assert_eq!(state(project), archived);

    let created = detect_regions(project, ids, page, &detections).created;
    assert_eq!(created.len(), 2);
    // Borrar una de las partes sí la descarta.
    let part = created[0].id();
    edit(project, |writer| writer.discard_region(part));
    assert_eq!(dismissed_regions(project, page), [part]);
    let changes = detect_regions(project, ids, page, &detections);
    assert!(changes.created.is_empty());
}

/// Con una sola detección pendiente dentro, lo encontrado es el mismo texto que
/// se borra: queda descartada.
#[test]
fn archiving_a_region_in_conflict_with_one_detection_dismisses_it() {
    let mut fixture = detached_fixture();
    let (page, _, mut detections) = detected_page(&mut fixture);
    let Fixture { project, ids, .. } = &mut fixture;
    let drawn = [
        rect(400.0, 900.0, 200.0, 100.0),
        rect(400.0, 1000.0, 200.0, 40.0),
    ]
    .map(|bbox| human_box(ids, page, bbox));
    edit(project, |writer| {
        for region in &drawn {
            writer.put_region(region)?;
        }
        writer.renumber(page)
    });
    // Una fusión de las dos, que se parece más a la primera.
    detections.push(detection(400.0, 900.0, 200.0, 140.0));
    let conflicts = detect_regions(project, ids, page, &detections).conflicts;
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].proposals.len(), 1);
    let [first, second] = drawn.map(|region| region.id());
    edit(project, |writer| writer.discard_region(first));
    assert_eq!(dismissed_regions(project, page), [first]);
    let changes = detect_regions(project, ids, page, &detections);
    assert!(changes.created.is_empty() && changes.conflicts.is_empty());
    assert!(region_ids(project, page).contains(&second));
}

/// Solo cuentan las detecciones que coinciden con la región: las de una vecina
/// del mismo conflicto no la dividen.
#[test]
fn detections_of_a_neighbour_do_not_count_as_a_split() {
    let mut fixture = detached_fixture();
    let (page, _, mut detections) = detected_page(&mut fixture);
    let Fixture { project, ids, .. } = &mut fixture;
    let drawn = [
        rect(400.0, 900.0, 200.0, 100.0),
        rect(600.0, 900.0, 200.0, 100.0),
    ]
    .map(|bbox| human_box(ids, page, bbox));
    edit(project, |writer| {
        for region in &drawn {
            writer.put_region(region)?;
        }
        writer.renumber(page)
    });
    detections.push(detection(400.0, 900.0, 300.0, 100.0));
    detections.push(detection(650.0, 900.0, 150.0, 100.0));
    let conflicts = detect_regions(project, ids, page, &detections).conflicts;
    assert_eq!(conflicts.len(), 1);
    assert_eq!(
        (conflicts[0].existing.len(), conflicts[0].proposals.len()),
        (2, 2)
    );
    let [first, second] = drawn.map(|region| region.id());
    edit(project, |writer| writer.discard_region(first));
    assert_eq!(dismissed_regions(project, page), [first]);
    let changes = detect_regions(project, ids, page, &detections);
    assert!(changes.created.is_empty() && changes.conflicts.is_empty());
    assert!(region_ids(project, page).contains(&second));
}

/// Hasta la versión 7, archivar una región no la descartaba.
#[test]
fn a_version_7_project_keeps_its_archived_regions_undismissed() {
    let mut fixture = detached_fixture();
    let (page, [wrong, _], detections) = detected_page(&mut fixture);
    let Fixture { project, ids, .. } = &mut fixture;
    let panel = detect_panels(
        project,
        ids,
        page,
        &[panel_detection(0.0, 0.0, 900.0, 800.0)],
    )
    .created[0]
        .id();
    outside(project, |writer| writer.archive_region(wrong));
    edit(project, |writer| writer.discard_panel(panel));
    let before = state(project);
    let archived = project.archived_regions(page).unwrap();
    let records = project.history().unwrap();
    common::downgrade(&fixture.root, 7);
    assert_eq!(common::schema_version(&fixture.root), 7);

    let mut ids = SequentialIdGenerator::new(1_990_000_000_000);
    let (_directory, root, mut project, report, _) = fixture.reopen();
    assert!(report.is_clean());
    assert_eq!(
        common::schema_version(&root),
        DatabaseKind::Project.schema_version()
    );
    assert_eq!(state(&project), before);
    assert_eq!(project.archived_regions(page).unwrap(), archived);
    assert_eq!(project.history().unwrap(), records);
    assert!(dismissed_regions(&project, page).is_empty());
    assert_eq!(dismissed(&project, page), [panel]);
    let changes = detect_regions(&mut project, &mut ids, page, &detections);
    assert_eq!(changes.created.len(), 1);
    // La base rechaza una región activa y descartada.
    drop(project);
    let raw = rusqlite::Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    for table in ["regions", "panels"] {
        let sql = format!("UPDATE {table} SET dismissed = 1 WHERE archived_revision IS NULL");
        assert!(raw.execute_batch(&sql).is_err(), "{table}");
    }
}

// ---------------------------------------------------------------------------
// Archivar en conflicto

/// Páginas que quedan por detectar tras un comando.
fn lost_regions(page: PageId) -> LostDetections {
    LostDetections {
        regions: [page].into(),
        ..LostDetections::default()
    }
}

#[test]
fn archiving_a_region_in_conflict_reports_its_lost_detections() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(0);
    let note = fixture.content.notes[0].id();
    let id = split_region(&mut fixture, 0);
    let conflicted = state(&fixture.project);
    let project = &mut fixture.project;
    let lost = |writer: &mut ChapterWriter<'_>| Ok(writer.lost_detections().clone());

    let archived = edit(project, |writer| {
        assert_eq!(writer.discard_region(id)?, [note]);
        lost(writer)
    });
    assert_eq!(archived.value, lost_regions(page));
    let after = state(project);
    let record = project.history().unwrap().pop().unwrap();
    assert!(record.conflicts[0].proposals_lost);
    let undone = undo_with(project, &mut |writer| lost(writer)).unwrap();
    assert_eq!(undone.value, LostDetections::default());
    assert_eq!(state(project), conflicted);
    let redone = redo_with(project, &mut |writer| lost(writer)).unwrap();
    assert_eq!(redone.value, lost_regions(page));
    assert_eq!(state(project), after);

    // Restaurada fuera de la pila, ya no figura en ningún conflicto.
    outside(project, |writer| writer.restore_region(id));
    assert!(!state(project).0.pages[0].regions.is_empty());
    let restored = region(project, id).unwrap();
    assert!(!restored.issues().contains(&Issue::RegionConflict));
}

#[test]
fn resolving_a_conflict_loses_no_detections() {
    for resolution in [
        ConflictResolution::KeepExisting,
        ConflictResolution::AcceptDetections,
    ] {
        let mut fixture = ordered_fixture();
        let id = split_region(&mut fixture, 0);
        let Fixture { project, ids, .. } = &mut fixture;
        let none = |writer: &mut ChapterWriter<'_>| {
            assert_eq!(writer.lost_detections(), &LostDetections::default());
            Ok(())
        };
        edit(project, |writer| {
            writer.resolve_region_conflict(id, resolution, ids)?;
            none(writer)
        });
        undo_with(project, &mut |writer| none(writer)).unwrap();
        redo_with(project, &mut |writer| none(writer)).unwrap();
    }
}

#[test]
fn a_created_region_in_conflict_keeps_its_issue_in_step() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(1);
    let new_region = human_region(&mut fixture, page, 500.0);
    let Fixture { project, ids, .. } = &mut fixture;
    edit(project, |writer| {
        writer.put_region(&new_region)?;
        writer.renumber(page)
    });
    // Desaparece, y una detección parcial queda como propuesta del conflicto.
    let bbox = new_region.geometry().value().bbox();
    let half = detection(bbox.x(), bbox.y(), bbox.width() / 3.0, bbox.height());
    pipeline(project, |writer| {
        writer
            .reconcile_regions(page, vec![half.clone()], ids)
            .map(drop)
    });
    let in_conflict = |project: &Project| {
        let region = region(project, new_region.id()).unwrap();
        region.issues().contains(&Issue::RegionConflict)
    };
    assert!(in_conflict(project));
    state(project);
    let undone = undo_with(project, &mut |writer| Ok(writer.lost_detections().clone()));
    assert_eq!(undone.unwrap().value, lost_regions(page));
    state(project);
    redo(project).unwrap();
    state(project);
    assert!(!in_conflict(project));
}

#[test]
fn archiving_a_panel_in_conflict_reports_its_lost_detections() {
    let mut fixture = ordered_fixture();
    let page = fixture.page_id(1);
    let (_, drawn, _) = dismissed_conflict(&mut fixture);
    let project = &mut fixture.project;
    let expected = LostDetections {
        panels: [page].into(),
        ..LostDetections::default()
    };
    let archived = edit(project, |writer| {
        writer.discard_panel(drawn)?;
        Ok(writer.lost_detections().clone())
    });
    assert_eq!(archived.value, expected);
    undo(project).unwrap();
    let redone = redo_with(project, &mut |writer| Ok(writer.lost_detections().clone()));
    assert_eq!(redone.unwrap().value, expected);
}

#[test]
fn discarding_a_region_needs_the_pages_of_its_notes() {
    let mut fixture = ordered_fixture();
    let id = fixture.content.pages[0].regions[0].id();
    let first = fixture.content.notes[0].clone();
    let target = fixture.content.pages[1].regions[0].id();
    let page = RevisionScope::Page(fixture.page_id(0));
    let other = CulturalNote::new(
        NoteId::generate(&mut fixture.ids),
        first.chapter_id(),
        id,
        Tracked::from_proposal(llm("término")),
        Tracked::from_proposal(llm("N. del T.: Explicación.")),
        first.anchor().clone(),
        first.disposition().clone(),
    )
    .unwrap();
    let project = &mut fixture.project;
    // La primera nota es de la página; la segunda toca también la otra.
    outside(project, |writer| {
        writer.put_note(&other)?;
        writer.update_note(other.id(), |note| {
            note.anchor_mut()
                .set_by_human(NoteAnchor::Background { region_id: target }, None);
            Ok(())
        })
    });
    let expected = project.revisions().unwrap().expect([page]).unwrap();
    // Aunque el cierre ignore el error, no queda nada escrito.
    let committed = project
        .edit(expected, &command("region.archive"), |writer| {
            assert_eq!(writer.discard_region(id), Err(StoreError::UnguardedWrite));
            Ok(())
        })
        .unwrap();
    assert!(!committed.changed);
    let before = state(project);
    edit(project, |writer| writer.discard_region(id));
    assert!(
        !state(project).0.pages[0]
            .page
            .region_sequence()
            .contains(&id)
    );
    assert_rejected(
        project,
        StoreError::Archived {
            entity: "la región",
        },
        |project| try_edit(project, |writer| writer.discard_region(id)),
    );
    undo(project).unwrap();
    assert_eq!(state(project), before);
}

// ---------------------------------------------------------------------------
// Unidades de trabajo

/// Lote traducido, con salida y resultado.
fn translated(fixture: &mut Fixture) -> StoredUnit {
    let output = asset_ref(&fixture.asset("source-1"), AssetRole::SourceImage);
    let scope = UnitScope::Batch(vec![fixture.page_id(0), fixture.page_id(1)]);
    let unit = UnitState {
        stage: StageKind::Translate,
        scope,
        status: UnitStatus::Current,
        input_key: Some(hash(230)),
    };
    pipeline(&mut fixture.project, |writer| {
        writer.put_unit_state(&unit, &[output], UnitResult::Digest(hash(231)))
    });
    let stored = fixture.project.unit_states().unwrap().pop().unwrap();
    assert_eq!(stored.state, unit);
    stored
}

fn set_status(unit: &StoredUnit, status: UnitStatus) -> impl Fn(&mut ChapterWriter<'_>) + use<> {
    let unit = unit.clone();
    move |writer| {
        let state = UnitState {
            status,
            input_key: None,
            ..unit.state.clone()
        };
        writer
            .put_unit_state(&state, &unit.outputs, unit.result)
            .unwrap();
    }
}

fn units(project: &Project) -> Vec<StoredUnit> {
    common::stage_units(project)
}

#[test]
fn undo_restores_the_units_that_the_command_changed() {
    let mut fixture = ordered_fixture();
    let id = fixture.content.pages[0].regions[0].id();
    let unit = translated(&mut fixture);
    let stale = set_status(&unit, UnitStatus::Stale);
    let pending = set_status(&unit, UnitStatus::Pending);
    let budget = UnitState {
        stage: StageKind::Budget,
        scope: UnitScope::Region(id),
        status: UnitStatus::Pending,
        input_key: None,
    };
    let project = &mut fixture.project;
    edit(project, |writer| {
        set_translation(id, "uno")(writer)?;
        // Varias escrituras cuentan como una.
        pending(writer);
        stale(writer);
        writer.put_unit_state(&budget, &[], UnitResult::MaxChars(NonZeroU32::new(40)))
    });
    let after_first = units(project);
    assert_eq!(after_first.len(), 2);
    let record = project.history().unwrap().pop().unwrap();
    assert_eq!(record.units.len(), 3);
    assert_eq!(record.units[0].before, Some(unit.clone()));
    edit(project, |writer| {
        set_translation(id, "dos")(writer)?;
        pending(writer);
        Ok(())
    });
    let after_second = units(project);

    // Vuelven estado, clave, salidas, resultado y revisión, y la unidad que
    // creó el comando desaparece. Igual al repetirlo tras reabrir.
    for _ in 0..2 {
        let (mut project, _) = Project::open(&fixture.root).unwrap();
        undo(&mut project).unwrap();
        assert_eq!(units(&project), after_first);
        undo_with(&mut project, &mut |writer| {
            // Ya están repuestas cuando se calculan los efectos derivados.
            // Las dos primeras son las de importación de las páginas.
            assert_eq!(writer.units()?[2..], *std::slice::from_ref(&unit));
            Ok(())
        })
        .unwrap();
        assert_eq!(units(&project), std::slice::from_ref(&unit));
        redo(&mut project).unwrap();
        assert_eq!(units(&project), after_first);
        redo(&mut project).unwrap();
        assert_eq!(units(&project), after_second);
    }
    // El historial protege los recursos de los estados anteriores.
    let report = fixture.project.check_assets(CheckDepth::Full).unwrap();
    assert!(report.is_clean());
}

/// Un comando retira de una unidad su única salida: desde entonces solo el
/// historial de unidades usa ese recurso.
#[test]
fn the_unit_history_protects_and_reports_its_assets() {
    let mut fixture = ordered_fixture();
    let id = fixture.content.pages[0].regions[0].id();
    let page = fixture.page_id(0);
    let asset = fixture
        .project
        .assets()
        .publish(page, b"salida que solo usa el historial")
        .unwrap();
    let output = asset_ref(&asset, AssetRole::SourceImage);
    let unit = UnitState {
        stage: StageKind::Detect,
        scope: UnitScope::Page(page),
        status: UnitStatus::Current,
        input_key: Some(hash(240)),
    };
    let project = &mut fixture.project;
    pipeline(project, |writer| {
        writer.confirm_asset(&asset)?;
        writer.put_unit_state(&unit, &[output], UnitResult::None)
    });
    let produced = units(project);
    edit(project, |writer| {
        set_translation(id, "uno")(writer)?;
        let pending = UnitState {
            status: UnitStatus::Pending,
            input_key: None,
            ..unit.clone()
        };
        writer.put_unit_state(&pending, &[], UnitResult::None)
    });
    let (_directory, root, mut project, report, _) = fixture.reopen();
    assert!(report.is_clean());
    let path = common::asset_path(&root, &asset);
    let database = root.join(PROJECT_DATABASE);
    let hex = asset.fingerprint().to_hex().to_uppercase();
    let uses = |table: &str| -> i64 {
        let raw = rusqlite::Connection::open(&database).unwrap();
        let sql = format!("SELECT count(*) FROM {table} WHERE hex(fingerprint) = ?1");
        raw.query_row(&sql, [&hex], |row| row.get(0)).unwrap()
    };
    assert_eq!(uses("unit_event_assets"), 1);
    assert_eq!((uses("event_assets"), uses("work_unit_outputs")), (0, 0));

    // La limpieza lo conserva y al deshacer vuelve a ser la salida vigente.
    assert!(project.remove_orphans().unwrap().removed.is_empty());
    undo(&mut project).unwrap();
    assert_eq!(units(&project), produced);
    redo(&mut project).unwrap();

    // Si falta el archivo se informa, aunque no lo use el estado vigente.
    let moved = root.join("apartado");
    std::fs::rename(&path, &moved).unwrap();
    let problems = project.check_assets(CheckDepth::Quick).unwrap().problems;
    let problem = AssetProblem {
        asset: asset.key(),
        kind: AssetProblemKind::Missing,
        in_use: false,
    };
    assert_eq!(problems, [problem]);
    std::fs::rename(&moved, &path).unwrap();
    drop(project);

    // Sin su fila del registro, borrada fuera de Musubi, solo lo protege la
    // referencia del historial: ni es huérfano ni se borra.
    {
        let raw = rusqlite::Connection::open(&database).unwrap();
        let trigger: String = raw
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name = 'assets_immutable_delete'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        raw.execute_batch("PRAGMA foreign_keys = OFF; DROP TRIGGER assets_immutable_delete;")
            .unwrap();
        let removed = raw
            .execute("DELETE FROM assets WHERE hex(fingerprint) = ?1", [&hex])
            .unwrap();
        assert_eq!(removed, 1);
        raw.execute_batch(&trigger).unwrap();
    }
    let (mut project, report) = Project::open(&root).unwrap();
    assert!(report.orphans.is_empty(), "{report:?}");
    assert_eq!(
        project.remove_orphans().unwrap_err(),
        StoreError::IntegrityCheckFailed
    );
    assert!(path.is_file());
}

#[test]
fn undo_does_not_touch_a_unit_that_changed_later() {
    // El pipeline la envía otra vez. En el último caso, otra causa la deja
    // obsoleta: el estado es el que dejó el comando, pero no el mismo resultado.
    for later in [
        &[UnitStatus::Uncertain][..],
        &[UnitStatus::Uncertain, UnitStatus::Current],
        &[UnitStatus::Current, UnitStatus::Stale],
    ] {
        let mut fixture = ordered_fixture();
        let id = fixture.content.pages[0].regions[0].id();
        let unit = translated(&mut fixture);
        let project = &mut fixture.project;
        edit(project, |writer| {
            set_translation(id, "uno")(writer)?;
            set_status(&unit, UnitStatus::Stale)(writer);
            Ok(())
        });
        for status in later {
            pipeline(project, |writer| {
                set_status(&unit, *status)(writer);
                Ok(())
            });
        }
        let changed = units(project);
        undo(project).unwrap();
        assert_eq!(units(project), changed, "{later:?}");
        redo(project).unwrap();
        assert_eq!(units(project), changed, "{later:?}");
    }
}

#[test]
fn undo_also_reverts_what_redo_derived() {
    let mut fixture = ordered_fixture();
    let id = fixture.content.pages[0].regions[0].id();
    let unit = translated(&mut fixture);
    let stale = set_status(&unit, UnitStatus::Stale);
    let project = &mut fixture.project;
    edit(project, set_translation(id, "uno"));
    undo(project).unwrap();
    redo_with(project, &mut |writer| {
        stale(writer);
        Ok(())
    })
    .unwrap();
    assert_ne!(units(project), std::slice::from_ref(&unit));
    undo(project).unwrap();
    assert_eq!(units(project), [unit]);
}

// ---------------------------------------------------------------------------
// Lectura acotada y migración con contenido

#[test]
fn the_next_edits_and_a_bounded_history_match_the_whole_stack() {
    let mut fixture = ordered_fixture();
    let id = fixture.content.pages[0].regions[0].id();
    let project = &mut fixture.project;
    assert_eq!(project.next_edits().unwrap().0, NextEdits::default());
    for value in ["uno", "dos", "tres", "cuatro", "cinco"] {
        edit(project, set_translation(id, value));
    }
    undo(project).unwrap();
    undo(project).unwrap();
    let (all, revisions) = project.editorial_history(usize::MAX).unwrap();
    assert_eq!((all.undo.len(), all.redo.len()), (3, 2));
    let (next, seen) = project.next_edits().unwrap();
    assert_eq!(seen, revisions);
    assert_eq!(next.undo.as_ref(), all.next_undo());
    assert_eq!(next.redo.as_ref(), all.next_redo());
    for limit in 0..4 {
        let (some, _) = project.editorial_history(limit).unwrap();
        assert_eq!(some.undo, all.undo[3 - limit.min(3)..]);
        assert_eq!(some.redo, all.redo[2 - limit.min(2)..]);
    }
}

#[test]
fn a_version_2_project_keeps_results_conflicts_and_archived_elements() {
    let mut fixture = detached_fixture();
    let page = fixture.page_id(0);
    let other = fixture.page_id(1);
    let unit = translated(&mut fixture);
    let id = split_region(&mut fixture, 0);
    let Fixture { project, ids, .. } = &mut fixture;
    let detections = [panel_detection(0.0, 0.0, 1000.0, 600.0)];
    let panel = detect_panels(project, ids, other, &detections).created[0].id();
    outside(project, |writer| writer.archive_panel(panel));
    let before = state(project);
    let archived = project.archived_panels(other).unwrap();
    let records = project.history().unwrap();
    common::downgrade(&fixture.root, 2);

    let (_directory, _root, mut project, report, _) = fixture.reopen();
    assert!(report.is_clean());
    assert_eq!(state(&project), before);
    assert!(!before.1[0].is_empty());
    assert_eq!(units(&project), [unit]);
    assert_eq!(project.archived_panels(other).unwrap(), archived);
    // Archivar antes de esta versión no descartaba la viñeta.
    assert!(dismissed(&project, other).is_empty());
    assert_eq!(project.history().unwrap(), records);

    let mut ids = SequentialIdGenerator::new(1_990_000_000_000);
    edit(&mut project, |writer| {
        writer.resolve_region_conflict(id, ConflictResolution::KeepExisting, &mut ids)
    });
    assert!(project.conflicts(page).unwrap().0.is_empty());
    undo(&mut project).unwrap();
    assert_eq!(state(&project), before);
}

// ---------------------------------------------------------------------------
// Propiedades

#[derive(Debug, Clone)]
enum Step {
    Edit(usize, u8),
    Undo,
    Redo,
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        5 => (0_usize..14, any::<u8>()).prop_map(|(kind, value)| Step::Edit(kind, value)),
        2 => Just(Step::Undo),
        1 => Just(Step::Redo),
    ]
}

/// Edición elegida al azar. Puede no cambiar nada o ser inválida, y entonces
/// no debe dejar rastro.
fn random_edit(fixture: &mut Fixture, kind: usize, value: u8) -> Commit<()> {
    let (content, _) = fixture.project.load().unwrap();
    let page = &content.pages[usize::from(value) % 2];
    let page_id = page.page.id();
    let region = page
        .regions
        .get(usize::from(value / 2) % page.regions.len().max(1))
        .map(TextRegion::id);
    let archived = fixture.project.archived_regions(page_id).unwrap().0;
    let note = content
        .notes
        .get(usize::from(value) % content.notes.len().max(1))
        .map(CulturalNote::id);
    let new = human_region(fixture, page_id, f32::from(value) * 5.0);
    let patch = CleanPatch {
        id: PatchId::generate(&mut fixture.ids),
        ..fixture.content.patches[usize::from(value) % 2]
    };
    let value_text = text(&format!("texto {value}"));
    try_edit(&mut fixture.project, |writer| {
        match (kind, region) {
            (0..=5, Some(id)) => writer.update_region(id, |region| {
                match kind {
                    0 => region.translation_mut().set_by_human(value_text, None),
                    1 => region.source_text_mut().clear_by_human(Some(hash(value))),
                    2 => drop(region.translation_mut().reenable_proposals()),
                    3 => region.geometry_mut().set_by_human(
                        RegionGeometry::from_bbox(rect(f32::from(value), 40.0, 60.0, 60.0)),
                        None,
                    ),
                    4 => region.approve(hash(value), hash(value))?,
                    _ => region.kind_mut().set_by_human(
                        RegionKind::ALL[usize::from(value) % RegionKind::ALL.len()],
                        None,
                    ),
                }
                Ok(())
            })?,
            (6, _) => writer.put_region(&new)?,
            (7, Some(id)) => drop(writer.discard_region(id)?),
            (8, _) => writer.update_page(page_id, |page| {
                let mut sequence = page.region_sequence().to_vec();
                sequence.reverse();
                sequence.truncate(usize::from(value) % 3);
                page.set_region_sequence_by_human(sequence);
                Ok(())
            })?,
            (9, _) if note.is_some() => writer.update_note(note.unwrap(), |note| {
                note.explanation_mut().set_by_human(value_text, None);
                note.withdraw_review();
                Ok(())
            })?,
            (10, _) => writer.put_patch(&patch)?,
            (11, _) => {
                if let Some(panel) = page.panels.first() {
                    writer.discard_panel(panel.id())?;
                }
            }
            // Un comando que también cambia una unidad.
            (12, Some(id)) => {
                set_translation(id, &format!("con unidad {value}"))(writer)?;
                let unit = UnitState {
                    stage: StageKind::Budget,
                    scope: UnitScope::Page(page_id),
                    status: UnitStatus::Current,
                    input_key: Some(hash(value)),
                };
                writer.put_unit_state(&unit, &[], UnitResult::Digest(hash(value)))?;
            }
            _ => {
                if let Some(region) = archived.first() {
                    writer.restore_region(region.value.id())?;
                }
            }
        }
        writer.renumber(page_id)
    })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 40,
        ..proptest_config("proptest-regressions/tests/editorial_history.txt")
    })]

    /// Un recorrido aleatorio de ediciones, deshacer y rehacer coincide con un
    /// modelo que guarda el estado completo de cada paso. Al final, deshacer
    /// todo recupera el contenido inicial y rehacerlo, el final.
    #[test]
    fn undoing_everything_recovers_the_start_and_redoing_it_the_end(
        steps in prop::collection::vec(step(), 1..25),
    ) {
        let mut fixture = ordered_fixture();
        // Con una página detectada, borrar una región la descarta; con la otra, no.
        let detected = fixture.page_id(0);
        put_detect(&mut fixture.project, detected, UnitStatus::Current, true);
        let mut states = vec![state(&fixture.project)];
        let mut position = 0;
        for step in steps {
            match step {
                Step::Edit(kind, value) => {
                    let before = history(&fixture.project);
                    match random_edit(&mut fixture, kind, value) {
                        Ok(committed) if committed.changed => {
                            states.truncate(position + 1);
                            states.push(state(&fixture.project));
                            position += 1;
                        }
                        Ok(_) => prop_assert_eq!(history(&fixture.project), before),
                        Err(error) => {
                            prop_assert_eq!(error.origin(), ErrorOrigin::Content);
                            prop_assert_eq!(history(&fixture.project), before);
                        }
                    }
                }
                Step::Undo if position > 0 => {
                    undo(&mut fixture.project).unwrap();
                    position -= 1;
                }
                Step::Redo if position + 1 < states.len() => {
                    redo(&mut fixture.project).unwrap();
                    position += 1;
                }
                Step::Undo | Step::Redo => {}
            }
            prop_assert_eq!(&state(&fixture.project), &states[position]);
        }
        let (_directory, _root, mut project, ..) = fixture.reopen();
        prop_assert_eq!(history(&project).undo.len(), position);
        for expected in states[..position].iter().rev() {
            undo(&mut project).unwrap();
            prop_assert_eq!(&state(&project), expected);
        }
        for expected in &states[1..] {
            redo(&mut project).unwrap();
            prop_assert_eq!(&state(&project), expected);
        }
        prop_assert!(history(&project).redo.is_empty());
    }
}
