//! Resumen de solo lectura de un proyecto (S1.6; §5, §6.8).

mod support;

use musubi_domain::reconcile::{PanelDetection, RegionDetection};
use musubi_pipeline::{
    EditedMask, EditorialCommand, EffectiveReview, FieldEdit, Issue, LlmFlag, NoteEdit,
    OptionalFieldEdit, ProjectSummary, QueueItem, QueueTarget, RegionEdit, ReviewTarget,
};
use musubi_store::{AssetProblemKind, CheckDepth, SystemIdGenerator};
use support::chain::ART_BYTES;
use support::scene::{Desk, set_source, set_translation, text};
use support::*;

fn summary(desk: &Desk) -> ProjectSummary {
    desk.orchestrator()
        .summary(&desk.chain.project, CheckDepth::Full)
        .unwrap()
}

fn state(summary: &ProjectSummary, page: Option<u32>, stage: StageKind) -> Vec<(PlanState, usize)> {
    let overview = match page {
        Some(number) => &summary.page(number).unwrap().overview,
        None => &summary.chapter,
    };
    overview
        .stages
        .get(&stage)
        .map(|states| {
            states
                .iter()
                .map(|(state, units)| (*state, *units))
                .collect()
        })
        .unwrap_or_default()
}

fn find(summary: &ProjectSummary, target: ReviewTarget) -> Option<&QueueItem> {
    let target = QueueTarget::Review(target);
    summary.queue.iter().find(|item| item.target == target)
}

fn proposed(bbox: Rect) -> Proposal<RegionGeometry> {
    Proposal::new(RegionGeometry::from_bbox(bbox), AutomaticProvenance::Model)
}

#[test]
fn it_counts_the_content_and_the_units_of_each_page() {
    let desk = Desk::new();
    let summary = summary(&desk);
    assert_eq!(summary.source_language, SourceLanguage::Japanese);
    assert_eq!(summary.pages.len(), 2);
    let chapter = &summary.chapter;
    assert_eq!((chapter.regions, chapter.panels, chapter.notes), (4, 2, 2));
    for page in &summary.pages {
        let overview = &page.overview;
        assert_eq!(
            (overview.regions, overview.panels, overview.notes),
            (2, 1, 1)
        );
    }
    // Cada página cuenta sus unidades; las del capítulo solo están en él.
    assert_eq!(
        state(&summary, None, StageKind::Ocr),
        [(PlanState::Current, 4)]
    );
    assert_eq!(
        state(&summary, Some(1), StageKind::Ocr),
        [(PlanState::Current, 2)]
    );
    assert_eq!(
        state(&summary, None, StageKind::Bible),
        [(PlanState::Current, 1)]
    );
    assert!(state(&summary, Some(1), StageKind::Bible).is_empty());
    let error = summary.page(3).unwrap_err();
    assert!(matches!(
        error,
        PipelineError::UnknownPage { page: 3, pages: 2 }
    ));
    assert!(error.to_string().contains("1 a 2"));
}

#[test]
fn it_shows_the_state_against_the_current_inputs_and_not_the_saved_one() {
    let mut desk = Desk::new();
    let region = desk.chain.bubble(0);
    desk.chain.edit_region(region, |region| {
        region.geometry_mut().set_by_human(
            RegionGeometry::from_bbox(rect(110.0, 110.0, 180.0, 130.0)),
            None,
        );
    });
    let saved = desk.chain.project.unit_states().unwrap();
    assert!(
        saved
            .iter()
            .all(|unit| unit.state.status == UnitStatus::Current)
    );
    let summary = summary(&desk);
    let stale = |page| {
        state(&summary, Some(page), StageKind::Ocr)
            .iter()
            .any(|(state, _)| *state == PlanState::Stale)
    };
    assert!(stale(1));
    assert!(!stale(2));
}

#[test]
fn it_reads_without_changing_anything() {
    let desk = Desk::new();
    let before: (_, Vec<_>) = (desk.revisions(), desk.chain.project.unit_states().unwrap());
    summary(&desk);
    assert_eq!(desk.revisions(), before.0);
    assert_eq!(desk.chain.project.unit_states().unwrap(), before.1);
    assert!(desk.chain.log.take().is_empty(), "no ejecuta ninguna etapa");
}

#[test]
fn the_queue_has_everything_that_is_not_approved() {
    let mut desk = Desk::new();
    let queue = summary(&desk).queue;
    let targets: BTreeSet<QueueTarget> = queue.iter().map(|item| item.target).collect();
    let content = desk.content();
    let regions = content.pages.iter().flat_map(|page| &page.regions);
    let expected: BTreeSet<QueueTarget> = regions
        .map(|region| ReviewTarget::Region(region.id()))
        .chain(
            content
                .notes
                .iter()
                .filter(|note| *note.disposition().value() == NoteDisposition::Included)
                .map(|note| ReviewTarget::Note(note.id())),
        )
        .map(QueueTarget::Review)
        .collect();
    assert_eq!(targets, expected);
    let places: Vec<(bool, u32, Option<u32>)> = queue
        .iter()
        .map(|item| (!item.blocks_publication, item.page, item.position))
        .collect();
    assert!(places.is_sorted(), "{places:?}");

    let first = ReviewTarget::Region(desk.chain.bubble(0));
    desk.approve(first);
    let after = summary(&desk);
    assert!(find(&after, first).is_none());
    assert_eq!(after.queue.len(), queue.len() - 1);
    assert_eq!(after.chapter.review[&EffectiveReview::Approved], 1);
    // Una edición posterior la devuelve a la cola.
    desk.edit_region(desk.chain.bubble(0), set_translation("Otra traducción"));
    let edited = summary(&desk);
    assert!(find(&edited, first).is_some());

    // Una página sin nada que rotular también se aprueba.
    let page = desk.chain.pages[0];
    for region in [desk.chain.bubble(0), desk.chain.label(0)] {
        desk.chain.edit_region(region, |region| {
            region.kind_mut().set_by_human(RegionKind::Ignore, None);
        });
    }
    let empty = summary(&desk);
    let item = find(&empty, ReviewTarget::Page(page)).unwrap();
    assert_eq!((item.page, item.position), (1, None));
}

#[test]
fn what_blocks_the_publication_goes_first() {
    let mut desk = Desk::new();
    let [first, last] = [desk.chain.label(0), desk.chain.label(1)];
    desk.chain.edit_region(first, |region| {
        // El doble de `translate` marca estas regiones con una lectura dudosa.
        region.issues_mut().clear();
        region.issues_mut().insert(Issue::Flag(LlmFlag::Wordplay));
        let reading = region.source_text().value().unwrap().clone();
        let _ = region.source_text_mut().propose(
            Proposal::new(reading, AutomaticProvenance::Model)
                .with_confidence(Confidence::new(0.9).unwrap()),
        );
    });
    desk.chain.edit_region(last, |region| {
        region.issues_mut().clear();
        region.issues_mut().insert(Issue::Overflow);
    });
    let summary = summary(&desk);
    let queue = &summary.queue;
    assert_eq!(
        queue[0].target,
        QueueTarget::Review(ReviewTarget::Region(last))
    );
    assert!(queue[0].blocks_publication);
    let flagged = find(&summary, ReviewTarget::Region(first)).unwrap();
    assert!(!flagged.blocks_publication);
    assert_eq!(summary.chapter.issues[&Issue::Overflow], 1);
    assert!(
        !summary
            .page(1)
            .unwrap()
            .overview
            .issues
            .contains_key(&Issue::Overflow)
    );
}

#[test]
fn an_approved_element_stays_in_the_queue_while_something_blocks_it() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(0);
    let target = ReviewTarget::Region(bubble);
    let page = desk.chain.pages[0];
    let set_issue = |desk: &mut Desk, issue: Option<Issue>| {
        desk.chain.edit_region(bubble, |region| {
            region.issues_mut().clear();
            region.issues_mut().extend(issue);
        });
    };
    desk.approve(target);
    // Aprobar la acepta o la confirma (§4.4, §6.6), o solo orienta.
    for issue in [
        None,
        Some(Issue::LowOcrConfidence),
        Some(Issue::TranslationFailed),
        Some(Issue::Flag(LlmFlag::Ambiguous)),
    ] {
        set_issue(&mut desk, issue);
        assert_eq!(desk.status(target), EffectiveReview::Approved);
        assert_eq!(find(&summary(&desk), target), None, "{issue:?}");
    }
    for issue in [
        Issue::Overflow,
        Issue::LayoutCollision,
        Issue::MissingGlyph,
        Issue::ProtectedArtOverlap,
        Issue::InpaintFailed,
        Issue::NoSfxAnchor,
        Issue::NoteConflict,
    ] {
        set_issue(&mut desk, Some(issue));
        let summary = summary(&desk);
        let item = find(&summary, target).unwrap();
        assert_eq!(item.status, Some(EffectiveReview::Approved), "{issue:?}");
        assert!(item.blocks_publication);
        assert_eq!(summary.queue[0], *item, "lo que impide publicar va primero");
    }

    // Aprobada y en conflicto: la detección solo encuentra la otra región.
    set_issue(&mut desk, None);
    let label = desk.region(desk.chain.label(0));
    let found = RegionDetection {
        geometry: proposed(label.geometry().value().bbox()),
        kind: Proposal::new(*label.kind().value(), AutomaticProvenance::Model),
    };
    desk.chain.edit(|writer| {
        writer.reconcile_regions(page, vec![found], &mut SystemIdGenerator::new()?)?;
        Ok(())
    });
    let summary = summary(&desk);
    assert_eq!(desk.status(target), EffectiveReview::Approved);
    let item = find(&summary, target).unwrap();
    assert_eq!(item.issues, [Issue::RegionConflict]);
    assert!(item.blocks_publication);
    // El mismo conflicto no aparece dos veces.
    let repeated = |item: &QueueItem| matches!(item.target, QueueTarget::Conflict(_));
    assert!(!summary.queue.iter().any(repeated));
}

/// Las incidencias de las máscaras se calculan. Aprobar la región no las acepta: lo
/// que falta es la máscara (§6.4).
#[test]
fn an_approved_region_without_a_usable_mask_still_blocks_publication() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Mask {
        Provisional,
        Absent,
    }
    for (role, issue, mask) in [
        (
            AssetRole::BubbleMask,
            Issue::MissingBubbleMask,
            Mask::Provisional,
        ),
        (
            AssetRole::BubbleMask,
            Issue::MissingBubbleMask,
            Mask::Absent,
        ),
        (
            AssetRole::TextMask,
            Issue::MissingTextMask,
            Mask::Provisional,
        ),
        (AssetRole::TextMask, Issue::MissingTextMask, Mask::Absent),
    ] {
        let mut desk = Desk::new();
        let bubble = desk.chain.bubble(0);
        let page = desk.chain.pages[0];
        let target = ReviewTarget::Region(bubble);
        let assets = desk.chain.project.assets();
        let doubtful = assets.publish(page, b"dudosa").unwrap();
        let painted = assets.publish(page, b"pintada").unwrap();
        desk.chain.edit(|writer| {
            writer.confirm_asset(&doubtful)?;
            writer.update_region(bubble, |region| {
                let mut field = match role {
                    AssetRole::TextMask => region.text_mask_mut(),
                    _ => region.bubble_mask_mut(),
                };
                let _ = match mask {
                    Mask::Provisional => field.propose(Proposal::new(
                        mask_ref(&doubtful, role, MaskQuality::Provisional),
                        AutomaticProvenance::Heuristic,
                    )),
                    Mask::Absent => field.retract_proposal(),
                };
                Ok(())
            })
        });
        desk.run();
        desk.approve(target);
        let before = summary(&desk);
        let item = find(&before, target).expect("sigue en la cola");
        assert_eq!(item.status, Some(EffectiveReview::Approved));
        assert_eq!(item.issues, [issue], "{role:?} {mask:?}");
        assert!(item.blocks_publication, "{role:?} {mask:?}");

        let decision = match mask {
            Mask::Provisional => OptionalFieldEdit::Confirm,
            Mask::Absent => OptionalFieldEdit::Set(EditedMask {
                asset: painted,
                extent: MaskExtent::FullPage,
            }),
        };
        desk.edit_region(
            bubble,
            match role {
                AssetRole::TextMask => RegionEdit::TextMask(decision),
                _ => RegionEdit::BubbleMask(decision),
            },
        );
        let after = summary(&desk);
        assert!(!after.chapter.issues.contains_key(&issue));
        if let Some(item) = find(&after, target) {
            assert!(!item.blocks_publication, "{role:?} {mask:?}");
        }
        desk.run();
        if desk.status(target) != EffectiveReview::Approved {
            desk.approve(target);
        }
        assert_eq!(find(&summary(&desk), target), None, "{role:?} {mask:?}");
    }
}

#[test]
fn a_stale_translation_accepted_by_approving_it_leaves_the_queue() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(0);
    let target = ReviewTarget::Region(bubble);
    desk.approve(target);
    desk.edit_chapter(|chapter| {
        chapter.style.target = Some(TargetLanguage::EuropeanSpanish);
    });
    // Local: vuelve a componer las escenas sin relanzar la traducción.
    desk.run_with(&RunOptions::local_only());
    let issues = desk.region(bubble).issues().clone();
    assert!(issues.contains(&Issue::StaleTranslation));
    let before = summary(&desk);
    assert!(find(&before, target).unwrap().blocks_publication);

    desk.approve(target);
    let issues = desk.region(bubble).issues().clone();
    assert!(issues.contains(&Issue::StaleTranslation), "la conserva");
    assert_eq!(find(&summary(&desk), target), None);
}

/// Aprobar no confirma una decisión del editor que quedó obsoleta.
#[test]
fn an_approved_region_with_an_outdated_decision_stays_in_the_queue() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(0);
    let target = ReviewTarget::Region(bubble);
    desk.edit_region(bubble, set_translation("Texto del editor"));
    desk.edit_region(bubble, set_source("corregida"));
    desk.run();
    desk.approve(target);
    let outdated = summary(&desk);
    let item = find(&outdated, target).unwrap();
    assert_eq!(item.status, Some(EffectiveReview::Approved));
    assert!(item.issues.contains(&Issue::StaleHumanField));
    assert!(item.blocks_publication);

    let confirm = RegionEdit::Translation(OptionalFieldEdit::Confirm);
    desk.edit_region(bubble, confirm);
    desk.run();
    desk.approve(target);
    assert_eq!(find(&summary(&desk), target), None);
}

/// Deja una región como si no se hubiera traducido.
fn retract_translation(desk: &mut Desk, region: RegionId) {
    desk.chain.edit_region(region, |region| {
        assert!(region.translation_mut().retract_proposal().is_applied());
    });
    // Local: compone la escena sin volver a traducir.
    desk.run_with(&RunOptions::local_only());
    assert!(desk.region(region).translation().is_unset());
}

fn set_only_issue(desk: &mut Desk, region: RegionId, issue: Issue) {
    desk.chain.edit_region(region, |region| {
        region.issues_mut().clear();
        region.issues_mut().insert(issue);
    });
}

/// Aprueba la región y comprueba si todavía hay algo que impide publicarla.
#[track_caller]
fn assert_approved(desk: &mut Desk, region: RegionId, blocks: bool) {
    let target = ReviewTarget::Region(region);
    // Pone la escena al día sin volver a traducir.
    desk.run_with(&RunOptions::local_only());
    if desk.status(target) != EffectiveReview::Approved {
        desk.approve(target);
    }
    let summary = summary(desk);
    let item = find(&summary, target);
    assert_eq!(item.is_some(), blocks, "{item:?}");
    assert!(item.is_none_or(|item| item.blocks_publication));
}

#[track_caller]
fn assert_pending(desk: &Desk, region: RegionId, blocks: bool) {
    let summary = summary(desk);
    let item = find(&summary, ReviewTarget::Region(region)).unwrap();
    assert_eq!(item.status, Some(EffectiveReview::Pending));
    assert_eq!(item.blocks_publication, blocks, "{item:?}");
}

/// La SFX de la página 1, que el doble de `translate` marca como dudosa.
#[test]
fn approving_confirms_a_doubtful_reading_only_with_something_to_judge_it() {
    let doubt = Issue::LowOcrConfidence;
    let mut desk = Desk::new();
    let sfx = desk.chain.label(0);
    assert!(desk.region(sfx).issues().contains(&doubt));
    assert_pending(&desk, sfx, true);
    // Traducida.
    assert_approved(&mut desk, sfx, false);

    // Sin traducir: ni aprobada sale de la cola.
    let mut desk = Desk::new();
    let sfx = desk.chain.label(0);
    retract_translation(&mut desk, sfx);
    set_only_issue(&mut desk, sfx, doubt);
    assert_pending(&desk, sfx, true);
    assert_approved(&mut desk, sfx, true);
    // Confirmar la lectura la resuelve, aprobada o no.
    let confirm = RegionEdit::SourceText(OptionalFieldEdit::Confirm);
    desk.edit_region(sfx, confirm);
    assert!(desk.region(sfx).issues().contains(&doubt), "se conserva");
    assert_approved(&mut desk, sfx, false);
    // Reabrir el campo deja el texto visible, pero ya no confirmado.
    let reactivate = RegionEdit::SourceText(OptionalFieldEdit::Reactivate);
    desk.edit_region(sfx, reactivate);
    let source = desk.region(sfx).source_text().tracked().cloned().unwrap();
    assert!(source.is_released());
    let reopened = summary(&desk);
    let item = find(&reopened, ReviewTarget::Region(sfx)).unwrap();
    assert_eq!(item.status, Some(EffectiveReview::Approved));
    assert!(item.blocks_publication);
    desk.edit_region(sfx, set_source("corregida"));
    desk.run_with(&RunOptions::local_only());
    assert_pending(&desk, sfx, false);

    // Un texto en blanco no es una traducción.
    let mut desk = Desk::new();
    let sfx = desk.chain.label(0);
    desk.edit_region(sfx, set_translation(" "));
    desk.run();
    set_only_issue(&mut desk, sfx, doubt);
    assert_approved(&mut desk, sfx, true);

    // El editor la quiere vacía, y al aprobarla lo confirma.
    desk.edit_region(sfx, RegionEdit::Translation(OptionalFieldEdit::Clear));
    desk.run();
    set_only_issue(&mut desk, sfx, doubt);
    assert_pending(&desk, sfx, true);
    assert_approved(&mut desk, sfx, false);
}

/// Despejar el texto de una SFX no confirma su lectura (§4.4), aunque ninguna etapa haya
/// guardado la duda.
#[test]
fn approving_a_cleared_reading_needs_something_to_judge_it() {
    let clear_text = || RegionEdit::SourceText(OptionalFieldEdit::Clear);
    let cleared = |translated: bool| {
        let mut desk = Desk::new();
        let sfx = desk.chain.label(0);
        desk.edit_region(sfx, clear_text());
        if !translated {
            retract_translation(&mut desk, sfx);
        }
        desk.chain
            .edit_region(sfx, |region| region.issues_mut().clear());
        assert_pending(&desk, sfx, true);
        (desk, sfx)
    };
    let (mut desk, sfx) = cleared(true);
    assert_approved(&mut desk, sfx, false);

    let (mut desk, sfx) = cleared(false);
    assert_approved(&mut desk, sfx, true);

    // El editor la quiere vacía, y al aprobarla lo confirma.
    let (mut desk, sfx) = cleared(false);
    desk.edit_region(sfx, RegionEdit::Translation(OptionalFieldEdit::Clear));
    assert_pending(&desk, sfx, true);
    assert_approved(&mut desk, sfx, false);
}

/// La duda sale del resultado de `classify`, no de lo que haya guardado en la región.
#[test]
fn only_the_editor_resolves_a_doubtful_kind() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(0);
    set_only_issue(&mut desk, bubble, Issue::LowKindConfidence);
    assert_pending(&desk, bubble, false);
    desk.chain
        .edit_region(bubble, |region| region.issues_mut().clear());

    let unit = desk.unit(&unit_key(StageKind::Classify, UnitScope::Region(bubble)));
    desk.chain.edit(|writer| {
        writer.put_unit_state(&unit.state, &unit.outputs, UnitResult::CleaningDoubt(true))
    });
    assert_pending(&desk, bubble, true);
    assert_approved(&mut desk, bubble, true);
    desk.edit_region(bubble, RegionEdit::Kind(FieldEdit::Confirm));
    assert_approved(&mut desk, bubble, false);
}

#[test]
fn a_failed_translation_without_text_blocks_unless_the_editor_cleared_it() {
    let failed = Issue::TranslationFailed;
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(0);
    retract_translation(&mut desk, bubble);
    set_only_issue(&mut desk, bubble, failed);
    assert_pending(&desk, bubble, true);
    assert_approved(&mut desk, bubble, true);

    desk.edit_region(bubble, RegionEdit::Translation(OptionalFieldEdit::Clear));
    desk.run();
    set_only_issue(&mut desk, bubble, failed);
    // Queda vacía solo si además se aprueba.
    desk.chain.edit_region(bubble, |region| {
        region.withdraw_review();
    });
    assert_pending(&desk, bubble, true);
    assert_approved(&mut desk, bubble, false);
}

#[test]
fn a_note_says_which_of_its_texts_are_outdated() {
    let mut desk = Desk::new();
    let (bubble, note) = (desk.chain.bubble(0), desk.chain.note(0));
    let target = ReviewTarget::Note(note);
    let explanation = NoteEdit::Explanation(FieldEdit::Set(text("Explicación del editor")));
    desk.edit_note(note, explanation);
    assert!(!find(&summary(&desk), target).unwrap().blocks_publication);

    // El término es automático y la explicación, del editor.
    desk.edit_region(bubble, set_source("corregida"));
    desk.run_with(&RunOptions::local_only());
    let pending = summary(&desk);
    let item = find(&pending, target).unwrap();
    assert_eq!(item.status, Some(EffectiveReview::Pending));
    assert_eq!(
        item.issues,
        [Issue::StaleTranslation, Issue::StaleHumanField]
    );
    assert!(item.blocks_publication);
    let [first, second] = [1, 2].map(|page| &pending.page(page).unwrap().overview.issues);
    for issue in [Issue::StaleTranslation, Issue::StaleHumanField] {
        // La región cuenta aparte su propia traducción obsoleta.
        let region = usize::from(desk.region(bubble).issues().contains(&issue));
        assert_eq!(first[&issue], 1 + region, "{issue:?}");
        assert!(!second.contains_key(&issue), "{issue:?}");
    }

    // Aprobarla acepta el término, pero no confirma la explicación.
    desk.approve(target);
    let approved = summary(&desk);
    let item = find(&approved, target).unwrap();
    assert_eq!(item.status, Some(EffectiveReview::Approved));
    assert!(item.blocks_publication);

    desk.edit_note(note, NoteEdit::Explanation(FieldEdit::Confirm));
    let confirmed = summary(&desk);
    let item = find(&confirmed, target).unwrap();
    assert_eq!(item.issues, [Issue::StaleTranslation]);
    assert!(item.blocks_publication, "el término, sin aprobar, también");
    desk.approve(target);
    assert_eq!(find(&summary(&desk), target), None);
}

#[test]
fn a_panel_with_an_outdated_decision_is_in_the_queue() {
    let mut desk = Desk::new();
    let panel = desk.chain.page(0).panels[0].id();
    let confirm = EditorialCommand::EditPanel {
        panel,
        geometry: FieldEdit::Confirm,
    };
    desk.edit(confirm.clone());
    let target = QueueTarget::Decision(panel);
    let has_target = |summary: &ProjectSummary| {
        let mut queue = summary.queue.iter();
        queue.any(|item| item.target == target)
    };
    assert!(!has_target(&summary(&desk)));

    // Cambia la imagen de la página en la que se decidió.
    let page = desk.chain.page(0).page;
    let assets = desk.chain.project.assets();
    let source = assets.publish(page.id(), b"otra imagen").unwrap();
    let mut parts = page.into_parts();
    parts.source.fingerprint = source.fingerprint();
    desk.chain.edit(|writer| {
        writer.confirm_asset(&source)?;
        writer.put_page(&Page::from_persisted(parts))
    });
    let outdated = summary(&desk);
    let mut queue = outdated.queue.iter();
    let item = queue.find(|item| item.target == target).unwrap();
    assert_eq!((item.page, item.position, item.status), (1, Some(1), None));
    assert_eq!(item.issues, [Issue::StaleHumanField]);
    assert!(item.blocks_publication);
    assert_eq!(outdated.chapter.issues[&Issue::StaleHumanField], 1);
    let second = &outdated.page(2).unwrap().overview;
    assert!(!second.issues.contains_key(&Issue::StaleHumanField));

    desk.edit(confirm);
    assert!(!has_target(&summary(&desk)));
}

#[test]
fn an_approved_note_that_does_not_fit_stays_in_the_queue() {
    let mut desk = Desk::new();
    let note = desk.chain.note(0);
    let target = ReviewTarget::Note(note);
    desk.approve(target);
    assert_eq!(find(&summary(&desk), target), None);
    desk.chain.edit(|writer| {
        writer.update_note(note, |note| {
            note.set_layout_flags(false, true);
            Ok(())
        })
    });
    assert_eq!(desk.status(target), EffectiveReview::Approved);
    let summary = summary(&desk);
    let item = find(&summary, target).unwrap();
    assert_eq!(item.issues, [Issue::LayoutCollision]);
    assert!(item.blocks_publication);
}

#[test]
fn the_queue_has_the_conflicts_that_no_review_shows() {
    let mut desk = Desk::new();
    let page = desk.chain.pages[0];
    // La detección parte en dos una viñeta que confirmó el editor.
    let panel = desk.chain.page(0).panels[0].id();
    desk.edit(EditorialCommand::EditPanel {
        panel,
        geometry: FieldEdit::Confirm,
    });
    // Y otra ya no encuentra una región con texto del editor.
    let region = desk.chain.bubble(0);
    desk.edit_region(region, set_translation("Texto del editor"));
    desk.chain.edit(|writer| {
        let ids = &mut SystemIdGenerator::new()?;
        let halves = [0.0, 500.0].map(|x| PanelDetection {
            geometry: proposed(rect(x, 0.0, 500.0, 1500.0)),
        });
        writer.reconcile_panels(page, halves.to_vec(), ids)?;
        writer.reconcile_regions(page, Vec::new(), ids)?;
        Ok(())
    });
    // Descartar la región no resuelve su conflicto.
    desk.chain.edit_region(region, |region| {
        region.kind_mut().set_by_human(RegionKind::Ignore, None);
    });

    let summary = summary(&desk);
    assert_eq!(summary.chapter.conflicts, 2);
    let conflicts: Vec<_> = summary
        .queue
        .iter()
        .filter(|item| matches!(item.target, QueueTarget::Conflict(_)))
        .collect();
    assert_eq!(
        conflicts.iter().map(|item| item.target).collect::<Vec<_>>(),
        [ElementRef::Panel(panel), ElementRef::Region(region)].map(QueueTarget::Conflict)
    );
    for item in conflicts {
        assert_eq!((item.page, item.position), (1, Some(1)));
        assert_eq!(item.status, None);
        assert!(item.blocks_publication);
    }
}

#[test]
fn a_quick_summary_only_looks_at_the_size_of_the_resources() {
    let desk = Desk::new();
    let key = unit_key(StageKind::Clean, UnitScope::Page(desk.chain.pages[0]));
    let asset = desk.unit(&key).outputs[0];
    let path = asset_ref_path(&desk.chain.root, &asset);
    make_writable(&path);
    let damage = |bytes: Vec<u8>| std::fs::write(&path, bytes).unwrap();
    let clean = |depth: CheckDepth| {
        let project = &desk.chain.project;
        let summary = desk.orchestrator().summary(project, depth).unwrap();
        let damaged = !summary.chapter.assets.is_empty();
        (damaged, state(&summary, Some(1), StageKind::Clean))
    };
    let size = std::fs::metadata(&path).unwrap().len() as usize;
    let [current, missing] =
        [PlanState::Current, PlanState::MissingOutputs].map(|state| vec![(state, 1)]);

    damage(vec![b'x'; size]);
    assert_eq!(clean(CheckDepth::Quick), (false, current));
    assert_eq!(clean(CheckDepth::Full), (true, missing.clone()));
    damage(vec![b'x'; size + 1]);
    assert_eq!(clean(CheckDepth::Quick), (true, missing));
}

#[test]
fn conflicts_and_damaged_resources_are_listed_by_page() {
    let mut desk = Desk::new();
    // Una región con una decisión del editor que la detección ya no encuentra.
    let page = desk.chain.pages[1];
    let bubble = desk.chain.bubble(1);
    desk.edit_region(bubble, set_translation("Texto del editor"));
    desk.chain.edit(|writer| {
        let none: Vec<RegionDetection> = Vec::new();
        writer.reconcile_regions(page, none, &mut SystemIdGenerator::new()?)?;
        Ok(())
    });
    let with_conflict = summary(&desk);
    assert!(with_conflict.chapter.conflicts > 0);
    assert_eq!(
        with_conflict.page(2).unwrap().overview.conflicts,
        with_conflict.chapter.conflicts
    );
    assert_eq!(with_conflict.page(1).unwrap().overview.conflicts, 0);
    assert!(with_conflict.chapter.assets.is_empty());

    let [missing, corrupt] = [0, 1].map(|index| *desk.chain.page(index).page.source());
    for (asset, bytes) in [(&missing, None), (&corrupt, Some(b"otro"))] {
        let path = asset_ref_path(&desk.chain.root, asset);
        make_writable(&path);
        match bytes {
            None => std::fs::remove_file(path).unwrap(),
            Some(bytes) => std::fs::write(path, bytes).unwrap(),
        }
    }
    let damaged = summary(&desk);
    let problems: Vec<_> = damaged
        .chapter
        .assets
        .iter()
        .map(|asset| (asset.page, asset.kind, asset.in_use))
        .collect();
    assert_eq!(
        problems,
        [
            (Some(1), AssetProblemKind::Missing, true),
            (Some(2), AssetProblemKind::Corrupt, true),
        ]
    );
    assert_eq!(damaged.page(1).unwrap().overview.assets.len(), 1);
}

/// Coste de resumir un capítulo de 40 páginas con 10 regiones cada una y un
/// arte limpio de 4 MiB por página.
///
/// `cargo test --release -p musubi-pipeline --test summary -- --ignored --nocapture`
#[test]
#[ignore = "medición manual"]
fn measure_the_summary_of_a_large_chapter() {
    const ROUNDS: u32 = 5;
    for (name, bytes) in [("recursos pequeños", 0), ("arte de 4 MiB", 4 << 20)] {
        let desk = Desk::large(40, |config| {
            config.set_stage_setting(StageKind::Clean, ART_BYTES, bytes.to_string());
        });
        let orchestrator = desk.orchestrator();
        for depth in [CheckDepth::Quick, CheckDepth::Full] {
            let start = Instant::now();
            for _ in 0..ROUNDS {
                let summary = orchestrator.summary(&desk.chain.project, depth).unwrap();
                assert_eq!(summary.chapter.regions, 400);
            }
            println!("{name}, {depth:?}: {:?}", start.elapsed() / ROUNDS);
        }
    }
}
