//! Plazas de importación: reserva única, confirmación y fallo por página,
//! inmutabilidad de lo confirmado, concurrencia y migración (§6.3).

mod common;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Barrier;

use common::{asset_path, asset_ref, command, hash};
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::{PageFailure, PageNotices, UnsupportedVariant};
use musubi_domain::{
    AssetRole, ChapterId, EditorialText, Fingerprint, Page, PageContent, PageId, Proposal,
    RegionGeometry, RegionId, RegionKind, ResolutionOrigin, SequentialIdGenerator, StageKind,
    TextRegion, Tracked, UnitResult, UnitScope, UnitState, UnitStatus,
};
use musubi_store::{
    AssetPublisher, ChapterWriter, CheckDepth, Committed, ConstraintKind, DatabaseFailure,
    DatabaseKind, ErrorOrigin, ImportSlot, ImportState, PROJECT_DATABASE, Precondition, Project,
    ProjectRevision, PublishedAsset, RevisionScope, StoreError, StoredUnit,
};
use rusqlite::Connection;

/// Versión que deja la apertura de cualquier proyecto anterior.
const LATEST: i64 = DatabaseKind::Project.schema_version();

const DAMAGED: PageFailure = PageFailure::Damaged(AdapterFailure::InvalidData);

type ImportWrite<'a> = dyn Fn(&mut ChapterWriter<'_>) -> Result<(), StoreError> + 'a;

/// Condición de la importación: del pipeline y sin alcances declarados.
fn import_guard() -> Precondition {
    Precondition::Pipeline(BTreeMap::new())
}

fn import<T>(
    project: &mut Project,
    write: impl FnOnce(&mut ChapterWriter<'_>) -> Result<T, StoreError>,
) -> Result<Committed<ProjectRevision, T>, StoreError> {
    project.commit(import_guard(), &command("pipeline.ingest"), write)
}

/// Proyecto con las plazas de una importación reservadas y ninguna página.
struct Import {
    project: Project,
    root: PathBuf,
    chapter: ChapterId,
    pages: Vec<PageId>,
    ids: SequentialIdGenerator,
    _directory: tempfile::TempDir,
}

fn reserved(pages: usize) -> Import {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("cap01.musubi");
    let (mut project, chapter, _, mut ids) = common::empty_project(&root);
    let pages: Vec<PageId> = (0..pages).map(|_| PageId::generate(&mut ids)).collect();
    import(&mut project, |writer| writer.reserve_import(&pages)).unwrap();
    Import {
        project,
        root,
        chapter: chapter.id,
        pages,
        ids,
        _directory: directory,
    }
}

fn page(chapter: ChapterId, id: PageId, number: u32, source: &PublishedAsset) -> Page {
    Page::new(
        id,
        chapter,
        NonZeroU32::new(number).unwrap(),
        common::dimensions(),
        ResolutionOrigin::Assumed,
        asset_ref(source, AssetRole::SourceImage),
    )
}

impl Import {
    /// Publica y confirma la página en la posición `index`.
    fn confirm(
        &mut self,
        index: usize,
        bytes: &[u8],
        original: Fingerprint,
    ) -> Result<Committed<ProjectRevision, ()>, StoreError> {
        confirm(
            &mut self.project,
            self.chapter,
            (self.pages[index], index),
            bytes,
            original,
        )
    }

    fn fail(
        &mut self,
        index: usize,
        failure: PageFailure,
    ) -> Result<Committed<ProjectRevision, ()>, StoreError> {
        let page = self.pages[index];
        import(&mut self.project, |writer| {
            writer.fail_import(page, failure)
        })
    }

    fn states(&self) -> Vec<ImportState> {
        states(&self.project)
    }

    fn raw(&self) -> Connection {
        let connection = Connection::open(self.root.join(PROJECT_DATABASE)).unwrap();
        connection
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        connection
    }
}

fn confirm(
    project: &mut Project,
    chapter: ChapterId,
    (id, index): (PageId, usize),
    bytes: &[u8],
    original: Fingerprint,
) -> Result<Committed<ProjectRevision, ()>, StoreError> {
    let notices = PageNotices::default();
    confirm_with(project, chapter, (id, index), bytes, original, notices)
}

fn confirm_with(
    project: &mut Project,
    chapter: ChapterId,
    (id, index): (PageId, usize),
    bytes: &[u8],
    original: Fingerprint,
    notices: PageNotices,
) -> Result<Committed<ProjectRevision, ()>, StoreError> {
    let source = project.assets().publish(id, bytes).unwrap();
    let page = page(chapter, id, u32::try_from(index).unwrap() + 1, &source);
    import(project, |writer| {
        writer.confirm_import(&source, &page, original, notices)
    })
}

fn states(project: &Project) -> Vec<ImportState> {
    let slots = project.import_slots().unwrap();
    slots.iter().map(|slot| slot.state).collect()
}

fn ingest_unit(project: &Project, page: PageId) -> Option<StoredUnit> {
    project.unit_states().unwrap().into_iter().find(|unit| {
        unit.state.stage == StageKind::Ingest && unit.state.scope == UnitScope::Page(page)
    })
}

fn confirmed(byte: u8) -> ImportState {
    ImportState::Confirmed {
        original: hash(byte),
        notices: PageNotices::default(),
    }
}

// ---------------------------------------------------------------------------
// Reserva

#[test]
fn a_reservation_numbers_the_pages_once_and_survives_reopening() {
    let mut scene = reserved(3);
    let expected: Vec<ImportSlot> = (1..)
        .zip(&scene.pages)
        .map(|(number, page_id)| ImportSlot {
            page_id: *page_id,
            number: NonZeroU32::new(number).unwrap(),
            state: ImportState::Pending,
        })
        .collect();
    assert_eq!(scene.project.import_slots().unwrap(), expected);
    // Reservar no cambia los ajustes del capítulo ni crea páginas o unidades.
    let revisions = scene.project.revisions().unwrap();
    assert_eq!(revisions.commit().get(), 2);
    assert_eq!(revisions.chapter(), Some(ProjectRevision::FIRST));
    assert_eq!(revisions.scopes().len(), 1);
    assert!(scene.project.unit_states().unwrap().is_empty());

    let others = [PageId::generate(&mut scene.ids)];
    for pages in [&others[..], &scene.pages[..]] {
        let error = import(&mut scene.project, |writer| writer.reserve_import(pages)).unwrap_err();
        assert_eq!(error, StoreError::ImportReserved);
        assert_eq!(error.origin(), ErrorOrigin::Conflict);
    }
    drop(scene.project);
    let (project, _) = Project::open(&scene.root).unwrap();
    assert_eq!(project.import_slots().unwrap(), expected);
}

#[test]
fn a_reservation_is_all_or_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let (mut project, _, _, mut ids) = common::empty_project(&directory.path().join("a.musubi"));
    let page = PageId::generate(&mut ids);
    assert_eq!(
        import(&mut project, |writer| writer.reserve_import(&[page, page])).unwrap_err(),
        StoreError::Constraint {
            constraint: ConstraintKind::Unique
        }
    );
    assert!(project.import_slots().unwrap().is_empty());
    import(&mut project, |writer| writer.reserve_import(&[page])).unwrap();
}

#[test]
fn only_one_of_two_simultaneous_reservations_wins() {
    for _ in 0..10 {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("cap01.musubi");
        let (project, _, _, mut ids) = common::empty_project(&root);
        let candidates = [0; 2].map(|_| [0; 3].map(|_| PageId::generate(&mut ids)));
        let barrier = Barrier::new(2);
        let results = std::thread::scope(|scope| {
            candidates
                .map(|pages| {
                    let (root, barrier) = (&root, &barrier);
                    scope.spawn(move || {
                        let (mut project, _) = Project::open(root).unwrap();
                        barrier.wait();
                        import(&mut project, |writer| writer.reserve_import(&pages)).map(drop)
                    })
                })
                .map(|thread| thread.join().unwrap())
        });
        let winner = results.iter().position(Result::is_ok).unwrap();
        assert_eq!(results[1 - winner], Err(StoreError::ImportReserved));
        let slots = project.import_slots().unwrap();
        let pages: Vec<PageId> = slots.iter().map(|slot| slot.page_id).collect();
        assert_eq!(pages, candidates[winner]);
    }
}

// ---------------------------------------------------------------------------
// Confirmar y fallar

#[test]
fn confirming_a_page_writes_its_asset_slot_and_unit_and_only_its_revision() {
    let mut scene = reserved(3);
    scene.confirm(0, b"uno", hash(1)).unwrap();
    let before = scene.project.revisions().unwrap();
    // Dos archivos idénticos son dos páginas.
    let committed = scene.confirm(2, b"tres", hash(1)).unwrap();
    assert_eq!(
        scene.states(),
        [confirmed(1), ImportState::Pending, confirmed(1)]
    );

    let after = scene.project.revisions().unwrap();
    assert_eq!(after.commit(), committed.version);
    assert_eq!(after.page(scene.pages[2]), Some(committed.version));
    assert_eq!(after.page(scene.pages[1]), None);
    assert_eq!(after.page(scene.pages[0]), before.page(scene.pages[0]));
    assert_eq!(after.chapter(), before.chapter());

    let (content, _) = scene.project.load().unwrap();
    let numbers: Vec<u32> = content
        .pages
        .iter()
        .map(|page| page.page.number().get())
        .collect();
    assert_eq!(numbers, [1, 3]);
    let source = *content.pages[1].page.source();
    assert_eq!(scene.project.read_asset(&source).unwrap(), b"tres");
    assert_eq!(
        ingest_unit(&scene.project, scene.pages[2]).unwrap(),
        StoredUnit {
            state: UnitState {
                stage: StageKind::Ingest,
                scope: UnitScope::Page(scene.pages[2]),
                status: UnitStatus::Current,
                input_key: Some(hash(1)),
            },
            outputs: vec![source],
            result: UnitResult::None,
            revision: committed.version,
        }
    );
    // El historial guarda la creación de la página y nada que deshacer.
    let record = scene.project.history().unwrap().pop().unwrap();
    assert_eq!(record.changes.len(), 1);
    assert_eq!(record.action, None);
    assert!(scene.project.next_edits().unwrap().0.undo.is_none());
}

#[test]
fn a_failed_page_keeps_its_reason_and_place_until_it_is_confirmed() {
    let mut scene = reserved(3);
    scene.confirm(0, b"uno", hash(1)).unwrap();
    let before = scene.project.revisions().unwrap();
    let failures = [
        DAMAGED,
        PageFailure::Unreadable(AdapterFailure::Io),
        PageFailure::TooLarge,
        PageFailure::Unsupported(UnsupportedVariant::Animated),
        PageFailure::Unsupported(UnsupportedVariant::Cmyk),
        PageFailure::Unsupported(UnsupportedVariant::Format),
    ];
    for failure in failures {
        assert!(scene.fail(1, failure).unwrap().changed);
        assert_eq!(scene.states()[1], ImportState::Failed(failure));
        // El mismo fallo otra vez no crea una revisión.
        assert!(!scene.fail(1, failure).unwrap().changed);
    }
    let revisions = scene.project.revisions().unwrap();
    assert_eq!(revisions.scopes(), before.scopes());
    assert_eq!(revisions.commit().get(), before.commit().get() + 6);

    // Ninguna lectura necesita la fila de la página que falta.
    drop(scene.project);
    let (project, report) = Project::open(&scene.root).unwrap();
    scene.project = project;
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(scene.states()[1], ImportState::Failed(failures[5]));
    assert_eq!(scene.project.load().unwrap().0.pages.len(), 1);
    assert_eq!(scene.project.history().unwrap().len(), 9);
    scene.project.editorial_history(10).unwrap();
    scene.project.next_edits().unwrap();
    let unit = ingest_unit(&scene.project, scene.pages[1]).unwrap();
    assert_eq!(unit.state.status, UnitStatus::Failed);
    assert_eq!((unit.state.input_key, unit.outputs), (None, Vec::new()));
    assert_eq!(ingest_unit(&scene.project, scene.pages[2]), None);
    assert_eq!(
        scene.project.page(scene.pages[1]).unwrap_err(),
        StoreError::NotFound {
            entity: "la página"
        }
    );
    // Un recurso publicado para una página que falta es un huérfano normal.
    let orphan = scene
        .project
        .assets()
        .publish(scene.pages[1], b"a medias")
        .unwrap();
    assert_eq!(
        scene.project.remove_orphans().unwrap().removed,
        [orphan.key()]
    );

    // El reintento usa la misma plaza y borra el motivo.
    scene.confirm(1, b"dos", hash(2)).unwrap();
    assert_eq!(scene.states()[1], confirmed(2));
    let (content, _) = scene.project.load().unwrap();
    assert_eq!(content.pages[1].page.id(), scene.pages[1]);
    assert_eq!(content.pages[1].page.number().get(), 2);
    let unit = ingest_unit(&scene.project, scene.pages[1]).unwrap();
    assert_eq!(unit.state.status, UnitStatus::Current);
    let report = scene.project.check_assets(CheckDepth::Full).unwrap();
    assert!(report.is_clean(), "{report:?}");
}

#[test]
fn a_confirmed_page_is_never_replaced_or_failed() {
    let mut scene = reserved(2);
    scene.confirm(0, b"uno", hash(1)).unwrap();
    let content = scene.project.load().unwrap();
    let units = scene.project.unit_states().unwrap();

    // Repetir lo mismo no cambia nada.
    assert!(!scene.confirm(0, b"uno", hash(1)).unwrap().changed);
    let imported = StoreError::PageAlreadyImported { number: 1 };
    assert_eq!(imported.origin(), ErrorOrigin::Conflict);
    for (bytes, original) in [(&b"uno"[..], 2), (b"otra", 1), (b"otra", 2)] {
        assert_eq!(
            scene.confirm(0, bytes, hash(original)).unwrap_err(),
            imported
        );
    }
    assert_eq!(scene.fail(0, DAMAGED).unwrap_err(), imported);
    assert_eq!(scene.project.load().unwrap(), content);
    assert_eq!(scene.project.unit_states().unwrap(), units);
    assert_eq!(scene.states(), [confirmed(1), ImportState::Pending]);
}

#[test]
fn the_notices_of_a_page_are_remembered_and_never_replaced() {
    let none = PageNotices::default();
    let notices = [
        none,
        PageNotices {
            damaged_profile: true,
            ..none
        },
        PageNotices {
            reduced_dpi: NonZeroU32::new(212),
            ..none
        },
        PageNotices {
            reduced_dpi: Some(NonZeroU32::MAX),
            ..none
        },
        PageNotices {
            annotations: true,
            ..none
        },
        PageNotices {
            damaged_profile: true,
            reduced_dpi: Some(NonZeroU32::MIN),
            annotations: true,
        },
    ];
    let mut scene = reserved(notices.len());
    // Un aviso no depende del intento anterior.
    scene.fail(2, PageFailure::TooLarge).unwrap();
    let mut confirm = |index, notices| {
        let page = (scene.pages[index], index);
        let project = &mut scene.project;
        confirm_with(project, scene.chapter, page, b"uno", hash(1), notices)
            .unwrap()
            .changed
    };
    for (index, notices) in notices.into_iter().enumerate() {
        assert!(confirm(index, notices));
    }
    // Son los de la imagen guardada: al repetir se conservan los primeros.
    for (index, other) in notices.into_iter().rev().enumerate() {
        assert!(!confirm(index, other));
    }

    let expected = notices.map(|notices| ImportState::Confirmed {
        original: hash(1),
        notices,
    });
    assert_eq!(scene.states(), expected);
    drop(scene.project);
    let (project, _) = Project::open(&scene.root).unwrap();
    assert_eq!(states(&project), expected);
}

#[test]
fn a_repeated_confirmation_is_accepted_after_the_editor_changes_the_page() {
    let mut scene = reserved(1);
    scene.confirm(0, b"uno", hash(1)).unwrap();
    let id = scene.pages[0];
    let base = scene.project.revisions().unwrap().expect_all();
    scene
        .project
        .edit(base, &command("page.band"), |writer| {
            writer.update_page(id, |page| {
                page.note_band_mut()
                    .set_by_human(musubi_domain::NoteBandPosition::Top, None);
                Ok(())
            })
        })
        .unwrap();
    let edited = scene.project.load().unwrap();
    assert!(!scene.confirm(0, b"uno", hash(1)).unwrap().changed);
    assert_eq!(scene.project.load().unwrap(), edited);
}

#[test]
fn a_page_must_match_its_slot_and_its_published_image() {
    let mut scene = reserved(2);
    let stranger = PageId::generate(&mut scene.ids);
    let chapter = scene.chapter;
    let [first, second] = [scene.pages[0], scene.pages[1]];
    let publish = |id, bytes: &[u8]| scene.project.assets().publish(id, bytes).unwrap();
    let source = publish(first, b"uno");
    let other = publish(first, b"otra");
    let foreign = publish(stranger, b"uno");
    let mut human = page(chapter, first, 1, &source);
    human.confirm_no_lettering(hash(9), hash(9)).unwrap();
    let other_chapter = ChapterId::generate(&mut scene.ids);
    let cases = [
        (
            source,
            page(chapter, first, 2, &source),
            StoreError::UnreservedPage,
        ),
        (
            source,
            page(chapter, first, 3, &source),
            StoreError::UnreservedPage,
        ),
        (
            foreign,
            page(chapter, stranger, 1, &foreign),
            StoreError::UnreservedPage,
        ),
        (
            other,
            page(chapter, first, 1, &source),
            StoreError::IdentityMismatch,
        ),
        (
            source,
            page(chapter, second, 2, &source),
            StoreError::IdentityMismatch,
        ),
        (
            source,
            page(other_chapter, first, 1, &source),
            StoreError::IdentityMismatch,
        ),
        (source, human, StoreError::UnguardedWrite),
    ];
    let revision = scene.project.revision().unwrap();
    for (index, (source, page, expected)) in cases.into_iter().enumerate() {
        // Aunque el cierre ignore el error, no queda nada escrito.
        let ignored = import(&mut scene.project, |writer| {
            Ok(writer.confirm_import(&source, &page, hash(1), PageNotices::default()))
        })
        .unwrap();
        assert!(!ignored.changed, "{index}");
        assert_eq!(ignored.value, Err(expected), "{index}");
    }
    assert_eq!(
        import(&mut scene.project, |writer| writer
            .fail_import(stranger, DAMAGED))
        .unwrap_err(),
        StoreError::UnreservedPage
    );
    assert_eq!(scene.project.revision().unwrap(), revision);
    assert_eq!(scene.states(), [ImportState::Pending; 2]);
}

#[test]
fn a_rejected_confirmation_leaves_the_failure_in_place() {
    let mut scene = reserved(1);
    scene.fail(0, DAMAGED).unwrap();
    let id = scene.pages[0];
    let source = scene.project.assets().publish(id, b"uno").unwrap();
    let new_page = page(scene.chapter, id, 1, &source);
    let units = scene.project.unit_states().unwrap();
    // La cancelación llega después de escribir la página.
    let error = import(&mut scene.project, |writer| -> Result<(), StoreError> {
        writer.confirm_import(&source, &new_page, hash(1), PageNotices::default())?;
        assert_eq!(writer.import_slots()?[0].state, confirmed(1));
        Err(StoreError::Abandoned)
    })
    .unwrap_err();
    assert_eq!(error, StoreError::Abandoned);
    // El archivo publicado desapareció antes de confirmarlo.
    let file = asset_path(&scene.root, &source);
    common::make_writable(&file);
    std::fs::remove_file(&file).unwrap();
    let ignored = import(&mut scene.project, |writer| {
        Ok(writer.confirm_import(&source, &new_page, hash(1), PageNotices::default()))
    })
    .unwrap();
    assert_eq!(ignored.value, Err(StoreError::MissingAsset));
    assert!(!ignored.changed);
    assert_eq!(scene.states(), [ImportState::Failed(DAMAGED)]);
    assert_eq!(scene.project.unit_states().unwrap(), units);
    assert!(scene.project.load().unwrap().0.pages.is_empty());
}

// ---------------------------------------------------------------------------
// Relación con el editor y con las demás escrituras

#[test]
fn the_import_is_a_pipeline_write_that_cannot_be_undone() {
    let mut scene = reserved(2);
    let id = scene.pages[0];
    let source = scene.project.assets().publish(id, b"uno").unwrap();
    let new_page = page(scene.chapter, id, 1, &source);
    let writes: [&ImportWrite<'_>; 3] = [
        &|writer| writer.reserve_import(&[id]),
        &|writer| writer.confirm_import(&source, &new_page, hash(1), PageNotices::default()),
        &|writer| writer.fail_import(id, DAMAGED),
    ];
    let base = scene.project.revisions().unwrap().expect_all();
    for write in writes {
        let project = &mut scene.project;
        assert_eq!(
            project
                .edit(base.clone(), &command("page.import"), write)
                .unwrap_err(),
            StoreError::NotUndoable
        );
        assert_eq!(
            project
                .commit(base.clone(), &command("page.import"), write)
                .unwrap_err(),
            StoreError::UnguardedWrite
        );
    }
    assert_eq!(scene.states(), [ImportState::Pending; 2]);
}

#[test]
fn the_import_does_not_disturb_an_edit_on_another_page() {
    let mut scene = reserved(3);
    scene.confirm(0, b"uno", hash(1)).unwrap();
    let id = scene.pages[0];
    let region = TextRegion::new(
        RegionId::generate(&mut scene.ids),
        id,
        Tracked::from_proposal(Proposal::new(
            RegionGeometry::from_bbox(common::rect(10.0, 10.0, 50.0, 50.0)),
            musubi_domain::AutomaticProvenance::Model,
        )),
        Tracked::from_proposal(Proposal::new(
            RegionKind::DialogueBubble,
            musubi_domain::AutomaticProvenance::Model,
        )),
        0,
    )
    .unwrap();
    import(&mut scene.project, |_| Ok(())).unwrap();
    let translate = |text: &'static str| {
        let region = region.id();
        move |writer: &mut ChapterWriter<'_>| {
            writer.update_region(region, |region| {
                region
                    .translation_mut()
                    .set_by_human(EditorialText::new(text), None);
                Ok(())
            })
        }
    };
    let all = scene.project.revisions().unwrap().expect_all_pipeline();
    scene
        .project
        .commit(all, &command("pipeline.detect"), |writer| {
            writer.put_region(&region)
        })
        .unwrap();

    // El editor leyó antes de que la importación siguiera con otras páginas.
    let seen = scene.project.revisions().unwrap();
    scene.confirm(1, b"dos", hash(2)).unwrap();
    scene.fail(2, DAMAGED).unwrap();
    let edit = scene
        .project
        .edit(
            seen.expect([RevisionScope::Page(id)]).unwrap(),
            &command("region.translate"),
            translate("hola"),
        )
        .unwrap();
    // Y lo que importa después no entra en su pila.
    scene.confirm(2, b"tres", hash(3)).unwrap();
    let (next, revisions) = scene.project.next_edits().unwrap();
    assert_eq!(next.undo.unwrap().revision, edit.version);
    scene
        .project
        .undo(
            revisions.expect([RevisionScope::Page(id)]).unwrap(),
            &command("history.undo"),
            edit.version,
            |_| Ok(()),
        )
        .unwrap();
    assert_eq!(
        scene.states(),
        [confirmed(1), confirmed(2), confirmed(3)],
        "deshacer no toca la importación"
    );
}

#[test]
fn ingest_units_are_only_written_with_their_slot() {
    let mut scene = reserved(2);
    scene.confirm(0, b"uno", hash(1)).unwrap();
    let units = scene.project.unit_states().unwrap();
    for (page, status) in [
        (scene.pages[0], UnitStatus::Stale),
        (scene.pages[1], UnitStatus::Current),
    ] {
        let state = UnitState {
            stage: StageKind::Ingest,
            scope: UnitScope::Page(page),
            status,
            input_key: Some(hash(1)),
        };
        assert_eq!(
            import(&mut scene.project, |writer| {
                writer.put_unit_state(&state, &[], UnitResult::None)
            })
            .unwrap_err(),
            StoreError::UnguardedWrite
        );
    }
    assert_eq!(scene.project.unit_states().unwrap(), units);
}

#[test]
fn a_page_created_directly_claims_a_slot_only_without_a_reservation() {
    let mut scene = reserved(2);
    let id = scene.pages[0];
    let stranger = PageId::generate(&mut scene.ids);
    for (id, number) in [(id, 1), (stranger, 3)] {
        let source = scene.project.assets().publish(id, b"uno").unwrap();
        let content = PageContent {
            page: page(scene.chapter, id, number, &source),
            panels: Vec::new(),
            regions: Vec::new(),
        };
        for whole in [true, false] {
            assert_eq!(
                import(&mut scene.project, |writer| {
                    writer.confirm_asset(&source)?;
                    if whole {
                        writer.insert_page_content(&content)
                    } else {
                        writer.put_page(&content.page)
                    }
                })
                .unwrap_err(),
                StoreError::UnreservedPage
            );
        }
    }
    assert_eq!(scene.states(), [ImportState::Pending; 2]);

    // Sin reserva, la página recibe su plaza y ya no se puede reservar otra.
    let mut fixture = common::fixture();
    let slots = fixture.project.import_slots().unwrap();
    assert_eq!(slots.len(), 2);
    for (slot, content) in slots.iter().zip(&fixture.content.pages) {
        let page = &content.page;
        assert_eq!((slot.page_id, slot.number), (page.id(), page.number()));
        let original = page.source().fingerprint;
        assert_eq!(
            slot.state,
            ImportState::Confirmed {
                original,
                notices: PageNotices::default()
            }
        );
        let unit = ingest_unit(&fixture.project, page.id()).unwrap();
        assert_eq!(unit.state.input_key, Some(original));
        assert_eq!(unit.outputs, [*page.source()]);
    }
    assert_eq!(
        import(&mut fixture.project, |writer| writer.reserve_import(&[id])).unwrap_err(),
        StoreError::ImportReserved
    );
}

#[test]
fn the_number_of_a_page_cannot_change() {
    let mut fixture = common::fixture();
    let mut parts = fixture.content.pages[0].page.clone().into_parts();
    parts.number = NonZeroU32::new(9).unwrap();
    let moved = Page::from_persisted(parts);
    let base = fixture.project.revisions().unwrap().expect_all();
    assert_eq!(
        fixture
            .project
            .commit(base, &command("page.move"), |writer| writer
                .put_page(&moved))
            .unwrap_err(),
        StoreError::UnreservedPage
    );
}

// ---------------------------------------------------------------------------
// La base por sí sola

#[test]
fn the_database_itself_protects_the_slots() {
    let mut scene = reserved(4);
    scene.confirm(0, b"uno", hash(1)).unwrap();
    scene.fail(1, DAMAGED).unwrap();
    let raw = scene.raw();
    let [first, failed, pending] = [scene.pages[0], scene.pages[1], scene.pages[2]];
    let stranger = PageId::generate(&mut scene.ids);
    let reject = |sql: &str| {
        let result = raw.execute_batch(&format!("BEGIN; {sql}; COMMIT;"));
        if !raw.is_autocommit() {
            raw.execute_batch("ROLLBACK").unwrap();
        }
        assert!(result.is_err(), "{sql}");
    };
    let copy_page = |id: PageId, number: u32| {
        format!(
            "INSERT INTO assets SELECT '{id}', fingerprint, byte_len, revision FROM assets;
             INSERT INTO pages SELECT '{id}', chapter_id, {number}, '{id}', source_fp, revision,
                                      data FROM pages WHERE id = '{first}'"
        )
    };
    let of = |id: PageId| format!("WHERE page_id = '{id}'");
    let unit = |id: PageId| format!("WHERE stage = 'ingest' AND scope = 'page:{id}'");
    let confirm_slot = |id: PageId| {
        format!(
            "UPDATE import_slots SET original_fp = zeroblob(32), confirmed_page = page_id,
                 failure = NULL, failure_cause = NULL {}",
            of(id)
        )
    };
    let new_unit = |id: PageId, status: &str| {
        format!(
            "INSERT INTO work_units(stage, scope, status, input_key, revision)
             VALUES ('ingest', 'page:{id}', '{status}', zeroblob(32), 1)"
        )
    };

    // Una plaza confirmada no cambia, y ninguna se borra ni cambia de página.
    for assignment in [
        "original_fp = zeroblob(32)",
        "original_fp = original_fp",
        "original_fp = NULL, confirmed_page = NULL",
        "original_fp = NULL, confirmed_page = NULL, failure = 'too_large'",
        "failure = 'too_large'",
        "number = 9",
        "damaged_profile = 1",
        "reduced_dpi = 200",
        "annotations = 1",
    ] {
        reject(&format!(
            "UPDATE import_slots SET {assignment} {}",
            of(first)
        ));
    }
    for assignment in [
        "number = 9",
        "reserved_revision = 1",
        "reserved_revision = NULL",
    ] {
        reject(&format!(
            "UPDATE import_slots SET {assignment} {}",
            of(pending)
        ));
    }
    reject(&format!(
        "UPDATE import_slots SET page_id = '{stranger}' {}",
        of(pending)
    ));
    reject(&format!(
        "UPDATE import_slots SET failure = NULL, failure_cause = NULL {}",
        of(failed)
    ));
    // Solo una página confirmada puede tener avisos.
    for id in [failed, pending] {
        for notice in [
            "damaged_profile = 1",
            "reduced_dpi = 200",
            "annotations = 1",
        ] {
            reject(&format!("UPDATE import_slots SET {notice} {}", of(id)));
        }
    }
    let confirm_noticed = |notice: &str| {
        let assignment = format!("{notice}, failure = NULL,");
        format!(
            "{}; {}",
            confirm_slot(pending).replace("failure = NULL,", &assignment),
            copy_page(pending, 3)
        )
    };
    for notice in [
        "damaged_profile = 2",
        "reduced_dpi = 0",
        "reduced_dpi = -1",
        "reduced_dpi = 4294967296",
        "annotations = 2",
        "annotations = NULL",
    ] {
        reject(&confirm_noticed(notice));
    }
    for id in [first, failed, pending] {
        reject(&format!("DELETE FROM import_slots {}", of(id)));
    }
    // Las plazas se reservan todas a la vez.
    for reserved in ["1", "NULL", "3"] {
        reject(&format!(
            "INSERT INTO import_slots(page_id, number, reserved_revision, original_fp,
                 confirmed_page) VALUES ('{stranger}', 5, {reserved}, NULL, NULL)"
        ));
    }
    // Tampoco se añade una página suelta, con su plaza ya confirmada.
    reject(&format!(
        "INSERT INTO import_slots(page_id, number, original_fp, confirmed_page)
         VALUES ('{stranger}', 5, zeroblob(32), '{stranger}');
         {}",
        copy_page(stranger, 5)
    ));
    // Valores que no son una categoría.
    for (failure, cause) in [
        ("'C:/x.png'", "NULL"),
        ("'damaged'", "NULL"),
        ("'damaged'", "'texto'"),
        ("'too_large'", "'io'"),
        ("NULL", "'io'"),
    ] {
        reject(&format!(
            "UPDATE import_slots SET failure = {failure}, failure_cause = {cause} {}",
            of(pending)
        ));
    }

    // Una página exige su plaza confirmada, y al revés.
    reject(&copy_page(stranger, 3));
    reject(&copy_page(pending, 3));
    reject(&confirm_slot(pending));
    reject(&format!(
        "{}; {}",
        confirm_slot(pending),
        copy_page(pending, 4)
    ));
    reject(&format!(
        "{}; {}",
        confirm_slot(pending),
        copy_page(stranger, 3)
    ));
    reject(&format!("UPDATE pages SET number = 9 WHERE id = '{first}'"));
    reject(&format!(
        "PRAGMA defer_foreign_keys = ON;
         UPDATE pages SET id = '{stranger}', source_page = '{stranger}' WHERE id = '{first}'"
    ));
    reject(&format!("DELETE FROM pages WHERE id = '{first}'"));

    // Las unidades no contradicen su plaza y las confirmadas no cambian.
    for assignment in [
        "status = 'stale'",
        "status = 'failed'",
        "input_key = zeroblob(32)",
        "input_key = input_key",
        "stage = 'detect'",
    ] {
        reject(&format!(
            "UPDATE work_units SET {assignment} {}",
            unit(first)
        ));
    }
    for assignment in [
        "status = 'current'",
        "status = 'pending'",
        "stage = 'detect'",
    ] {
        reject(&format!(
            "UPDATE work_units SET {assignment} {}",
            unit(failed)
        ));
    }
    for id in [first, failed] {
        reject(&format!("DELETE FROM work_units {}", unit(id)));
    }
    for status in ["current", "failed", "pending"] {
        reject(&new_unit(pending, status));
        reject(&new_unit(stranger, status));
    }
    reject(&format!(
        "UPDATE work_unit_outputs SET position = 1 {}",
        unit(first)
    ));
    reject(&format!("DELETE FROM work_unit_outputs {}", unit(first)));
    reject(&format!(
        "INSERT INTO work_unit_outputs SELECT stage, scope, 1, page_id, fingerprint, role
         FROM work_unit_outputs {}",
        unit(first)
    ));

    // La vía correcta sí funciona, así que los rechazos no son del montaje.
    // Con la página ya creada, su unidad y su salida deben ser las suyas.
    let created = format!("{}; {}", confirm_slot(pending), copy_page(pending, 3));
    let output = |id: PageId, role: &str, position: u32| {
        format!(
            "INSERT INTO work_unit_outputs
             SELECT 'ingest', 'page:{pending}', {position}, page_id, fingerprint, '{role}'
             FROM assets {}",
            of(id)
        )
    };
    let unit_of_pending = new_unit(pending, "current");
    let other_key = unit_of_pending.replace("zeroblob(32)", "x'0102'");
    reject(&format!("{created}; {other_key}"));
    let other_key = other_key.replace("x'0102'", "(SELECT source_fp FROM pages LIMIT 1)");
    reject(&format!("{created}; {other_key}"));
    for wrong in [
        output(first, "source_image", 0),
        output(pending, "clean_art", 0),
        output(pending, "source_image", 1),
    ] {
        reject(&format!("{created}; {unit_of_pending}; {wrong}"));
    }
    let noticed = confirm_noticed("damaged_profile = 1, reduced_dpi = 200, annotations = 1");
    raw.execute_batch(&format!(
        "BEGIN; {noticed}; {unit_of_pending}; {}; COMMIT;",
        output(pending, "source_image", 0)
    ))
    .unwrap();
}

// ---------------------------------------------------------------------------
// Importaciones simultáneas

#[test]
fn two_imports_can_confirm_the_same_page_at_once() {
    for same_file in [true, false] {
        for _ in 0..10 {
            let scene = reserved(2);
            let (chapter, id) = (scene.chapter, scene.pages[0]);
            let barrier = Barrier::new(2);
            let results = std::thread::scope(|scope| {
                [1_u8, 2]
                    .map(|importer| {
                        let (root, barrier) = (&scene.root, &barrier);
                        let content = if same_file { 1 } else { importer };
                        scope.spawn(move || {
                            let (mut project, _) = Project::open(root).unwrap();
                            barrier.wait();
                            confirm(&mut project, chapter, (id, 0), &[content; 9], hash(content))
                                .map(|committed| committed.changed)
                        })
                    })
                    .map(|thread| thread.join().unwrap())
            });
            if same_file {
                let changed: usize = results.iter().filter(|result| **result == Ok(true)).count();
                assert_eq!(changed, 1, "{results:?}");
                assert!(results.contains(&Ok(false)), "{results:?}");
                assert_eq!(scene.states()[0], confirmed(1));
            } else {
                let winner = results.iter().position(Result::is_ok).unwrap();
                assert_eq!(
                    results[1 - winner],
                    Err(StoreError::PageAlreadyImported { number: 1 })
                );
                let content = [1, 2][winner];
                assert_eq!(scene.states()[0], confirmed(content));
                let (loaded, _) = scene.project.load().unwrap();
                let source = *loaded.pages[0].page.source();
                assert_eq!(scene.project.read_asset(&source).unwrap(), [content; 9]);
            }
            let (loaded, _) = scene.project.load().unwrap();
            assert_eq!(loaded.pages.len(), 1);
            assert_eq!(scene.project.revision().unwrap().get(), 3);
        }
    }
}

#[test]
fn a_late_failure_does_not_undo_a_confirmation_from_another_import() {
    let mut scene = reserved(1);
    let (mut late, _) = Project::open(&scene.root).unwrap();
    scene.confirm(0, b"uno", hash(1)).unwrap();
    let id = scene.pages[0];
    assert_eq!(
        import(&mut late, |writer| writer.fail_import(id, DAMAGED)).unwrap_err(),
        StoreError::PageAlreadyImported { number: 1 }
    );
    assert_eq!(scene.states(), [confirmed(1)]);
}

#[test]
fn the_cleanup_never_removes_what_a_live_import_published() {
    let mut scene = reserved(2);
    let (chapter, id) = (scene.chapter, scene.pages[0]);
    let assert_blocked = |project: &mut Project| {
        assert_eq!(
            project.remove_orphans().unwrap_err(),
            StoreError::ProjectInUse
        );
    };

    // Publicado por otra apertura, todavía sin confirmar.
    let (mut other, _) = Project::open(&scene.root).unwrap();
    let source = other.assets().publish(id, b"uno").unwrap();
    assert_blocked(&mut scene.project);
    let new_page = page(chapter, id, 1, &source);
    import(&mut other, |writer| {
        writer.confirm_import(&source, &new_page, hash(1), PageNotices::default())
    })
    .unwrap();
    drop(other);

    // Publicado en hilos de trabajo mientras este proyecto sigue confirmando.
    let publisher = scene.project.publisher().unwrap();
    assert_eq!(format!("{publisher:?}"), "AssetPublisher { .. }");
    let second = scene.pages[1];
    let source = std::thread::scope(|scope| {
        let worker = scope.spawn(|| publisher.publish(second, b"dos").unwrap());
        import(&mut scene.project, |writer| {
            writer.fail_import(second, DAMAGED)
        })
        .unwrap();
        worker.join().unwrap()
    });
    assert_blocked(&mut scene.project);
    let new_page = page(chapter, second, 2, &source);
    import(&mut scene.project, |writer| {
        writer.confirm_import(&source, &new_page, hash(2), PageNotices::default())
    })
    .unwrap();
    drop(publisher);

    // Con la importación terminada, la limpieza conserva lo confirmado.
    let abandoned = scene.project.assets().publish(second, b"otra").unwrap();
    let cleanup = scene.project.remove_orphans().unwrap();
    assert_eq!(cleanup.removed, [abandoned.key()]);
    let report = scene.project.check_assets(CheckDepth::Full).unwrap();
    assert!(report.is_clean(), "{report:?}");
}

#[test]
fn a_publisher_can_be_shared_between_threads() {
    fn assert_shared<T: Send + Sync>() {}
    assert_shared::<AssetPublisher>();
}

// ---------------------------------------------------------------------------
// Migración desde las versiones 3 y 4

fn schema_version(root: &Path) -> i64 {
    Connection::open(root.join(PROJECT_DATABASE))
        .unwrap()
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

#[test]
fn a_version_3_project_gets_a_confirmed_slot_per_page() {
    let mut fixture = common::fixture();
    // Una edición posterior: la unidad conserva la revisión de la importación,
    // no la última de su página.
    let region = fixture.content.pages[0].regions[0].id();
    let base = fixture.project.revisions().unwrap().expect_all();
    fixture
        .project
        .commit(base, &command("region.translate"), |writer| {
            writer.update_region(region, |region| {
                region
                    .translation_mut()
                    .set_by_human(EditorialText::new("antes"), None);
                Ok(())
            })
        })
        .unwrap();
    let before = fixture.project.load().unwrap();
    let history = fixture.project.history().unwrap();
    let units = fixture.project.unit_states().unwrap();
    let slots = fixture.project.import_slots().unwrap();
    let mut ids = fixture.ids.clone();
    common::downgrade(&fixture.root, 3);
    assert_eq!(schema_version(&fixture.root), 3);

    let (_directory, root, mut project, report, _) = fixture.reopen();
    assert_eq!(schema_version(&root), LATEST);
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(project.load().unwrap(), before);
    assert_eq!(project.history().unwrap(), history);
    // Las mismas plazas y unidades que al crear las páginas: su original es
    // su recurso de origen.
    assert_eq!(project.import_slots().unwrap(), slots);
    assert_eq!(project.unit_states().unwrap(), units);
    for (slot, content) in slots.iter().zip(&before.0.pages) {
        let original = content.page.source().fingerprint;
        assert_eq!(
            slot.state,
            ImportState::Confirmed {
                original,
                notices: PageNotices::default()
            }
        );
        let unit = ingest_unit(&project, slot.page_id).unwrap();
        assert_eq!(unit.state.status, UnitStatus::Current);
    }

    // Su importación está completa: ni otra reserva, ni páginas sueltas.
    let new = PageId::generate(&mut ids);
    assert_eq!(
        import(&mut project, |writer| writer.reserve_import(&[new])).unwrap_err(),
        StoreError::ImportReserved
    );
    let source = project.assets().publish(new, b"tres").unwrap();
    let extra = page(before.0.chapter.id, new, 3, &source);
    assert_eq!(
        import(&mut project, |writer| {
            writer.confirm_asset(&source)?;
            writer.put_page(&extra)
        })
        .unwrap_err(),
        StoreError::UnreservedPage
    );
    // Y sigue admitiendo ediciones y unidades.
    let base = project.revisions().unwrap().expect_all();
    let region = before.0.pages[1].regions[0].id();
    project
        .edit(base, &command("region.translate"), |writer| {
            writer.update_region(region, |region| {
                region
                    .translation_mut()
                    .set_by_human(EditorialText::new("hola"), None);
                Ok(())
            })
        })
        .unwrap();
}

#[test]
fn a_version_3_project_without_pages_can_reserve_its_import() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("vacío.musubi");
    let (project, chapter, _, mut ids) = common::empty_project(&root);
    let history = project.history().unwrap();
    drop(project);
    common::downgrade(&root, 3);

    let (mut project, report) = Project::open(&root).unwrap();
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(schema_version(&root), LATEST);
    assert!(project.import_slots().unwrap().is_empty());
    assert!(project.unit_states().unwrap().is_empty());
    assert_eq!(project.history().unwrap(), history);
    let id = PageId::generate(&mut ids);
    import(&mut project, |writer| writer.reserve_import(&[id])).unwrap();
    confirm(&mut project, chapter.id, (id, 0), b"uno", hash(1)).unwrap();
    assert_eq!(states(&project), [confirmed(1)]);
}

#[test]
fn a_version_3_project_with_an_impossible_page_number_is_damaged() {
    let fixture = common::fixture();
    let root = fixture.root.clone();
    drop(fixture.project);
    common::downgrade(&root, 3);
    let number = i64::from(u32::MAX) + 1;
    let raw = || Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    raw()
        .execute("UPDATE pages SET number = ?1 WHERE number = 2", [number])
        .unwrap();

    let error = Project::open(&root).unwrap_err();
    assert_eq!(error, StoreError::Migration);
    assert_eq!(error.database_failure(), Some(DatabaseFailure::Damaged));
    // La migración se deshace entera.
    assert_eq!(schema_version(&root), 3);
    let numbers: i64 = raw()
        .query_row(
            "SELECT count(*) FROM pages WHERE number IN (1, ?1)",
            [number],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(numbers, 2);
}

/// Proyecto de la versión 4 con una plaza de cada clase: confirmada, con el
/// perfil dañado, fallida con y sin causa, y pendiente. Devuelve sus estados.
fn version_4() -> (Import, [ImportState; 5]) {
    let mut scene = reserved(5);
    let notices = PageNotices {
        damaged_profile: true,
        ..PageNotices::default()
    };
    scene.confirm(0, b"uno", hash(1)).unwrap();
    let second = (scene.pages[1], 1);
    let project = &mut scene.project;
    confirm_with(project, scene.chapter, second, b"dos", hash(2), notices).unwrap();
    scene.fail(2, DAMAGED).unwrap();
    scene.fail(3, PageFailure::TooLarge).unwrap();
    let states = [
        confirmed(1),
        ImportState::Confirmed {
            original: hash(2),
            notices,
        },
        ImportState::Failed(DAMAGED),
        ImportState::Failed(PageFailure::TooLarge),
        ImportState::Pending,
    ];
    assert_eq!(scene.states(), states);
    common::downgrade(&scene.root, 4);
    assert_eq!(schema_version(&scene.root), 4);
    (scene, states)
}

/// Todas las filas de todas las tablas, sin las columnas de la versión 5.
fn rows(root: &Path) -> BTreeMap<String, Vec<String>> {
    let raw = Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    let list = |sql: &str| -> Vec<String> {
        raw.prepare(sql)
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let tables = list("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name");
    let dump = |table: String| {
        let columns = list(&format!(
            "SELECT 'quote(' || name || ')' FROM pragma_table_info('{table}')
             WHERE name NOT IN ('reduced_dpi', 'annotations')"
        ));
        let values = columns.join(" || ',' || ");
        let rows = list(&format!("SELECT {values} AS row FROM {table} ORDER BY row"));
        (table, rows)
    };
    tables.into_iter().map(dump).collect()
}

#[test]
fn a_version_4_project_keeps_everything_and_stays_immutable() {
    let (mut scene, expected) = version_4();
    let before = rows(&scene.root);
    assert_eq!(before["import_slots"].len(), 5);

    let (project, report) = Project::open(&scene.root).unwrap();
    scene.project = project;
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(schema_version(&scene.root), LATEST);
    assert_eq!(scene.states(), expected);
    assert_eq!(rows(&scene.root), before);

    // Ninguna plaza admite los avisos nuevos, y las confirmadas, ningún cambio.
    let raw = scene.raw();
    let update = |assignment: &str, number: u32| {
        raw.execute_batch(&format!(
            "UPDATE import_slots SET {assignment} WHERE number = {number}"
        ))
    };
    for number in 1..=5 {
        for assignment in ["reduced_dpi = 200", "annotations = 1", "number = 9"] {
            assert!(update(assignment, number).is_err(), "{assignment} {number}");
        }
    }
    for number in 1..=2 {
        for assignment in ["original_fp = zeroblob(32)", "damaged_profile = 0"] {
            assert!(update(assignment, number).is_err(), "{assignment} {number}");
        }
    }
    assert!(raw.execute_batch("DELETE FROM import_slots").is_err());
    drop(raw);
    let imported = StoreError::PageAlreadyImported { number: 1 };
    assert_eq!(
        scene.confirm(0, b"uno", hash(9)).unwrap_err(),
        imported,
        "otra copia del PDF no sustituye la huella original"
    );
    assert_eq!(rows(&scene.root), before);

    // La importación sigue donde estaba, ya con los avisos nuevos.
    let notices = PageNotices {
        damaged_profile: false,
        reduced_dpi: NonZeroU32::new(200),
        annotations: true,
    };
    for index in 2..5 {
        let page = (scene.pages[index], index);
        let project = &mut scene.project;
        confirm_with(project, scene.chapter, page, b"mas", hash(3), notices).unwrap();
    }
    let imported = ImportState::Confirmed {
        original: hash(3),
        notices,
    };
    drop(scene.project);
    let (project, report) = Project::open(&scene.root).unwrap();
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(states(&project)[..2], expected[..2]);
    assert_eq!(states(&project)[2..], [imported; 3]);
    assert_eq!(project.load().unwrap().0.pages.len(), 5);
}

/// Cambia la base sin sus protecciones y las restaura, como haría otro
/// programa. El esquema queda igual, así que solo delatan el cambio los datos.
fn tamper(root: &Path, sql: &str) {
    let raw = Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    raw.pragma_update(None, "foreign_keys", false).unwrap();
    let triggers: Vec<(String, String)> = raw
        .prepare("SELECT name, sql FROM sqlite_schema WHERE type = 'trigger'")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for (name, _) in &triggers {
        raw.execute_batch(&format!("DROP TRIGGER {name}")).unwrap();
    }
    assert_eq!(raw.execute(sql, []).unwrap(), 1, "{sql}");
    for (_, trigger) in &triggers {
        raw.execute_batch(trigger).unwrap();
    }
}

#[test]
fn slots_and_pages_that_do_not_match_are_a_damaged_project() {
    let damaged = StoreError::CorruptRecord {
        record: "import_slot",
    };
    for sql in [
        // Una plaza confirmada sin su página.
        "DELETE FROM pages WHERE number = 2",
        // Una página sin plaza, o con la plaza sin confirmar.
        "DELETE FROM import_slots WHERE number = 2",
        "UPDATE import_slots SET original_fp = NULL, confirmed_page = NULL WHERE number = 2",
        // La misma página con otro número, en cualquiera de las dos tablas.
        "UPDATE import_slots SET number = 4 WHERE number = 2",
        "UPDATE pages SET number = 4 WHERE number = 2",
    ] {
        let mut scene = reserved(3);
        scene.confirm(0, b"uno", hash(1)).unwrap();
        scene.confirm(1, b"dos", hash(2)).unwrap();
        tamper(&scene.root, sql);

        // Con el proyecto ya abierto.
        assert_eq!(scene.project.import_slots().unwrap_err(), damaged, "{sql}");
        assert_eq!(scene.project.load().unwrap_err(), damaged, "{sql}");
        let slots = import(&mut scene.project, |writer| writer.import_slots());
        assert_eq!(slots.unwrap_err(), damaged, "{sql}");
        let content = import(&mut scene.project, |writer| writer.content());
        assert_eq!(content.unwrap_err(), damaged, "{sql}");
        // Y al abrirlo.
        drop(scene.project);
        let error = Project::open(&scene.root).unwrap_err();
        assert_eq!(error, damaged, "{sql}");
        assert_eq!(error.database_failure(), Some(DatabaseFailure::Damaged));
    }
}

#[test]
fn unconfirmed_slots_need_no_page() {
    let mut scene = reserved(3);
    scene.confirm(1, b"dos", hash(2)).unwrap();
    scene.fail(2, DAMAGED).unwrap();
    // El cambio no toca la correspondencia: las plazas sin confirmar no
    // tienen página y no son un daño.
    tamper(
        &scene.root,
        "UPDATE import_slots SET damaged_profile = 0 WHERE number = 1",
    );
    let expected = [
        ImportState::Pending,
        confirmed(2),
        ImportState::Failed(DAMAGED),
    ];
    assert_eq!(scene.states(), expected);
    assert_eq!(scene.project.load().unwrap().0.pages.len(), 1);
    drop(scene.project);
    let (project, _) = Project::open(&scene.root).unwrap();
    assert_eq!(states(&project), expected);
}

const CHILD_ROOT: &str = "MUSUBI_STORE_TEST_MIGRATION_ROOT";
const CHILD_READY: &str = "listo para abrir";
const CHILD_DONE: &str = "proyecto abierto con plazas:";

/// Proceso hijo: espera la señal del padre y abre el proyecto.
#[test]
#[ignore = "proceso hijo de la prueba de migración simultánea; lo lanza el padre"]
fn migration_child_process() {
    let Ok(root) = std::env::var(CHILD_ROOT) else {
        return;
    };
    println!("\n{CHILD_READY}");
    std::io::stdin().read_line(&mut String::new()).unwrap();
    let (project, _) = Project::open(&root).unwrap();
    println!("\n{CHILD_DONE}{}", states(&project).len());
}

/// Dos procesos abren a la vez por primera vez una base anterior, y los dos la
/// abren bien.
fn open_from_two_processes(root: &Path, slots: usize) {
    let spawn = || {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "migration_child_process",
                "--exact",
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(CHILD_ROOT, root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        (child, output)
    };
    let mut children: Vec<(Child, _)> = (0..2).map(|_| spawn()).collect();
    for (_, output) in &mut children {
        assert!(output.any(|line| line.unwrap() == CHILD_READY));
    }
    for (child, _) in &mut children {
        child.stdin.take().unwrap().write_all(b"\n").unwrap();
    }
    for (mut child, mut output) in children {
        let done = format!("{CHILD_DONE}{slots}");
        let opened = output.any(|line| line.unwrap() == done);
        assert!(child.wait().unwrap().success() && opened);
    }
    assert_eq!(schema_version(root), LATEST);
}

#[test]
fn two_processes_migrate_a_version_4_project_once() {
    for _ in 0..5 {
        let (scene, expected) = version_4();
        let before = rows(&scene.root);
        drop(scene.project);
        open_from_two_processes(&scene.root, expected.len());
        assert_eq!(rows(&scene.root), before);
        let (project, report) = Project::open(&scene.root).unwrap();
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(states(&project), expected);
    }
}

#[test]
fn two_processes_migrate_a_version_3_project_once() {
    for _ in 0..5 {
        let common::Fixture {
            project,
            root,
            directory,
            ..
        } = common::fixture();
        let (before, slots) = (project.load().unwrap(), project.import_slots().unwrap());
        let units = project.unit_states().unwrap();
        drop(project);
        common::downgrade(&root, 3);

        open_from_two_processes(&root, slots.len());
        let (project, report) = Project::open(&root).unwrap();
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(project.load().unwrap(), before);
        assert_eq!(project.import_slots().unwrap(), slots);
        assert_eq!(project.unit_states().unwrap(), units);
        drop(project);
        drop(directory);
    }
}
