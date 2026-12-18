//! Propiedades: persistir y reabrir conserva exactamente el estado de cada
//! campo y, con él, la protección del trabajo humano (§4.4).
//!
//! Cada caso aplica a una región una secuencia aleatoria de propuestas,
//! ediciones, despejes, reactivaciones y confirmaciones; la guarda; reabre el
//! proyecto y comprueba que la región reconstruida es igual, que las
//! decisiones humanas siguen siéndolo y que una propuesta automática
//! posterior tiene el mismo resultado antes y después de reabrir.
//!
//! La segunda propiedad intercala una edición humana confirmada entre la
//! lectura del pipeline y su confirmación sin revisión de partida: la copia
//! leída antes no puede pisarla y las propuestas aplicadas sobre el estado
//! vigente respetan cada decisión humana.

mod common;

use common::{Fixture, fixture, hash, proptest_config};
use musubi_domain::{
    AssetRole, AutomaticProvenance, BackgroundTreatment, Confidence, EditorialText, MaskExtent,
    MaskQuality, MaskRef, Point, Proposal, ProposalOutcome, RegionGeometry, RegionKind, Register,
    TextRegion,
};
use musubi_store::{EntitySnapshot, Precondition, Project, StoreError};
use proptest::prelude::*;

#[derive(Debug, Clone, Copy)]
enum Action {
    Propose { value: u8, confidence: u8 },
    SetByHuman(u8),
    ClearByHuman,
    Reenable,
    Confirm,
}

fn action() -> impl Strategy<Value = Action> {
    prop_oneof![
        3 => (any::<u8>(), 0_u8..=100).prop_map(|(value, confidence)| Action::Propose { value, confidence }),
        2 => any::<u8>().prop_map(Action::SetByHuman),
        1 => Just(Action::ClearByHuman),
        1 => Just(Action::Reenable),
        1 => Just(Action::Confirm),
    ]
}

/// Campos cubiertos: nueve opcionales y los dos obligatorios.
const FIELDS: usize = 9;

struct Values {
    panels: [musubi_domain::PanelId; 2],
    masks: [MaskRef; 2],
    bubble: MaskRef,
}

impl Values {
    fn new(fixture: &Fixture) -> Self {
        let page = &fixture.content.pages[0];
        let text = fixture.asset("text-mask-1");
        let bubble = fixture.asset("bubble-mask-1");
        Self {
            bubble: common::mask_ref(
                &bubble,
                AssetRole::BubbleMask,
                MaskExtent::FullPage,
                MaskQuality::Usable,
            ),
            panels: [page.panels[0].id(), page.panels[1].id()],
            masks: [
                common::mask_ref(
                    &text,
                    AssetRole::TextMask,
                    MaskExtent::FullPage,
                    MaskQuality::Usable,
                ),
                common::mask_ref(
                    &text,
                    AssetRole::TextMask,
                    MaskExtent::FullPage,
                    MaskQuality::Provisional,
                ),
            ],
        }
    }
}

fn proposal<T>(value: T, confidence: u8, input: u8) -> Proposal<T> {
    Proposal::new(value, AutomaticProvenance::Model)
        .with_confidence(Confidence::new(f32::from(confidence) / 100.0).unwrap())
        .with_input_hash(hash(input))
}

fn geometry(value: u8) -> RegionGeometry {
    let offset = f32::from(value);
    RegionGeometry::from_bbox(common::rect(
        10.0 + offset,
        10.0 + offset,
        50.0 + offset / 4.0,
        40.0,
    ))
}

fn kind(value: u8, allow_ignore: bool) -> RegionKind {
    let kinds = if allow_ignore {
        &RegionKind::ALL[..]
    } else {
        &RegionKind::ALL[..5]
    };
    kinds[usize::from(value) % kinds.len()]
}

macro_rules! optional {
    ($region:expr, $field:ident, $action:expr, $value:expr) => {{
        let mut editor = $region.$field();
        match $action {
            Action::Propose { value, confidence } => {
                let _ = editor.propose(proposal($value(value), confidence, value));
            }
            Action::SetByHuman(value) => editor.set_by_human($value(value), Some(hash(value))),
            Action::ClearByHuman => editor.clear_by_human(Some(hash(1))),
            Action::Reenable => {
                let _ = editor.reenable_proposals();
            }
            Action::Confirm => {
                let _ = editor.confirm_by_human(Some(hash(2)));
            }
        }
    }};
}

fn apply(region: &mut TextRegion, values: &Values, field: usize, action: Action) {
    let text = |value: u8| EditorialText::new(format!("texto {value}"));
    let background = |value: u8| {
        [
            BackgroundTreatment::Label,
            BackgroundTreatment::Note,
            BackgroundTreatment::Ignore,
        ][usize::from(value) % 3]
    };
    let register = |value: u8| {
        [
            Register::Tu,
            Register::Usted,
            Register::Vosotros,
            Register::Ustedes,
        ][usize::from(value) % 4]
    };
    let anchor = |value: u8| Point::new(f32::from(value) * 3.0, f32::from(value) * 5.0).unwrap();
    let panel = |value: u8| values.panels[usize::from(value) % 2];
    let mask = |value: u8| values.masks[usize::from(value) % 2];
    let speaker = |value: u8| {
        musubi_domain::CharacterId::from_raw(musubi_domain::RawUlid::from_parts(
            1,
            u128::from(value),
        ))
    };
    match field {
        0 => optional!(region, translation_mut, action, text),
        1 => optional!(region, source_text_mut, action, text),
        2 => optional!(region, background_mut, action, background),
        3 => optional!(region, register_mut, action, register),
        4 => optional!(region, sfx_anchor_mut, action, anchor),
        5 => optional!(region, panel_id_mut, action, panel),
        6 => optional!(region, text_mask_mut, action, mask),
        7 => optional!(region, bubble_mask_mut, action, |_| values.bubble),
        8 => optional!(region, speaker_mut, action, speaker),
        9 => match action {
            Action::Propose { value, confidence } => {
                let _ = region
                    .geometry_mut()
                    .propose(proposal(geometry(value), confidence, value));
            }
            Action::SetByHuman(value) => region.geometry_mut().set_by_human(geometry(value), None),
            Action::Reenable => {
                let _ = region.geometry_mut().reenable_proposals();
            }
            Action::Confirm | Action::ClearByHuman => {
                region.geometry_mut().confirm_by_human(Some(hash(3)))
            }
        },
        _ => match action {
            Action::Propose { value, confidence } => {
                let _ = region
                    .kind_mut()
                    .propose(proposal(kind(value, true), confidence, value));
            }
            Action::SetByHuman(value) => region.kind_mut().set_by_human(kind(value, true), None),
            Action::Reenable => {
                let _ = region.kind_mut().reenable_proposals();
            }
            Action::Confirm | Action::ClearByHuman => {
                region.kind_mut().confirm_by_human(Some(hash(4)))
            }
        },
    }
}

/// Decisiones humanas protegidas, campo a campo.
fn decisions(region: &TextRegion) -> [bool; FIELDS + 2] {
    [
        region.translation().is_human_decision(),
        region.source_text().is_human_decision(),
        region.background().is_human_decision(),
        region.register().is_human_decision(),
        region.sfx_anchor().is_human_decision(),
        region.panel_id().is_human_decision(),
        region.text_mask().is_human_decision(),
        region.bubble_mask().is_human_decision(),
        region.speaker().is_human_decision(),
        region.geometry().is_protected(),
        region.kind().is_protected(),
    ]
}

/// Propone un valor nuevo en cada campo y devuelve los resultados.
fn propose_everywhere(region: &mut TextRegion) -> Vec<ProposalOutcome> {
    let llm = |text: &str| Proposal::new(EditorialText::new(text), AutomaticProvenance::Llm);
    vec![
        region.translation_mut().propose(llm("propuesta")),
        region.source_text_mut().propose(llm("ocr")),
        region.background_mut().propose(Proposal::new(
            BackgroundTreatment::Label,
            AutomaticProvenance::Heuristic,
        )),
        region
            .register_mut()
            .propose(Proposal::new(Register::Ustedes, AutomaticProvenance::Llm)),
        region
            .geometry_mut()
            .propose(Proposal::new(geometry(200), AutomaticProvenance::Model)),
        region.kind_mut().propose(Proposal::new(
            RegionKind::NarrationBox,
            AutomaticProvenance::Heuristic,
        )),
        region.kind_mut().propose(Proposal::new(
            RegionKind::Ignore,
            AutomaticProvenance::Model,
        )),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        ..proptest_config("proptest-regressions/tests/properties.txt")
    })]

    #[test]
    fn persisted_field_states_and_human_decisions_survive_reopening(
        steps in prop::collection::vec((0..FIELDS + 2, action()), 1..40),
    ) {
        let mut fixture = fixture();
        let values = Values::new(&fixture);
        let mut region = fixture.content.pages[0].regions[0].clone();
        for (field, action) in steps {
            apply(&mut region, &values, field, action);
        }
        let base = fixture.project.revisions().unwrap().expect_all();
        let original = fixture.content.pages[0].regions[0].clone();
        let committed = fixture
            .project
            .commit(base, &common::command("region.edit"), |writer| writer.put_region(&region))
            .unwrap();
        // Solo se crea una revisión si la región cambió.
        prop_assert_eq!(committed.changed, region != original);
        let root = fixture.root.clone();
        drop(std::mem::replace(&mut fixture.project, Project::open(&root).unwrap().0));

        let (loaded, _) = fixture.project.load().unwrap();
        let mut reloaded = loaded.pages[0].regions[0].clone();
        prop_assert_eq!(&reloaded, &region);
        prop_assert_eq!(decisions(&reloaded), decisions(&region));
        if committed.changed {
            let history = fixture.project.history().unwrap();
            let record = history.last().unwrap();
            prop_assert_eq!(record.command.as_str(), "region.edit");
            prop_assert_eq!(record.changes.len(), 1);
            prop_assert_eq!(record.changes[0].before.as_ref(), Some(&EntitySnapshot::Region(Box::new(original))));
            prop_assert_eq!(record.changes[0].after.as_ref(), Some(&EntitySnapshot::Region(Box::new(region.clone()))));
        }

        let protected = decisions(&reloaded);
        let before = reloaded.clone();
        let in_memory = propose_everywhere(&mut region);
        let after_reopen = propose_everywhere(&mut reloaded);
        prop_assert_eq!(&in_memory, &after_reopen);
        prop_assert_eq!(&reloaded, &region);
        // Ninguna propuesta cambia una decisión humana ni produce `Ignore`.
        if protected[0] { prop_assert_eq!(reloaded.translation(), before.translation()); }
        if protected[1] { prop_assert_eq!(reloaded.source_text(), before.source_text()); }
        if protected[2] { prop_assert_eq!(reloaded.background(), before.background()); }
        if protected[3] { prop_assert_eq!(reloaded.register(), before.register()); }
        if protected[9] { prop_assert_eq!(reloaded.geometry(), before.geometry()); }
        if protected[10] { prop_assert_eq!(reloaded.kind(), before.kind()); }
        prop_assert!(
            *reloaded.kind().value() != RegionKind::Ignore || reloaded.kind().has_human_provenance()
        );
    }

    #[test]
    fn a_pipeline_commit_never_overwrites_an_interleaved_human_decision(
        steps in prop::collection::vec((0..FIELDS + 2, action()), 1..20),
    ) {
        let mut fixture = fixture();
        let values = Values::new(&fixture);
        // El pipeline lee la región antes de que el editor la cambie.
        let (read, read_revisions) = fixture.project.load().unwrap();
        let stale = read.pages[0].regions[1].clone();
        let region_id = stale.id();

        let mut edited = stale.clone();
        for (field, action) in steps {
            apply(&mut edited, &values, field, action);
        }
        let human = fixture
            .project
            .commit(
                read_revisions.expect_all(),
                &common::command("region.edit"),
                |writer| writer.put_region(&edited),
            )
            .unwrap();

        // La copia leída antes no puede confirmarse sin revisión de partida.
        let mut outdated = stale.clone();
        let _ = propose_everywhere(&mut outdated);
        let error = fixture
            .project
            .commit(
                Precondition::CheckedByCaller,
                &common::command("pipeline.translate"),
                |writer| writer.put_region(&outdated),
            )
            .unwrap_err();
        prop_assert_eq!(error, StoreError::UnguardedWrite);
        prop_assert_eq!(fixture.project.revision().unwrap(), human.version);

        // Las propuestas sobre el estado vigente respetan la edición humana.
        let mut expected = edited.clone();
        let expected_outcomes = propose_everywhere(&mut expected);
        let committed = fixture
            .project
            .commit(
                Precondition::CheckedByCaller,
                &common::command("pipeline.translate"),
                |writer| {
                    let mut outcomes = Vec::new();
                    writer.update_region(region_id, |region| {
                        outcomes = propose_everywhere(region);
                        Ok(())
                    })?;
                    Ok(outcomes)
                },
            )
            .unwrap();
        prop_assert_eq!(&committed.value, &expected_outcomes);
        let (loaded, revisions) = fixture.project.load().unwrap();
        let revision = revisions.commit();
        let stored = &loaded.pages[0].regions[1];
        prop_assert_eq!(stored, &expected);
        let protected = decisions(&edited);
        if protected[0] { prop_assert_eq!(stored.translation(), edited.translation()); }
        if protected[1] { prop_assert_eq!(stored.source_text(), edited.source_text()); }
        if protected[2] { prop_assert_eq!(stored.background(), edited.background()); }
        if protected[3] { prop_assert_eq!(stored.register(), edited.register()); }
        if protected[9] { prop_assert_eq!(stored.geometry(), edited.geometry()); }
        if protected[10] { prop_assert_eq!(stored.kind(), edited.kind()); }
        prop_assert_eq!(decisions(stored), protected);
        prop_assert_eq!(committed.changed, expected != edited);
        if committed.changed {
            prop_assert!(revision > human.version);
        } else {
            prop_assert_eq!(revision, human.version);
        }
    }
}
