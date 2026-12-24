//! Resumen de solo lectura de un proyecto (S1.6; §5, §6.8).

mod support;

use musubi_domain::reconcile::{PanelDetection, RegionDetection};
use musubi_pipeline::{
    EditorialCommand, EffectiveReview, FieldEdit, Issue, LlmFlag, ProjectSummary, QueueItem,
    QueueTarget, ReviewTarget,
};
use musubi_store::{AssetProblemKind, CheckDepth, SystemIdGenerator};
use support::chain::ART_BYTES;
use support::scene::{Desk, set_translation};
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
        Some(Issue::LowKindConfidence),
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
        Issue::MissingTextMask,
        Issue::MissingBubbleMask,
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
