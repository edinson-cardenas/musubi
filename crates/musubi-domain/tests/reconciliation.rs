//! Reconciliación al redetectar y orden editorial (S1.3, §4.4).
//!
//! Casos concretos de fusión, división, empate de IoU, desaparición, nueva
//! detección, regiones `Ignore`, viñetas e inserción entre regiones con orden
//! fijado, y propiedades: el reprocesado conserva el trabajo editorial y las
//! mismas entradas, en cualquier orden, producen el mismo plan.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use proptest::prelude::*;

use common::{asset, dimensions, hash, proptest_config, rebuild_page, rect};
use musubi_domain::{
    AssetRole, AutomaticProvenance, BackgroundTreatment, ChapterId, ConflictReason, CulturalNote,
    DetectionOutcome, EditorialText, ExistingOutcome, IdGenerator, Intervention, Issue, NoteAnchor,
    NoteDisposition, NoteId, Page, PageContent, PageDimensions, PageId, PageNote, Panel,
    PanelChanges, PanelDetection, PanelId, PanelPlan, PhysicalSize, PixelSize, Proposal,
    ReconcileError, Rect, RegionChanges, RegionDetection, RegionGeometry, RegionId, RegionKind,
    RegionPlan, Register, ResolutionOrigin, SequentialIdGenerator, TextRegion, Tracked,
    panel_absorbs, panel_intervention, reconcile_panels, reconcile_regions, region_absorbs,
    region_intervention,
};

const REGRESSIONS: &str = "proptest-regressions/tests/reconciliation.txt";

// ---------------------------------------------------------------------------
// Datos

struct Scene {
    ids: SequentialIdGenerator,
    chapter: ChapterId,
    content: PageContent,
    notes: Vec<CulturalNote>,
    /// Páginas de origen y de anclaje de cada nota, por ID. Permite notas
    /// que cruzan páginas en las propiedades.
    note_pages: BTreeMap<NoteId, (PageId, PageId)>,
    /// Conflictos persistidos de regiones y viñetas de la página; la
    /// reconciliación los recibe para conservar IDs reservados.
    conflicts: Vec<musubi_domain::RegionConflictRecord>,
    panel_conflicts: Vec<musubi_domain::PanelConflictRecord>,
    /// Viñetas y regiones archivadas por el editor.
    dismissed: Vec<Panel>,
    dismissed_regions: Vec<TextRegion>,
}

impl Scene {
    fn new() -> Self {
        let mut ids = SequentialIdGenerator::new(1_800_000_000_000);
        let chapter = ChapterId::generate(&mut ids);
        let page_id = PageId::generate(&mut ids);
        let page = Page::new(
            page_id,
            chapter,
            NonZeroU32::new(1).unwrap(),
            dimensions(),
            ResolutionOrigin::Declared,
            asset(page_id, AssetRole::SourceImage, 1),
        );
        Self {
            ids,
            chapter,
            content: PageContent {
                page,
                panels: Vec::new(),
                regions: Vec::new(),
            },
            notes: Vec::new(),
            note_pages: BTreeMap::new(),
            conflicts: Vec::new(),
            panel_conflicts: Vec::new(),
            dismissed: Vec::new(),
            dismissed_regions: Vec::new(),
        }
    }

    fn page_id(&self) -> PageId {
        self.content.page.id()
    }

    /// Región detectada sin intervención.
    fn region(&mut self, bbox: Rect) -> RegionId {
        let id = RegionId::generate(&mut self.ids);
        let order = u32::try_from(self.content.regions.len()).unwrap();
        let region = TextRegion::new(
            id,
            self.page_id(),
            Tracked::from_proposal(Proposal::new(
                RegionGeometry::from_bbox(bbox),
                AutomaticProvenance::Model,
            )),
            Tracked::from_proposal(Proposal::new(
                RegionKind::DialogueBubble,
                AutomaticProvenance::Heuristic,
            )),
            order,
        )
        .unwrap();
        self.content.regions.push(region);
        id
    }

    fn edit(&mut self, id: RegionId, edit: impl FnOnce(&mut TextRegion)) {
        let region = self
            .content
            .regions
            .iter_mut()
            .find(|region| region.id() == id)
            .unwrap();
        edit(region);
    }

    fn get(&self, id: RegionId) -> &TextRegion {
        self.content
            .regions
            .iter()
            .find(|region| region.id() == id)
            .unwrap()
    }

    fn ignore(&mut self, bbox: Rect) -> RegionId {
        let id = self.region(bbox);
        self.edit(id, |region| {
            region
                .kind_mut()
                .set_by_human(RegionKind::Ignore, Some(hash(1)))
        });
        id
    }

    fn approve(&mut self, id: RegionId) {
        self.edit(id, |region| region.approve(hash(2), hash(2)).unwrap());
    }

    /// Nota automática con origen y anclaje en `region`.
    fn note(&mut self, region: RegionId) -> NoteId {
        let id = NoteId::generate(&mut self.ids);
        let automatic =
            |value| Tracked::from_proposal(Proposal::new(value, AutomaticProvenance::Llm));
        let note = CulturalNote::new(
            id,
            self.chapter,
            region,
            automatic(EditorialText::new("término")),
            automatic(EditorialText::new("N. del T.: explicación.")),
            Tracked::from_proposal(Proposal::new(
                NoteAnchor::Background { region_id: region },
                AutomaticProvenance::Llm,
            )),
            Tracked::from_proposal(Proposal::new(
                NoteDisposition::Candidate,
                AutomaticProvenance::Llm,
            )),
        )
        .unwrap();
        self.note_pages.insert(id, (self.page_id(), self.page_id()));
        self.notes.push(note);
        id
    }

    /// Nota automática con origen y anclaje en regiones distintas. Una de
    /// las dos regiones (la local o una sintética de otra página) no está en
    /// `content`; `PageNote` declara la página de cada una.
    fn cross_page_note(&mut self, local_region: RegionId, origin_other: bool) -> NoteId {
        let id = NoteId::generate(&mut self.ids);
        let other_region = RegionId::generate(&mut self.ids);
        let other_page = PageId::generate(&mut self.ids);
        let automatic =
            |value| Tracked::from_proposal(Proposal::new(value, AutomaticProvenance::Llm));
        let (origin, anchor_region, pages) = if origin_other {
            (other_region, local_region, (other_page, self.page_id()))
        } else {
            (local_region, other_region, (self.page_id(), other_page))
        };
        let note = CulturalNote::new(
            id,
            self.chapter,
            origin,
            automatic(EditorialText::new("término")),
            automatic(EditorialText::new("N. del T.: explicación.")),
            Tracked::from_proposal(Proposal::new(
                NoteAnchor::Background {
                    region_id: anchor_region,
                },
                AutomaticProvenance::Llm,
            )),
            Tracked::from_proposal(Proposal::new(
                NoteDisposition::Candidate,
                AutomaticProvenance::Llm,
            )),
        )
        .unwrap();
        self.note_pages.insert(id, pages);
        self.notes.push(note);
        id
    }

    fn panel(&mut self, bbox: Rect) -> PanelId {
        let id = PanelId::generate(&mut self.ids);
        self.content.panels.push(Panel::new(
            id,
            self.page_id(),
            Tracked::from_proposal(Proposal::new(
                RegionGeometry::from_bbox(bbox),
                AutomaticProvenance::Heuristic,
            )),
            0,
        ));
        id
    }

    /// Viñeta archivada por el editor.
    fn dismissed_panel(&mut self, bbox: Rect) -> PanelId {
        let id = self.panel(bbox);
        self.dismissed.extend(self.content.panels.pop());
        id
    }

    /// Región archivada por el editor.
    fn dismissed_region(&mut self, bbox: Rect) -> RegionId {
        let id = self.region(bbox);
        self.dismissed_regions.extend(self.content.regions.pop());
        id
    }

    fn edit_panel(&mut self, id: PanelId, edit: impl FnOnce(&mut Panel)) {
        let panel = self
            .content
            .panels
            .iter_mut()
            .find(|panel| panel.id() == id)
            .unwrap();
        edit(panel);
    }

    /// Notas con las páginas de sus regiones.
    fn linked(&self) -> Vec<PageNote> {
        self.notes
            .iter()
            .map(|note| {
                let (origin_page, anchor_page) = self
                    .note_pages
                    .get(&note.id())
                    .copied()
                    .unwrap_or((self.page_id(), self.page_id()));
                PageNote {
                    note: note.clone(),
                    origin_page,
                    anchor_page,
                }
            })
            .collect()
    }

    fn plan(&self, detections: Vec<RegionDetection>) -> musubi_domain::RegionPlan {
        self.plan_with_seed(detections, 1_900_000_000_000)
    }

    fn plan_with_seed(
        &self,
        detections: Vec<RegionDetection>,
        seed: u64,
    ) -> musubi_domain::RegionPlan {
        let mut ids = SequentialIdGenerator::new(seed);
        reconcile_regions(
            &self.content,
            &self.dismissed_regions,
            &self.linked(),
            detections,
            &self.conflicts,
            &mut ids,
        )
        .unwrap()
    }

    fn panel_plan(&self, detections: Vec<PanelDetection>) -> musubi_domain::PanelPlan {
        self.panel_plan_with_seed(detections, 1_900_000_000_000)
    }

    fn panel_plan_with_seed(
        &self,
        detections: Vec<PanelDetection>,
        seed: u64,
    ) -> musubi_domain::PanelPlan {
        let mut ids = SequentialIdGenerator::new(seed);
        reconcile_panels(
            &self.content,
            &self.dismissed,
            detections,
            &self.panel_conflicts,
            &mut ids,
        )
        .unwrap()
    }
}

fn detection(bbox: Rect) -> RegionDetection {
    RegionDetection {
        geometry: Proposal::new(RegionGeometry::from_bbox(bbox), AutomaticProvenance::Model)
            .with_input_hash(hash(9)),
        kind: Proposal::new(RegionKind::NarrationBox, AutomaticProvenance::Model),
    }
}

fn panel_detection(bbox: Rect) -> PanelDetection {
    PanelDetection {
        geometry: Proposal::new(
            RegionGeometry::from_bbox(bbox),
            AutomaticProvenance::Heuristic,
        ),
    }
}

fn pending_ids<Id: Copy + Ord, D: Clone + PartialEq>(
    plan: &musubi_domain::ReconciliationPlan<Id, D>,
) -> Vec<Id> {
    plan.detections()
        .iter()
        .filter_map(|planned| match planned.outcome {
            DetectionOutcome::Pending(id) => Some(id),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Casos 1 y 2: emparejamiento y detección nueva

#[test]
fn a_match_keeps_the_id_and_only_updates_fields_that_are_not_human() {
    let mut scene = Scene::new();
    let id = scene.region(rect(100.0, 100.0, 200.0, 100.0));
    scene.edit(id, |region| {
        region
            .translation_mut()
            .set_by_human(EditorialText::new("Hola"), Some(hash(3)));
    });
    let plan = scene.plan(vec![detection(rect(110.0, 105.0, 200.0, 100.0))]);
    assert!(matches!(plan.outcome(id), Some(ExistingOutcome::Matched { iou }) if iou > 0.8));
    let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
    assert!(changes.created.is_empty() && changes.archived.is_empty());
    let updated = &changes.updated[0];
    assert_eq!(updated.id(), id);
    assert_eq!(
        updated.geometry().value().bbox(),
        rect(110.0, 105.0, 200.0, 100.0)
    );
    // El tipo detectado solo sirve para crear la región.
    assert_eq!(updated.kind(), scene.get(id).kind());
    assert_eq!(updated.translation(), scene.get(id).translation());
}

#[test]
fn a_human_geometry_or_kind_survives_a_match() {
    let mut scene = Scene::new();
    let id = scene.region(rect(100.0, 100.0, 200.0, 100.0));
    scene.edit(id, |region| {
        region.geometry_mut().confirm_by_human(None);
        region
            .kind_mut()
            .set_by_human(RegionKind::ThoughtBubble, None);
    });
    let plan = scene.plan(vec![detection(rect(110.0, 105.0, 200.0, 100.0))]);
    let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
    assert!(changes.updated.is_empty(), "nada cambia: {changes:?}");
    assert_eq!(plan.matched().count(), 1);
}

#[test]
fn an_unmatched_detection_gets_a_new_id() {
    let mut scene = Scene::new();
    let existing = scene.region(rect(100.0, 100.0, 200.0, 100.0));
    let plan = scene.plan(vec![
        detection(rect(100.0, 100.0, 200.0, 100.0)),
        detection(rect(500.0, 800.0, 150.0, 150.0)),
    ]);
    let created: Vec<RegionId> = plan.created().map(|(id, _)| id).collect();
    assert_eq!(created.len(), 1);
    assert_ne!(created[0], existing);
    let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
    assert_eq!(changes.created[0].id(), created[0]);
    assert_eq!(
        changes.created[0].geometry().value().bbox(),
        rect(500.0, 800.0, 150.0, 150.0)
    );
    assert!(!changes.created[0].geometry().is_protected());
    assert_eq!(*changes.created[0].kind().value(), RegionKind::NarrationBox);
}

#[test]
fn iou_ties_are_broken_by_id_and_then_by_position() {
    // Dos regiones idénticas y una detección: gana la de menor ID.
    let mut scene = Scene::new();
    let bbox = rect(100.0, 100.0, 200.0, 100.0);
    let first = scene.region(bbox);
    let second = scene.region(bbox);
    assert!(first < second);
    let plan = scene.plan(vec![detection(bbox)]);
    assert!(matches!(
        plan.outcome(first),
        Some(ExistingOutcome::Matched { .. })
    ));
    assert_eq!(plan.outcome(second), Some(ExistingOutcome::Archived));

    // Una región entre dos detecciones con el mismo IoU: gana la detección
    // de arriba, que va antes en el orden canónico, en cualquier orden de
    // entrada.
    let mut scene = Scene::new();
    let id = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    let above = rect(100.0, 80.0, 100.0, 100.0);
    let below = rect(100.0, 120.0, 100.0, 100.0);
    for detections in [
        vec![detection(above), detection(below)],
        vec![detection(below), detection(above)],
    ] {
        let plan = scene.plan(detections);
        let matched: Vec<_> = plan.matched().collect();
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].0, id);
        assert_eq!(matched[0].1.geometry.value.bbox(), above);
    }
}

// ---------------------------------------------------------------------------
// Caso 3: desaparición

#[test]
fn a_disappeared_proposal_is_archived_and_an_intervened_region_is_kept_in_conflict() {
    let mut scene = Scene::new();
    let plain = scene.region(rect(100.0, 100.0, 200.0, 100.0));
    let approved = scene.region(rect(100.0, 400.0, 200.0, 100.0));
    scene.approve(approved);
    let note = scene.note(plain);
    let plan = scene.plan(Vec::new());
    assert_eq!(plan.outcome(plain), Some(ExistingOutcome::Archived));
    assert_eq!(plan.outcome(approved), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.conflicts().len(), 1);
    assert_eq!(
        plan.conflicts()[0].reasons,
        BTreeSet::from([ConflictReason::Disappeared])
    );
    assert_eq!(plan.conflicts()[0].existing, [approved]);
    assert!(plan.conflicts()[0].proposals.is_empty());

    let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
    assert_eq!(changes.archived, [plain]);
    // La nota automática de la región archivada se archiva con ella.
    assert_eq!(changes.archived_notes, [note]);
    let kept = &changes.updated[0];
    assert_eq!(kept.id(), approved);
    assert!(kept.issues().contains(&Issue::RegionConflict));
    assert_eq!(kept.review(), scene.get(approved).review());
}

#[test]
fn every_kind_of_intervention_keeps_a_region_that_disappears() {
    type Edit = fn(&mut Scene, RegionId);
    let cases: [(Intervention, Edit); 6] = [
        (Intervention::HumanField, |scene, id| {
            scene.edit(id, |region| {
                region
                    .translation_mut()
                    .set_by_human(EditorialText::new("Hola"), None)
            })
        }),
        (Intervention::HumanField, |scene, id| {
            scene.edit(id, |region| region.background_mut().clear_by_human(None))
        }),
        (Intervention::HumanField, |scene, id| {
            scene.edit(id, |region| region.geometry_mut().confirm_by_human(None))
        }),
        (Intervention::FixedPosition, |scene, id| {
            scene.content.page.set_region_sequence_by_human(vec![id]);
        }),
        (Intervention::Review, |scene, id| {
            scene.edit(id, |region| region.mark_reviewed(hash(4), hash(4)).unwrap())
        }),
        (Intervention::EditedNote, |scene, id| {
            scene.note(id);
            scene.notes[0]
                .explanation_mut()
                .set_by_human(EditorialText::new("N. del T.: otra."), None);
        }),
    ];
    for (expected, edit) in cases {
        let mut scene = Scene::new();
        let id = scene.region(rect(100.0, 100.0, 200.0, 100.0));
        edit(&mut scene, id);
        let reasons = region_intervention(scene.get(id), &scene.content.page, &scene.notes);
        assert_eq!(reasons, BTreeSet::from([expected]));
        let plan = scene.plan(Vec::new());
        assert_eq!(
            plan.outcome(id),
            Some(ExistingOutcome::Conflict),
            "{expected:?}"
        );
        // Si el detector repite una descartada que la solapa, no hay conflicto.
        scene.dismissed_region(rect(100.0, 100.0, 200.0, 300.0));
        let detections = vec![detection(rect(100.0, 100.0, 200.0, 300.0))];
        let plan = scene.plan(detections.clone());
        assert_eq!(plan.outcome(id), Some(ExistingOutcome::Kept));
        assert_regions_settled(&advance(&scene, &plan), &detections);
    }

    // Un valor humano liberado o una nota sin intervención no cuentan.
    let mut scene = Scene::new();
    let id = scene.region(rect(100.0, 100.0, 200.0, 100.0));
    scene.edit(id, |region| {
        region.register_mut().set_by_human(Register::Tu, None);
        let _ = region.register_mut().reenable_proposals();
    });
    scene.note(id);
    assert!(region_intervention(scene.get(id), &scene.content.page, &scene.notes).is_empty());
    assert_eq!(
        scene.plan(Vec::new()).outcome(id),
        Some(ExistingOutcome::Archived)
    );
}

#[test]
fn a_detection_overlapping_a_kept_region_joins_its_conflict_instead_of_duplicating_it() {
    let mut scene = Scene::new();
    let id = scene.region(rect(100.0, 100.0, 400.0, 300.0));
    scene.edit(id, |region| region.geometry_mut().confirm_by_human(None));
    // Caja mucho menor que la fijada por el editor: IoU por debajo de 0.5.
    let plan = scene.plan(vec![detection(rect(150.0, 150.0, 150.0, 100.0))]);
    assert_eq!(plan.outcome(id), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.created().count(), 0);
    assert_eq!(plan.conflicts()[0].proposals.len(), 1);
}

// ---------------------------------------------------------------------------
// Caso 5: fusiones y divisiones

#[test]
fn a_merge_with_intervention_keeps_both_regions_and_leaves_the_detection_pending() {
    let mut scene = Scene::new();
    let left = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    let right = scene.region(rect(210.0, 100.0, 100.0, 100.0));
    scene.approve(left);
    let plan = scene.plan(vec![detection(rect(95.0, 95.0, 220.0, 110.0))]);
    assert_eq!(plan.outcome(left), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.outcome(right), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.created().count(), 0);
    let conflict = &plan.conflicts()[0];
    assert_eq!(conflict.reasons, BTreeSet::from([ConflictReason::Merge]));
    assert_eq!(conflict.existing, [left, right]);
    assert_eq!(conflict.proposals.len(), 1);
    assert_eq!(pending_ids(&plan), [conflict.proposals[0].id]);
    assert!(![left, right].contains(&conflict.proposals[0].id));

    let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
    assert!(changes.created.is_empty() && changes.archived.is_empty());
    for region in &changes.updated {
        assert!(region.issues().contains(&Issue::RegionConflict));
        assert_eq!(
            region.geometry(),
            scene.get(region.id()).geometry(),
            "no recibe propuestas"
        );
    }
}

#[test]
fn a_merge_without_intervention_is_resolved_as_usual() {
    let mut scene = Scene::new();
    let left = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    let right = scene.region(rect(210.0, 100.0, 100.0, 100.0));
    let plan = scene.plan(vec![detection(rect(95.0, 95.0, 220.0, 110.0))]);
    assert_eq!(plan.outcome(left), Some(ExistingOutcome::Archived));
    assert_eq!(plan.outcome(right), Some(ExistingOutcome::Archived));
    assert_eq!(plan.created().count(), 1);
    assert!(plan.conflicts().is_empty());
}

#[test]
fn a_split_with_intervention_keeps_the_region_and_leaves_the_parts_pending() {
    let mut scene = Scene::new();
    let id = scene.region(rect(100.0, 100.0, 300.0, 100.0));
    scene.edit(id, |region| {
        region
            .source_text_mut()
            .set_by_human(EditorialText::new("こんにちは"), None)
    });
    let plan = scene.plan(vec![
        detection(rect(100.0, 100.0, 140.0, 100.0)),
        detection(rect(260.0, 100.0, 140.0, 100.0)),
    ]);
    assert_eq!(plan.outcome(id), Some(ExistingOutcome::Conflict));
    let conflict = &plan.conflicts()[0];
    assert_eq!(conflict.reasons, BTreeSet::from([ConflictReason::Split]));
    assert_eq!(conflict.existing, [id]);
    assert_eq!(conflict.proposals.len(), 2);
    assert_eq!(plan.created().count(), 0);
}

#[test]
fn a_split_without_intervention_keeps_the_id_on_the_best_part() {
    let mut scene = Scene::new();
    let id = scene.region(rect(100.0, 100.0, 300.0, 100.0));
    let plan = scene.plan(vec![
        detection(rect(100.0, 100.0, 220.0, 100.0)),
        detection(rect(330.0, 100.0, 70.0, 100.0)),
    ]);
    let matched: Vec<_> = plan.matched().collect();
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].0, id);
    assert_eq!(
        matched[0].1.geometry.value.bbox(),
        rect(100.0, 100.0, 220.0, 100.0)
    );
    assert_eq!(plan.created().count(), 1);
    assert!(plan.conflicts().is_empty());
}

// ---------------------------------------------------------------------------
// Caso 4: regiones descartadas

#[test]
fn an_ignored_region_absorbs_unambiguous_matches_and_survives_disappearing() {
    let mut scene = Scene::new();
    let ignored = scene.ignore(rect(100.0, 100.0, 300.0, 200.0));
    let before = scene.get(ignored).clone();

    let plan = scene.plan(vec![
        detection(rect(110.0, 110.0, 280.0, 180.0)),
        detection(rect(120.0, 120.0, 50.0, 50.0)),
    ]);
    assert_eq!(plan.outcome(ignored), Some(ExistingOutcome::Kept));
    assert_eq!(plan.absorbed().count(), 2);
    assert!(plan.absorbed().all(|(by, _)| by == ignored));
    assert_eq!(plan.created().count(), 0);
    let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
    assert!(changes.updated.is_empty(), "la región descartada no cambia");

    let plan = scene.plan(Vec::new());
    assert_eq!(plan.outcome(ignored), Some(ExistingOutcome::Kept));
    assert!(plan.conflicts().is_empty());
    let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
    assert!(changes.updated.is_empty() && changes.archived.is_empty());
    assert_eq!(scene.get(ignored), &before);
}

#[test]
fn a_match_of_an_ignored_region_that_also_covers_another_region_is_a_conflict() {
    let mut scene = Scene::new();
    let ignored = scene.ignore(rect(100.0, 100.0, 200.0, 100.0));
    let bubble = scene.region(rect(310.0, 100.0, 100.0, 100.0));
    // IoU 0.67 con la región descartada y abarca entera la otra, que no
    // está intervenida.
    let plan = scene.plan(vec![detection(rect(100.0, 100.0, 310.0, 100.0))]);
    assert_eq!(plan.outcome(ignored), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.outcome(bubble), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.created().count() + plan.absorbed().count(), 0);
    let conflict = &plan.conflicts()[0];
    assert_eq!(
        conflict.reasons,
        BTreeSet::from([ConflictReason::IgnoreOverlap])
    );
    assert_eq!(conflict.existing, [ignored, bubble]);
    assert_eq!(conflict.proposals.len(), 1);

    let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
    let kept = changes
        .updated
        .iter()
        .find(|region| region.id() == ignored)
        .unwrap();
    assert_eq!(*kept.kind().value(), RegionKind::Ignore);
    assert!(kept.issues().contains(&Issue::RegionConflict));
}

#[test]
fn a_match_of_an_ignored_region_that_covers_a_region_with_its_own_detection_is_a_conflict() {
    let mut scene = Scene::new();
    let ignored = scene.ignore(rect(100.0, 100.0, 200.0, 100.0));
    let bubble = scene.region(rect(310.0, 100.0, 100.0, 100.0));
    // La detección grande coincide con el descarte y abarca la otra región,
    // aunque esta tenga su propia detección: §4.4 caso 4 no tiene excepción.
    let own = rect(312.0, 100.0, 100.0, 100.0);
    let plan = scene.plan(vec![
        detection(rect(100.0, 100.0, 310.0, 100.0)),
        detection(own),
    ]);
    assert_eq!(plan.outcome(ignored), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.outcome(bubble), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.absorbed().count(), 0);
    assert_eq!(plan.matched().count(), 0);
    assert_eq!(plan.created().count(), 0);
    let conflict = &plan.conflicts()[0];
    assert_eq!(
        conflict.reasons,
        BTreeSet::from([ConflictReason::IgnoreOverlap])
    );
    assert_eq!(conflict.existing, [ignored, bubble]);
    // La detección libre que solapa la región conservada en conflicto se une
    // al mismo conflicto como propuesta pendiente.
    assert_eq!(conflict.proposals.len(), 2);
    assert_eq!(pending_ids(&plan).len(), 2);
}

#[test]
fn a_detection_that_wraps_a_small_ignored_region_is_not_absorbed() {
    let mut scene = Scene::new();
    let ignored = scene.ignore(rect(200.0, 200.0, 40.0, 40.0));
    let wrapping = rect(100.0, 100.0, 300.0, 300.0);
    let plan = scene.plan(vec![detection(wrapping)]);
    assert_eq!(plan.outcome(ignored), Some(ExistingOutcome::Kept));
    assert_eq!(plan.absorbed().count(), 0);
    let created: Vec<_> = plan.created().collect();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].1.geometry.value.bbox(), wrapping);

    // Si además abarca otra región, es un conflicto con la detección
    // pendiente.
    let other = scene.region(rect(300.0, 300.0, 50.0, 50.0));
    let plan = scene.plan(vec![detection(wrapping)]);
    assert_eq!(plan.outcome(ignored), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.outcome(other), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.created().count(), 0);
    assert_eq!(
        plan.conflicts()[0].reasons,
        BTreeSet::from([ConflictReason::IgnoreOverlap])
    );
    assert_eq!(pending_ids(&plan).len(), 1);

    // Si la otra región tiene su propia detección que la empareja por IoU,
    // la detección que envuelve el descarte no la considera abarcada y no
    // abre un conflicto que antes no existía.
    let own = rect(300.0, 300.0, 50.0, 50.0);
    let plan = scene.plan(vec![detection(wrapping), detection(own)]);
    assert_eq!(plan.outcome(ignored), Some(ExistingOutcome::Kept));
    assert!(matches!(
        plan.outcome(other),
        Some(ExistingOutcome::Matched { .. })
    ));
    assert!(plan.conflicts().is_empty());
    let created: Vec<_> = plan.created().collect();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].1.geometry.value.bbox(), wrapping);
}

#[test]
fn an_absorption_tie_between_ignored_regions_goes_to_the_lower_id() {
    // Una detección pequeña dentro de dos regiones `Ignore` coincidentes:
    // ambas la contienen (cobertura de la detección 1) pero la detección no
    // abarca a ninguna, así que no hay conflicto y gana la de menor ID.
    let mut scene = Scene::new();
    let bbox = rect(100.0, 100.0, 300.0, 200.0);
    let first = scene.ignore(bbox);
    let second = scene.ignore(bbox);
    assert!(first < second);
    scene.content.regions.reverse();
    let plan = scene.plan(vec![detection(rect(150.0, 150.0, 50.0, 50.0))]);
    assert_eq!(
        plan.absorbed().map(|(id, _)| id).collect::<Vec<_>>(),
        [first]
    );
    assert_eq!(plan.outcome(second), Some(ExistingOutcome::Kept));
}

#[test]
fn a_detection_shared_by_two_splits_goes_to_the_lower_id_in_any_order() {
    // Dos regiones intervenidas que se solapan y una detección dentro de
    // las dos: la fase de divisiones recorre las regiones por ID, así que
    // la de menor ID se queda la detección compartida.
    let mut scene = Scene::new();
    let first = scene.region(rect(0.0, 0.0, 200.0, 100.0));
    let second = scene.region(rect(100.0, 0.0, 200.0, 100.0));
    scene.approve(first);
    scene.approve(second);
    let detections = vec![
        detection(rect(0.0, 0.0, 90.0, 100.0)),
        detection(rect(110.0, 0.0, 80.0, 100.0)),
        detection(rect(210.0, 0.0, 90.0, 100.0)),
    ];
    let reference = scene.plan(detections.clone());
    let split = reference
        .conflicts()
        .iter()
        .find(|conflict| conflict.reasons.contains(&ConflictReason::Split))
        .unwrap();
    assert_eq!(split.existing, [first]);
    assert_eq!(split.proposals.len(), 2);
    scene.content.regions.reverse();
    assert_eq!(scene.plan(detections), reference);
}

// ---------------------------------------------------------------------------
// Límites de los umbrales

#[test]
fn the_iou_threshold_is_inclusive() {
    // IoU exactamente 0.5: se empareja.
    let mut scene = Scene::new();
    let id = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    let plan = scene.plan(vec![detection(rect(100.0, 100.0, 100.0, 50.0))]);
    assert_eq!(
        plan.outcome(id),
        Some(ExistingOutcome::Matched { iou: 0.5 })
    );
    // IoU 0.49: no se empareja; la región se archiva y la detección se crea.
    let plan = scene.plan(vec![detection(rect(100.0, 100.0, 100.0, 49.0))]);
    assert_eq!(plan.outcome(id), Some(ExistingOutcome::Archived));
    assert_eq!(plan.created().count(), 1);
}

#[test]
fn the_containment_threshold_is_inclusive() {
    // Exactamente la mitad de la detección dentro de la región descartada.
    let mut scene = Scene::new();
    let ignored = scene.ignore(rect(100.0, 100.0, 100.0, 100.0));
    let plan = scene.plan(vec![detection(rect(150.0, 100.0, 100.0, 100.0))]);
    assert_eq!(
        plan.absorbed().map(|(id, _)| id).collect::<Vec<_>>(),
        [ignored]
    );
    // Justo por debajo de la mitad: no coincide ni solapa, se crea.
    let plan = scene.plan(vec![detection(rect(151.0, 100.0, 100.0, 100.0))]);
    assert_eq!(plan.absorbed().count(), 0);
    assert_eq!(plan.created().count(), 1);

    // División: dos partes con exactamente la mitad de su área dentro de
    // una región intervenida, frente a una de ellas justo por debajo.
    let mut scene = Scene::new();
    let id = scene.region(rect(100.0, 100.0, 200.0, 100.0));
    scene.approve(id);
    let plan = scene.plan(vec![
        detection(rect(50.0, 100.0, 100.0, 100.0)),
        detection(rect(250.0, 100.0, 100.0, 100.0)),
    ]);
    assert_eq!(
        plan.conflicts()[0].reasons,
        BTreeSet::from([ConflictReason::Split])
    );
    let plan = scene.plan(vec![
        detection(rect(50.0, 100.0, 100.0, 100.0)),
        detection(rect(251.0, 100.0, 100.0, 100.0)),
    ]);
    assert!(
        plan.conflicts()
            .iter()
            .all(|conflict| !conflict.reasons.contains(&ConflictReason::Split))
    );
}

#[test]
fn region_conflict_is_removed_when_a_region_is_matched_or_kept() {
    let mut scene = Scene::new();
    let matched = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    let ignored = scene.ignore(rect(400.0, 400.0, 100.0, 100.0));
    for id in [matched, ignored] {
        scene.edit(id, |region| {
            region.issues_mut().insert(Issue::RegionConflict);
        });
    }
    let plan = scene.plan(vec![detection(rect(100.0, 100.0, 100.0, 100.0))]);
    assert!(plan.conflicts().is_empty());
    let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
    for id in [matched, ignored] {
        let region = changes
            .updated
            .iter()
            .find(|region| region.id() == id)
            .unwrap();
        assert!(!region.issues().contains(&Issue::RegionConflict), "{id:?}");
    }
}

#[test]
fn ties_do_not_depend_on_the_order_of_the_existing_regions() {
    let mut scene = Scene::new();
    let bbox = rect(100.0, 100.0, 200.0, 100.0);
    let first = scene.region(bbox);
    let second = scene.region(bbox);
    let reference = scene.plan(vec![detection(bbox)]);
    scene.content.regions.reverse();
    assert_eq!(scene.content.regions[0].id(), second);
    let reversed = scene.plan(vec![detection(bbox)]);
    assert_eq!(reversed, reference);
    assert!(matches!(
        reversed.outcome(first),
        Some(ExistingOutcome::Matched { .. })
    ));
    assert_eq!(reversed.outcome(second), Some(ExistingOutcome::Archived));
}

// ---------------------------------------------------------------------------
// Viñetas

#[test]
fn panels_follow_the_same_criterion() {
    let mut scene = Scene::new();
    let matched = scene.panel(rect(0.0, 0.0, 1000.0, 700.0));
    let plain = scene.panel(rect(0.0, 720.0, 480.0, 700.0));
    let fixed = scene.panel(rect(520.0, 720.0, 480.0, 700.0));
    scene.content.page.set_panel_sequence_by_human(vec![fixed]);
    // Una región asociada de forma automática a la viñeta que desaparece y
    // otra asociada por el editor a la viñeta fijada.
    let automatic = scene.region(rect(100.0, 800.0, 100.0, 100.0));
    scene.edit(automatic, |region| {
        let _ = region
            .panel_id_mut()
            .propose(Proposal::new(plain, AutomaticProvenance::Heuristic));
    });
    let human = scene.region(rect(600.0, 800.0, 100.0, 100.0));
    scene.edit(human, |region| {
        region.panel_id_mut().set_by_human(fixed, None)
    });

    let mut ids = SequentialIdGenerator::new(1_900_000_000_000);
    let plan = reconcile_panels(
        &scene.content,
        &[],
        vec![
            panel_detection(rect(0.0, 0.0, 1000.0, 690.0)),
            panel_detection(rect(0.0, 1440.0, 1000.0, 60.0)),
        ],
        &[],
        &mut ids,
    )
    .unwrap();
    assert!(matches!(
        plan.outcome(matched),
        Some(ExistingOutcome::Matched { .. })
    ));
    assert_eq!(plan.outcome(plain), Some(ExistingOutcome::Archived));
    assert_eq!(plan.outcome(fixed), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.created().count(), 1);
    assert_eq!(
        plan.conflicts()[0].reasons,
        BTreeSet::from([ConflictReason::Disappeared])
    );

    let changes = plan.apply(&scene.content).unwrap();
    assert_eq!(changes.archived, [plain]);
    // La automática pierde su viñeta y queda a 90 píxeles de la fijada y a 110
    // de la emparejada: ninguna clara. La del editor solo cambia de ordinal,
    // porque se lee con su viñeta, detrás de la suelta.
    let regions: Vec<RegionId> = changes.updated_regions.iter().map(TextRegion::id).collect();
    assert_eq!(regions, [automatic, human]);
    assert!(changes.updated_regions[0].panel_id().is_unset());
    assert_eq!(
        changes.updated_regions[1].panel_id(),
        scene.get(human).panel_id()
    );
    // Orden automático: la emparejada (arriba), la fijada y la nueva (abajo).
    // La emparejada no tiene ningún elemento fijado delante y va primero.
    let ordinal = |id: PanelId| {
        changes
            .updated
            .iter()
            .chain(&changes.created)
            .chain(&scene.content.panels)
            .find(|panel| panel.id() == id)
            .map(Panel::reading_order)
            .unwrap()
    };
    let new = changes.created[0].id();
    assert_eq!((ordinal(matched), ordinal(fixed), ordinal(new)), (0, 1, 2));
}

#[test]
fn a_panel_split_with_a_human_geometry_is_a_conflict() {
    let mut scene = Scene::new();
    let panel = scene.panel(rect(0.0, 0.0, 1000.0, 700.0));
    scene.content.panels[0]
        .geometry_mut()
        .confirm_by_human(None);
    let mut ids = SequentialIdGenerator::new(1_900_000_000_000);
    let plan = reconcile_panels(
        &scene.content,
        &[],
        vec![
            panel_detection(rect(0.0, 0.0, 490.0, 700.0)),
            panel_detection(rect(510.0, 0.0, 490.0, 700.0)),
        ],
        &[],
        &mut ids,
    )
    .unwrap();
    assert_eq!(plan.outcome(panel), Some(ExistingOutcome::Conflict));
    assert_eq!(
        plan.conflicts()[0].reasons,
        BTreeSet::from([ConflictReason::Split])
    );
    assert_eq!(plan.conflicts()[0].proposals.len(), 2);
}

fn panel_plan(scene: &Scene, detections: Vec<PanelDetection>) -> musubi_domain::PanelPlan {
    scene.panel_plan(detections)
}

#[test]
fn a_protected_human_association_alone_keeps_a_panel() {
    let mut scene = Scene::new();
    let panel = scene.panel(rect(0.0, 0.0, 1000.0, 700.0));
    let region = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    scene.edit(region, |region| {
        region.panel_id_mut().set_by_human(panel, None)
    });
    assert_eq!(
        panel_intervention(&scene.content.panels[0], &scene.content),
        BTreeSet::from([Intervention::HumanAssociation])
    );
    let plan = panel_plan(&scene, Vec::new());
    assert_eq!(plan.outcome(panel), Some(ExistingOutcome::Conflict));
    assert_eq!(
        plan.conflicts()[0].reasons,
        BTreeSet::from([ConflictReason::Disappeared])
    );
}

#[test]
fn a_released_human_association_does_not_keep_a_panel() {
    let mut scene = Scene::new();
    let panel = scene.panel(rect(0.0, 0.0, 1000.0, 700.0));
    let region = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    scene.edit(region, |region| {
        region.panel_id_mut().set_by_human(panel, None);
        let _ = region.panel_id_mut().reenable_proposals();
    });
    assert!(panel_intervention(&scene.content.panels[0], &scene.content).is_empty());
    let plan = panel_plan(&scene, Vec::new());
    assert_eq!(plan.outcome(panel), Some(ExistingOutcome::Archived));
    // El valor liberado se retira con la viñeta archivada.
    let changes = plan.apply(&scene.content).unwrap();
    assert_eq!(changes.archived, [panel]);
    assert_eq!(changes.updated_regions.len(), 1);
    assert!(changes.updated_regions[0].panel_id().is_unset());
}

#[test]
fn panel_ties_are_broken_by_id_in_any_order() {
    let mut scene = Scene::new();
    let bbox = rect(0.0, 0.0, 1000.0, 700.0);
    let first = scene.panel(bbox);
    let second = scene.panel(bbox);
    let reference = panel_plan(&scene, vec![panel_detection(bbox)]);
    assert!(matches!(
        reference.outcome(first),
        Some(ExistingOutcome::Matched { .. })
    ));
    assert_eq!(reference.outcome(second), Some(ExistingOutcome::Archived));
    scene.content.panels.reverse();
    assert_eq!(panel_plan(&scene, vec![panel_detection(bbox)]), reference);
}

#[test]
fn a_panel_merge_with_intervention_is_a_conflict() {
    let mut scene = Scene::new();
    let top = scene.panel(rect(0.0, 0.0, 1000.0, 700.0));
    let bottom = scene.panel(rect(0.0, 720.0, 1000.0, 700.0));
    scene.content.page.set_panel_sequence_by_human(vec![top]);
    let plan = panel_plan(
        &scene,
        vec![panel_detection(rect(0.0, 0.0, 1000.0, 1420.0))],
    );
    assert_eq!(plan.outcome(top), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.outcome(bottom), Some(ExistingOutcome::Conflict));
    assert_eq!(
        plan.conflicts()[0].reasons,
        BTreeSet::from([ConflictReason::Merge])
    );
    assert_eq!(plan.created().count(), 0);
    assert_eq!(pending_ids(&plan).len(), 1);
}

// ---------------------------------------------------------------------------
// Orden editorial

#[test]
fn a_new_region_between_fixed_regions_keeps_their_relative_order() {
    let mut scene = Scene::new();
    // Orden automático de arriba abajo: A, B, C. El editor fija C, A, B.
    let a = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    let b = scene.region(rect(100.0, 500.0, 100.0, 100.0));
    let c = scene.region(rect(100.0, 900.0, 100.0, 100.0));
    scene
        .content
        .page
        .set_region_sequence_by_human(vec![c, a, b]);
    let plan = scene.plan(vec![
        detection(rect(100.0, 100.0, 100.0, 100.0)),
        detection(rect(100.0, 500.0, 100.0, 100.0)),
        detection(rect(100.0, 900.0, 100.0, 100.0)),
        // Nueva, entre A y B.
        detection(rect(100.0, 300.0, 100.0, 100.0)),
    ]);
    let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
    let new = changes.created[0].id();
    let mut all: Vec<TextRegion> = scene.content.regions.clone();
    for region in changes.updated.iter().chain(&changes.created) {
        all.retain(|existing| existing.id() != region.id());
        all.push(region.clone());
    }
    all.sort_by_key(TextRegion::reading_order);
    let order: Vec<RegionId> = all.iter().map(TextRegion::id).collect();
    assert_eq!(order, [c, a, new, b]);
    assert!(preserves_sequence_here(&[c, a, b], &order));
}

/// Las viñetas mandan sobre la altura, tanto en las regiones que ya estaban
/// como en las nuevas.
#[test]
fn detected_regions_are_ordered_by_their_panels() {
    let mut scene = Scene::new();
    scene.panel(rect(0.0, 0.0, 490.0, 700.0));
    scene.panel(rect(510.0, 0.0, 490.0, 700.0));
    let left_top = rect(100.0, 50.0, 100.0, 100.0);
    let right_foot = rect(700.0, 550.0, 100.0, 100.0);
    let existing = scene.region(left_top);
    let changes = scene
        .plan(vec![detection(left_top), detection(right_foot)])
        .apply(&scene.content, &scene.linked())
        .unwrap();
    let order = |regions: &[TextRegion]| -> Vec<(Rect, u32)> {
        regions
            .iter()
            .map(|region| (region.geometry().value().bbox(), region.reading_order()))
            .collect()
    };
    assert_eq!(order(&changes.created), [(right_foot, 0)]);
    assert_eq!(order(&changes.updated), [(left_top, 1)]);
    assert_eq!(changes.updated[0].id(), existing);
}

// ---------------------------------------------------------------------------
// Errores

#[test]
fn invalid_detections_and_stale_plans_are_rejected() {
    let mut scene = Scene::new();
    let id = scene.region(rect(100.0, 100.0, 200.0, 100.0));
    let mut ids = SequentialIdGenerator::new(1);
    let ignore = RegionDetection {
        kind: Proposal::new(RegionKind::Ignore, AutomaticProvenance::Model),
        ..detection(rect(0.0, 0.0, 10.0, 10.0))
    };
    assert_eq!(
        reconcile_regions(&scene.content, &[], &[], vec![ignore], &[], &mut ids).unwrap_err(),
        ReconcileError::EditorOnlyKind
    );
    assert_eq!(
        reconcile_regions(
            &scene.content,
            &[],
            &[],
            vec![detection(rect(900.0, 0.0, 200.0, 10.0))],
            &[],
            &mut ids
        )
        .unwrap_err(),
        ReconcileError::DetectionOutsidePage
    );

    // El plan archivaría la región, pero el editor la aprobó entretanto.
    let plan = scene.plan(Vec::new());
    scene.approve(id);
    assert_eq!(
        plan.apply(&scene.content, &scene.linked()).unwrap_err(),
        ReconcileError::StalePlan
    );
    // Una región añadida entretanto también invalida el plan.
    let plan = scene.plan(Vec::new());
    scene.region(rect(500.0, 500.0, 50.0, 50.0));
    assert_eq!(
        plan.apply(&scene.content, &scene.linked()).unwrap_err(),
        ReconcileError::StalePlan
    );
}

// ---------------------------------------------------------------------------
// Casos deterministas de la ronda 3

#[test]
fn a_split_with_two_exact_halves_is_detected_before_ordinary_matching() {
    // Dos mitades exactas: cobertura 1.0 y IoU 0.5 con la región. No hay
    // excepción por IoU y la región se conserva en conflicto.
    let mut scene = Scene::new();
    let id = scene.region(rect(0.0, 0.0, 200.0, 100.0));
    scene.approve(id);
    let plan = scene.plan(vec![
        detection(rect(0.0, 0.0, 100.0, 100.0)),
        detection(rect(100.0, 0.0, 100.0, 100.0)),
    ]);
    assert_eq!(plan.outcome(id), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.created().count(), 0);
    let conflict = &plan.conflicts()[0];
    assert_eq!(conflict.reasons, BTreeSet::from([ConflictReason::Split]));
    assert_eq!(conflict.existing, [id]);
    assert_eq!(conflict.proposals.len(), 2);
}

#[test]
fn a_split_detection_covering_the_whole_intervened_region_is_still_a_split() {
    // R=(0,0,200,100); D1=(0,0,200,100) y D2=(0,0,110,100): D1 tiene
    // IoU 1 con R, pero sigue siendo una división al ser dos detecciones con
    // al menos la mitad de su área dentro de R.
    let mut scene = Scene::new();
    let id = scene.region(rect(0.0, 0.0, 200.0, 100.0));
    scene.approve(id);
    let plan = scene.plan(vec![
        detection(rect(0.0, 0.0, 200.0, 100.0)),
        detection(rect(0.0, 0.0, 110.0, 100.0)),
    ]);
    assert_eq!(plan.outcome(id), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.created().count(), 0);
    let conflict = &plan.conflicts()[0];
    assert_eq!(conflict.reasons, BTreeSet::from([ConflictReason::Split]));
    assert_eq!(conflict.existing, [id]);
    assert_eq!(conflict.proposals.len(), 2);
}

#[test]
fn a_merge_with_intervention_is_detected_before_ordinary_matching() {
    // A intervenida, B sin intervención y D cubre el 100 % de ambas: debe
    // ser una fusión que conserva A y B y deja D pendiente, no archivar B.
    let mut scene = Scene::new();
    let a = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    let b = scene.region(rect(210.0, 100.0, 100.0, 100.0));
    scene.approve(a);
    let plan = scene.plan(vec![detection(rect(95.0, 95.0, 220.0, 110.0))]);
    assert_eq!(plan.outcome(a), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.outcome(b), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.created().count(), 0);
    assert_eq!(plan.archived().count(), 0);
    let conflict = &plan.conflicts()[0];
    assert_eq!(conflict.reasons, BTreeSet::from([ConflictReason::Merge]));
    assert_eq!(conflict.existing, [a, b]);
    assert_eq!(conflict.proposals.len(), 1);
}

#[test]
fn a_detection_that_is_split_and_merge_keeps_both_reasons_and_regions() {
    let mut scene = Scene::new();
    let a = scene.region(rect(0.0, 0.0, 200.0, 100.0));
    let b = scene.region(rect(200.0, 0.0, 100.0, 100.0));
    scene.approve(a);
    let plan = scene.plan(vec![
        detection(rect(0.0, 0.0, 100.0, 100.0)),
        detection(rect(0.0, 0.0, 300.0, 100.0)),
    ]);
    assert_eq!(plan.outcome(a), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.outcome(b), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.archived().count(), 0);
    assert_eq!(plan.created().count(), 0);
    let conflict = &plan.conflicts()[0];
    assert_eq!(
        conflict.reasons,
        BTreeSet::from([ConflictReason::Split, ConflictReason::Merge])
    );
    assert_eq!(conflict.existing, [a, b]);
    assert_eq!(conflict.proposals.len(), 2);
}

#[test]
fn a_free_detection_inside_a_pending_proposal_joins_its_conflict() {
    let mut scene = Scene::new();
    let a = scene.region(rect(0.0, 0.0, 100.0, 100.0));
    let b = scene.region(rect(200.0, 0.0, 100.0, 100.0));
    scene.approve(a);
    let merge = detection(rect(0.0, 0.0, 300.0, 100.0));
    // Dentro de la propuesta de fusión, en el hueco entre A y B: no solapa
    // ninguna región existente, pero debe unirse al conflicto pendiente.
    let inside = detection(rect(130.0, 30.0, 40.0, 40.0));
    let detections = vec![merge, inside];
    let plan = scene.plan(detections.clone());
    assert_eq!(plan.created().count(), 0);
    assert_eq!(plan.archived().count(), 0);
    assert_eq!(plan.outcome(a), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.outcome(b), Some(ExistingOutcome::Conflict));
    let conflict = &plan.conflicts()[0];
    assert_eq!(conflict.reasons, BTreeSet::from([ConflictReason::Merge]));
    assert_eq!(conflict.existing, [a, b]);
    assert_eq!(conflict.proposals.len(), 2);
    assert_eq!(pending_ids(&plan).len(), 2);

    let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
    assert!(changes.created.is_empty());
    scene.conflicts = changes.conflicts.clone();
    let again = scene.plan_with_seed(detections, 2_100_000_000_000);
    assert_eq!(again.conflicts(), plan.conflicts());
    assert_eq!(again.created().count(), 0);
    assert_eq!(again.archived().count(), 0);
}

#[test]
fn an_ignore_match_covering_another_ignored_region_is_a_conflict() {
    let mut scene = Scene::new();
    let first = scene.ignore(rect(0.0, 0.0, 200.0, 100.0));
    let second = scene.ignore(rect(200.0, 0.0, 100.0, 100.0));
    let plan = scene.plan(vec![detection(rect(0.0, 0.0, 300.0, 100.0))]);
    assert_eq!(plan.outcome(first), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.outcome(second), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.absorbed().count(), 0);
    assert_eq!(plan.created().count(), 0);
    let conflict = &plan.conflicts()[0];
    assert_eq!(
        conflict.reasons,
        BTreeSet::from([ConflictReason::IgnoreOverlap])
    );
    assert_eq!(conflict.existing, [first, second]);
    assert_eq!(conflict.proposals.len(), 1);
}

#[test]
fn ignore_overlap_and_merge_thresholds_are_inclusive() {
    // «Abarca otra región» con cobertura exactamente 0.5.
    let mut scene = Scene::new();
    let ignored = scene.ignore(rect(0.0, 0.0, 200.0, 100.0));
    let other = scene.region(rect(0.0, 0.0, 200.0, 200.0));
    let plan = scene.plan(vec![detection(rect(0.0, 0.0, 200.0, 100.0))]);
    let conflict = &plan.conflicts()[0];
    assert_eq!(
        conflict.reasons,
        BTreeSet::from([ConflictReason::IgnoreOverlap])
    );
    assert_eq!(conflict.existing, [ignored, other]);
    // Cobertura exactamente 0.5 con IoU por debajo de 0.5: basta la cobertura.
    let mut scene = Scene::new();
    let ignored = scene.ignore(rect(0.0, 0.0, 200.0, 100.0));
    let other = scene.region(rect(0.0, 0.0, 100.0, 200.0));
    let plan = scene.plan(vec![detection(rect(0.0, 0.0, 200.0, 100.0))]);
    let conflict = &plan.conflicts()[0];
    assert_eq!(
        conflict.reasons,
        BTreeSet::from([ConflictReason::IgnoreOverlap])
    );
    assert_eq!(conflict.existing, [ignored, other]);
    // Justo por debajo (0.49): no hay conflicto y absorbe el descarte.
    let mut scene = Scene::new();
    let ignored = scene.ignore(rect(0.0, 0.0, 200.0, 100.0));
    let _other = scene.region(rect(0.0, 0.0, 200.0, 204.0));
    let plan = scene.plan(vec![detection(rect(0.0, 0.0, 200.0, 100.0))]);
    assert!(
        plan.conflicts()
            .iter()
            .all(|conflict| !conflict.reasons.contains(&ConflictReason::IgnoreOverlap))
    );
    assert_eq!(
        plan.absorbed().map(|(id, _)| id).collect::<Vec<_>>(),
        [ignored]
    );

    // Fusión: cobertura de cada región en la detección exactamente 0.5.
    let mut scene = Scene::new();
    let a = scene.region(rect(0.0, 0.0, 100.0, 100.0));
    let b = scene.region(rect(200.0, 0.0, 100.0, 100.0));
    scene.approve(a);
    let plan = scene.plan(vec![detection(rect(0.0, 0.0, 250.0, 100.0))]);
    assert_eq!(plan.outcome(a), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.outcome(b), Some(ExistingOutcome::Conflict));
    assert_eq!(
        plan.conflicts()[0].reasons,
        BTreeSet::from([ConflictReason::Merge])
    );
    // Justo por debajo (0.49): no hay fusión y B se archiva.
    let plan = scene.plan(vec![detection(rect(0.0, 0.0, 249.0, 100.0))]);
    assert!(
        plan.conflicts()
            .iter()
            .all(|conflict| !conflict.reasons.contains(&ConflictReason::Merge))
    );
    assert_eq!(plan.outcome(b), Some(ExistingOutcome::Archived));
}

#[test]
fn a_note_intervenes_by_anchor_and_by_review() {
    // (a) Nota con origen en otra página y anclaje en la región B
    // intervenida: B se conserva en conflicto si desaparece.
    let mut scene = Scene::new();
    let b = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    let note_id = scene.cross_page_note(b, true);
    let note = scene
        .notes
        .iter_mut()
        .find(|note| note.id() == note_id)
        .unwrap();
    note.explanation_mut()
        .set_by_human(EditorialText::new("N. del T.: editada."), None);
    assert_eq!(
        region_intervention(scene.get(b), &scene.content.page, &scene.notes),
        BTreeSet::from([Intervention::EditedNote])
    );
    let plan = scene.plan(Vec::new());
    assert_eq!(plan.outcome(b), Some(ExistingOutcome::Conflict));
    assert_eq!(
        plan.conflicts()[0].reasons,
        BTreeSet::from([ConflictReason::Disappeared])
    );

    // (b) Nota automática revisada: `Review != Pending` cuenta como
    // intervención aunque todos sus campos sean automáticos.
    let mut scene = Scene::new();
    let id = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    let note_id = scene.note(id);
    assert!(region_intervention(scene.get(id), &scene.content.page, &scene.notes).is_empty());
    let note = scene
        .notes
        .iter_mut()
        .find(|note| note.id() == note_id)
        .unwrap();
    note.mark_reviewed(hash(3), hash(3)).unwrap();
    assert_eq!(
        region_intervention(scene.get(id), &scene.content.page, &scene.notes),
        BTreeSet::from([Intervention::EditedNote])
    );
    assert_eq!(
        scene.plan(Vec::new()).outcome(id),
        Some(ExistingOutcome::Conflict)
    );
}

#[test]
fn an_automatic_cross_page_note_is_archived_with_its_anchor_region() {
    let mut scene = Scene::new();
    let anchor = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    // Origen en otra página, anclaje en la región local.
    let note = scene.cross_page_note(anchor, true);
    let (origin_page, anchor_page) = scene.note_pages[&note];
    assert_ne!(origin_page, scene.page_id());
    assert_eq!(anchor_page, scene.page_id());
    let plan = scene.plan(Vec::new());
    assert_eq!(plan.outcome(anchor), Some(ExistingOutcome::Archived));
    assert_eq!(
        plan.required_pages(),
        &BTreeSet::from([scene.page_id(), origin_page, anchor_page])
    );
    let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
    assert_eq!(changes.archived_notes, [note]);
}

#[test]
fn reprocessing_a_conflict_keeps_the_reserved_proposal_ids() {
    let mut scene = Scene::new();
    let id = scene.region(rect(0.0, 0.0, 200.0, 100.0));
    scene.approve(id);
    let detections = vec![
        detection(rect(0.0, 0.0, 100.0, 100.0)),
        detection(rect(100.0, 0.0, 100.0, 100.0)),
    ];
    let plan = scene.plan(detections.clone());
    let conflicts = plan.conflicts().to_vec();
    assert_eq!(conflicts[0].proposals.len(), 2);
    let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
    assert_eq!(changes.conflicts, conflicts);
    scene.conflicts = changes.conflicts.clone();
    // Un generador con otra marca: si los IDs se reutilizan de verdad, no
    // se pide ninguno nuevo y el conflicto conserva los IDs reservados.
    let again = scene.plan_with_seed(detections, 2_100_000_000_000);
    assert_eq!(again.conflicts(), conflicts.as_slice());
    assert_eq!(pending_ids(&again), pending_ids(&plan));
}

#[test]
fn apply_rejects_inconsistent_notes_wrong_page_and_stale_plans() {
    let mut scene = Scene::new();
    let id = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    let _note = scene.note(id);
    let mut bad_notes = scene.linked();
    let other_page = PageId::generate(&mut scene.ids);
    bad_notes[0].origin_page = other_page;
    let mut ids = SequentialIdGenerator::new(1_900_000_000_000);
    assert_eq!(
        reconcile_regions(&scene.content, &[], &bad_notes, Vec::new(), &[], &mut ids).unwrap_err(),
        ReconcileError::InconsistentNote
    );
    let plan = scene.plan(Vec::new());
    assert_eq!(
        plan.apply(&scene.content, &bad_notes).unwrap_err(),
        ReconcileError::InconsistentNote
    );

    // WrongPage con el mismo plan sobre otra página.
    let mut other_content = scene.content.clone();
    let other_page_id = PageId::generate(&mut scene.ids);
    rebuild_page(&mut other_content, |parts| parts.id = other_page_id);
    assert_eq!(
        plan.apply(&other_content, &scene.linked()).unwrap_err(),
        ReconcileError::WrongPage
    );

    // StalePlan: tipo Ignore añadido entre plan y apply.
    let mut scene = Scene::new();
    let id = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    let plan = scene.plan(Vec::new());
    scene.edit(id, |region| {
        region.kind_mut().set_by_human(RegionKind::Ignore, None);
    });
    assert_eq!(
        plan.apply(&scene.content, &scene.linked()).unwrap_err(),
        ReconcileError::StalePlan
    );

    // StalePlan: posición fijada entretanto.
    let mut scene = Scene::new();
    let id = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    let plan = scene.plan(Vec::new());
    scene.content.page.set_region_sequence_by_human(vec![id]);
    assert_eq!(
        plan.apply(&scene.content, &scene.linked()).unwrap_err(),
        ReconcileError::StalePlan
    );

    // StalePlan: nota editada entretanto.
    let mut scene = Scene::new();
    let id = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    let plan = scene.plan(Vec::new());
    let note_id = scene.note(id);
    let note = scene
        .notes
        .iter_mut()
        .find(|note| note.id() == note_id)
        .unwrap();
    note.explanation_mut()
        .set_by_human(EditorialText::new("N. del T.: editada."), None);
    assert_eq!(
        plan.apply(&scene.content, &scene.linked()).unwrap_err(),
        ReconcileError::StalePlan
    );

    // StalePlan: una región conservada como `Ignore` deja de serlo.
    let mut scene = Scene::new();
    let id = scene.ignore(rect(100.0, 100.0, 100.0, 100.0));
    let plan = scene.plan(Vec::new());
    scene.edit(id, |region| {
        let _ = region.kind_mut().reenable_proposals();
        region
            .kind_mut()
            .set_by_human(RegionKind::DialogueBubble, None);
    });
    assert_eq!(
        plan.apply(&scene.content, &scene.linked()).unwrap_err(),
        ReconcileError::StalePlan
    );
}

#[test]
fn apply_rejects_an_invalid_detection_after_the_page_shrinks() {
    let mut scene = Scene::new();
    let plan = scene.plan(vec![detection(rect(500.0, 500.0, 100.0, 100.0))]);
    assert_eq!(plan.created().count(), 1);
    rebuild_page(&mut scene.content, |parts| {
        parts.dimensions = PageDimensions::new(
            PixelSize::new(400, 400).unwrap(),
            PhysicalSize::new(100.0, 100.0).unwrap(),
        );
    });
    assert_eq!(
        plan.apply(&scene.content, &scene.linked()).unwrap_err(),
        ReconcileError::InvalidDetection
    );
}

#[test]
fn panel_plans_report_wrong_page_stale_and_invalid_detections() {
    let mut scene = Scene::new();
    scene.panel(rect(0.0, 0.0, 500.0, 500.0));
    let mut ids = SequentialIdGenerator::new(1);
    assert_eq!(
        reconcile_panels(
            &scene.content,
            &[],
            vec![panel_detection(rect(900.0, 0.0, 200.0, 10.0))],
            &[],
            &mut ids
        )
        .unwrap_err(),
        ReconcileError::DetectionOutsidePage
    );

    // WrongPage.
    let plan = scene.panel_plan(Vec::new());
    let mut other_content = scene.content.clone();
    let other_page = PageId::generate(&mut scene.ids);
    rebuild_page(&mut other_content, |parts| parts.id = other_page);
    assert_eq!(
        plan.apply(&other_content).unwrap_err(),
        ReconcileError::WrongPage
    );

    // StalePlan por geometría humana.
    let mut scene = Scene::new();
    scene.panel(rect(0.0, 0.0, 500.0, 500.0));
    let plan = scene.panel_plan(Vec::new());
    scene.content.panels[0]
        .geometry_mut()
        .confirm_by_human(None);
    assert_eq!(
        plan.apply(&scene.content).unwrap_err(),
        ReconcileError::StalePlan
    );

    // StalePlan por posición fijada.
    let mut scene = Scene::new();
    let panel = scene.panel(rect(0.0, 0.0, 500.0, 500.0));
    let plan = scene.panel_plan(Vec::new());
    scene.content.page.set_panel_sequence_by_human(vec![panel]);
    assert_eq!(
        plan.apply(&scene.content).unwrap_err(),
        ReconcileError::StalePlan
    );

    // StalePlan por asociación humana de una región.
    let mut scene = Scene::new();
    let panel = scene.panel(rect(0.0, 0.0, 500.0, 500.0));
    let plan = scene.panel_plan(Vec::new());
    let region = scene.region(rect(100.0, 100.0, 100.0, 100.0));
    scene.edit(region, |region| {
        region.panel_id_mut().set_by_human(panel, None)
    });
    assert_eq!(
        plan.apply(&scene.content).unwrap_err(),
        ReconcileError::StalePlan
    );

    // InvalidDetection si la página se encoge entre plan y apply.
    let mut scene = Scene::new();
    let plan = scene.panel_plan(vec![panel_detection(rect(500.0, 500.0, 100.0, 100.0))]);
    assert_eq!(plan.created().count(), 1);
    rebuild_page(&mut scene.content, |parts| {
        parts.dimensions = PageDimensions::new(
            PixelSize::new(400, 400).unwrap(),
            PhysicalSize::new(100.0, 100.0).unwrap(),
        );
    });
    assert_eq!(
        plan.apply(&scene.content).unwrap_err(),
        ReconcileError::InvalidDetection
    );
}

#[test]
fn a_new_panel_between_fixed_panels_keeps_their_relative_order() {
    let mut scene = Scene::new();
    let a = scene.panel(rect(100.0, 100.0, 100.0, 100.0));
    let b = scene.panel(rect(100.0, 500.0, 100.0, 100.0));
    let c = scene.panel(rect(100.0, 900.0, 100.0, 100.0));
    scene
        .content
        .page
        .set_panel_sequence_by_human(vec![c, a, b]);
    let plan = scene.panel_plan(vec![
        panel_detection(rect(100.0, 300.0, 100.0, 100.0)),
        panel_detection(rect(100.0, 900.0, 100.0, 100.0)),
        panel_detection(rect(100.0, 100.0, 100.0, 100.0)),
        panel_detection(rect(100.0, 500.0, 100.0, 100.0)),
    ]);
    let changes = plan.apply(&scene.content).unwrap();
    let new = changes.created[0].id();
    let mut all = scene.content.panels.clone();
    for panel in changes.updated.iter().chain(&changes.created) {
        all.retain(|existing| existing.id() != panel.id());
        all.push(panel.clone());
    }
    all.sort_by_key(Panel::reading_order);
    let order: Vec<PanelId> = all.iter().map(Panel::id).collect();
    assert_eq!(order, [c, a, new, b]);
    assert!(preserves_sequence_here(&[c, a, b], &order));
}

// ---------------------------------------------------------------------------
// Propiedades

/// Clase de una región generada. El oráculo de las propiedades se calcula a
/// partir de la clase, no con `region_intervention`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// Sin intervención: se puede archivar.
    Plain,
    /// Tipo `Ignore` fijado por el editor.
    Ignored,
    /// Intervenida con un conjunto no vacío de marcas.
    Intervened(u8),
}

/// Marcas de intervención de [`Class::Intervened`].
const HUMAN_TRANSLATION: u8 = 1;
const CLEARED_BACKGROUND: u8 = 1 << 1;
const APPROVED: u8 = 1 << 2;
const IN_SEQUENCE: u8 = 1 << 3;
const HUMAN_GEOMETRY: u8 = 1 << 4;
const EDITED_NOTE: u8 = 1 << 5;
const REVIEWED: u8 = 1 << 6;
const ALL_INTERVENTIONS: u8 = (1 << 7) - 1;

#[derive(Debug, Clone)]
struct RegionSpec {
    x: u16,
    y: u16,
    width: u16,
    height: u16,
    class: Class,
    /// Valor humano liberado: no es intervención.
    released: bool,
    /// Nota automática: no es intervención.
    automatic_note: bool,
    /// `RegionConflict` de una reconciliación anterior: no es intervención.
    stale_conflict: bool,
    /// La nota, si la hay, tiene origen o anclaje en otra página.
    cross_page_note: bool,
}

/// Datos del oráculo independiente de una región generada.
#[derive(Debug, Clone, Copy)]
struct RegionOracle {
    bbox: Rect,
    class: Class,
    flags: u8,
}

#[derive(Debug, Clone)]
enum DetectionSpec {
    /// Cerca de una región existente.
    Near {
        target: usize,
        dx: i16,
        dy: i16,
        dw: i16,
        dh: i16,
    },
    /// Las dos mitades de una región existente.
    Split { target: usize, vertical: bool },
    /// La caja que cubre dos regiones existentes.
    Union { a: usize, b: usize },
    /// Una caja pequeña dentro de una región existente.
    Inside { target: usize },
    /// Una caja que envuelve una región existente y la desborda.
    Around { target: usize },
    Free {
        x: u16,
        y: u16,
        width: u16,
        height: u16,
    },
}

/// 50 % sin intervención, 10 % `Ignore` y 40 % intervenidas.
fn class() -> impl Strategy<Value = Class> {
    prop_oneof![
        5 => Just(Class::Plain),
        1 => Just(Class::Ignored),
        4 => (1u8..=ALL_INTERVENTIONS).prop_map(Class::Intervened),
    ]
}

fn region_spec() -> impl Strategy<Value = RegionSpec> {
    (
        0u16..=90,
        0u16..=140,
        2u16..=30,
        2u16..=30,
        class(),
        prop::bool::weighted(0.2),
        prop::bool::weighted(0.3),
        prop::bool::weighted(0.2),
        prop::bool::weighted(0.35),
    )
        .prop_map(
            |(
                x,
                y,
                width,
                height,
                class,
                released,
                automatic_note,
                stale_conflict,
                cross_page_note,
            )| RegionSpec {
                x: x * 10,
                y: y * 10,
                width: width * 10,
                height: height * 10,
                class,
                released,
                automatic_note,
                stale_conflict,
                cross_page_note,
            },
        )
}

fn detection_spec() -> impl Strategy<Value = DetectionSpec> {
    prop_oneof![
        4 => (0usize..8, -20i16..=20, -20i16..=20, -20i16..=20, -20i16..=20)
            .prop_map(|(target, dx, dy, dw, dh)| DetectionSpec::Near { target, dx, dy, dw, dh }),
        2 => (0usize..8, any::<bool>())
            .prop_map(|(target, vertical)| DetectionSpec::Split { target, vertical }),
        2 => (0usize..8, 0usize..8).prop_map(|(a, b)| DetectionSpec::Union { a, b }),
        1 => (0usize..8).prop_map(|target| DetectionSpec::Inside { target }),
        1 => (0usize..8).prop_map(|target| DetectionSpec::Around { target }),
        1 => (0u16..=90, 0u16..=140, 2u16..=30, 2u16..=30).prop_map(|(x, y, width, height)| {
            DetectionSpec::Free { x: x * 10, y: y * 10, width: width * 10, height: height * 10 }
        }),
    ]
}

fn scenario() -> impl Strategy<Value = (Vec<RegionSpec>, Vec<DetectionSpec>)> {
    (
        prop::collection::vec(region_spec(), 0..8),
        prop::collection::vec(detection_spec(), 0..10),
    )
}

/// Recorta una caja a la página de 1000 × 1500 con un tamaño mínimo.
fn clamp(x: f32, y: f32, width: f32, height: f32) -> Rect {
    let width = width.clamp(5.0, 1000.0);
    let height = height.clamp(5.0, 1500.0);
    rect(
        x.clamp(0.0, 1000.0 - width),
        y.clamp(0.0, 1500.0 - height),
        width,
        height,
    )
}

/// Escena generada y el oráculo de cada región, por ID.
struct Generated {
    scene: Scene,
    classes: BTreeMap<RegionId, Class>,
    oracles: BTreeMap<RegionId, RegionOracle>,
}

fn build(specs: &[RegionSpec]) -> Generated {
    let mut scene = Scene::new();
    let mut classes = BTreeMap::new();
    let mut oracles = BTreeMap::new();
    let mut sequence = Vec::new();
    for (index, spec) in specs.iter().enumerate() {
        let bbox = clamp(
            f32::from(spec.x),
            f32::from(spec.y),
            f32::from(spec.width),
            f32::from(spec.height),
        );
        let id = scene.region(bbox);
        classes.insert(id, spec.class);
        let flags = match spec.class {
            Class::Intervened(flags) => flags,
            Class::Plain | Class::Ignored => 0,
        };
        oracles.insert(
            id,
            RegionOracle {
                bbox,
                class: spec.class,
                flags,
            },
        );
        let (class, released, stale) = (spec.class, spec.released, spec.stale_conflict);
        scene.edit(id, |region| {
            if stale {
                region.issues_mut().insert(Issue::RegionConflict);
            }
            if class == Class::Ignored {
                region.kind_mut().set_by_human(RegionKind::Ignore, None);
            }
            if flags & HUMAN_TRANSLATION != 0 {
                region
                    .translation_mut()
                    .set_by_human(EditorialText::new("Hola"), Some(hash(5)));
            }
            if flags & CLEARED_BACKGROUND != 0 {
                region.background_mut().clear_by_human(None);
            } else {
                let _ = region.background_mut().propose(Proposal::new(
                    BackgroundTreatment::Label,
                    AutomaticProvenance::Llm,
                ));
            }
            if flags & APPROVED != 0 {
                region.approve(hash(6), hash(6)).unwrap();
            } else if flags & REVIEWED != 0 {
                region.mark_reviewed(hash(6), hash(6)).unwrap();
            }
            if flags & HUMAN_GEOMETRY != 0 {
                region.geometry_mut().confirm_by_human(Some(hash(7)));
            }
            if released {
                region.register_mut().set_by_human(Register::Usted, None);
                let _ = region.register_mut().reenable_proposals();
            }
        });
        if flags & IN_SEQUENCE != 0 {
            sequence.push(id);
        }
        if flags & EDITED_NOTE != 0 {
            if spec.cross_page_note {
                scene.cross_page_note(id, index % 2 == 0);
            } else {
                scene.note(id);
            }
            let note = scene.notes.last_mut().unwrap();
            note.disposition_mut()
                .set_by_human(NoteDisposition::Included, None);
        } else if spec.automatic_note {
            if spec.cross_page_note {
                scene.cross_page_note(id, index % 2 == 0);
            } else {
                scene.note(id);
            }
        }
    }
    // El editor fija la secuencia en orden inverso al de creación.
    sequence.reverse();
    scene.content.page.set_region_sequence_by_human(sequence);
    scene.content.validate().unwrap();
    Generated {
        scene,
        classes,
        oracles,
    }
}

fn detections(scene: &Scene, specs: &[DetectionSpec]) -> Vec<RegionDetection> {
    let boxes: Vec<Rect> = scene
        .content
        .regions
        .iter()
        .map(|region| region.geometry().value().bbox())
        .collect();
    let pick = |index: usize| boxes.get(index % boxes.len().max(1)).copied();
    let mut result = Vec::new();
    for spec in specs {
        match *spec {
            DetectionSpec::Near {
                target,
                dx,
                dy,
                dw,
                dh,
            } => {
                if let Some(base) = pick(target) {
                    result.push(clamp(
                        base.x() + f32::from(dx),
                        base.y() + f32::from(dy),
                        base.width() + f32::from(dw),
                        base.height() + f32::from(dh),
                    ));
                }
            }
            DetectionSpec::Split { target, vertical } => {
                if let Some(base) = pick(target) {
                    if vertical {
                        let half = base.height() / 2.0;
                        result.push(clamp(base.x(), base.y(), base.width(), half));
                        result.push(clamp(base.x(), base.y() + half, base.width(), half));
                    } else {
                        let half = base.width() / 2.0;
                        result.push(clamp(base.x(), base.y(), half, base.height()));
                        result.push(clamp(base.x() + half, base.y(), half, base.height()));
                    }
                }
            }
            DetectionSpec::Union { a, b } => {
                if let (Some(a), Some(b)) = (pick(a), pick(b)) {
                    let x = a.x().min(b.x());
                    let y = a.y().min(b.y());
                    result.push(clamp(
                        x,
                        y,
                        a.right().max(b.right()) - x,
                        a.bottom().max(b.bottom()) - y,
                    ));
                }
            }
            DetectionSpec::Inside { target } => {
                if let Some(base) = pick(target) {
                    result.push(clamp(
                        base.x() + base.width() / 4.0,
                        base.y() + base.height() / 4.0,
                        base.width() / 3.0,
                        base.height() / 3.0,
                    ));
                }
            }
            DetectionSpec::Around { target } => {
                if let Some(base) = pick(target) {
                    result.push(clamp(
                        base.x() - base.width(),
                        base.y() - base.height(),
                        base.width() * 3.0,
                        base.height() * 3.0,
                    ));
                }
            }
            DetectionSpec::Free {
                x,
                y,
                width,
                height,
            } => result.push(clamp(
                f32::from(x),
                f32::from(y),
                f32::from(width),
                f32::from(height),
            )),
        }
    }
    result.into_iter().map(detection).collect()
}

/// Instantánea de los campos que la reconciliación nunca puede cambiar,
/// construida a partir de las banderas de [`RegionSpec`] y no con los métodos
/// de protección del crate.
fn protected_view(region: &TextRegion, oracle: &RegionOracle) -> impl PartialEq + std::fmt::Debug {
    let flags = oracle.flags;
    let geometry = (flags & HUMAN_GEOMETRY != 0).then(|| region.geometry().clone());
    let kind = (oracle.class == Class::Ignored).then(|| region.kind().clone());
    let translation = (flags & HUMAN_TRANSLATION != 0).then(|| region.translation().clone());
    let background = (flags & CLEARED_BACKGROUND != 0).then(|| region.background().clone());
    let review = (flags & (APPROVED | REVIEWED) != 0).then(|| region.review().clone());
    (
        geometry,
        kind,
        translation,
        background,
        review,
        region.register().clone(),
        region.source_text().clone(),
    )
}

/// Área propia, independiente del crate.
fn own_area(rect: Rect) -> f64 {
    f64::from(rect.width()) * f64::from(rect.height())
}

fn own_intersection(a: Rect, b: Rect) -> f64 {
    let ax0 = f64::from(a.x());
    let ay0 = f64::from(a.y());
    let ax1 = ax0 + f64::from(a.width());
    let ay1 = ay0 + f64::from(a.height());
    let bx0 = f64::from(b.x());
    let by0 = f64::from(b.y());
    let bx1 = bx0 + f64::from(b.width());
    let by1 = by0 + f64::from(b.height());
    let width = ax1.min(bx1) - ax0.max(bx0);
    let height = ay1.min(by1) - ay0.max(by0);
    if width <= 0.0 || height <= 0.0 {
        0.0
    } else {
        width * height
    }
}

/// Cobertura de `part` por `whole`, calculada aquí y no con el núcleo.
fn cover(part: Rect, whole: Rect) -> f64 {
    let area = own_area(part);
    if area <= 0.0 {
        0.0
    } else {
        (own_intersection(part, whole) / area).clamp(0.0, 1.0)
    }
}

fn own_iou(a: Rect, b: Rect) -> f64 {
    let intersection = own_intersection(a, b);
    let union = own_area(a) + own_area(b) - intersection;
    if union <= 0.0 {
        0.0
    } else {
        (intersection / union).clamp(0.0, 1.0)
    }
}

fn overlapping(a: Rect, b: Rect) -> bool {
    cover(a, b).max(cover(b, a)) >= 0.5
}

/// Posición relativa de una secuencia manual, calculada en la prueba.
fn preserves_sequence_here<Id: Copy + PartialEq>(manual: &[Id], order: &[Id]) -> bool {
    let mut last = None;
    for id in manual {
        let Some(position) = order.iter().position(|candidate| candidate == id) else {
            continue;
        };
        if let Some(previous) = last
            && position <= previous
        {
            return false;
        }
        last = Some(position);
    }
    true
}

/// Escena tras aplicar el plan: lo que vería la siguiente reconciliación.
fn advance(scene: &Scene, plan: &RegionPlan) -> Scene {
    let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
    let mut next = Scene::new();
    next.content = scene.content.clone();
    next.content
        .regions
        .retain(|region| !changes.archived.contains(&region.id()));
    for region in &mut next.content.regions {
        if let Some(updated) = changes
            .updated
            .iter()
            .find(|updated| updated.id() == region.id())
        {
            *region = updated.clone();
        }
    }
    next.content.panels = scene.content.panels.clone();
    next.content.regions.extend(changes.created.iter().cloned());
    next.notes = scene
        .notes
        .iter()
        .filter(|note| !changes.archived_notes.contains(&note.id()))
        .cloned()
        .collect();
    next.note_pages = scene.note_pages.clone();
    next.conflicts = changes.conflicts.clone();
    next.panel_conflicts = scene.panel_conflicts.clone();
    next.dismissed_regions = scene.dismissed_regions.clone();
    next.content.validate().unwrap();
    next
}

fn region_changes_changed(scene: &Scene, changes: &RegionChanges) -> bool {
    !changes.updated.is_empty()
        || !changes.created.is_empty()
        || !changes.archived.is_empty()
        || !changes.archived_notes.is_empty()
        || changes.conflicts != scene.conflicts
}

fn panel_changes_changed(scene: &Scene, changes: &PanelChanges) -> bool {
    !changes.updated.is_empty()
        || !changes.created.is_empty()
        || !changes.archived.is_empty()
        || !changes.updated_regions.is_empty()
        || changes.conflicts != scene.panel_conflicts
}

/// Invariantes editoriales de una pasada de reconciliación de regiones.
/// Se comprueba en cada paso de la convergencia, no solo en el plan inicial.
fn check_region_pass_invariants(
    scene: &Scene,
    plan: &RegionPlan,
    changes: &RegionChanges,
    oracles: &BTreeMap<RegionId, RegionOracle>,
    detection_count: usize,
) -> Result<(), TestCaseError> {
    prop_assert_eq!(plan.existing().len(), scene.content.regions.len());
    prop_assert_eq!(plan.detections().len(), detection_count);
    let pending: BTreeSet<RegionId> = plan
        .conflicts()
        .iter()
        .flat_map(|conflict| conflict.proposals.iter().map(|proposal| proposal.id))
        .collect();
    prop_assert_eq!(
        pending,
        pending_ids(plan).into_iter().collect::<BTreeSet<_>>()
    );
    let existing_ids: BTreeSet<RegionId> = plan.existing().keys().copied().collect();
    let mut new_ids = BTreeSet::new();
    for planned in plan.detections() {
        match planned.outcome {
            DetectionOutcome::Created(id) | DetectionOutcome::Pending(id) => {
                prop_assert!(!existing_ids.contains(&id));
                prop_assert!(new_ids.insert(id));
            }
            DetectionOutcome::Matched(id) => {
                let matched = matches!(plan.outcome(id), Some(ExistingOutcome::Matched { .. }));
                prop_assert!(matched);
            }
            DetectionOutcome::Absorbed(id) => {
                prop_assert!(matches!(
                    plan.outcome(id),
                    Some(ExistingOutcome::Kept | ExistingOutcome::Conflict)
                ));
            }
        }
    }
    let archived: BTreeSet<RegionId> = changes.archived.iter().copied().collect();
    let mut after = Vec::new();
    for original in &scene.content.regions {
        let id = original.id();
        if archived.contains(&id) {
            if let Some(oracle) = oracles.get(&id) {
                prop_assert!(matches!(oracle.class, Class::Plain));
            } else {
                prop_assert!(!scene.content.page.region_sequence().contains(&id));
            }
            continue;
        }
        let outcome = plan.outcome(id);
        prop_assert!(outcome.is_some());
        let current = changes
            .updated
            .iter()
            .find(|region| region.id() == id)
            .unwrap_or(original);
        if let Some(oracle) = oracles.get(&id) {
            prop_assert_eq!(
                protected_view(current, oracle),
                protected_view(original, oracle)
            );
            if oracle.class == Class::Ignored {
                prop_assert_eq!(current.kind(), original.kind());
            }
            if matches!(outcome, Some(ExistingOutcome::Matched { .. })) {
                let (_, detection) = plan.matched().find(|(matched, _)| *matched == id).unwrap();
                if oracle.flags & HUMAN_GEOMETRY == 0 {
                    prop_assert_eq!(
                        current.geometry().value().bbox(),
                        detection.geometry.value.bbox()
                    );
                }
                prop_assert_eq!(current.kind(), original.kind());
            }
        } else if matches!(outcome, Some(ExistingOutcome::Matched { .. })) {
            let (_, detection) = plan.matched().find(|(matched, _)| *matched == id).unwrap();
            prop_assert_eq!(
                current.geometry().value().bbox(),
                detection.geometry.value.bbox()
            );
            prop_assert_eq!(current.kind(), original.kind());
        }
        let conflicted = outcome == Some(ExistingOutcome::Conflict);
        prop_assert_eq!(
            current.issues().contains(&Issue::RegionConflict),
            conflicted
        );
        after.push(current.clone());
    }
    after.extend(changes.created.iter().cloned());
    let ids: BTreeSet<RegionId> = after.iter().map(TextRegion::id).collect();
    prop_assert_eq!(ids.len(), after.len());
    for (_, created) in plan.created() {
        let bbox = created.geometry.value.bbox();
        for (id, outcome) in plan.existing() {
            if let Some(existing) = scene
                .content
                .regions
                .iter()
                .find(|region| region.id() == *id)
                .map(|region| region.geometry().value().bbox())
            {
                match outcome {
                    ExistingOutcome::Conflict => prop_assert!(!overlapping(bbox, existing)),
                    ExistingOutcome::Kept => {
                        prop_assert!(own_iou(existing, bbox) < 0.5 && cover(bbox, existing) < 0.5)
                    }
                    ExistingOutcome::Matched { .. } | ExistingOutcome::Archived => {}
                }
            }
        }
    }
    after.sort_by_key(TextRegion::reading_order);
    let order: Vec<RegionId> = after.iter().map(TextRegion::id).collect();
    let ordinals: Vec<u32> = after.iter().map(TextRegion::reading_order).collect();
    prop_assert_eq!(
        ordinals,
        (0..u32::try_from(after.len()).unwrap()).collect::<Vec<_>>()
    );
    prop_assert!(preserves_sequence_here(
        scene.content.page.region_sequence(),
        &order
    ));
    let mut expected_required = BTreeSet::from([scene.page_id()]);
    for note in &scene.notes {
        let archived_note = changes.archived_notes.contains(&note.id());
        let region_archived = archived.contains(&note.origin_region_id())
            || archived.contains(&note.anchor().value().region_id());
        prop_assert_eq!(archived_note, region_archived);
        if archived_note {
            let (origin_page, anchor_page) = scene
                .note_pages
                .get(&note.id())
                .copied()
                .unwrap_or((scene.page_id(), scene.page_id()));
            expected_required.insert(origin_page);
            expected_required.insert(anchor_page);
        }
    }
    prop_assert_eq!(plan.required_pages(), &expected_required);
    Ok(())
}

/// Invariantes editoriales de una pasada de reconciliación de viñetas.
fn check_panel_pass_invariants(
    scene: &Scene,
    plan: &PanelPlan,
    changes: &PanelChanges,
    oracles: &BTreeMap<PanelId, PanelOracle>,
    detection_count: usize,
) -> Result<(), TestCaseError> {
    prop_assert_eq!(plan.existing().len(), scene.content.panels.len());
    prop_assert_eq!(plan.detections().len(), detection_count);
    let pending: BTreeSet<PanelId> = plan
        .conflicts()
        .iter()
        .flat_map(|conflict| conflict.proposals.iter().map(|proposal| proposal.id))
        .collect();
    prop_assert_eq!(
        pending,
        pending_ids(plan).into_iter().collect::<BTreeSet<_>>()
    );
    prop_assert_eq!(&changes.conflicts, &plan.conflicts().to_vec());
    prop_assert_eq!(changes.created.len(), plan.created().count());
    prop_assert_eq!(changes.archived.len(), plan.archived().count());
    let existing_ids: BTreeSet<PanelId> = plan.existing().keys().copied().collect();
    let mut new_ids = BTreeSet::new();
    for planned in plan.detections() {
        match planned.outcome {
            DetectionOutcome::Created(id) | DetectionOutcome::Pending(id) => {
                prop_assert!(!existing_ids.contains(&id));
                prop_assert!(new_ids.insert(id));
            }
            DetectionOutcome::Matched(id) => {
                let matched = matches!(plan.outcome(id), Some(ExistingOutcome::Matched { .. }));
                prop_assert!(matched);
            }
            DetectionOutcome::Absorbed(id) => {
                prop_assert!(matches!(
                    plan.outcome(id),
                    Some(ExistingOutcome::Kept | ExistingOutcome::Conflict)
                ));
            }
        }
    }
    let archived: BTreeSet<PanelId> = changes.archived.iter().copied().collect();
    let mut after = Vec::new();
    for original in &scene.content.panels {
        let id = original.id();
        if archived.contains(&id) {
            if let Some(oracle) = oracles.get(&id) {
                prop_assert!(!oracle.intervened);
            } else {
                prop_assert!(!scene.content.page.panel_sequence().contains(&id));
            }
            continue;
        }
        let outcome = plan.outcome(id);
        prop_assert!(outcome.is_some());
        let current = changes
            .updated
            .iter()
            .find(|panel| panel.id() == id)
            .unwrap_or(original);
        if let Some(oracle) = oracles.get(&id) {
            if oracle.intervened {
                prop_assert_ne!(outcome, Some(ExistingOutcome::Archived));
            }
            if oracle.human_geometry {
                prop_assert_eq!(current.geometry(), original.geometry());
            } else if matches!(outcome, Some(ExistingOutcome::Matched { .. })) {
                let (_, detection) = plan.matched().find(|(matched, _)| *matched == id).unwrap();
                prop_assert_eq!(
                    current.geometry().value().bbox(),
                    detection.geometry.value.bbox()
                );
            }
        } else if matches!(outcome, Some(ExistingOutcome::Matched { .. })) {
            let (_, detection) = plan.matched().find(|(matched, _)| *matched == id).unwrap();
            prop_assert_eq!(
                current.geometry().value().bbox(),
                detection.geometry.value.bbox()
            );
        }
        after.push(current.clone());
    }
    after.extend(changes.created.iter().cloned());
    let ids: BTreeSet<PanelId> = after.iter().map(Panel::id).collect();
    prop_assert_eq!(ids.len(), after.len());
    after.sort_by_key(Panel::reading_order);
    let ordinals: Vec<u32> = after.iter().map(Panel::reading_order).collect();
    prop_assert_eq!(
        ordinals,
        (0..u32::try_from(after.len()).unwrap()).collect::<Vec<_>>()
    );
    let order: Vec<PanelId> = after.iter().map(Panel::id).collect();
    prop_assert!(preserves_sequence_here(
        scene.content.page.panel_sequence(),
        &order
    ));
    for region in &scene.content.regions {
        let updated = changes
            .updated_regions
            .iter()
            .find(|updated| updated.id() == region.id())
            .unwrap_or(region);
        if region.panel_id().is_human_decision() {
            prop_assert_eq!(updated.panel_id(), region.panel_id());
        } else if let Some(panel) = updated.panel_id().value() {
            prop_assert!(order.contains(panel));
        }
        if let Some(panel) = region.panel_id().value()
            && archived.contains(panel)
        {
            prop_assert_ne!(updated.panel_id().value(), Some(panel));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Oráculo independiente del núcleo

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OracleExisting {
    Matched,
    Archived,
    Conflict,
    Kept,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OracleDetection {
    Matched(RegionId),
    Absorbed(RegionId),
    Created,
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OracleEState {
    Free,
    Matched,
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OracleDState {
    Free,
    Matched(usize),
    Absorbed(usize),
    Pending,
}

/// Recalcula las fases de §4.4 con geometría propia y las banderas de
/// [`RegionSpec`]. Devuelve el resultado esperado de cada región y de cada
/// detección canonizada.
fn oracle(
    oracles: &BTreeMap<RegionId, RegionOracle>,
    detection_boxes: &[Rect],
) -> (BTreeMap<RegionId, OracleExisting>, Vec<OracleDetection>) {
    let mut regions: Vec<(RegionId, Rect, Class, bool, bool)> = oracles
        .iter()
        .map(|(id, oracle)| {
            (
                *id,
                oracle.bbox,
                oracle.class,
                oracle.class == Class::Ignored,
                matches!(oracle.class, Class::Intervened(_)),
            )
        })
        .collect();
    regions.sort_by_key(|region| region.0);
    let boxes: Vec<Rect> = detection_boxes.to_vec();
    let n = regions.len();
    let d = boxes.len();
    let mut estate = vec![OracleEState::Free; n];
    let mut dstate = vec![OracleDState::Free; d];
    let mut split_regions = BTreeSet::new();
    let mut split_detections = BTreeSet::new();
    let set_conflict = |estate: &mut Vec<OracleEState>,
                        dstate: &mut Vec<OracleDState>,
                        existing: &[usize],
                        detections: &[usize]| {
        for &index in existing {
            estate[index] = OracleEState::Conflict;
        }
        for &detection in detections {
            dstate[detection] = OracleDState::Pending;
        }
    };

    // 1a. Regiones descartadas.
    for detection in 0..d {
        let bbox = boxes[detection];
        let iou = |index: usize| own_iou(regions[index].1, bbox);
        let coincides = |index: usize| iou(index) >= 0.5 || cover(bbox, regions[index].1) >= 0.5;
        let abarca = |index: usize| iou(index) >= 0.5 || cover(regions[index].1, bbox) >= 0.5;
        let coinciding: Vec<usize> = (0..n)
            .filter(|&index| regions[index].3 && coincides(index))
            .collect();
        let best = coinciding.iter().copied().max_by(|&a, &b| {
            iou(a)
                .total_cmp(&iou(b))
                .then_with(|| regions[b].0.cmp(&regions[a].0))
        });
        if let Some(best) = best {
            let others: Vec<usize> = (0..n)
                .filter(|&index| index != best && abarca(index))
                .collect();
            if others.is_empty() {
                dstate[detection] = OracleDState::Absorbed(best);
            } else {
                let mut involved = coinciding;
                involved.extend(others);
                involved.sort_unstable();
                involved.dedup();
                set_conflict(&mut estate, &mut dstate, &involved, &[detection]);
            }
        } else {
            let wrapped: Vec<usize> = (0..n)
                .filter(|&index| {
                    regions[index].3 && overlapping(boxes[detection], regions[index].1)
                })
                .collect();
            if wrapped.is_empty() {
                continue;
            }
            let others: Vec<usize> = (0..n)
                .filter(|&index| {
                    !regions[index].3
                        && iou(index) < 0.5
                        && cover(regions[index].1, bbox) >= 0.5
                        && !(0..d).any(|other| {
                            other != detection && own_iou(regions[index].1, boxes[other]) >= 0.5
                        })
                })
                .collect();
            if !others.is_empty() {
                let mut involved = wrapped;
                involved.extend(others);
                involved.sort_unstable();
                involved.dedup();
                set_conflict(&mut estate, &mut dstate, &involved, &[detection]);
            }
        }
    }

    // 1b. Divisiones.
    for index in 0..n {
        if regions[index].3 || !regions[index].4 || estate[index] != OracleEState::Free {
            continue;
        }
        let parts: Vec<usize> = (0..d)
            .filter(|&detection| {
                dstate[detection] == OracleDState::Free
                    && cover(boxes[detection], regions[index].1) >= 0.5
            })
            .collect();
        if parts.len() >= 2 {
            set_conflict(&mut estate, &mut dstate, &[index], &parts);
            split_regions.insert(index);
            split_detections.extend(parts);
        }
    }

    // 1c. Fusiones, incluidas las detecciones o regiones ya divididas.
    for detection in 0..d {
        let available =
            dstate[detection] == OracleDState::Free || split_detections.contains(&detection);
        if !available {
            continue;
        }
        let parts: Vec<usize> = (0..n)
            .filter(|&index| {
                let state_free = estate[index] == OracleEState::Free
                    || (estate[index] == OracleEState::Conflict && split_regions.contains(&index));
                !regions[index].3 && state_free && cover(regions[index].1, boxes[detection]) >= 0.5
            })
            .collect();
        if parts.len() >= 2 && parts.iter().any(|&index| regions[index].4) {
            set_conflict(&mut estate, &mut dstate, &parts, &[detection]);
        }
    }

    // 2. Emparejamiento ordinario por IoU.
    let mut pairs = Vec::new();
    for index in 0..n {
        if regions[index].3 || estate[index] != OracleEState::Free {
            continue;
        }
        for detection in 0..d {
            if dstate[detection] != OracleDState::Free {
                continue;
            }
            let iou = own_iou(regions[index].1, boxes[detection]);
            if iou >= 0.5 {
                pairs.push((iou, index, detection));
            }
        }
    }
    pairs.sort_by(|(a_iou, a_index, a_det), (b_iou, b_index, b_det)| {
        b_iou
            .total_cmp(a_iou)
            .then_with(|| regions[*a_index].0.cmp(&regions[*b_index].0))
            .then_with(|| a_det.cmp(b_det))
    });
    for (_, index, detection) in pairs {
        if estate[index] == OracleEState::Free && dstate[detection] == OracleDState::Free {
            estate[index] = OracleEState::Matched;
            dstate[detection] = OracleDState::Matched(index);
        }
    }

    // 3. Desapariciones, unión a conflictos y detecciones nuevas.
    for index in 0..n {
        if !regions[index].3 && regions[index].4 && estate[index] == OracleEState::Free {
            estate[index] = OracleEState::Conflict;
        }
    }
    for detection in 0..d {
        if dstate[detection] != OracleDState::Free {
            continue;
        }
        let conflicting: Vec<usize> = (0..n)
            .filter(|&index| {
                estate[index] == OracleEState::Conflict
                    && overlapping(boxes[detection], regions[index].1)
            })
            .collect();
        let overlaps_pending = (0..d).any(|other| {
            other != detection
                && dstate[other] == OracleDState::Pending
                && overlapping(boxes[detection], boxes[other])
        });
        if !conflicting.is_empty() {
            set_conflict(&mut estate, &mut dstate, &conflicting, &[detection]);
        } else if overlaps_pending {
            dstate[detection] = OracleDState::Pending;
        }
    }

    let existing = regions
        .iter()
        .enumerate()
        .map(|(index, region)| {
            let outcome = match estate[index] {
                OracleEState::Matched => OracleExisting::Matched,
                OracleEState::Conflict => OracleExisting::Conflict,
                OracleEState::Free if region.3 => OracleExisting::Kept,
                OracleEState::Free => OracleExisting::Archived,
            };
            (region.0, outcome)
        })
        .collect();
    let detections = dstate
        .iter()
        .map(|state| match *state {
            OracleDState::Free => OracleDetection::Created,
            OracleDState::Pending => OracleDetection::Pending,
            OracleDState::Matched(index) => OracleDetection::Matched(regions[index].0),
            OracleDState::Absorbed(index) => OracleDetection::Absorbed(regions[index].0),
        })
        .collect();
    (existing, detections)
}

/// Mezcla `splitmix64`: claves de orden independientes del índice.
fn splitmix64(value: u64) -> u64 {
    let mut z = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn shuffle<T>(items: Vec<T>, seed: u64) -> Vec<T> {
    let mut keyed: Vec<(u64, T)> = items
        .into_iter()
        .enumerate()
        .map(|(index, item)| (splitmix64(seed ^ u64::try_from(index).unwrap()), item))
        .collect();
    keyed.sort_by_key(|(key, _)| *key);
    keyed.into_iter().map(|(_, item)| item).collect()
}

/// Comprueba las propiedades de un escenario y devuelve el plan.
fn check_scenario(
    regions: &[RegionSpec],
    specs: &[DetectionSpec],
) -> Result<RegionPlan, TestCaseError> {
    let Generated {
        scene,
        classes,
        oracles,
    } = build(regions);
    let detections = detections(&scene, specs);
    let detection_count = detections.len();
    let plan = scene.plan(detections.clone());
    let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
    check_region_pass_invariants(&scene, &plan, &changes, &oracles, detection_count)?;

    // Cada elemento y cada detección tienen un único resultado.
    prop_assert_eq!(plan.existing().len(), scene.content.regions.len());
    prop_assert_eq!(plan.detections().len(), detection_count);
    let mut new_ids = BTreeSet::new();
    for planned in plan.detections() {
        match planned.outcome {
            DetectionOutcome::Created(id) | DetectionOutcome::Pending(id) => {
                prop_assert!(!classes.contains_key(&id));
                prop_assert!(new_ids.insert(id));
            }
            DetectionOutcome::Matched(id) => {
                let matched = matches!(plan.outcome(id), Some(ExistingOutcome::Matched { .. }));
                prop_assert!(matched);
                prop_assert_ne!(classes[&id], Class::Ignored);
            }
            DetectionOutcome::Absorbed(id) => {
                // Puede estar además en conflicto por otra detección.
                prop_assert_eq!(classes[&id], Class::Ignored);
                let kept = matches!(
                    plan.outcome(id),
                    Some(ExistingOutcome::Kept | ExistingOutcome::Conflict)
                );
                prop_assert!(kept);
            }
        }
    }
    let pending: BTreeSet<RegionId> = plan
        .conflicts()
        .iter()
        .flat_map(|conflict| conflict.proposals.iter().map(|proposal| proposal.id))
        .collect();
    prop_assert_eq!(
        pending,
        pending_ids(&plan).into_iter().collect::<BTreeSet<_>>()
    );

    // Oráculo independiente: mismas fases, geometría propia y banderas de
    // `RegionSpec`. No usa `region_intervention` ni los métodos de
    // protección del crate.
    let detection_boxes: Vec<Rect> = plan
        .detections()
        .iter()
        .map(|planned| planned.detection.geometry.value.bbox())
        .collect();
    let (expected_existing, expected_detections) = oracle(&oracles, &detection_boxes);
    for (id, expected) in &expected_existing {
        let actual = plan.outcome(*id);
        let matches = match expected {
            OracleExisting::Matched => {
                matches!(actual, Some(ExistingOutcome::Matched { .. }))
            }
            OracleExisting::Archived => actual == Some(ExistingOutcome::Archived),
            OracleExisting::Conflict => actual == Some(ExistingOutcome::Conflict),
            OracleExisting::Kept => actual == Some(ExistingOutcome::Kept),
        };
        prop_assert!(
            matches,
            "oráculo esperaba {:?} para {:?}; el plan dio {:?}",
            expected,
            classes[id],
            actual
        );
    }
    for (index, expected) in expected_detections.iter().enumerate() {
        let actual = plan.detections()[index].outcome;
        let ok = match expected {
            OracleDetection::Matched(id) => actual == DetectionOutcome::Matched(*id),
            OracleDetection::Absorbed(id) => actual == DetectionOutcome::Absorbed(*id),
            OracleDetection::Created => matches!(actual, DetectionOutcome::Created(_)),
            OracleDetection::Pending => matches!(actual, DetectionOutcome::Pending(_)),
        };
        prop_assert!(
            ok,
            "oráculo de detección: {:?} frente a {:?}",
            expected,
            actual
        );
    }

    // Ningún campo humano, aprobación, `Ignore` ni posición fijada cambia.
    let archived: BTreeSet<RegionId> = changes.archived.iter().copied().collect();
    let mut after: Vec<TextRegion> = Vec::new();
    for original in &scene.content.regions {
        if archived.contains(&original.id()) {
            prop_assert_eq!(classes[&original.id()], Class::Plain);
            continue;
        }
        let current = changes
            .updated
            .iter()
            .find(|region| region.id() == original.id())
            .unwrap_or(original);
        prop_assert_eq!(
            protected_view(current, &oracles[&original.id()]),
            protected_view(original, &oracles[&original.id()])
        );
        if classes[&original.id()] == Class::Ignored {
            prop_assert_eq!(current.kind(), original.kind());
        }
        if matches!(
            plan.outcome(original.id()),
            Some(ExistingOutcome::Matched { .. })
        ) {
            let (_, detection) = plan
                .matched()
                .find(|(matched, _)| *matched == original.id())
                .unwrap();
            if oracles[&original.id()].flags & HUMAN_GEOMETRY == 0 {
                prop_assert_eq!(
                    current.geometry().value().bbox(),
                    detection.geometry.value.bbox()
                );
            }
            prop_assert_eq!(current.kind(), original.kind());
        }
        let conflicted = plan.outcome(original.id()) == Some(ExistingOutcome::Conflict);
        prop_assert_eq!(
            current.issues().contains(&Issue::RegionConflict),
            conflicted
        );
        after.push(current.clone());
    }
    after.extend(changes.created.iter().cloned());
    after.sort_by_key(TextRegion::reading_order);
    let order: Vec<RegionId> = after.iter().map(TextRegion::id).collect();
    let ordinals: Vec<u32> = after.iter().map(TextRegion::reading_order).collect();
    prop_assert_eq!(
        ordinals,
        (0..u32::try_from(after.len()).unwrap()).collect::<Vec<_>>()
    );
    prop_assert!(preserves_sequence_here(
        scene.content.page.region_sequence(),
        &order
    ));

    // Solo se archivan las notas de regiones archivadas, nunca una editada.
    let mut expected_required = BTreeSet::from([scene.page_id()]);
    for note in &scene.notes {
        let archived_note = changes.archived_notes.contains(&note.id());
        let region_archived = archived.contains(&note.origin_region_id())
            || archived.contains(&note.anchor().value().region_id());
        prop_assert_eq!(archived_note, region_archived);
        if archived_note {
            let (origin_page, anchor_page) = scene.note_pages[&note.id()];
            expected_required.insert(origin_page);
            expected_required.insert(anchor_page);
        }
    }
    prop_assert_eq!(plan.required_pages(), &expected_required);

    // Sin duplicados: una detección creada no solapa una región conservada
    // en conflicto ni coincide con una región `Ignore` conservada.
    let boxes: BTreeMap<RegionId, Rect> = scene
        .content
        .regions
        .iter()
        .map(|region| (region.id(), region.geometry().value().bbox()))
        .collect();
    for (_, created) in plan.created() {
        let bbox = created.geometry.value.bbox();
        for (id, outcome) in plan.existing() {
            let existing = boxes[id];
            match outcome {
                ExistingOutcome::Conflict => prop_assert!(!overlapping(bbox, existing)),
                ExistingOutcome::Kept => {
                    prop_assert!(own_iou(existing, bbox) < 0.5 && cover(bbox, existing) < 0.5)
                }
                ExistingOutcome::Matched { .. } | ExistingOutcome::Archived => {}
            }
        }
    }

    let changed = region_changes_changed(&scene, &changes);
    let next = advance(&scene, &plan);
    // Reaplicar el mismo plan sobre su resultado: si el conjunto de regiones
    // no cambió, no produce cambios; si creó o archivó, el plan ya no encaja
    // con la base y se rechaza con `StalePlan`.
    let reapplied = plan.apply(&next.content, &next.linked());
    if changes.created.is_empty() && changes.archived.is_empty() {
        let repeated = reapplied.unwrap();
        prop_assert!(!region_changes_changed(&next, &repeated), "{:?}", repeated);
        prop_assert_eq!(repeated.conflicts, plan.conflicts().to_vec());
    } else {
        prop_assert_eq!(reapplied.unwrap_err(), ReconcileError::StalePlan);
    }
    // Definición de idempotencia condicionada al cambio de estado:
    // si `apply` no cambió nada, el plan siguiente es estructuralmente igual;
    // si cambió geometría o tipo automáticos, se exige convergencia acotada
    // con las mismas detecciones y las invariantes editoriales en cada paso.
    if !changed {
        let again = next.plan(detections.clone());
        prop_assert_eq!(&again, &plan);
        let repeated = again.apply(&next.content, &next.linked()).unwrap();
        prop_assert!(!region_changes_changed(&next, &repeated), "{:?}", repeated);
    } else {
        let mut current = next;
        let mut fixed = false;
        for _ in 0..4 {
            let next_plan = current.plan(detections.clone());
            let next_changes = next_plan
                .apply(&current.content, &current.linked())
                .unwrap();
            check_region_pass_invariants(
                &current,
                &next_plan,
                &next_changes,
                &oracles,
                detection_count,
            )?;
            if !region_changes_changed(&current, &next_changes) {
                let repeated_plan = current.plan(detections.clone());
                prop_assert_eq!(&repeated_plan, &next_plan);
                let repeated_changes = repeated_plan
                    .apply(&current.content, &current.linked())
                    .unwrap();
                prop_assert!(
                    !region_changes_changed(&current, &repeated_changes),
                    "{:?}",
                    repeated_changes
                );
                fixed = true;
                break;
            }
            current = advance(&current, &next_plan);
        }
        prop_assert!(
            fixed,
            "la reconciliación de regiones no converge en 4 pasadas"
        );
    }
    Ok(plan)
}

proptest! {
    #![proptest_config(proptest_config(REGRESSIONS))]

    #[test]
    fn reprocessing_preserves_editorial_work_and_is_idempotent((regions, specs) in scenario()) {
        check_scenario(&regions, &specs)?;
    }

    #[test]
    fn the_same_inputs_produce_the_same_plan_in_any_order(
        (regions, specs) in scenario(),
        seed in any::<u64>(),
    ) {
        let Generated { scene, .. } = build(&regions);
        let detections = detections(&scene, &specs);
        let reference = scene.plan(detections.clone());
        prop_assert_eq!(&scene.plan(detections.clone()), &reference);
        prop_assert_eq!(&scene.plan(shuffle(detections, seed)), &reference);

        // El orden de las regiones en la página tampoco influye.
        let mut reversed = Scene::new();
        reversed.content = scene.content.clone();
        reversed.content.regions = shuffle(reversed.content.regions, seed.rotate_left(7));
        reversed.notes = scene.notes.clone();
        reversed.note_pages = scene.note_pages.clone();
        reversed.conflicts = scene.conflicts.clone();
        let mut ids = SequentialIdGenerator::new(1_900_000_000_000);
        let plan = reconcile_regions(
            &reversed.content,
            &reversed.dismissed_regions,
            &reversed.linked(),
            reference.detections().iter().map(|d| d.detection.clone()).collect(),
            &reversed.conflicts,
            &mut ids,
        )
        .unwrap();
        prop_assert_eq!(&plan, &reference);
    }

    /// Punto fijo: con regiones en rejilla que no se solapan, volver a
    /// detectar las cajas actuales empareja cada región con su ID, conserva
    /// las `Ignore` y no crea, archiva ni abre conflictos.
    #[test]
    fn redetecting_the_current_boxes_is_a_fixed_point(
        classes in prop::collection::vec(class(), 0..12),
        seed in any::<u64>(),
    ) {
        let specs: Vec<RegionSpec> = classes
            .iter()
            .enumerate()
            .map(|(index, class)| {
                let index = u16::try_from(index).unwrap();
                RegionSpec {
                    x: 50 + (index % 3) * 300,
                    y: 50 + (index / 3) * 350,
                    width: 200,
                    height: 250,
                    class: *class,
                    released: index % 2 == 0,
                    automatic_note: index % 3 == 0,
                    stale_conflict: index % 4 == 0,
                    cross_page_note: index % 5 == 0,
                }
            })
            .collect();
        let Generated {
            scene, classes, ..
        } = build(&specs);
        let detections: Vec<RegionDetection> = scene
            .content
            .regions
            .iter()
            .filter(|region| *region.kind().value() != RegionKind::Ignore)
            .map(|region| detection(region.geometry().value().bbox()))
            .collect();
        let plan = scene.plan(shuffle(detections, seed));
        prop_assert_eq!(plan.created().count(), 0);
        prop_assert_eq!(plan.archived().count(), 0);
        prop_assert_eq!(plan.absorbed().count(), 0);
        prop_assert!(plan.conflicts().is_empty());
        for (id, class) in &classes {
            match class {
                Class::Ignored => prop_assert_eq!(plan.outcome(*id), Some(ExistingOutcome::Kept)),
                Class::Plain | Class::Intervened(_) => {
                    prop_assert_eq!(plan.outcome(*id), Some(ExistingOutcome::Matched { iou: 1.0 }));
                }
            }
        }
        for (id, planned) in plan.matched() {
            prop_assert_eq!(planned.geometry.value.bbox(), scene.get(id).geometry().value().bbox());
        }
    }
}

// ---------------------------------------------------------------------------
// Propiedades de viñetas

const PANEL_HUMAN_GEOMETRY: u8 = 1;
const PANEL_FIXED: u8 = 2;
const PANEL_HUMAN_ASSOCIATION: u8 = 4;
const PANEL_RELEASED_ASSOCIATION: u8 = 8;
const PANEL_ALL_FLAGS: u8 = 15;

#[derive(Debug, Clone, Copy)]
struct PanelSpec {
    x: u16,
    y: u16,
    width: u16,
    height: u16,
    flags: u8,
}

#[derive(Debug, Clone, Copy)]
struct PanelOracle {
    bbox: Rect,
    intervened: bool,
    human_geometry: bool,
}

fn panel_spec() -> impl Strategy<Value = PanelSpec> {
    (
        0u16..=90,
        0u16..=140,
        5u16..=40,
        5u16..=40,
        0u8..=PANEL_ALL_FLAGS,
    )
        .prop_map(|(x, y, width, height, flags)| PanelSpec {
            x: x * 10,
            y: y * 10,
            width: width * 10,
            height: height * 10,
            flags,
        })
}

fn panel_scenario() -> impl Strategy<Value = (Vec<PanelSpec>, Vec<DetectionSpec>)> {
    (
        prop::collection::vec(panel_spec(), 0..6),
        prop::collection::vec(detection_spec(), 0..8),
    )
}

struct GeneratedPanels {
    scene: Scene,
    oracles: BTreeMap<PanelId, PanelOracle>,
}

fn build_panel_scene(specs: &[PanelSpec]) -> GeneratedPanels {
    let mut scene = Scene::new();
    let mut oracles = BTreeMap::new();
    let mut sequence = Vec::new();
    for spec in specs {
        let bbox = clamp(
            f32::from(spec.x),
            f32::from(spec.y),
            f32::from(spec.width),
            f32::from(spec.height),
        );
        let id = scene.panel(bbox);
        let flags = spec.flags;
        if flags & PANEL_HUMAN_GEOMETRY != 0 {
            scene.edit_panel(id, |panel| {
                panel.geometry_mut().confirm_by_human(None);
            });
        }
        if flags & PANEL_FIXED != 0 {
            sequence.push(id);
        }
        if flags & (PANEL_HUMAN_ASSOCIATION | PANEL_RELEASED_ASSOCIATION) != 0 {
            let region = scene.region(rect(10.0, 10.0, 5.0, 5.0));
            let released = flags & PANEL_HUMAN_ASSOCIATION == 0;
            scene.edit(region, |region| {
                region.panel_id_mut().set_by_human(id, None);
                if released {
                    let _ = region.panel_id_mut().reenable_proposals();
                }
            });
        }
        oracles.insert(
            id,
            PanelOracle {
                bbox,
                intervened: flags & (PANEL_HUMAN_GEOMETRY | PANEL_FIXED | PANEL_HUMAN_ASSOCIATION)
                    != 0,
                human_geometry: flags & PANEL_HUMAN_GEOMETRY != 0,
            },
        );
    }
    sequence.reverse();
    scene.content.page.set_panel_sequence_by_human(sequence);
    scene.content.validate().unwrap();
    GeneratedPanels { scene, oracles }
}

/// Cajas de detección derivadas de las cajas actuales de una entidad.
fn generated_detection_boxes(base: &[Rect], specs: &[DetectionSpec]) -> Vec<Rect> {
    let pick = |index: usize| base.get(index % base.len().max(1)).copied();
    let mut result = Vec::new();
    for spec in specs {
        match *spec {
            DetectionSpec::Near {
                target,
                dx,
                dy,
                dw,
                dh,
            } => {
                if let Some(base) = pick(target) {
                    result.push(clamp(
                        base.x() + f32::from(dx),
                        base.y() + f32::from(dy),
                        base.width() + f32::from(dw),
                        base.height() + f32::from(dh),
                    ));
                }
            }
            DetectionSpec::Split { target, vertical } => {
                if let Some(base) = pick(target) {
                    if vertical {
                        let half = base.height() / 2.0;
                        result.push(clamp(base.x(), base.y(), base.width(), half));
                        result.push(clamp(base.x(), base.y() + half, base.width(), half));
                    } else {
                        let half = base.width() / 2.0;
                        result.push(clamp(base.x(), base.y(), half, base.height()));
                        result.push(clamp(base.x() + half, base.y(), half, base.height()));
                    }
                }
            }
            DetectionSpec::Union { a, b } => {
                if let (Some(a), Some(b)) = (pick(a), pick(b)) {
                    let x = a.x().min(b.x());
                    let y = a.y().min(b.y());
                    result.push(clamp(
                        x,
                        y,
                        a.right().max(b.right()) - x,
                        a.bottom().max(b.bottom()) - y,
                    ));
                }
            }
            DetectionSpec::Inside { target } => {
                if let Some(base) = pick(target) {
                    result.push(clamp(
                        base.x() + base.width() / 4.0,
                        base.y() + base.height() / 4.0,
                        base.width() / 3.0,
                        base.height() / 3.0,
                    ));
                }
            }
            DetectionSpec::Around { target } => {
                if let Some(base) = pick(target) {
                    result.push(clamp(
                        base.x() - base.width(),
                        base.y() - base.height(),
                        base.width() * 3.0,
                        base.height() * 3.0,
                    ));
                }
            }
            DetectionSpec::Free {
                x,
                y,
                width,
                height,
            } => result.push(clamp(
                f32::from(x),
                f32::from(y),
                f32::from(width),
                f32::from(height),
            )),
        }
    }
    result
}

fn panel_detections_for(scene: &Scene, specs: &[DetectionSpec]) -> Vec<PanelDetection> {
    let base: Vec<Rect> = scene
        .content
        .panels
        .iter()
        .map(|panel| panel.geometry().value().bbox())
        .collect();
    generated_detection_boxes(&base, specs)
        .into_iter()
        .map(panel_detection)
        .collect()
}

/// Escena tras aplicar un plan de viñetas.
fn advance_panels(scene: &Scene, plan: &PanelPlan) -> Scene {
    let changes = plan.apply(&scene.content).unwrap();
    let mut next = Scene::new();
    next.content = scene.content.clone();
    next.content
        .panels
        .retain(|panel| !changes.archived.contains(&panel.id()));
    for panel in &mut next.content.panels {
        if let Some(updated) = changes.updated.iter().find(|u| u.id() == panel.id()) {
            *panel = updated.clone();
        }
    }
    next.content.panels.extend(changes.created.iter().cloned());
    for region in &mut next.content.regions {
        if let Some(updated) = changes
            .updated_regions
            .iter()
            .find(|updated| updated.id() == region.id())
        {
            *region = updated.clone();
        }
    }
    next.notes = scene.notes.clone();
    next.note_pages = scene.note_pages.clone();
    next.conflicts = scene.conflicts.clone();
    next.panel_conflicts = changes.conflicts.clone();
    next.dismissed = scene.dismissed.clone();
    next.content.validate().unwrap();
    next
}

fn check_panel_scenario(
    specs: &[PanelSpec],
    detection_specs: &[DetectionSpec],
) -> Result<PanelPlan, TestCaseError> {
    let GeneratedPanels { scene, oracles } = build_panel_scene(specs);
    let detections = panel_detections_for(&scene, detection_specs);
    let detection_count = detections.len();
    let plan = scene.panel_plan(detections.clone());
    let changes = plan.apply(&scene.content).unwrap();
    check_panel_pass_invariants(&scene, &plan, &changes, &oracles, detection_count)?;

    prop_assert_eq!(plan.existing().len(), scene.content.panels.len());
    prop_assert_eq!(plan.detections().len(), detection_count);
    let pending: BTreeSet<PanelId> = plan
        .conflicts()
        .iter()
        .flat_map(|conflict| conflict.proposals.iter().map(|proposal| proposal.id))
        .collect();
    prop_assert_eq!(
        pending,
        pending_ids(&plan).into_iter().collect::<BTreeSet<_>>()
    );
    prop_assert_eq!(&changes.conflicts, &plan.conflicts().to_vec());
    prop_assert_eq!(changes.created.len(), plan.created().count());
    prop_assert_eq!(changes.archived.len(), plan.archived().count());

    let archived: BTreeSet<PanelId> = changes.archived.iter().copied().collect();
    let mut after: Vec<Panel> = Vec::new();
    for original in &scene.content.panels {
        let oracle = &oracles[&original.id()];
        if archived.contains(&original.id()) {
            prop_assert!(!oracle.intervened);
            continue;
        }
        let current = changes
            .updated
            .iter()
            .find(|panel| panel.id() == original.id())
            .unwrap_or(original);
        if oracle.human_geometry {
            prop_assert_eq!(current.geometry(), original.geometry());
        }
        if oracle.intervened {
            prop_assert_ne!(plan.outcome(original.id()), Some(ExistingOutcome::Archived));
        }
        after.push(current.clone());
    }
    after.extend(changes.created.iter().cloned());
    after.sort_by_key(Panel::reading_order);
    let ordinals: Vec<u32> = after.iter().map(Panel::reading_order).collect();
    prop_assert_eq!(
        ordinals,
        (0..u32::try_from(after.len()).unwrap()).collect::<Vec<_>>()
    );
    let order: Vec<PanelId> = after.iter().map(Panel::id).collect();
    prop_assert!(preserves_sequence_here(
        scene.content.page.panel_sequence(),
        &order
    ));
    for region in &scene.content.regions {
        let updated = changes
            .updated_regions
            .iter()
            .find(|updated| updated.id() == region.id())
            .unwrap_or(region);
        if region.panel_id().is_human_decision() {
            prop_assert_eq!(updated.panel_id(), region.panel_id());
        } else if let Some(panel) = updated.panel_id().value() {
            prop_assert!(order.contains(panel));
        }
        if let Some(panel) = region.panel_id().value()
            && archived.contains(panel)
        {
            prop_assert_ne!(updated.panel_id().value(), Some(panel));
        }
    }

    let changed = panel_changes_changed(&scene, &changes);
    let next = advance_panels(&scene, &plan);
    // Reaplicar el mismo plan sobre su resultado.
    let reapplied = plan.apply(&next.content);
    if changes.created.is_empty() && changes.archived.is_empty() {
        let repeated = reapplied.unwrap();
        prop_assert!(!panel_changes_changed(&next, &repeated), "{:?}", repeated);
        prop_assert_eq!(&repeated.conflicts, &plan.conflicts().to_vec());
    } else {
        prop_assert_eq!(reapplied.unwrap_err(), ReconcileError::StalePlan);
    }
    if !changed {
        let again = next.panel_plan(detections.clone());
        prop_assert_eq!(&again, &plan);
        let repeated = again.apply(&next.content).unwrap();
        prop_assert!(!panel_changes_changed(&next, &repeated), "{:?}", repeated);
    } else {
        let mut current = next;
        let mut fixed = false;
        for _ in 0..4 {
            let next_plan = current.panel_plan(detections.clone());
            let next_changes = next_plan.apply(&current.content).unwrap();
            check_panel_pass_invariants(
                &current,
                &next_plan,
                &next_changes,
                &oracles,
                detection_count,
            )?;
            if !panel_changes_changed(&current, &next_changes) {
                let repeated_plan = current.panel_plan(detections.clone());
                prop_assert_eq!(&repeated_plan, &next_plan);
                let repeated_changes = repeated_plan.apply(&current.content).unwrap();
                prop_assert!(
                    !panel_changes_changed(&current, &repeated_changes),
                    "{:?}",
                    repeated_changes
                );
                fixed = true;
                break;
            }
            current = advance_panels(&current, &next_plan);
        }
        prop_assert!(
            fixed,
            "la reconciliación de viñetas no converge en 4 pasadas"
        );
    }
    Ok(plan)
}

proptest! {
    #![proptest_config(proptest_config(REGRESSIONS))]

    #[test]
    fn panel_reprocessing_is_idempotent_and_preserves_editorial_work(
        (specs, detection_specs) in panel_scenario(),
    ) {
        check_panel_scenario(&specs, &detection_specs)?;
    }

    #[test]
    fn panels_in_any_order_produce_the_same_plan(
        (specs, detection_specs) in panel_scenario(),
        seed in any::<u64>(),
    ) {
        let GeneratedPanels { scene, .. } = build_panel_scene(&specs);
        let detections = panel_detections_for(&scene, &detection_specs);
        let reference = scene.panel_plan(detections.clone());
        prop_assert_eq!(&scene.panel_plan(detections.clone()), &reference);
        prop_assert_eq!(&scene.panel_plan(shuffle(detections, seed)), &reference);
        let mut reversed = Scene::new();
        reversed.content = scene.content.clone();
        reversed.content.panels = shuffle(reversed.content.panels, seed.rotate_left(5));
        reversed.conflicts = scene.conflicts.clone();
        reversed.panel_conflicts = scene.panel_conflicts.clone();
        let mut ids = SequentialIdGenerator::new(1_900_000_000_000);
        let plan = reconcile_panels(
            &reversed.content, &[],
            reference
                .detections()
                .iter()
                .map(|planned| planned.detection.clone())
                .collect(),
            &reversed.panel_conflicts,
            &mut ids,
        )
        .unwrap();
        prop_assert_eq!(&plan, &reference);
    }

    /// Punto fijo de viñetas: detectar de nuevo las cajas actuales en rejilla
    /// conserva cada ID y no abre conflictos.
    #[test]
    fn redetecting_the_current_panels_is_a_fixed_point(
        flags in prop::collection::vec(0u8..=PANEL_ALL_FLAGS, 0..10),
        seed in any::<u64>(),
    ) {
        let specs: Vec<PanelSpec> = flags
            .iter()
            .enumerate()
            .map(|(index, flags)| {
                let index = u16::try_from(index).unwrap();
                PanelSpec {
                    x: 50 + (index % 2) * 450,
                    y: 50 + (index / 2) * 300,
                    width: 200,
                    height: 200,
                    flags: *flags,
                }
            })
            .collect();
        let GeneratedPanels { scene, oracles } = build_panel_scene(&specs);
        let detections: Vec<PanelDetection> = scene
            .content
            .panels
            .iter()
            .map(|panel| panel_detection(panel.geometry().value().bbox()))
            .collect();
        let plan = scene.panel_plan(shuffle(detections, seed));
        prop_assert_eq!(plan.created().count(), 0);
        prop_assert_eq!(plan.archived().count(), 0);
        prop_assert_eq!(plan.absorbed().count(), 0);
        prop_assert!(plan.conflicts().is_empty());
        for id in oracles.keys() {
            let matched = matches!(
                plan.outcome(*id),
                Some(ExistingOutcome::Matched { .. })
            );
            prop_assert!(matched);
            prop_assert_eq!(
                &oracles[id].bbox,
                &scene
                    .content
                    .panels
                    .iter()
                    .find(|panel| panel.id() == *id)
                    .unwrap()
                    .geometry()
                    .value()
                    .bbox()
            );
        }
    }
}

/// Evidencia de la distribución del generador: con una semilla fija,
/// los escenarios generados cubren cada resultado y cada motivo de
/// conflicto. Los recuentos se imprimen con `--nocapture`.
#[test]
fn the_generator_covers_every_outcome_and_conflict_reason() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    const SAMPLES: usize = 512;
    let mut runner = TestRunner::deterministic();
    let strategy = scenario();
    let mut outcomes: BTreeMap<&str, usize> = BTreeMap::new();
    let mut reasons: BTreeMap<ConflictReason, usize> = BTreeMap::new();
    let mut detections: BTreeMap<&str, usize> = BTreeMap::new();
    let mut classes: BTreeMap<&str, usize> = BTreeMap::new();
    for _ in 0..SAMPLES {
        let (regions, specs) = strategy.new_tree(&mut runner).unwrap().current();
        for spec in &regions {
            let name = match spec.class {
                Class::Plain => "sin intervención",
                Class::Ignored => "Ignore",
                Class::Intervened(_) => "intervenida",
            };
            *classes.entry(name).or_default() += 1;
        }
        let plan = check_scenario(&regions, &specs)
            .unwrap_or_else(|error| panic!("{error}\n{regions:?}\n{specs:?}"));
        for outcome in plan.existing().values() {
            let name = match outcome {
                ExistingOutcome::Matched { .. } => "Matched",
                ExistingOutcome::Kept => "Kept",
                ExistingOutcome::Archived => "Archived",
                ExistingOutcome::Conflict => "Conflict",
            };
            *outcomes.entry(name).or_default() += 1;
        }
        for planned in plan.detections() {
            let name = match planned.outcome {
                DetectionOutcome::Matched(_) => "Matched",
                DetectionOutcome::Absorbed(_) => "Absorbed",
                DetectionOutcome::Created(_) => "Created",
                DetectionOutcome::Pending(_) => "Pending",
            };
            *detections.entry(name).or_default() += 1;
        }
        for conflict in plan.conflicts() {
            for reason in &conflict.reasons {
                *reasons.entry(*reason).or_default() += 1;
            }
        }
    }
    eprintln!("muestras: {SAMPLES}");
    eprintln!("clases de región: {classes:?}");
    eprintln!("ExistingOutcome: {outcomes:?}");
    eprintln!("DetectionOutcome: {detections:?}");
    eprintln!("ConflictReason: {reasons:?}");
    for name in ["Matched", "Kept", "Archived", "Conflict"] {
        assert!(outcomes.get(name).copied().unwrap_or(0) > 0, "{name}");
    }
    for name in ["Matched", "Absorbed", "Created", "Pending"] {
        assert!(detections.get(name).copied().unwrap_or(0) > 0, "{name}");
    }
    for reason in [
        ConflictReason::Merge,
        ConflictReason::Split,
        ConflictReason::IgnoreOverlap,
        ConflictReason::Disappeared,
    ] {
        assert!(reasons.get(&reason).copied().unwrap_or(0) > 0, "{reason:?}");
    }
}

#[test]
fn new_ids_come_from_the_injected_generator_in_canonical_order() {
    let scene = Scene::new();
    let lower = rect(100.0, 900.0, 100.0, 100.0);
    let upper = rect(100.0, 100.0, 100.0, 100.0);
    let plan = scene.plan(vec![detection(lower), detection(upper)]);
    let mut expected = SequentialIdGenerator::new(1_900_000_000_000);
    let first = RegionId::from_raw(expected.next_ulid());
    let second = RegionId::from_raw(expected.next_ulid());
    let created: Vec<_> = plan
        .created()
        .map(|(id, detection)| (id, detection.geometry.value.bbox()))
        .collect();
    assert_eq!(created, [(first, upper), (second, lower)]);
}

// ---------------------------------------------------------------------------
// Viñetas descartadas por el editor

#[test]
fn a_dismissed_panel_absorbs_what_coincides_with_it_every_time() {
    let mut scene = Scene::new();
    let kept = scene.panel(rect(0.0, 700.0, 1000.0, 700.0));
    let dismissed = scene.dismissed_panel(rect(0.0, 0.0, 1000.0, 600.0));
    let detections = vec![
        // IoU alto, contenida a medias y fuera.
        panel_detection(rect(0.0, 20.0, 1000.0, 600.0)),
        panel_detection(rect(100.0, 550.0, 100.0, 100.0)),
        panel_detection(rect(0.0, 700.0, 1000.0, 700.0)),
    ];
    for _ in 0..2 {
        let plan = scene.panel_plan(detections.clone());
        assert_eq!(plan.absorbed().count(), 2);
        assert!(plan.absorbed().all(|(id, _)| id == dismissed));
        assert_eq!(plan.created().count(), 0);
        assert!(plan.conflicts().is_empty());
        // El plan solo enumera viñetas activas.
        assert_eq!(plan.existing().keys().copied().collect::<Vec<_>>(), [kept]);
        scene = advance_panels(&scene, &plan);
    }
    // Sin el descarte, las mismas detecciones crean viñetas.
    scene.dismissed.clear();
    assert_eq!(scene.panel_plan(detections).created().count(), 2);
}

/// Viñeta activa con geometría del editor.
fn drawn_panel(scene: &mut Scene, bbox: Rect) -> PanelId {
    let id = scene.panel(bbox);
    scene.edit_panel(id, |panel| {
        panel
            .geometry_mut()
            .set_by_human(RegionGeometry::from_bbox(bbox), None);
    });
    id
}

/// Repite la detección dos veces: sin conflictos ni cambios.
fn assert_settled(scene: &Scene, detections: &[PanelDetection]) {
    let first = scene.panel_plan(detections.to_vec());
    let second = advance_panels(scene, &first);
    for (scene, plan) in [
        (scene, &first),
        (&second, &second.panel_plan(detections.to_vec())),
    ] {
        assert!(plan.conflicts().is_empty(), "{:?}", plan.conflicts());
        let changes = plan.apply(&scene.content).unwrap();
        assert!(!panel_changes_changed(scene, &changes), "{changes:?}");
    }
}

#[test]
fn a_repeated_dismissed_detection_leaves_the_drawn_panels_alone() {
    let mut scene = Scene::new();
    let wrong = scene.dismissed_panel(rect(0.0, 0.0, 1000.0, 1500.0));
    let upper = drawn_panel(&mut scene, rect(0.0, 0.0, 1000.0, 740.0));
    let lower = drawn_panel(&mut scene, rect(0.0, 760.0, 1000.0, 740.0));
    // La detección repite la viñeta descartada, igual o parecida.
    for height in [1500.0, 1450.0] {
        let detections = vec![panel_detection(rect(0.0, 0.0, 1000.0, height))];
        let plan = scene.panel_plan(detections.clone());
        assert_eq!(
            plan.absorbed().map(|(id, _)| id).collect::<Vec<_>>(),
            [wrong]
        );
        for panel in [upper, lower] {
            assert_eq!(plan.outcome(panel), Some(ExistingOutcome::Kept));
        }
        // La primera pasada solo deriva los ordinales.
        assert_settled(&advance_panels(&scene, &plan), &detections);
    }
}

#[test]
fn better_detections_match_the_drawn_panels_over_the_dismissed_one() {
    let mut scene = Scene::new();
    scene.dismissed_panel(rect(0.0, 0.0, 1000.0, 1500.0));
    let upper = drawn_panel(&mut scene, rect(0.0, 0.0, 1000.0, 740.0));
    let lower = drawn_panel(&mut scene, rect(0.0, 760.0, 1000.0, 740.0));
    // Las dos caen dentro de la descartada, con menor IoU que con la suya.
    let detections = vec![
        panel_detection(rect(0.0, 765.0, 1000.0, 735.0)),
        panel_detection(rect(5.0, 0.0, 990.0, 740.0)),
    ];
    let plan = scene.panel_plan(detections.clone());
    for panel in [upper, lower] {
        assert!(matches!(
            plan.outcome(panel),
            Some(ExistingOutcome::Matched { .. })
        ));
    }
    assert_eq!((plan.absorbed().count(), plan.created().count()), (0, 0));
    assert_settled(&advance_panels(&scene, &plan), &detections);
}

#[test]
fn a_dismissed_panel_does_not_hide_splits_or_merges_of_a_closer_panel() {
    let mut scene = Scene::new();
    scene.dismissed_panel(rect(0.0, 0.0, 1000.0, 1500.0));
    let drawn = drawn_panel(&mut scene, rect(0.0, 0.0, 1000.0, 700.0));
    let halves = vec![
        panel_detection(rect(0.0, 0.0, 500.0, 700.0)),
        panel_detection(rect(500.0, 0.0, 500.0, 700.0)),
    ];
    let plan = scene.panel_plan(halves);
    let [conflict] = plan.conflicts() else {
        panic!("{:?}", plan.conflicts());
    };
    assert_eq!(conflict.reasons, [ConflictReason::Split].into());
    assert_eq!(conflict.existing, [drawn]);
    assert_eq!(conflict.proposals.len(), 2);

    // Una detección que cubre dos viñetas y se parece más a una de ellas.
    let mut scene = Scene::new();
    scene.dismissed_panel(rect(0.0, 0.0, 1000.0, 1500.0));
    let large = drawn_panel(&mut scene, rect(0.0, 0.0, 1000.0, 600.0));
    let small = drawn_panel(&mut scene, rect(0.0, 600.0, 1000.0, 100.0));
    let plan = scene.panel_plan(vec![panel_detection(rect(0.0, 0.0, 1000.0, 700.0))]);
    let [conflict] = plan.conflicts() else {
        panic!("{:?}", plan.conflicts());
    };
    assert_eq!(conflict.reasons, [ConflictReason::Merge].into());
    assert_eq!(conflict.existing, [large, small]);
}

#[test]
fn an_exact_iou_tie_is_a_conflict_of_the_active_panels_only() {
    let mut scene = Scene::new();
    let bbox = rect(0.0, 0.0, 1000.0, 700.0);
    // El orden de los ID no decide el empate.
    let tied = drawn_panel(&mut scene, bbox);
    scene.dismissed_panel(bbox);
    let covered = drawn_panel(&mut scene, rect(0.0, 0.0, 300.0, 300.0));
    let apart = scene.panel(rect(0.0, 900.0, 1000.0, 300.0));
    for detected in [bbox, rect(0.0, 0.0, 1000.0, 690.0)] {
        let plan = scene.panel_plan(vec![
            panel_detection(detected),
            panel_detection(rect(0.0, 900.0, 1000.0, 300.0)),
        ]);
        let [conflict] = plan.conflicts() else {
            panic!("{:?}", plan.conflicts());
        };
        assert_eq!(conflict.reasons, [ConflictReason::IgnoreOverlap].into());
        assert_eq!(conflict.existing, [tied, covered]);
        assert_eq!(conflict.proposals.len(), 1);
        assert_eq!(plan.absorbed().count(), 0);
        assert!(matches!(
            plan.outcome(apart),
            Some(ExistingOutcome::Matched { .. })
        ));
    }
    // El empate es exacto: un píxel de diferencia decide.
    scene.dismissed.clear();
    scene.dismissed_panel(rect(0.0, 0.0, 1000.0, 699.0));
    let plan = scene.panel_plan(vec![
        panel_detection(bbox),
        panel_detection(rect(0.0, 900.0, 1000.0, 300.0)),
    ]);
    assert_eq!(plan.absorbed().count(), 0);
}

#[test]
fn an_active_panel_below_the_matching_threshold_does_not_compete() {
    // Descartada con IoU de 0.2 (coincide por contención) y una activa que
    // la supera: solo gana si alcanza 0.5.
    let detected = rect(0.0, 0.0, 200.0, 500.0);
    for (width, absorbed) in [(99.0, true), (100.0, false), (101.0, false)] {
        let mut scene = Scene::new();
        let wrong = scene.dismissed_panel(rect(0.0, 0.0, 1000.0, 500.0));
        let drawn = drawn_panel(&mut scene, rect(0.0, 0.0, width, 500.0));
        let detection = panel_detection(detected);
        assert_eq!(
            panel_absorbs(&scene.dismissed[0], &scene.content.panels, &detection),
            absorbed
        );
        let plan = scene.panel_plan(vec![detection]);
        assert!(plan.conflicts().is_empty());
        assert_eq!(plan.absorbed().any(|(id, _)| id == wrong), absorbed);
        assert_eq!(
            matches!(
                plan.outcome(drawn),
                Some(ExistingOutcome::Matched { iou }) if iou >= 0.5
            ),
            !absorbed
        );
    }
    // Un empate por debajo del umbral también se absorbe; en el umbral, no.
    for (width, conflicts) in [(450.0, 1), (450.5, 1), (449.5, 0), (300.0, 0)] {
        let mut scene = Scene::new();
        let half = rect(0.0, 0.0, width, 500.0);
        scene.dismissed_panel(half);
        drawn_panel(&mut scene, half);
        let plan = scene.panel_plan(vec![panel_detection(rect(0.0, 0.0, 900.0, 500.0))]);
        // Por debajo de 0.5 la descartada ni siquiera coincide.
        assert_eq!(plan.absorbed().count(), 0);
        let ties = plan
            .conflicts()
            .iter()
            .filter(|conflict| conflict.reasons.contains(&ConflictReason::IgnoreOverlap));
        assert_eq!(ties.count(), conflicts, "{width}");
    }
    let mut scene = Scene::new();
    // Empate con IoU de 0.2: la detección cabe en las dos.
    scene.dismissed_panel(rect(0.0, 0.0, 1000.0, 500.0));
    let drawn = drawn_panel(&mut scene, rect(0.0, 0.0, 1000.0, 500.0));
    let plan = scene.panel_plan(vec![panel_detection(detected)]);
    assert!(plan.conflicts().is_empty());
    assert_eq!(plan.absorbed().count(), 1);
    assert_eq!(plan.outcome(drawn), Some(ExistingOutcome::Kept));
}

#[test]
fn a_new_neighbour_does_not_bring_back_a_dismissed_detection() {
    let mut scene = Scene::new();
    let wrong = scene.dismissed_panel(rect(0.0, 0.0, 1000.0, 700.0));
    let detections = vec![
        panel_detection(rect(0.0, 500.0, 200.0, 400.0)),
        panel_detection(rect(0.0, 600.0, 1000.0, 700.0)),
    ];
    let first = scene.panel_plan(detections.clone());
    assert_eq!(first.created().count(), 1);
    assert_eq!(
        first.absorbed().map(|(id, _)| id).collect::<Vec<_>>(),
        [wrong]
    );
    // La vecina ya es activa y solapa la absorbida más que la descartada.
    assert_settled(&advance_panels(&scene, &first), &detections);
}

#[test]
fn an_absorbed_detection_only_explains_the_panels_it_overlaps() {
    let mut scene = Scene::new();
    scene.dismissed_panel(rect(0.0, 0.0, 1000.0, 700.0));
    let repeated = panel_detection(rect(0.0, 0.0, 1000.0, 700.0));
    // Fuera de la detección absorbida: ha desaparecido.
    let vanished = drawn_panel(&mut scene, rect(0.0, 900.0, 400.0, 400.0));
    // Dentro, sin intervención: se archiva como cualquier propuesta.
    let automatic = scene.panel(rect(500.0, 0.0, 400.0, 400.0));
    // A medias dentro, con otra detección sin pareja encima, fuera de la
    // descartada: hay algo que resolver.
    let disputed = drawn_panel(&mut scene, rect(0.0, 500.0, 450.0, 400.0));
    let partial = panel_detection(rect(0.0, 750.0, 200.0, 150.0));
    let plan = scene.panel_plan(vec![repeated.clone()]);
    assert_eq!(plan.outcome(vanished), Some(ExistingOutcome::Conflict));
    assert_eq!(plan.outcome(automatic), Some(ExistingOutcome::Archived));
    assert_eq!(plan.outcome(disputed), Some(ExistingOutcome::Kept));

    let plan = scene.panel_plan(vec![repeated.clone(), partial.clone()]);
    assert_eq!(plan.outcome(disputed), Some(ExistingOutcome::Conflict));
    let conflict = plan
        .conflicts()
        .iter()
        .find(|conflict| conflict.existing == [disputed])
        .unwrap();
    assert_eq!(conflict.reasons, [ConflictReason::Disappeared].into());
    assert_eq!(conflict.proposals.len(), 1);

    // Igual si esa otra detección queda pendiente de un empate ajeno.
    let small = partial.geometry.value.bbox();
    drawn_panel(&mut scene, small);
    scene.dismissed_panel(small);
    let plan = scene.panel_plan(vec![repeated, partial]);
    assert_eq!(plan.outcome(disputed), Some(ExistingOutcome::Conflict));
}

#[test]
fn a_dismissed_panel_that_does_not_coincide_never_intervenes() {
    let mut scene = Scene::new();
    // La detección envuelve la descartada, la desborda y abarca una activa.
    scene.dismissed_panel(rect(0.0, 0.0, 200.0, 200.0));
    scene.panel(rect(300.0, 0.0, 200.0, 200.0));
    let detections = vec![panel_detection(rect(0.0, 0.0, 1000.0, 700.0))];
    let plan = scene.panel_plan(detections.clone());
    assert!(plan.conflicts().is_empty());
    scene.dismissed.clear();
    assert_eq!(scene.panel_plan(detections), plan);
}

#[test]
fn only_an_equal_or_closer_dismissed_panel_intervenes_in_a_detection() {
    let mut scene = Scene::new();
    let detected = rect(0.0, 0.0, 1000.0, 700.0);
    scene.panel(detected);
    scene.dismissed_panel(detected);
    scene.dismissed_panel(rect(0.0, 0.0, 1000.0, 1000.0));
    scene.dismissed_panel(rect(0.0, 900.0, 1000.0, 400.0));
    let detection = panel_detection(detected);
    let absorbs = |active: &[Panel]| -> Vec<bool> {
        let panels = scene.dismissed.iter();
        panels
            .map(|panel| panel_absorbs(panel, active, &detection))
            .collect()
    };
    assert_eq!(absorbs(&[]), [true, true, false]);
    assert_eq!(absorbs(&scene.content.panels), [true, false, false]);
}

#[test]
fn overlapping_dismissed_panels_absorb_without_a_conflict() {
    let mut scene = Scene::new();
    let first = scene.dismissed_panel(rect(0.0, 0.0, 1000.0, 600.0));
    let second = scene.dismissed_panel(rect(0.0, 0.0, 1000.0, 700.0));
    let plan = scene.panel_plan(vec![panel_detection(rect(0.0, 0.0, 1000.0, 690.0))]);
    assert!(plan.conflicts().is_empty());
    assert_eq!(
        plan.absorbed().map(|(id, _)| id).collect::<Vec<_>>(),
        [second]
    );
    assert!(first < second);
}

#[test]
fn a_dismissed_panel_of_another_page_is_rejected() {
    let scene = Scene::new();
    let mut other = Scene::new();
    other.ids = SequentialIdGenerator::new(1_850_000_000_000);
    let foreign = Panel::new(
        PanelId::generate(&mut other.ids),
        PageId::generate(&mut other.ids),
        Tracked::human(RegionGeometry::from_bbox(rect(0.0, 0.0, 10.0, 10.0)), None),
        0,
    );
    let mut ids = SequentialIdGenerator::new(1);
    assert_eq!(
        reconcile_panels(&scene.content, &[foreign], Vec::new(), &[], &mut ids).unwrap_err(),
        ReconcileError::WrongPage
    );
}

// ---------------------------------------------------------------------------
// Regiones descartadas por el editor

/// Región activa con geometría del editor.
fn drawn_region(scene: &mut Scene, bbox: Rect) -> RegionId {
    let id = scene.region(bbox);
    scene.edit(id, |region| {
        region
            .geometry_mut()
            .set_by_human(RegionGeometry::from_bbox(bbox), None);
    });
    id
}

/// Repite la detección dos veces: sin conflictos ni cambios.
fn assert_regions_settled(scene: &Scene, detections: &[RegionDetection]) {
    let first = scene.plan(detections.to_vec());
    let second = advance(scene, &first);
    for (scene, plan) in [
        (scene, &first),
        (&second, &second.plan(detections.to_vec())),
    ] {
        assert!(plan.conflicts().is_empty(), "{:?}", plan.conflicts());
        let changes = plan.apply(&scene.content, &scene.linked()).unwrap();
        assert!(!region_changes_changed(scene, &changes), "{changes:?}");
    }
}

#[test]
fn a_dismissed_region_absorbs_what_coincides_with_it_every_time() {
    let mut scene = Scene::new();
    let kept = scene.region(rect(0.0, 700.0, 200.0, 100.0));
    let dismissed = scene.dismissed_region(rect(0.0, 0.0, 200.0, 100.0));
    let detections = vec![
        // IoU alto, contenida a medias y fuera.
        detection(rect(0.0, 10.0, 200.0, 100.0)),
        detection(rect(50.0, 90.0, 20.0, 20.0)),
        detection(rect(0.0, 700.0, 200.0, 100.0)),
    ];
    for _ in 0..2 {
        let plan = scene.plan(detections.clone());
        let absorbed: Vec<_> = plan.absorbed().map(|(id, _)| id).collect();
        assert_eq!(absorbed, [dismissed, dismissed]);
        assert_eq!(plan.created().count(), 0);
        assert!(plan.conflicts().is_empty());
        // El plan solo enumera regiones activas.
        assert_eq!(plan.existing().keys().copied().collect::<Vec<_>>(), [kept]);
        scene = advance(&scene, &plan);
    }
    // Sin el descarte, las mismas detecciones crean regiones.
    scene.dismissed_regions.clear();
    assert_eq!(scene.plan(detections).created().count(), 2);
}

#[test]
fn a_repeated_dismissed_detection_leaves_the_drawn_regions_alone() {
    let mut scene = Scene::new();
    let wrong = scene.dismissed_region(rect(0.0, 0.0, 200.0, 300.0));
    let upper = drawn_region(&mut scene, rect(0.0, 0.0, 200.0, 140.0));
    let lower = drawn_region(&mut scene, rect(0.0, 160.0, 200.0, 140.0));
    for height in [300.0, 290.0] {
        let detections = vec![detection(rect(0.0, 0.0, 200.0, height))];
        let plan = scene.plan(detections.clone());
        let absorbed: Vec<_> = plan.absorbed().map(|(id, _)| id).collect();
        assert_eq!(absorbed, [wrong]);
        for region in [upper, lower] {
            assert_eq!(plan.outcome(region), Some(ExistingOutcome::Kept));
        }
        assert_regions_settled(&advance(&scene, &plan), &detections);
    }
    // Si entretanto pierde la intervención, el plan ya no vale.
    let plan = scene.plan(vec![detection(rect(0.0, 0.0, 200.0, 300.0))]);
    scene.edit(upper, |region| {
        let _ = region.geometry_mut().reenable_proposals();
    });
    assert_eq!(
        plan.apply(&scene.content, &scene.linked()).unwrap_err(),
        ReconcileError::StalePlan
    );
}

/// Lo que absorbió una `Ignore` se perdería si cambia de tipo: que solape además
/// lo que absorbió una descartada no la conserva.
#[test]
fn an_ignored_region_that_changes_its_kind_makes_the_plan_stale() {
    let mut scene = Scene::new();
    let ignored = scene.ignore(rect(300.0, 0.0, 200.0, 100.0));
    let below = rect(300.0, 50.0, 200.0, 100.0);
    let dismissed = scene.dismissed_region(below);
    let plan = scene.plan(vec![
        detection(rect(300.0, 0.0, 200.0, 60.0)),
        detection(below),
    ]);
    let absorbed: Vec<_> = plan.absorbed().map(|(id, _)| id).collect();
    assert_eq!(absorbed, [ignored, dismissed]);
    plan.apply(&scene.content, &scene.linked()).unwrap();
    scene.edit(ignored, |region| {
        region
            .kind_mut()
            .set_by_human(RegionKind::NarrationBox, None);
    });
    assert_eq!(
        plan.apply(&scene.content, &scene.linked()).unwrap_err(),
        ReconcileError::StalePlan
    );
}

#[test]
fn an_active_region_wins_over_the_dismissed_one_only_with_more_iou() {
    let mut scene = Scene::new();
    scene.dismissed_region(rect(0.0, 0.0, 200.0, 300.0));
    let upper = drawn_region(&mut scene, rect(0.0, 0.0, 200.0, 140.0));
    let plan = scene.plan(vec![detection(rect(5.0, 0.0, 190.0, 140.0))]);
    assert!(matches!(
        plan.outcome(upper),
        Some(ExistingOutcome::Matched { .. })
    ));
    assert_eq!((plan.absorbed().count(), plan.created().count()), (0, 0));

    // El empate exacto es un conflicto de la activa.
    let mut scene = Scene::new();
    let bbox = rect(0.0, 0.0, 200.0, 100.0);
    scene.dismissed_region(bbox);
    let drawn = drawn_region(&mut scene, bbox);
    let plan = scene.plan(vec![detection(bbox)]);
    let [conflict] = plan.conflicts() else {
        panic!("{:?}", plan.conflicts());
    };
    assert_eq!(conflict.reasons, [ConflictReason::IgnoreOverlap].into());
    assert_eq!(conflict.existing, [drawn]);
}

/// Las dos son descartes del editor: no compiten ni dan conflicto.
#[test]
fn an_ignored_region_does_not_compete_with_a_dismissed_one() {
    let mut scene = Scene::new();
    let bbox = rect(0.0, 0.0, 200.0, 100.0);
    let ignored = scene.ignore(bbox);
    scene.dismissed_region(bbox);
    scene.dismissed_region(rect(0.0, 0.0, 200.0, 130.0));
    let detections = vec![detection(bbox)];
    assert_regions_settled(&scene, &detections);
    let plan = scene.plan(detections.clone());
    assert_eq!(plan.outcome(ignored), Some(ExistingOutcome::Kept));
    assert_eq!((plan.absorbed().count(), plan.created().count()), (1, 0));
    let absorbs = |active: &[TextRegion]| -> Vec<bool> {
        let regions = scene.dismissed_regions.iter();
        regions
            .map(|region| region_absorbs(region, active, &detections[0]))
            .collect()
    };
    assert_eq!(absorbs(&scene.content.regions), [true, true]);
    // Una activa que no es `Ignore` sí compite.
    let mut other = Scene::new();
    other.region(bbox);
    assert_eq!(absorbs(&other.content.regions), [true, false]);
}

#[test]
fn a_dismissed_region_of_another_page_is_rejected() {
    let scene = Scene::new();
    let mut other = Scene::new();
    other.ids = SequentialIdGenerator::new(1_850_000_000_000);
    let foreign = TextRegion::new(
        RegionId::generate(&mut other.ids),
        PageId::generate(&mut other.ids),
        Tracked::human(RegionGeometry::from_bbox(rect(0.0, 0.0, 10.0, 10.0)), None),
        Tracked::human(RegionKind::NarrationBox, None),
        0,
    )
    .unwrap();
    let mut ids = SequentialIdGenerator::new(1);
    assert_eq!(
        reconcile_regions(&scene.content, &[foreign], &[], Vec::new(), &[], &mut ids).unwrap_err(),
        ReconcileError::WrongPage
    );
}

/// Dos detecciones en el borde inferior o superior de una descartada: una con
/// al menos la mitad de su área dentro y otra que la solapa y queda casi
/// entera fuera. Las medidas verticales son décimas de la altura de la primera.
#[derive(Debug, Clone)]
struct EdgeSpec {
    target: usize,
    above: bool,
    width: u16,
    height: u16,
    /// Parte de la primera que cae dentro de la descartada.
    inside: u16,
    /// Parte de la primera, contada desde el borde, que entra en ella la
    /// segunda.
    reach: u16,
    /// Altura de la segunda.
    stretch: u16,
}

impl EdgeSpec {
    fn boxes(&self, target: Rect) -> [Rect; 2] {
        let width = f32::from(self.width);
        let tenth = f32::from(self.height) / 10.0;
        let place = |inside: u16, height: u16| {
            let (inside, height) = (f32::from(inside) * tenth, f32::from(height) * tenth);
            let y = if self.above {
                target.y() + inside - height
            } else {
                target.bottom() - inside
            };
            clamp(target.x(), y, width, height)
        };
        [place(self.inside, 10), place(self.reach, self.stretch)]
    }
}

fn edge_spec() -> impl Strategy<Value = EdgeSpec> {
    (
        0_usize..4,
        any::<bool>(),
        20_u16..300,
        20_u16..300,
        5_u16..10,
        0_u16..5,
        8_u16..30,
    )
        .prop_map(
            |(target, above, width, height, inside, reach, stretch)| EdgeSpec {
                target,
                above,
                width,
                height,
                inside,
                reach,
                stretch,
            },
        )
}

proptest! {
    #![proptest_config(proptest_config(REGRESSIONS))]

    #[test]
    fn dismissed_panels_never_come_back(
        (specs, detection_specs) in panel_scenario(),
        boxes in prop::collection::vec((0_u16..900, 0_u16..1400, 20_u16..900, 20_u16..900), 1..4),
        seed in any::<u64>(),
    ) {
        let GeneratedPanels { mut scene, .. } = build_panel_scene(&specs);
        for (x, y, width, height) in boxes {
            let bbox = clamp(f32::from(x), f32::from(y), f32::from(width), f32::from(height));
            scene.dismissed_panel(bbox);
        }
        let mut detections = panel_detections_for(&scene, &detection_specs);
        // Alguna detección siempre coincide con una descartada.
        detections.push(PanelDetection {
            geometry: Proposal::new(
                scene.dismissed[0].geometry().value().clone(),
                AutomaticProvenance::Heuristic,
            ),
        });
        let mut current = scene;
        let mut stable = false;
        for _ in 0..5 {
            let plan = current.panel_plan(detections.clone());
            let mut shuffled = Scene::new();
            shuffled.content = current.content.clone();
            shuffled.panel_conflicts = current.panel_conflicts.clone();
            shuffled.dismissed = shuffle(current.dismissed.clone(), seed);
            prop_assert_eq!(&shuffled.panel_plan(shuffle(detections.clone(), seed)), &plan);
            prop_assert_eq!(plan.detections().len(), detections.len());
            // La regla, detección a detección, calculada aparte.
            for planned in plan.detections() {
                let detected = planned.detection.geometry.value.bbox();
                let iou = |panel: &Panel| panel.geometry().value().bbox().iou(detected);
                let best = |panels: &mut dyn Iterator<Item = &Panel>| {
                    panels.map(iou).fold(0.0, f64::max)
                };
                let coincide = |panel: &&Panel| {
                    let bbox = panel.geometry().value().bbox();
                    iou(panel) >= 0.5 || bbox.intersection_area(detected) / detected.area() >= 0.5
                };
                let rejected = best(&mut current.dismissed.iter().filter(coincide));
                let active = best(&mut current.content.panels.iter());
                let absorbed = matches!(planned.outcome, DetectionOutcome::Absorbed(_));
                prop_assert_eq!(absorbed, rejected > 0.0 && (active < 0.5 || rejected > active));
                if active >= 0.5 && rejected.total_cmp(&active).is_eq() {
                    prop_assert!(matches!(planned.outcome, DetectionOutcome::Pending(_)));
                }
            }
            for panel in &current.dismissed {
                prop_assert_eq!(plan.outcome(panel.id()), None);
            }
            for conflict in plan.conflicts() {
                prop_assert!(!conflict.existing.is_empty());
                for id in &conflict.existing {
                    prop_assert_eq!(plan.outcome(*id), Some(ExistingOutcome::Conflict));
                }
            }
            let changes = plan.apply(&current.content).unwrap();
            stable = !panel_changes_changed(&current, &changes);
            if stable {
                break;
            }
            current = advance_panels(&current, &plan);
        }
        prop_assert!(stable, "la reconciliación no converge");
    }

    /// La regla de las regiones descartadas, calculada aparte, mezclada con
    /// `Ignore`, notas y aprobaciones.
    #[test]
    fn dismissed_regions_never_come_back(
        (specs, detection_specs) in scenario(),
        boxes in prop::collection::vec((0_u16..900, 0_u16..1400, 20_u16..400, 20_u16..400), 1..4),
        seed in any::<u64>(),
    ) {
        let Generated { mut scene, .. } = build(&specs);
        for (x, y, width, height) in boxes {
            scene.dismissed_region(clamp(x.into(), y.into(), width.into(), height.into()));
        }
        let mut detections = detections(&scene, &detection_specs);
        // Alguna detección siempre coincide con una descartada.
        detections.push(detection(scene.dismissed_regions[0].geometry().value().bbox()));
        let mut current = scene;
        let mut stable = false;
        for _ in 0..5 {
            let plan = current.plan(detections.clone());
            let mut ids = SequentialIdGenerator::new(1_900_000_000_000);
            let shuffled = reconcile_regions(
                &current.content,
                &shuffle(current.dismissed_regions.clone(), seed),
                &current.linked(),
                shuffle(detections.clone(), seed),
                &current.conflicts,
                &mut ids,
            )
            .unwrap();
            prop_assert_eq!(&shuffled, &plan);
            for planned in plan.detections() {
                let detected = planned.detection.geometry.value.bbox();
                let iou = |region: &TextRegion| region.geometry().value().bbox().iou(detected);
                let coincide = |region: &&TextRegion| {
                    let bbox = region.geometry().value().bbox();
                    iou(region) >= 0.5 || bbox.intersection_area(detected) / detected.area() >= 0.5
                };
                let rejected = current.dismissed_regions.iter().filter(coincide);
                let rejected = rejected.map(iou).fold(0.0, f64::max);
                // Las `Ignore` no compiten.
                let active = current
                    .content
                    .regions
                    .iter()
                    .filter(|region| *region.kind().value() != RegionKind::Ignore);
                let active = active.map(iou).fold(0.0, f64::max);
                let dismissed = match planned.outcome {
                    DetectionOutcome::Absorbed(id) => {
                        current.dismissed_regions.iter().any(|region| region.id() == id)
                    }
                    _ => false,
                };
                prop_assert_eq!(dismissed, rejected > 0.0 && (active < 0.5 || rejected > active));
                if active >= 0.5 && rejected.total_cmp(&active).is_eq() {
                    prop_assert!(matches!(planned.outcome, DetectionOutcome::Pending(_)));
                }
            }
            for region in &current.dismissed_regions {
                prop_assert_eq!(plan.outcome(region.id()), None);
            }
            for id in plan.conflicts().iter().flat_map(|conflict| &conflict.existing) {
                prop_assert_eq!(plan.outcome(*id), Some(ExistingOutcome::Conflict));
            }
            let changes = plan.apply(&current.content, &current.linked()).unwrap();
            stable = !region_changes_changed(&current, &changes);
            if stable {
                break;
            }
            current = advance(&current, &plan);
        }
        prop_assert!(stable, "la reconciliación no converge");
    }

    /// Repetir las mismas detecciones no recupera lo que absorbió una
    /// descartada, aunque la primera pasada deje conflictos. Si no los deja,
    /// repetir tampoco crea ni archiva y, sin viñetas intervenidas, no cambia
    /// nada.
    ///
    /// Las detecciones se generan alrededor de las activas y de las
    /// descartadas, y en parejas que cruzan el borde de una descartada: una
    /// absorbida y una vecina que la solapa desde fuera.
    ///
    /// Dos límites conocidos:
    /// * Las detecciones no se parecen entre sí (IoU menor que 0.5). Si no,
    ///   la viñeta creada con una puede imponerse a la descartada en la otra.
    /// * Con viñetas intervenidas puede aparecer una fusión o una división
    ///   entre ellas y las recién creadas. Es la regla ordinaria del caso 5 y
    ///   ocurre también sin descartadas.
    #[test]
    fn repeating_the_same_detections_does_not_bring_panels_back(
        (specs, detection_specs) in panel_scenario(),
        boxes in prop::collection::vec((0_u16..900, 0_u16..1400, 20_u16..900, 20_u16..900), 1..4),
        edges in prop::collection::vec(edge_spec(), 0..3),
        intervened in any::<bool>(),
    ) {
        let mut specs = specs;
        if !intervened {
            for spec in &mut specs {
                spec.flags = 0;
            }
        }
        let GeneratedPanels { mut scene, .. } = build_panel_scene(&specs);
        for (x, y, width, height) in boxes {
            let bbox = clamp(f32::from(x), f32::from(y), f32::from(width), f32::from(height));
            scene.dismissed_panel(bbox);
        }
        let bbox = |panel: &Panel| panel.geometry().value().bbox();
        let rejected: Vec<Rect> = scene.dismissed.iter().map(bbox).collect();
        let mut around: Vec<Rect> = rejected.clone();
        around.extend(scene.content.panels.iter().map(bbox));
        let mut candidates: Vec<Rect> = edges
            .iter()
            .flat_map(|edge| edge.boxes(rejected[edge.target % rejected.len()]))
            .collect();
        candidates.extend(generated_detection_boxes(&around, &detection_specs));
        let mut detections: Vec<PanelDetection> = Vec::new();
        for detection in candidates.into_iter().map(panel_detection) {
            let bbox = detection.geometry.value.bbox();
            if detections.iter().all(|other| other.geometry.value.bbox().iou(bbox) < 0.5) {
                detections.push(detection);
            }
        }
        let first = scene.panel_plan(detections.clone());
        let scene = advance_panels(&scene, &first);
        let second = scene.panel_plan(detections);
        let absorbed = |plan: &PanelPlan| -> Vec<(PanelId, PanelDetection)> {
            plan.absorbed().map(|(id, detection)| (id, detection.clone())).collect()
        };
        let still = absorbed(&second);
        for absorbed in absorbed(&first) {
            prop_assert!(still.contains(&absorbed), "vuelve {:?}", absorbed);
        }
        if !first.conflicts().is_empty() {
            return Ok(());
        }
        prop_assert_eq!(still.len(), first.absorbed().count());
        let changes = second.apply(&scene.content).unwrap();
        prop_assert!(changes.created.is_empty() && changes.archived.is_empty(), "{:?}", changes);
        if !intervened {
            prop_assert!(!panel_changes_changed(&scene, &changes), "{:?}", changes);
        }
    }
}
