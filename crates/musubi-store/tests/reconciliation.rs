//! Aplicar planes de reconciliación por el almacén (S1.3, §4.4 y §6.2):
//! transacción con la revisión de la página, archivado con ID e historial,
//! notas candidatas de regiones archivadas, conflictos y secuencias
//! persistidos, y el mismo estado tras reabrir.

mod common;

use std::collections::BTreeSet;
use std::num::NonZeroU32;

use common::{Fixture, asset_ref, command, dimensions, fixture, hash, model, rect};
use musubi_domain::{
    AssetRole, ChapterContent, ConflictReason, CulturalNote, EditorialText, Issue, NoteAnchor,
    NoteDisposition, NoteId, Page, PageContent, PageId, Panel, PanelDetection, PanelId,
    ReconcileError, Rect, ReferenceError, RegionChanges, RegionDetection, RegionGeometry, RegionId,
    RegionKind, ResolutionOrigin, TextRegion, Tracked, order, reconcile_panels, reconcile_regions,
    region_intervention,
};
use musubi_store::{
    Committed, EntityKind, Precondition, ProjectRevision, RequiredScopes, RevisionScope, StoreError,
};
use proptest::prelude::*;

/// Página 3 añadida al fixture, toda detectada salvo `approved`.
struct Scene {
    fixture: Fixture,
    page: PageId,
    /// Emparejada con una detección desplazada.
    matched: RegionId,
    /// Desaparece sin intervención: se archiva con su nota candidata.
    vanished: RegionId,
    /// Desaparece con aprobación: se conserva en conflicto.
    approved: RegionId,
    candidate: NoteId,
    kept_panel: PanelId,
    vanished_panel: PanelId,
}

fn detected_region(fixture: &mut Fixture, page: PageId, bbox: Rect, order: u32) -> TextRegion {
    TextRegion::new(
        RegionId::generate(&mut fixture.ids),
        page,
        Tracked::from_proposal(model(RegionGeometry::from_bbox(bbox), 0.9, 1)),
        Tracked::from_proposal(model(RegionKind::DialogueBubble, 0.9, 2)),
        order,
    )
    .unwrap()
}

fn detected_panel(fixture: &mut Fixture, page: PageId, bbox: Rect, order: u32) -> Panel {
    Panel::new(
        PanelId::generate(&mut fixture.ids),
        page,
        Tracked::from_proposal(model(RegionGeometry::from_bbox(bbox), 0.8, 3)),
        order,
    )
}

fn scene() -> Scene {
    let mut fixture = fixture();
    let page_id = PageId::generate(&mut fixture.ids);
    let source = fixture
        .project
        .assets()
        .publish(page_id, b"imagen de origen 3")
        .unwrap();
    let mut page = Page::new(
        page_id,
        fixture.content.chapter.id,
        NonZeroU32::new(3).unwrap(),
        dimensions(),
        ResolutionOrigin::Declared,
        asset_ref(&source, AssetRole::SourceImage),
    );
    let kept_panel = detected_panel(&mut fixture, page_id, rect(0.0, 0.0, 1000.0, 450.0), 0);
    let vanished_panel = detected_panel(&mut fixture, page_id, rect(0.0, 450.0, 1000.0, 500.0), 1);
    let mut matched = detected_region(&mut fixture, page_id, rect(100.0, 100.0, 200.0, 100.0), 0);
    // `panel_id` automático hacia la viñeta que desaparecerá.
    let _ = matched
        .panel_id_mut()
        .propose(model(vanished_panel.id(), 0.6, 4));
    let vanished = detected_region(&mut fixture, page_id, rect(500.0, 100.0, 200.0, 100.0), 1);
    let mut approved = detected_region(&mut fixture, page_id, rect(100.0, 500.0, 200.0, 100.0), 2);
    approved.approve(hash(90), hash(90)).unwrap();
    // Orden fijado por el editor: `approved` antes que `matched`.
    page.set_region_sequence_by_human(vec![approved.id(), matched.id()]);

    // Nota candidata, sin intervención, originada y anclada en `vanished`.
    let candidate = CulturalNote::new(
        NoteId::generate(&mut fixture.ids),
        fixture.content.chapter.id,
        vanished.id(),
        Tracked::from_proposal(model(EditorialText::new("término"), 0.7, 5)),
        Tracked::from_proposal(model(EditorialText::new("N. del T.: nota."), 0.7, 6)),
        Tracked::from_proposal(model(
            NoteAnchor::Background {
                region_id: vanished.id(),
            },
            0.7,
            7,
        )),
        Tracked::from_proposal(model(NoteDisposition::Candidate, 0.7, 8)),
    )
    .unwrap();

    let content = PageContent {
        page,
        panels: vec![kept_panel.clone(), vanished_panel.clone()],
        regions: vec![matched.clone(), vanished.clone(), approved.clone()],
    };
    // La página trae una región aprobada y una secuencia manual: es una
    // creación editorial y declara la revisión del capítulo.
    let base = fixture
        .project
        .revisions()
        .unwrap()
        .expect([RevisionScope::Chapter])
        .unwrap();
    let committed = fixture
        .project
        .commit(base, &command("chapter.add-page"), |writer| {
            writer.confirm_asset(&source)?;
            writer.insert_page_content(&content)?;
            writer.put_note(&candidate)
        })
        .unwrap();
    assert!(committed.changed);
    Scene {
        fixture,
        page: page_id,
        matched: matched.id(),
        vanished: vanished.id(),
        approved: approved.id(),
        candidate: candidate.id(),
        kept_panel: kept_panel.id(),
        vanished_panel: vanished_panel.id(),
    }
}

fn region_detections() -> Vec<RegionDetection> {
    vec![
        // Nueva, debajo de todas.
        RegionDetection {
            geometry: model(
                RegionGeometry::from_bbox(rect(500.0, 800.0, 200.0, 100.0)),
                0.95,
                9,
            ),
            kind: model(RegionKind::BackgroundText, 0.95, 9),
        },
        // `matched` desplazada: IoU alto.
        RegionDetection {
            geometry: model(
                RegionGeometry::from_bbox(rect(105.0, 102.0, 200.0, 100.0)),
                0.97,
                10,
            ),
            kind: model(RegionKind::DialogueBubble, 0.97, 10),
        },
    ]
}

fn panel_detections() -> Vec<PanelDetection> {
    vec![
        PanelDetection {
            geometry: model(
                RegionGeometry::from_bbox(rect(0.0, 0.0, 1000.0, 460.0)),
                0.9,
                11,
            ),
        },
        PanelDetection {
            geometry: model(
                RegionGeometry::from_bbox(rect(0.0, 1000.0, 1000.0, 500.0)),
                0.9,
                12,
            ),
        },
    ]
}

/// Estado de la página tras redetectar y la revisión de la confirmación.
fn reconcile(scene: &mut Scene) -> (musubi_store::ProjectRevision, RegionId, PanelId) {
    let (content, notes, revisions) = scene.fixture.project.page_with_notes(scene.page).unwrap();
    let (conflicts, _) = scene.fixture.project.conflicts(scene.page).unwrap();
    assert_eq!(notes.len(), 1);
    let regions = reconcile_regions(
        &content,
        &[],
        &notes,
        region_detections(),
        &conflicts.regions,
        &mut scene.fixture.ids,
    )
    .unwrap();
    let panels = reconcile_panels(
        &content,
        &[],
        panel_detections(),
        &conflicts.panels,
        &mut scene.fixture.ids,
    )
    .unwrap();
    let created_region = regions.created().next().unwrap().0;
    let created_panel = panels.created().next().unwrap().0;
    let mut scopes = regions.required_scopes();
    scopes.extend(panels.required_scopes());
    assert_eq!(scopes, BTreeSet::from([RevisionScope::Page(scene.page)]));

    // Sin la revisión de la página el plan no se aplica y no queda nada.
    let history = scene.fixture.project.history().unwrap().len();
    assert_eq!(
        scene
            .fixture
            .project
            .commit(
                Precondition::CheckedByCaller,
                &command("pipeline.detect"),
                |writer| writer.apply_region_plan(&regions).map(drop)
            )
            .unwrap_err(),
        StoreError::UnguardedWrite
    );
    assert_eq!(scene.fixture.project.history().unwrap().len(), history);

    let committed = scene
        .fixture
        .project
        .commit(
            revisions.expect(scopes).unwrap(),
            &command("pipeline.detect"),
            |writer| {
                let regions = writer.apply_region_plan(&regions)?;
                let panels = writer.apply_panel_plan(&panels)?;
                Ok((regions, panels))
            },
        )
        .unwrap();
    assert!(committed.changed);
    let (region_changes, panel_changes) = committed.value;
    assert_eq!(region_changes.archived, vec![scene.vanished]);
    assert_eq!(region_changes.archived_notes, vec![scene.candidate]);
    assert_eq!(panel_changes.archived, vec![scene.vanished_panel]);
    assert_eq!(
        panel_changes
            .updated_regions
            .iter()
            .map(TextRegion::id)
            .collect::<Vec<_>>(),
        vec![scene.matched, scene.approved, created_region]
    );
    (committed.version, created_region, created_panel)
}

/// Comprueba el estado reconciliado, antes y después de reabrir.
fn assert_reconciled(
    scene: &Scene,
    project: &musubi_store::Project,
    version: musubi_store::ProjectRevision,
    created_region: RegionId,
    created_panel: PanelId,
) {
    let (page, revisions) = project.page(scene.page).unwrap();
    assert_eq!(revisions.page(scene.page), Some(version));
    let ids: Vec<RegionId> = page.regions.iter().map(TextRegion::id).collect();
    assert!(ids.contains(&scene.matched));
    assert!(ids.contains(&scene.approved));
    assert!(ids.contains(&created_region));
    assert!(!ids.contains(&scene.vanished));
    let region = |id| {
        page.regions
            .iter()
            .find(|region| region.id() == id)
            .unwrap()
    };

    // Emparejada: mismo ID, geometría propuesta y `panel_id` automático de la
    // viñeta que la contiene en lugar de la archivada.
    let matched = region(scene.matched);
    assert_eq!(
        matched.geometry().value().bbox(),
        rect(105.0, 102.0, 200.0, 100.0)
    );
    assert_eq!(matched.panel_id().value(), Some(&scene.kept_panel));
    // Aprobada y desaparecida: conservada con conflicto.
    let approved = region(scene.approved);
    assert!(approved.issues().contains(&Issue::RegionConflict));
    assert!(approved.review().is_approved_for(hash(90)));
    // La nueva queda en la viñeta creada en la misma confirmación.
    assert_eq!(
        region(created_region).panel_id().value(),
        Some(&created_panel)
    );

    // Orden: la secuencia manual no cambia y la nueva se inserta tras la
    // región fijada que la precede en el orden automático.
    assert_eq!(
        page.page.region_sequence(),
        &[scene.approved, scene.matched]
    );
    let mut by_ordinal = page.regions.clone();
    by_ordinal.sort_by_key(TextRegion::reading_order);
    let derived: Vec<RegionId> = by_ordinal.iter().map(TextRegion::id).collect();
    assert_eq!(derived, vec![scene.approved, created_region, scene.matched]);
    assert!(order::preserves_sequence(
        page.page.region_sequence(),
        &derived
    ));

    let panels: Vec<PanelId> = page.panels.iter().map(Panel::id).collect();
    assert!(panels.contains(&scene.kept_panel));
    assert!(panels.contains(&created_panel));
    assert!(!panels.contains(&scene.vanished_panel));

    // Archivadas: consultables con su ID, su estado y la confirmación.
    let (archived, _) = project.archived_regions(scene.page).unwrap();
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0].value.id(), scene.vanished);
    assert_eq!(archived[0].archived_in, version);
    let (archived_panels, _) = project.archived_panels(scene.page).unwrap();
    assert_eq!(archived_panels.len(), 1);
    assert_eq!(archived_panels[0].value.id(), scene.vanished_panel);
    let notes = project.archived_notes().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].value.id(), scene.candidate);
    assert_eq!(notes[0].value.origin_region_id(), scene.vanished);
    let (loaded, _) = project.load().unwrap();
    assert!(loaded.notes.iter().all(|note| note.id() != scene.candidate));

    // Conflictos de reconciliación persistidos.
    let (conflicts, conflict_revisions) = project.conflicts(scene.page).unwrap();
    assert_eq!(conflict_revisions, revisions);
    assert!(conflicts.panels.is_empty());
    assert_eq!(conflicts.regions.len(), 1);
    assert_eq!(conflicts.regions[0].existing, vec![scene.approved]);
    assert!(
        conflicts.regions[0]
            .reasons
            .contains(&ConflictReason::Disappeared)
    );
    assert!(conflicts.regions[0].proposals.is_empty());

    // Historial: el archivado guarda el mismo estado y cambia la marca.
    let history = project.history().unwrap();
    let record = history
        .iter()
        .find(|record| record.revision == version)
        .unwrap();
    let archived_change = record
        .changes
        .iter()
        .find(|change| {
            change.entity == EntityKind::Region && change.entity_id == scene.vanished.to_string()
        })
        .unwrap();
    assert!(!archived_change.before_archived);
    assert!(archived_change.after_archived);
    assert_eq!(archived_change.before, archived_change.after);
    assert_eq!(
        archived_change.before_position,
        archived_change.after_position
    );
    assert!(record.changes.iter().any(|change| {
        change.entity == EntityKind::Note
            && change.entity_id == scene.candidate.to_string()
            && change.after_archived
    }));
}

#[test]
fn a_reconciliation_plan_survives_reopening() {
    let mut scene = scene();
    let (version, created_region, created_panel) = reconcile(&mut scene);
    assert_reconciled(
        &scene,
        &scene.fixture.project,
        version,
        created_region,
        created_panel,
    );
    let (loaded, _) = scene.fixture.project.load().unwrap();
    let history = scene.fixture.project.history().unwrap();

    let Scene { fixture, .. } = &scene;
    let root = fixture.root.clone();
    let (project, report) = musubi_store::Project::open(&root).unwrap();
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(project.load().unwrap().0, loaded);
    assert_eq!(project.history().unwrap(), history);
    assert_reconciled(&scene, &project, version, created_region, created_panel);
}

#[test]
fn reconciling_again_with_the_same_detections_changes_nothing() {
    let mut scene = scene();
    let (version, _, _) = reconcile(&mut scene);
    let (content, notes, revisions) = scene.fixture.project.page_with_notes(scene.page).unwrap();
    let (conflicts, _) = scene.fixture.project.conflicts(scene.page).unwrap();
    let regions = reconcile_regions(
        &content,
        &[],
        &notes,
        region_detections(),
        &conflicts.regions,
        &mut scene.fixture.ids,
    )
    .unwrap();
    let panels = reconcile_panels(
        &content,
        &[],
        panel_detections(),
        &conflicts.panels,
        &mut scene.fixture.ids,
    )
    .unwrap();
    assert_eq!(regions.created().count(), 0);
    assert_eq!(regions.archived().count(), 0);
    assert_eq!(panels.created().count(), 0);
    let committed = scene
        .fixture
        .project
        .commit(
            revisions.expect([RevisionScope::Page(scene.page)]).unwrap(),
            &command("pipeline.detect"),
            |writer| {
                writer.apply_region_plan(&regions)?;
                writer.apply_panel_plan(&panels).map(drop)
            },
        )
        .unwrap();
    assert!(!committed.changed);
    assert_eq!(scene.fixture.project.revision().unwrap(), version);
}

#[test]
fn a_plan_over_an_outdated_reading_is_rejected() {
    let mut scene = scene();
    let (content, notes, revisions) = scene.fixture.project.page_with_notes(scene.page).unwrap();
    let (conflicts, _) = scene.fixture.project.conflicts(scene.page).unwrap();
    let plan = reconcile_regions(
        &content,
        &[],
        &notes,
        region_detections(),
        &conflicts.regions,
        &mut scene.fixture.ids,
    )
    .unwrap();
    let base = revisions.expect([RevisionScope::Page(scene.page)]).unwrap();

    // El editor aprueba la región que el plan archivaría. Es un comando
    // editorial: declara la revisión de partida de la página.
    let vanished = scene.vanished;
    scene
        .fixture
        .project
        .commit(base.clone(), &command("region.approve"), |writer| {
            writer.update_region(vanished, |region| {
                region.approve(hash(91), hash(91)).unwrap();
                Ok(())
            })
        })
        .unwrap();
    // Con la revisión leída choca con la página.
    assert!(matches!(
        scene
            .fixture
            .project
            .commit(base, &command("pipeline.detect"), |writer| writer
                .apply_region_plan(&plan)
                .map(drop))
            .unwrap_err(),
        StoreError::ScopeConflict { scope: RevisionScope::Page(page), .. } if page == scene.page
    ));
    // Con una revisión al día, el dominio detecta que el plan está obsoleto.
    let (_, fresh) = scene.fixture.project.page(scene.page).unwrap();
    assert_eq!(
        scene
            .fixture
            .project
            .commit(
                fresh.expect([RevisionScope::Page(scene.page)]).unwrap(),
                &command("pipeline.detect"),
                |writer| writer.apply_region_plan(&plan).map(drop)
            )
            .unwrap_err(),
        StoreError::Reconcile(ReconcileError::StalePlan)
    );
    // La región aprobada sigue activa y nada quedó archivado.
    let (archived, _) = scene.fixture.project.archived_regions(scene.page).unwrap();
    assert!(archived.is_empty());
}

#[test]
fn archived_elements_can_be_restored_with_their_ids() {
    let mut scene = scene();
    let (version, _, _) = reconcile(&mut scene);
    let (_, revisions) = scene.fixture.project.page(scene.page).unwrap();
    let base = revisions.expect([RevisionScope::Page(scene.page)]).unwrap();
    let (vanished, candidate, panel) = (scene.vanished, scene.candidate, scene.vanished_panel);

    // Restaurar sin la revisión de la página no se admite.
    assert_eq!(
        scene
            .fixture
            .project
            .commit(
                Precondition::CheckedByCaller,
                &command("region.restore"),
                |writer| writer.restore_region(vanished)
            )
            .unwrap_err(),
        StoreError::UnguardedWrite
    );
    // Restaurar la nota antes que su región deja una referencia rota.
    assert!(matches!(
        scene
            .fixture
            .project
            .commit(base.clone(), &command("note.restore"), |writer| writer
                .restore_note(candidate))
            .unwrap_err(),
        StoreError::InvalidReference(_)
    ));
    // Una archivada no se edita ni se archiva otra vez; una activa no se
    // restaura.
    let (archived, _) = scene.fixture.project.archived_regions(scene.page).unwrap();
    let stored = archived[0].value.clone();
    for (error, expected) in [
        (
            scene
                .fixture
                .project
                .commit(base.clone(), &command("region.edit"), |writer| {
                    writer.put_region(&stored)
                })
                .unwrap_err(),
            StoreError::Archived {
                entity: "la región",
            },
        ),
        (
            scene
                .fixture
                .project
                .commit(base.clone(), &command("region.archive"), |writer| {
                    writer.archive_region(vanished)
                })
                .unwrap_err(),
            StoreError::Archived {
                entity: "la región",
            },
        ),
        (
            scene
                .fixture
                .project
                .commit(base.clone(), &command("region.restore"), |writer| {
                    writer.restore_region(scene.matched)
                })
                .unwrap_err(),
            StoreError::NotArchived {
                entity: "la región",
            },
        ),
    ] {
        assert_eq!(error, expected);
    }

    let committed = scene
        .fixture
        .project
        .commit(base, &command("region.restore"), |writer| {
            writer.restore_panel(panel)?;
            writer.restore_region(vanished)?;
            writer.restore_note(candidate)
        })
        .unwrap();
    assert!(committed.version > version);
    let (page, _) = scene.fixture.project.page(scene.page).unwrap();
    let restored = page
        .regions
        .iter()
        .find(|region| region.id() == vanished)
        .unwrap();
    // Mismo estado salvo el ordinal, que se vuelve a derivar: la restaurada
    // no tiene posición fijada y va primero por estar más arriba.
    let mut expected = stored.clone();
    expected.set_reading_order(0);
    assert_eq!(restored, &expected);
    let mut ordinals: Vec<u32> = page.regions.iter().map(TextRegion::reading_order).collect();
    ordinals.sort_unstable();
    assert_eq!(ordinals, [0, 1, 2, 3]);
    let mut by_ordinal = page.regions.clone();
    by_ordinal.sort_by_key(TextRegion::reading_order);
    let derived: Vec<RegionId> = by_ordinal.iter().map(TextRegion::id).collect();
    assert!(order::preserves_sequence(
        page.page.region_sequence(),
        &derived
    ));
    assert_eq!(
        page.page.region_sequence(),
        &[scene.approved, scene.matched]
    );
    let mut panel_ordinals: Vec<u32> = page.panels.iter().map(Panel::reading_order).collect();
    panel_ordinals.sort_unstable();
    assert_eq!(panel_ordinals, [0, 1, 2]);
    assert!(page.panels.iter().any(|candidate| candidate.id() == panel));
    let (loaded, _) = scene.fixture.project.load().unwrap();
    assert!(loaded.notes.iter().any(|note| note.id() == candidate));
    assert!(scene.fixture.project.archived_notes().unwrap().is_empty());
    let (archived, _) = scene.fixture.project.archived_regions(scene.page).unwrap();
    assert!(archived.is_empty());
}

#[test]
fn an_active_note_cannot_point_at_an_archived_region() {
    let mut scene = scene();
    let (_, revisions) = scene.fixture.project.page(scene.page).unwrap();
    let vanished = scene.vanished;
    let error = scene
        .fixture
        .project
        .commit(
            revisions.expect([RevisionScope::Page(scene.page)]).unwrap(),
            &command("region.archive"),
            |writer| writer.archive_region(vanished),
        )
        .unwrap_err();
    assert!(
        matches!(error, StoreError::InvalidReference(_)),
        "{error:?}"
    );
    let (archived, _) = scene.fixture.project.archived_regions(scene.page).unwrap();
    assert!(archived.is_empty());

    // Archivar antes la nota lo permite: la FK de origen sigue apuntando a
    // una fila conservada.
    let candidate = scene.candidate;
    scene
        .fixture
        .project
        .commit(
            revisions.expect([RevisionScope::Page(scene.page)]).unwrap(),
            &command("region.archive"),
            |writer| {
                writer.archive_note(candidate)?;
                writer.archive_region(vanished)
            },
        )
        .unwrap();
    let content: ChapterContent = scene.fixture.project.load().unwrap().0;
    content.validate().unwrap();
}

#[test]
fn a_region_plan_on_one_page_does_not_touch_the_others() {
    let mut scene = scene();
    let before = scene.fixture.project.revisions().unwrap();
    let (version, _, _) = reconcile(&mut scene);
    let after = scene.fixture.project.revisions().unwrap();
    assert_eq!(after.page(scene.page), Some(version));
    for index in 0..2 {
        let page = scene.fixture.page_id(index);
        assert_eq!(after.page(page), before.page(page));
    }
    assert_eq!(after.chapter(), before.chapter());
}

#[test]
fn a_note_across_pages_makes_the_plan_require_both_pages() {
    let mut scene = scene();
    let other_page = scene.fixture.page_id(1);
    let other_region = scene.fixture.content.pages[1].regions[0].id();
    // Nota automática con origen en la región que desaparecerá (página 3) y
    // anclaje en una región de la página 2.
    let note = CulturalNote::new(
        NoteId::generate(&mut scene.fixture.ids),
        scene.fixture.content.chapter.id,
        scene.vanished,
        Tracked::from_proposal(model(EditorialText::new("otro"), 0.7, 13)),
        Tracked::from_proposal(model(EditorialText::new("N. del T.: otra."), 0.7, 14)),
        Tracked::from_proposal(model(
            NoteAnchor::Background {
                region_id: other_region,
            },
            0.7,
            15,
        )),
        Tracked::from_proposal(model(NoteDisposition::Candidate, 0.7, 16)),
    )
    .unwrap();
    let created = scene
        .fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.notes"),
            |writer| writer.put_note(&note),
        )
        .unwrap();
    // Una nota que cambia avanza las páginas de su origen y de su anclaje.
    let revisions = scene.fixture.project.revisions().unwrap();
    assert_eq!(revisions.page(scene.page), Some(created.version));
    assert_eq!(revisions.page(other_page), Some(created.version));
    assert!(revisions.page(scene.fixture.page_id(0)) < Some(created.version));

    let (content, notes, revisions) = scene.fixture.project.page_with_notes(scene.page).unwrap();
    assert_eq!(notes.len(), 2);
    let cross = notes
        .iter()
        .find(|linked| linked.note.id() == note.id())
        .unwrap();
    assert_eq!(
        (cross.origin_page, cross.anchor_page),
        (scene.page, other_page)
    );
    // La lectura trae las revisiones de las dos páginas.
    assert_eq!(revisions.page(other_page), Some(created.version));
    let (conflicts, _) = scene.fixture.project.conflicts(scene.page).unwrap();
    let plan = reconcile_regions(
        &content,
        &[],
        &notes,
        region_detections(),
        &conflicts.regions,
        &mut scene.fixture.ids,
    )
    .unwrap();
    let scopes = plan.required_scopes();
    assert_eq!(
        scopes,
        BTreeSet::from([
            RevisionScope::Page(scene.page),
            RevisionScope::Page(other_page)
        ])
    );

    // Solo con la página reconciliada no basta.
    let error = scene
        .fixture
        .project
        .commit(
            revisions.expect([RevisionScope::Page(scene.page)]).unwrap(),
            &command("pipeline.detect"),
            |writer| writer.apply_region_plan(&plan).map(drop),
        )
        .unwrap_err();
    assert_eq!(error, StoreError::UnguardedWrite);

    // Un cambio en la página 2 entretanto hace chocar el plan.
    let base = revisions.expect(scopes.clone()).unwrap();
    let edit = scene
        .fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.translate"),
            |writer| {
                writer.update_region(other_region, |region| {
                    let outcome = region.translation_mut().propose(model(
                        EditorialText::new("Festival cultural"),
                        0.9,
                        17,
                    ));
                    assert!(outcome.is_applied());
                    Ok(())
                })
            },
        )
        .unwrap();
    assert_eq!(
        scene
            .fixture
            .project
            .commit(base, &command("pipeline.detect"), |writer| writer
                .apply_region_plan(&plan)
                .map(drop))
            .unwrap_err(),
        StoreError::ScopeConflict {
            scope: RevisionScope::Page(other_page),
            expected: created.version.get(),
            current: edit.version.get(),
        }
    );

    // Con las revisiones al día de las dos páginas se aplica y las dos
    // avanzan.
    let (_, _, fresh) = scene.fixture.project.page_with_notes(scene.page).unwrap();
    let committed = scene
        .fixture
        .project
        .commit(
            fresh.expect(scopes).unwrap(),
            &command("pipeline.detect"),
            |writer| writer.apply_region_plan(&plan),
        )
        .unwrap();
    assert!(committed.value.archived_notes.contains(&note.id()));
    let after = scene.fixture.project.revisions().unwrap();
    assert_eq!(after.page(scene.page), Some(committed.version));
    assert_eq!(after.page(other_page), Some(committed.version));
    let archived = scene.fixture.project.archived_notes().unwrap();
    assert!(
        archived
            .iter()
            .any(|archived| archived.value.id() == note.id())
    );
}

#[test]
fn conflicts_are_purged_when_their_region_is_archived_or_removed() {
    let mut scene = scene();
    reconcile(&mut scene);
    let (page, revisions) = scene.fixture.project.page(scene.page).unwrap();
    let (conflicts, _) = scene.fixture.project.conflicts(scene.page).unwrap();
    assert_eq!(conflicts.regions[0].existing, vec![scene.approved]);

    // El editor saca la región de la secuencia y la archiva: el conflicto
    // desaparece con ella.
    let mut edited = page.page.clone();
    edited.set_region_sequence_by_human(vec![scene.matched]);
    let approved = scene.approved;
    scene
        .fixture
        .project
        .commit(
            revisions.expect([RevisionScope::Page(scene.page)]).unwrap(),
            &command("region.archive"),
            |writer| {
                writer.put_page(&edited)?;
                writer.archive_region(approved)
            },
        )
        .unwrap();
    let (conflicts, _) = scene.fixture.project.conflicts(scene.page).unwrap();
    assert!(conflicts.is_empty());
    let (archived, _) = scene.fixture.project.archived_regions(scene.page).unwrap();
    assert!(
        archived
            .iter()
            .any(|archived| archived.value.id() == approved)
    );
}

#[test]
fn conflicts_are_purged_when_their_region_is_removed() {
    let mut scene = scene();
    reconcile(&mut scene);
    let (page, revisions) = scene.fixture.project.page(scene.page).unwrap();
    let (conflicts, _) = scene.fixture.project.conflicts(scene.page).unwrap();
    assert_eq!(conflicts.regions[0].existing, vec![scene.approved]);

    let mut edited = page.page.clone();
    edited.set_region_sequence_by_human(vec![scene.matched]);
    let approved = scene.approved;
    scene
        .fixture
        .project
        .commit(
            revisions.expect([RevisionScope::Page(scene.page)]).unwrap(),
            &command("region.remove"),
            |writer| {
                writer.put_page(&edited)?;
                writer.remove_region(approved)
            },
        )
        .unwrap();
    let (conflicts, _) = scene.fixture.project.conflicts(scene.page).unwrap();
    assert!(conflicts.regions.is_empty());
}

#[test]
fn a_restored_region_needs_its_panel_to_be_active() {
    let mut scene = scene();
    let (vanished, matched, candidate, panel) = (
        scene.vanished,
        scene.matched,
        scene.candidate,
        scene.vanished_panel,
    );
    // `vanished` apunta de forma automática a la viñeta y se archiva.
    scene
        .fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.panels"),
            |writer| {
                writer.update_region(vanished, |region| {
                    assert!(
                        region
                            .panel_id_mut()
                            .propose(model(panel, 0.6, 18))
                            .is_applied()
                    );
                    Ok(())
                })
            },
        )
        .unwrap();
    let (_, revisions) = scene.fixture.project.page(scene.page).unwrap();
    scene
        .fixture
        .project
        .commit(
            revisions.expect([RevisionScope::Page(scene.page)]).unwrap(),
            &command("region.archive"),
            |writer| {
                writer.archive_note(candidate)?;
                writer.archive_region(vanished)?;
                // La otra región deja de apuntar a la viñeta y esta se archiva.
                writer.update_region(matched, |region| {
                    assert!(region.panel_id_mut().retract_proposal().is_applied());
                    Ok(())
                })?;
                writer.archive_panel(panel)
            },
        )
        .unwrap();

    // Restaurar la región sola deja una referencia a una viñeta archivada.
    let (_, revisions) = scene.fixture.project.page(scene.page).unwrap();
    let base = revisions.expect([RevisionScope::Page(scene.page)]).unwrap();
    let error = scene
        .fixture
        .project
        .commit(base.clone(), &command("region.restore"), |writer| {
            writer.restore_region(vanished)
        })
        .unwrap_err();
    assert_eq!(
        error,
        StoreError::InvalidReference(ReferenceError::PanelOutsidePage {
            region: vanished,
            panel
        })
    );
    // Restaurando antes la viñeta, en la misma confirmación, se admite.
    scene
        .fixture
        .project
        .commit(base, &command("region.restore"), |writer| {
            writer.restore_panel(panel)?;
            writer.restore_region(vanished)
        })
        .unwrap();
    let (page, _) = scene.fixture.project.page(scene.page).unwrap();
    let restored = page
        .regions
        .iter()
        .find(|region| region.id() == vanished)
        .unwrap();
    assert_eq!(restored.panel_id().value(), Some(&panel));
}

#[test]
fn reprocessing_a_region_conflict_with_proposals_keeps_reserved_ids_and_changes_nothing() {
    let mut fixture = fixture();
    let page = fixture.page_id(0);
    let (content, notes, revisions) = fixture.project.page_with_notes(page).unwrap();
    let region_a = content
        .regions
        .iter()
        .find(|region| *region.kind().value() != RegionKind::Ignore)
        .unwrap()
        .id();
    let detections = vec![
        RegionDetection {
            geometry: model(
                RegionGeometry::from_bbox(rect(100.0, 100.0, 75.0, 120.0)),
                0.9,
                70,
            ),
            kind: model(RegionKind::DialogueBubble, 0.9, 71),
        },
        RegionDetection {
            geometry: model(
                RegionGeometry::from_bbox(rect(175.0, 100.0, 75.0, 120.0)),
                0.9,
                72,
            ),
            kind: model(RegionKind::DialogueBubble, 0.9, 73),
        },
    ];
    let plan = reconcile_regions(
        &content,
        &[],
        &notes,
        detections.clone(),
        &[],
        &mut fixture.ids,
    )
    .unwrap();
    assert_eq!(
        plan.outcome(region_a),
        Some(musubi_domain::ExistingOutcome::Conflict)
    );
    assert_eq!(
        plan.conflicts()[0].reasons,
        BTreeSet::from([ConflictReason::Split])
    );
    assert_eq!(plan.conflicts()[0].proposals.len(), 2);
    let first = fixture
        .project
        .commit(
            revisions.expect([RevisionScope::Page(page)]).unwrap(),
            &command("pipeline.detect"),
            |writer| writer.apply_region_plan(&plan),
        )
        .unwrap();
    assert!(first.changed);
    let (stored, _) = fixture.project.conflicts(page).unwrap();
    assert_eq!(stored.regions.as_slice(), plan.conflicts());
    let proposal_ids: Vec<RegionId> = stored.regions[0]
        .proposals
        .iter()
        .map(|proposal| proposal.id)
        .collect();
    let planned_ids: Vec<RegionId> = plan
        .conflicts()
        .iter()
        .flat_map(|conflict| conflict.proposals.iter().map(|proposal| proposal.id))
        .collect();
    assert_eq!(proposal_ids, planned_ids);

    // Reprocesar las mismas detecciones con los conflictos persistidos
    // conserva los IDs reservados y no escribe ni crea una revisión.
    let (content, notes, revisions) = fixture.project.page_with_notes(page).unwrap();
    let (stored, _) = fixture.project.conflicts(page).unwrap();
    let again = reconcile_regions(
        &content,
        &[],
        &notes,
        detections,
        &stored.regions,
        &mut fixture.ids,
    )
    .unwrap();
    assert_eq!(again.conflicts(), stored.regions.as_slice());
    assert_eq!(again.created().count(), 0);
    assert_eq!(again.archived().count(), 0);
    let revision = fixture.project.revision().unwrap();
    let history = fixture.project.history().unwrap().len();
    let repeated = fixture
        .project
        .commit(
            revisions.expect([RevisionScope::Page(page)]).unwrap(),
            &command("pipeline.detect"),
            |writer| writer.apply_region_plan(&again).map(drop),
        )
        .unwrap();
    assert!(!repeated.changed);
    assert_eq!(fixture.project.revision().unwrap(), revision);
    assert_eq!(fixture.project.history().unwrap().len(), history);
    let (after, _) = fixture.project.conflicts(page).unwrap();
    assert_eq!(after, stored);
}

#[test]
fn panel_conflicts_persist_round_trip_and_purge_on_remove_or_archive() {
    let mut fixture = fixture();
    let page = fixture.page_id(1);
    let region = fixture.content.pages[1].regions[0].id();
    let mut first = Panel::new(
        PanelId::generate(&mut fixture.ids),
        page,
        Tracked::from_proposal(model(
            RegionGeometry::from_bbox(rect(0.0, 0.0, 1000.0, 300.0)),
            0.9,
            81,
        )),
        0,
    );
    first.geometry_mut().confirm_by_human(None);
    let second = Panel::new(
        PanelId::generate(&mut fixture.ids),
        page,
        Tracked::from_proposal(model(
            RegionGeometry::from_bbox(rect(0.0, 300.0, 1000.0, 300.0)),
            0.9,
            82,
        )),
        1,
    );
    let first_id = first.id();
    let second_id = second.id();
    // `first` lleva geometría humana: la creación es editorial y declara la
    // revisión de su página.
    let base = fixture
        .project
        .revisions()
        .unwrap()
        .expect([RevisionScope::Page(page)])
        .unwrap();
    fixture
        .project
        .commit(base, &command("panel.add"), |writer| {
            writer.put_panel(&first)?;
            writer.put_panel(&second)?;
            // Sin viñeta por decisión del editor: se podrán borrar.
            writer.update_region(region, |region| {
                region.panel_id_mut().clear_by_human(None);
                Ok(())
            })
        })
        .unwrap();
    let (content, revisions) = fixture.project.page(page).unwrap();
    let detection = vec![PanelDetection {
        geometry: model(
            RegionGeometry::from_bbox(rect(0.0, 0.0, 1000.0, 600.0)),
            0.9,
            83,
        ),
    }];
    let plan = reconcile_panels(&content, &[], detection.clone(), &[], &mut fixture.ids).unwrap();
    assert_eq!(plan.conflicts()[0].proposals.len(), 1);
    fixture
        .project
        .commit(
            revisions.expect([RevisionScope::Page(page)]).unwrap(),
            &command("pipeline.panels"),
            |writer| writer.apply_panel_plan(&plan),
        )
        .unwrap();
    let (conflicts, _) = fixture.project.conflicts(page).unwrap();
    assert_eq!(conflicts.panels.as_slice(), plan.conflicts());
    let conflict = &conflicts.panels[0];
    assert_eq!(conflict.reasons, BTreeSet::from([ConflictReason::Merge]));
    assert_eq!(conflict.existing, [first_id, second_id]);
    assert_eq!(conflict.proposals.len(), 1);

    // Reabrir conserva el conflicto con sus propuestas.
    let Fixture {
        directory,
        root,
        project,
        mut ids,
        ..
    } = fixture;
    drop(project);
    let (mut project, report) = musubi_store::Project::open(&root).unwrap();
    assert!(report.is_clean(), "{report:?}");
    let (reopened, _) = project.conflicts(page).unwrap();
    assert_eq!(reopened.panels, conflicts.panels);

    // Reprocesar con el conflicto persistido conserva el ID reservado.
    let (content, _) = project.page(page).unwrap();
    let again = reconcile_panels(&content, &[], detection, &reopened.panels, &mut ids).unwrap();
    assert_eq!(again.conflicts(), reopened.panels.as_slice());

    // Borrar la primera viñeta la retira del conflicto; archivar la última
    // deja el registro vacío.
    let (_, revisions) = project.page(page).unwrap();
    project
        .commit(
            revisions.expect([RevisionScope::Page(page)]).unwrap(),
            &command("panel.remove"),
            |writer| writer.remove_panel(first_id),
        )
        .unwrap();
    let (after_remove, _) = project.conflicts(page).unwrap();
    assert_eq!(after_remove.panels.len(), 1);
    assert_eq!(after_remove.panels[0].existing, [second_id]);
    assert_eq!(after_remove.panels[0].proposals.len(), 1);
    let (_, revisions) = project.page(page).unwrap();
    project
        .commit(
            revisions.expect([RevisionScope::Page(page)]).unwrap(),
            &command("panel.archive"),
            |writer| writer.archive_panel(second_id),
        )
        .unwrap();
    let (after_archive, _) = project.conflicts(page).unwrap();
    assert!(after_archive.panels.is_empty());
    drop(project);
    drop(directory);
}

#[test]
fn an_automatic_note_anchored_in_an_archived_region_requires_origin_and_anchor_pages() {
    let mut scene = scene();
    let other_page = scene.fixture.page_id(1);
    let other_region = scene.fixture.content.pages[1].regions[0].id();
    let note = CulturalNote::new(
        NoteId::generate(&mut scene.fixture.ids),
        scene.fixture.content.chapter.id,
        other_region,
        Tracked::from_proposal(model(EditorialText::new("término"), 0.7, 31)),
        Tracked::from_proposal(model(EditorialText::new("N. del T.: nota."), 0.7, 32)),
        Tracked::from_proposal(model(
            NoteAnchor::Background {
                region_id: scene.vanished,
            },
            0.7,
            33,
        )),
        Tracked::from_proposal(model(NoteDisposition::Candidate, 0.7, 34)),
    )
    .unwrap();
    scene
        .fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.notes"),
            |writer| writer.put_note(&note),
        )
        .unwrap();
    let (content, notes, revisions) = scene.fixture.project.page_with_notes(scene.page).unwrap();
    let (conflicts, _) = scene.fixture.project.conflicts(scene.page).unwrap();
    let plan = reconcile_regions(
        &content,
        &[],
        &notes,
        region_detections(),
        &conflicts.regions,
        &mut scene.fixture.ids,
    )
    .unwrap();
    let scopes = plan.required_scopes();
    assert_eq!(
        scopes,
        BTreeSet::from([
            RevisionScope::Page(scene.page),
            RevisionScope::Page(other_page)
        ])
    );
    let committed = scene
        .fixture
        .project
        .commit(
            revisions.expect(scopes).unwrap(),
            &command("pipeline.detect"),
            |writer| writer.apply_region_plan(&plan),
        )
        .unwrap();
    assert!(committed.value.archived_notes.contains(&note.id()));
    let archived = scene.fixture.project.archived_notes().unwrap();
    assert!(
        archived
            .iter()
            .any(|archived| archived.value.id() == note.id())
    );
}

// ---------------------------------------------------------------------------
// Reconciliación dentro de la transacción en modo pipeline

fn detection(bbox: Rect) -> RegionDetection {
    RegionDetection {
        geometry: model(RegionGeometry::from_bbox(bbox), 0.9, 60),
        kind: model(RegionKind::DialogueBubble, 0.9, 60),
    }
}

/// Reconcilia la página 3 como lo hace la unidad `detect`: en modo pipeline y
/// declarando solo su página.
fn detect(
    scene: &mut Scene,
    detections: Vec<RegionDetection>,
) -> Result<Committed<ProjectRevision, RegionChanges>, StoreError> {
    let page = scene.page;
    let precondition = declared(scene);
    let ids = &mut scene.fixture.ids;
    scene
        .fixture
        .project
        .commit(precondition, &command("pipeline.detect"), |writer| {
            writer.reconcile_regions(page, detections, ids)
        })
}

fn declared(scene: &Scene) -> Precondition {
    let (_, revisions) = scene.fixture.project.page(scene.page).unwrap();
    revisions.expect_all_pipeline()
}

fn edit_region(scene: &mut Scene, id: RegionId, edit: impl FnOnce(&mut TextRegion)) {
    let (_, revisions) = scene.fixture.project.page(scene.page).unwrap();
    scene
        .fixture
        .project
        .commit(revisions.expect_all(), &command("region.edit"), |writer| {
            writer.update_region(id, |region| {
                edit(region);
                Ok(())
            })
        })
        .unwrap();
}

fn translate_by_hand(region: &mut TextRegion) {
    region
        .translation_mut()
        .set_by_human(EditorialText::new("Texto del editor"), Some(hash(61)));
}

fn active_region(scene: &Scene, id: RegionId) -> TextRegion {
    let (content, _) = scene.fixture.project.page(scene.page).unwrap();
    content
        .regions
        .into_iter()
        .find(|region| region.id() == id)
        .unwrap()
}

/// La región sigue activa y en conflicto, y solo cambiaron sus incidencias y
/// su ordinal.
fn assert_kept_in_conflict(scene: &Scene, before: &TextRegion) {
    let after = active_region(scene, before.id());
    assert!(after.issues().contains(&Issue::RegionConflict));
    let mut expected = before.clone();
    expected.issues_mut().insert(Issue::RegionConflict);
    expected.set_reading_order(after.reading_order());
    assert_eq!(after, expected);
}

/// Nota automática entre la región que desaparece y una de la página 2.
fn cross_note(scene: &mut Scene, origin: RegionId, anchor: RegionId) -> CulturalNote {
    CulturalNote::new(
        NoteId::generate(&mut scene.fixture.ids),
        scene.fixture.content.chapter.id,
        origin,
        Tracked::from_proposal(model(EditorialText::new("término"), 0.7, 62)),
        Tracked::from_proposal(model(EditorialText::new("N. del T.: nota."), 0.7, 62)),
        Tracked::from_proposal(model(NoteAnchor::Background { region_id: anchor }, 0.7, 62)),
        Tracked::from_proposal(model(NoteDisposition::Candidate, 0.7, 62)),
    )
    .unwrap()
}

fn put_note(scene: &mut Scene, note: &CulturalNote) {
    let base = scene.fixture.project.revisions().unwrap().expect_all();
    scene
        .fixture
        .project
        .commit(base, &command("note.add"), |writer| writer.put_note(note))
        .unwrap();
}

#[test]
fn the_pipeline_reconciles_inside_its_transaction() {
    let mut scene = scene();
    let page = scene.page;
    let precondition = declared(&scene);
    let ids = &mut scene.fixture.ids;
    let committed = scene
        .fixture
        .project
        .commit(precondition, &command("pipeline.detect"), |writer| {
            let regions = writer.reconcile_regions(page, region_detections(), ids)?;
            let panels = writer.reconcile_panels(page, panel_detections(), ids)?;
            Ok((regions, panels))
        })
        .unwrap();
    let (regions, panels) = &committed.value;
    assert_eq!(regions.archived, [scene.vanished]);
    assert_eq!(regions.archived_notes, [scene.candidate]);
    assert_eq!(panels.archived, [scene.vanished_panel]);
    // Mismo resultado que con un plan editorial, también tras reabrir.
    let (created_region, created_panel) = (regions.created[0].id(), panels.created[0].id());
    assert_reconciled(
        &scene,
        &scene.fixture.project,
        committed.version,
        created_region,
        created_panel,
    );
    let (reopened, _) = musubi_store::Project::open(&scene.fixture.root).unwrap();
    assert_reconciled(
        &scene,
        &reopened,
        committed.version,
        created_region,
        created_panel,
    );

    // Repetir las mismas detecciones no crea una revisión.
    let precondition = declared(&scene);
    let ids = &mut scene.fixture.ids;
    let again = scene
        .fixture
        .project
        .commit(precondition, &command("pipeline.detect"), |writer| {
            writer.reconcile_regions(page, region_detections(), ids)?;
            writer.reconcile_panels(page, panel_detections(), ids)
        })
        .unwrap();
    assert!(!again.changed);
}

#[test]
fn a_merge_found_by_the_pipeline_keeps_the_human_work() {
    let mut scene = scene();
    let (matched, vanished) = (scene.matched, scene.vanished);
    edit_region(&mut scene, vanished, translate_by_hand);
    let before = [matched, vanished].map(|id| active_region(&scene, id));
    let detections = vec![
        detection(rect(100.0, 100.0, 600.0, 100.0)),
        detection(rect(100.0, 500.0, 200.0, 100.0)),
    ];
    let committed = detect(&mut scene, detections.clone()).unwrap();
    assert!(committed.value.archived.is_empty());
    assert!(committed.value.archived_notes.is_empty());
    assert!(committed.value.created.is_empty());
    for region in &before {
        assert_kept_in_conflict(&scene, region);
    }
    let (conflicts, _) = scene.fixture.project.conflicts(scene.page).unwrap();
    assert_eq!(conflicts.regions.len(), 1);
    let conflict = &conflicts.regions[0];
    assert_eq!(conflict.reasons, BTreeSet::from([ConflictReason::Merge]));
    assert_eq!(conflict.existing, [matched, vanished]);
    assert_eq!(conflict.proposals.len(), 1);

    // La propuesta pendiente conserva su ID al repetir la detección.
    assert!(!detect(&mut scene, detections).unwrap().changed);
}

#[test]
fn a_split_found_by_the_pipeline_keeps_the_human_work() {
    let mut scene = scene();
    let matched = scene.matched;
    edit_region(&mut scene, matched, translate_by_hand);
    let before = active_region(&scene, matched);
    let committed = detect(
        &mut scene,
        vec![
            detection(rect(100.0, 100.0, 100.0, 100.0)),
            detection(rect(200.0, 100.0, 100.0, 100.0)),
            detection(rect(500.0, 100.0, 200.0, 100.0)),
            detection(rect(100.0, 500.0, 200.0, 100.0)),
        ],
    )
    .unwrap();
    assert!(committed.value.archived.is_empty());
    assert!(committed.value.created.is_empty());
    assert_kept_in_conflict(&scene, &before);
    let (conflicts, _) = scene.fixture.project.conflicts(scene.page).unwrap();
    assert_eq!(conflicts.regions.len(), 1);
    let conflict = &conflicts.regions[0];
    assert_eq!(conflict.reasons, BTreeSet::from([ConflictReason::Split]));
    assert_eq!(conflict.existing, [matched]);
    assert_eq!(conflict.proposals.len(), 2);
}

#[test]
fn a_disappearance_found_by_the_pipeline_only_archives_automatic_regions() {
    let mut scene = scene();
    let kept = [scene.matched, scene.approved].map(|id| active_region(&scene, id));
    let committed = detect(&mut scene, Vec::new()).unwrap();
    assert_eq!(committed.value.archived, [scene.vanished]);
    assert_eq!(committed.value.archived_notes, [scene.candidate]);
    for region in &kept {
        assert_kept_in_conflict(&scene, region);
    }
    let (content, _) = scene.fixture.project.page(scene.page).unwrap();
    assert_eq!(content.regions.len(), kept.len());
    assert_eq!(
        content.page.region_sequence(),
        [scene.approved, scene.matched]
    );
}

#[test]
fn the_pipeline_archives_an_automatic_note_of_an_undeclared_page() {
    let mut scene = scene();
    let other_page = scene.fixture.page_id(1);
    let other_region = scene.fixture.content.pages[1].regions[0].id();
    let vanished = scene.vanished;
    let outgoing = cross_note(&mut scene, vanished, other_region);
    let incoming = cross_note(&mut scene, other_region, vanished);
    put_note(&mut scene, &outgoing);
    put_note(&mut scene, &incoming);
    let before = scene.fixture.project.revisions().unwrap();

    // `detect` solo declara su página; el plan avanza también la otra.
    let committed = detect(&mut scene, region_detections()).unwrap();
    let archived: BTreeSet<NoteId> = committed.value.archived_notes.iter().copied().collect();
    assert_eq!(
        archived,
        BTreeSet::from([scene.candidate, outgoing.id(), incoming.id()])
    );
    let after = scene.fixture.project.revisions().unwrap();
    assert_eq!(after.page(scene.page), Some(committed.version));
    assert_eq!(after.page(other_page), Some(committed.version));
    let untouched = scene.fixture.page_id(0);
    assert_eq!(after.page(untouched), before.page(untouched));
    assert_eq!(after.chapter(), before.chapter());
    scene.fixture.project.load().unwrap();
}

#[test]
fn an_edited_note_of_another_page_keeps_its_region() {
    let mut scene = scene();
    let other_page = scene.fixture.page_id(1);
    let other_region = scene.fixture.content.pages[1].regions[0].id();
    let vanished = scene.vanished;
    let mut note = cross_note(&mut scene, other_region, vanished);
    note.explanation_mut()
        .set_by_human(EditorialText::new("N. del T.: del editor."), None);
    put_note(&mut scene, &note);
    let region = active_region(&scene, vanished);
    let before = scene.fixture.project.revisions().unwrap();
    let committed = detect(&mut scene, region_detections()).unwrap();
    assert!(committed.value.archived.is_empty());
    assert!(committed.value.archived_notes.is_empty());
    assert_kept_in_conflict(&scene, &region);
    let (loaded, after) = scene.fixture.project.load().unwrap();
    assert!(loaded.notes.contains(&note));
    // No hay nada que cambiar en la otra página.
    assert_eq!(after.page(other_page), before.page(other_page));
}

#[test]
fn a_reconciliation_does_not_open_other_writes_to_the_pipeline() {
    let mut scene = scene();
    let page = scene.page;
    let other_region = scene.fixture.content.pages[1].regions[0].id();
    let vanished = scene.vanished;
    let approved = active_region(&scene, scene.approved);
    let note = cross_note(&mut scene, vanished, other_region);
    put_note(&mut scene, &note);
    let (before, _) = scene.fixture.project.load().unwrap();
    let revision = scene.fixture.project.revision().unwrap();

    // Escrituras sueltas tras una reconciliación que sí tocó esas páginas.
    type Write<'a> = &'a dyn Fn(&mut musubi_store::ChapterWriter<'_>) -> Result<(), StoreError>;
    let other_page = |writer: &mut musubi_store::ChapterWriter<'_>| {
        writer.update_region(other_region, |region| {
            let _ = region.speaker_mut().propose(model(
                musubi_domain::CharacterId::from_raw(other_region.raw()),
                0.5,
                63,
            ));
            Ok(())
        })
    };
    let archive =
        |writer: &mut musubi_store::ChapterWriter<'_>| writer.archive_region(approved.id());
    let replace = |writer: &mut musubi_store::ChapterWriter<'_>| writer.put_region(&approved);
    let writes: [Write<'_>; 3] = [&other_page, &archive, &replace];
    for write in writes {
        let precondition = declared(&scene);
        let ids = &mut scene.fixture.ids;
        let error = scene
            .fixture
            .project
            .commit(precondition, &command("pipeline.detect"), |writer| {
                writer.reconcile_regions(page, region_detections(), ids)?;
                write(writer)
            })
            .unwrap_err();
        assert_eq!(error, StoreError::UnguardedWrite);
    }

    // Una unidad de otra página no puede reconciliar esta.
    let undeclared = scene
        .fixture
        .project
        .revisions()
        .unwrap()
        .expect_pipeline([RevisionScope::Page(scene.fixture.page_id(1))])
        .unwrap();
    let ids = &mut scene.fixture.ids;
    assert_eq!(
        scene
            .fixture
            .project
            .commit(undeclared, &command("pipeline.detect"), |writer| writer
                .reconcile_regions(page, region_detections(), ids)
                .map(drop))
            .unwrap_err(),
        StoreError::UnguardedWrite
    );

    // Un plan calculado fuera sigue siendo solo editorial.
    let (content, notes, revisions) = scene.fixture.project.page_with_notes(page).unwrap();
    let plan = reconcile_regions(
        &content,
        &[],
        &notes,
        region_detections(),
        &[],
        &mut scene.fixture.ids,
    )
    .unwrap();
    assert_eq!(
        scene
            .fixture
            .project
            .commit(
                revisions.expect_all_pipeline(),
                &command("pipeline.detect"),
                |writer| writer.apply_region_plan(&plan).map(drop)
            )
            .unwrap_err(),
        StoreError::UnguardedWrite
    );

    // Con una condición editorial hay que declarar también la otra página.
    let (_, only_page) = scene.fixture.project.page(page).unwrap();
    let ids = &mut scene.fixture.ids;
    assert_eq!(
        scene
            .fixture
            .project
            .commit(
                only_page.expect_all(),
                &command("region.redetect"),
                |writer| writer
                    .reconcile_regions(page, region_detections(), ids)
                    .map(drop)
            )
            .unwrap_err(),
        StoreError::UnguardedWrite
    );
    assert_eq!(scene.fixture.project.load().unwrap().0, before);
    assert_eq!(scene.fixture.project.revision().unwrap(), revision);

    let ids = &mut scene.fixture.ids;
    scene
        .fixture
        .project
        .commit(
            revisions.expect_all(),
            &command("region.redetect"),
            |writer| writer.reconcile_regions(page, region_detections(), ids),
        )
        .unwrap();
}

#[test]
fn an_edit_made_while_detecting_is_respected_when_confirming_again() {
    let mut scene = scene();
    let page = scene.page;
    let vanished = scene.vanished;
    let outdated = declared(&scene);
    edit_region(&mut scene, vanished, translate_by_hand);
    let edited = active_region(&scene, vanished);
    let ids = &mut scene.fixture.ids;
    assert!(matches!(
        scene
            .fixture
            .project
            .commit(outdated, &command("pipeline.detect"), |writer| writer
                .reconcile_regions(page, region_detections(), ids)),
        Err(StoreError::ScopeConflict { .. })
    ));
    // Las mismas detecciones con la revisión al día: el plan se calcula de
    // nuevo y la región editada ya no se archiva.
    let committed = detect(&mut scene, region_detections()).unwrap();
    assert!(committed.value.archived.is_empty());
    assert_kept_in_conflict(&scene, &edited);
}

#[test]
fn an_invalid_detection_is_rejected_without_writing() {
    let mut scene = scene();
    let revision = scene.fixture.project.revision().unwrap();
    let mut ignored = detection(rect(100.0, 100.0, 200.0, 100.0));
    ignored.kind = model(RegionKind::Ignore, 0.9, 64);
    for (invalid, expected) in [
        (
            detection(rect(900.0, 100.0, 200.0, 100.0)),
            ReconcileError::DetectionOutsidePage,
        ),
        (ignored, ReconcileError::EditorOnlyKind),
    ] {
        let error = detect(&mut scene, vec![invalid]).unwrap_err();
        assert_eq!(error, StoreError::Reconcile(expected));
        assert_eq!(error.origin(), musubi_store::ErrorOrigin::Content);
    }
    assert_eq!(scene.fixture.project.revision().unwrap(), revision);
}

/// Trabajo del editor sobre una región de la prueba de propiedades.
#[derive(Debug, Clone, Copy)]
enum Work {
    Untouched,
    Translation,
    ClearedSpeaker,
    ReleasedTranslation,
    Geometry,
    Ignore,
    Approval,
    FixedPosition,
    EditedNote,
    AutomaticNote,
}

fn work() -> impl Strategy<Value = Work> {
    prop_oneof![
        3 => Just(Work::Untouched),
        1 => Just(Work::Translation),
        1 => Just(Work::ClearedSpeaker),
        1 => Just(Work::ReleasedTranslation),
        1 => Just(Work::Geometry),
        1 => Just(Work::Ignore),
        1 => Just(Work::Approval),
        1 => Just(Work::FixedPosition),
        1 => Just(Work::EditedNote),
        1 => Just(Work::AutomaticNote),
    ]
}

/// Cajas en una rejilla gruesa, para que abunden los solapamientos.
fn bbox() -> impl Strategy<Value = Rect> {
    (0_u8..6, 0_u8..6, 1_u8..4, 1_u8..4).prop_map(|(x, y, width, height)| {
        let scale = |value: u8| f32::from(value) * 100.0;
        rect(scale(x), scale(y), scale(width), scale(height))
    })
}

fn apply_work(region: &mut TextRegion, work: Work) {
    match work {
        Work::Untouched | Work::FixedPosition | Work::EditedNote | Work::AutomaticNote => {}
        Work::Translation => translate_by_hand(region),
        Work::ClearedSpeaker => region.speaker_mut().clear_by_human(None),
        Work::ReleasedTranslation => {
            translate_by_hand(region);
            let _ = region.translation_mut().reenable_proposals();
        }
        Work::Geometry => region.geometry_mut().confirm_by_human(None),
        Work::Ignore => region.kind_mut().set_by_human(RegionKind::Ignore, None),
        Work::Approval => region.approve(hash(65), hash(65)).unwrap(),
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        ..common::proptest_config("proptest-regressions/tests/reconciliation.txt")
    })]

    /// Sean cuales sean las detecciones, la vía del pipeline no cambia ninguna
    /// decisión humana, no archiva nada intervenido y deja un capítulo válido.
    #[test]
    fn the_pipeline_never_loses_human_work_when_reconciling(
        existing in prop::collection::vec((bbox(), work()), 0..5),
        boxes in prop::collection::vec(bbox(), 0..5),
    ) {
        let mut fixture = fixture();
        let page = fixture.page_id(1);
        let far_region = fixture.content.pages[0].regions[0].id();
        let mut regions = Vec::new();
        let mut notes = Vec::new();
        let mut fixed = Vec::new();
        for (bbox, work) in existing {
            let mut region = detected_region(&mut fixture, page, bbox, 0);
            apply_work(&mut region, work);
            if matches!(work, Work::FixedPosition) {
                fixed.push(region.id());
            }
            if matches!(work, Work::EditedNote | Work::AutomaticNote) {
                let mut note = CulturalNote::new(
                    NoteId::generate(&mut fixture.ids),
                    fixture.content.chapter.id,
                    region.id(),
                    Tracked::from_proposal(model(EditorialText::new("término"), 0.7, 66)),
                    Tracked::from_proposal(model(EditorialText::new("N. del T.: a."), 0.7, 66)),
                    Tracked::from_proposal(model(
                        NoteAnchor::Background { region_id: far_region },
                        0.7,
                        66,
                    )),
                    Tracked::from_proposal(model(NoteDisposition::Candidate, 0.7, 66)),
                )
                .unwrap();
                if matches!(work, Work::EditedNote) {
                    note.disposition_mut().set_by_human(NoteDisposition::Included, None);
                }
                notes.push(note);
            }
            regions.push(region);
        }
        let base = fixture.project.revisions().unwrap().expect_all();
        fixture
            .project
            .commit(base, &command("test.prepare"), |writer| {
                for region in &regions {
                    writer.put_region(region)?;
                }
                for note in &notes {
                    writer.put_note(note)?;
                }
                writer.update_page(page, |page| {
                    page.set_region_sequence_by_human(fixed.clone());
                    Ok(())
                })
            })
            .unwrap();

        let (before, _) = fixture.project.load().unwrap();
        let (_, revisions) = fixture.project.page(page).unwrap();
        let detections: Vec<RegionDetection> = boxes.into_iter().map(detection).collect();
        let ids = &mut fixture.ids;
        let changes = fixture
            .project
            .commit(
                revisions.expect_all_pipeline(),
                &command("pipeline.detect"),
                |writer| writer.reconcile_regions(page, detections, ids),
            )
            .unwrap()
            .value;
        let (after, _) = fixture.project.load().unwrap();

        let content = |chapter: &ChapterContent| {
            chapter
                .pages
                .iter()
                .find(|content| content.page.id() == page)
                .unwrap()
                .clone()
        };
        let (before_page, after_page) = (content(&before), content(&after));
        prop_assert_eq!(&before_page.page, &after_page.page);
        for region in &before_page.regions {
            let found = after_page.regions.iter().find(|after| after.id() == region.id());
            match found {
                Some(after) => prop_assert!(region.preserves_human_decisions(after)),
                None => {
                    prop_assert!(changes.archived.contains(&region.id()));
                    prop_assert!(
                        region_intervention(region, &before_page.page, &before.notes).is_empty()
                    );
                }
            }
        }
        for note in &before.notes {
            if !after.notes.contains(note) {
                prop_assert!(changes.archived_notes.contains(&note.id()));
                prop_assert!(!musubi_domain::note_has_intervention(note));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Viñeta y orden de las regiones (S3.4)

/// Las viñetas, la asociación de cada región y los ordinales se confirman
/// juntos, y una decisión del editor sobre la viñeta no cambia.
#[test]
fn panels_associate_and_order_the_regions_in_the_same_commit() {
    let mut fixture = fixture();
    let page = fixture.page_id(1);
    let existing = fixture.content.pages[1].regions[0].id();
    let new =
        |fixture: &mut Fixture, x| detected_region(fixture, page, rect(x, 200.0, 100.0, 100.0), 0);
    let left = new(&mut fixture, 200.0);
    let right = new(&mut fixture, 700.0);
    let mut cleared = new(&mut fixture, 850.0);
    cleared.panel_id_mut().clear_by_human(None);
    let base = fixture.project.revisions().unwrap().expect_all();
    fixture
        .project
        .commit(base, &command("region.add"), |writer| {
            for region in [&left, &right, &cleared] {
                writer.put_region(region)?;
            }
            Ok(())
        })
        .unwrap();
    let detections: Vec<PanelDetection> = [0.0, 510.0]
        .map(|x| PanelDetection {
            geometry: model(
                RegionGeometry::from_bbox(rect(x, 0.0, 490.0, 700.0)),
                0.9,
                91,
            ),
        })
        .to_vec();
    let Fixture {
        directory,
        root,
        project,
        mut ids,
        ..
    } = fixture;
    let mut project = project;
    let mut detect = |project: &mut musubi_store::Project| {
        project
            .commit(
                Precondition::CheckedByCaller,
                &command("pipeline.panels_order"),
                |writer| writer.reconcile_panels(page, detections.clone(), &mut ids),
            )
            .unwrap()
    };
    let panels = detect(&mut project).value.created;
    let panel = |x: f32| {
        let found = panels
            .iter()
            .find(|panel| panel.geometry().value().bbox().x() == x);
        found.unwrap().id()
    };
    drop(project);

    let (mut project, report) = musubi_store::Project::open(&root).unwrap();
    assert!(report.is_clean(), "{report:?}");
    let (content, _) = project.page(page).unwrap();
    let mut regions = content.regions;
    regions.sort_by_key(TextRegion::reading_order);
    let found: Vec<_> = regions
        .iter()
        .map(|region| (region.id(), region.panel_id().value().copied()))
        .collect();
    assert_eq!(
        found,
        [
            (right.id(), Some(panel(510.0))),
            (cleared.id(), None),
            (existing, Some(panel(0.0))),
            (left.id(), Some(panel(0.0))),
        ]
    );
    assert!(regions[1].panel_id().is_cleared_by_human());
    // Repetir la detección no cambia nada.
    assert!(!detect(&mut project).changed);
    drop(directory);
}
