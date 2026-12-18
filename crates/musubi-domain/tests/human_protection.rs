//! Protección de las ediciones humanas (S1.1, §4.4). Pruebas de propiedades:
//! ninguna secuencia de propuestas automáticas cambia un valor humano
//! protegido ni un `ClearedByHuman`, solo una acción explícita del editor
//! vuelve a habilitar las propuestas, y un valor humano reactivado sigue
//! visible hasta la siguiente propuesta.
//!
//! Para reproducir un fallo, ver `tests/common/mod.rs`.

mod common;

use std::fmt::Debug;

use common::{asset, chapter_fixture, full_mask, hash, proptest_config, rect};
use musubi_domain::{
    AssetRole, AutomaticProvenance, BackgroundTreatment, CharacterId, Confidence, CulturalNote,
    EditorialText, FieldEditor, FieldState, Fingerprint, Freshness, MaskRef, NoteAnchor,
    NoteBandPosition, NoteDestination, NoteDisposition, NoteId, OptionalField, PanelId, Point,
    Proposal, ProposalOutcome, Provenance, RawUlid, RegionGeometry, RegionKind, Register,
    RequiredFieldEditor, StateError, TextRegion, Tracked,
};
use proptest::prelude::*;
use proptest::test_runner::TestCaseError;

#[derive(Debug, Clone)]
enum Action {
    Propose(u8, AutomaticProvenance),
    SetByHuman(u8),
    ClearByHuman,
    Reenable,
    Confirm,
}

/// Modelo de referencia del estado de un campo opcional.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Model {
    Unset,
    Automatic(u8),
    Human(u8),
    /// Valor humano reactivado: visible y acepta propuestas.
    Released(u8),
    Cleared,
}

fn provenance() -> impl Strategy<Value = AutomaticProvenance> {
    prop_oneof![
        Just(AutomaticProvenance::Model),
        Just(AutomaticProvenance::Heuristic),
        Just(AutomaticProvenance::Llm),
    ]
}

fn action() -> impl Strategy<Value = Action> {
    prop_oneof![
        4 => (any::<u8>(), provenance()).prop_map(|(v, p)| Action::Propose(v, p)),
        1 => any::<u8>().prop_map(Action::SetByHuman),
        1 => Just(Action::ClearByHuman),
        1 => Just(Action::Reenable),
        1 => Just(Action::Confirm),
    ]
}

fn observe(field: &OptionalField<u8>) -> Model {
    match field.state() {
        FieldState::Unset => Model::Unset,
        FieldState::ClearedByHuman { .. } => Model::Cleared,
        FieldState::Set(tracked) if tracked.is_protected() => Model::Human(*tracked.value()),
        FieldState::Set(tracked) if tracked.is_released() => Model::Released(*tracked.value()),
        FieldState::Set(tracked) => Model::Automatic(*tracked.value()),
    }
}

const REGRESSIONS: &str = "proptest-regressions/tests/human_protection.txt";

proptest! {
    #![proptest_config(proptest_config(REGRESSIONS))]

    #[test]
    fn optional_fields_follow_the_protection_model(
        actions in prop::collection::vec(action(), 0..40)
    ) {
        let mut field = OptionalField::unset();
        let mut model = Model::Unset;
        for (step, action) in actions.into_iter().enumerate() {
            let inputs = Some(hash(step as u8));
            let before = field.clone();
            match action {
                Action::Propose(value, provenance) => {
                    let outcome = field.propose(
                        Proposal::new(value, provenance).with_input_hash(hash(200)),
                    );
                    match model {
                        Model::Human(_) => {
                            prop_assert_eq!(outcome, ProposalOutcome::RejectedHumanValue);
                            prop_assert_eq!(&field, &before);
                        }
                        Model::Cleared => {
                            prop_assert_eq!(outcome, ProposalOutcome::RejectedClearedByHuman);
                            prop_assert_eq!(&field, &before);
                        }
                        Model::Unset | Model::Automatic(_) | Model::Released(_) => {
                            prop_assert_eq!(outcome, ProposalOutcome::Applied);
                            let tracked = field.tracked().unwrap();
                            prop_assert_eq!(tracked.provenance(), Provenance::from(provenance));
                            model = Model::Automatic(value);
                        }
                    }
                }
                Action::SetByHuman(value) => {
                    field.set_by_human(value, inputs);
                    model = Model::Human(value);
                }
                Action::ClearByHuman => {
                    field.clear_by_human(inputs);
                    model = Model::Cleared;
                }
                Action::Reenable => {
                    let previous = field.reenable_proposals();
                    prop_assert_eq!(&previous, &before);
                    model = match model {
                        Model::Cleared => Model::Unset,
                        Model::Human(value) => Model::Released(value),
                        other => other,
                    };
                }
                Action::Confirm => {
                    let confirmed = field.confirm_by_human(inputs);
                    prop_assert_eq!(confirmed.is_ok(), model != Model::Unset);
                    model = match model {
                        Model::Automatic(value) | Model::Released(value) => Model::Human(value),
                        other => other,
                    };
                    if confirmed.is_ok() {
                        prop_assert_eq!(field.freshness(inputs), Freshness::Current);
                    }
                }
            }
            prop_assert_eq!(observe(&field), model);
            prop_assert_eq!(
                field.accepts_proposals(),
                matches!(model, Model::Unset | Model::Automatic(_) | Model::Released(_))
            );
        }
    }

    #[test]
    fn a_human_decision_survives_any_burst_of_proposals(
        cleared in any::<bool>(),
        human in any::<u8>(),
        proposals in prop::collection::vec((any::<u8>(), provenance(), 0.0_f32..=1.0), 1..30),
    ) {
        let mut field = OptionalField::unset();
        if cleared {
            field.clear_by_human(Some(hash(9)));
        } else {
            field.set_by_human(human, Some(hash(9)));
        }
        let decision = field.clone();
        for (value, provenance, confidence) in proposals {
            let outcome = field.propose(
                Proposal::new(value, provenance)
                    .with_confidence(Confidence::new(confidence).unwrap())
                    .with_input_hash(hash(1)),
            );
            prop_assert!(!outcome.is_applied());
        }
        prop_assert_eq!(field, decision);
    }
}

/// Estado inicial de cada campo en la prueba de entidades.
#[derive(Debug, Clone, Copy)]
enum Seed {
    Unset,
    Automatic,
    Human,
    Released,
    Cleared,
}

fn seed() -> impl Strategy<Value = Seed> {
    prop_oneof![
        Just(Seed::Unset),
        Just(Seed::Automatic),
        Just(Seed::Human),
        Just(Seed::Released),
        Just(Seed::Cleared),
    ]
}

const INPUTS: Fingerprint = Fingerprint::from_bytes([42; 32]);

fn seed_optional<T: Clone>(mut field: FieldEditor<'_, T>, seed: Seed, automatic: T, human: T) {
    match seed {
        Seed::Unset => {}
        Seed::Automatic => {
            let _ = field.propose(Proposal::new(automatic, AutomaticProvenance::Model));
        }
        Seed::Human => field.set_by_human(human, Some(INPUTS)),
        Seed::Released => {
            field.set_by_human(human, Some(INPUTS));
            let _ = field.reenable_proposals();
        }
        Seed::Cleared => field.clear_by_human(Some(INPUTS)),
    }
}

fn seed_required<T: Clone>(mut field: RequiredFieldEditor<'_, T>, human: Option<T>) {
    if let Some(value) = human {
        field.set_by_human(value, Some(INPUTS));
    }
}

fn check_optional<T: PartialEq + Debug>(
    name: &str,
    before: &OptionalField<T>,
    after: &OptionalField<T>,
    expected: &T,
) -> Result<(), TestCaseError> {
    if before.is_human_decision() {
        prop_assert_eq!(after, before, "{} cambió una decisión humana", name);
    } else {
        prop_assert_eq!(
            after.value(),
            Some(expected),
            "{} no recibió la propuesta",
            name
        );
        prop_assert_ne!(after.tracked().unwrap().provenance(), Provenance::Human);
    }
    Ok(())
}

fn check_required<T: PartialEq + Debug>(
    name: &str,
    before: &Tracked<T>,
    after: &Tracked<T>,
    expected: &T,
) -> Result<(), TestCaseError> {
    if before.is_protected() {
        prop_assert_eq!(after, before, "{} cambió una decisión humana", name);
    } else {
        prop_assert_eq!(after.value(), expected, "{} no recibió la propuesta", name);
    }
    Ok(())
}

fn text(value: impl Into<String>) -> EditorialText {
    EditorialText::new(value)
}

fn tracked<T>(human: bool, value: T) -> Tracked<T> {
    if human {
        Tracked::human(value, Some(INPUTS))
    } else {
        Tracked::from_proposal(auto(value))
    }
}

fn auto<T>(value: T) -> Proposal<T> {
    Proposal::new(value, AutomaticProvenance::Llm)
}

fn character(random: u128) -> CharacterId {
    CharacterId::from_raw(RawUlid::from_parts(1, random))
}

fn panel(random: u128) -> PanelId {
    PanelId::from_raw(RawUlid::from_parts(2, random))
}

proptest! {
    #![proptest_config(proptest_config(REGRESSIONS))]

    /// Aplica una ejecución automática completa a todos los campos de una
    /// región, una nota, una viñeta y una página, como haría el pipeline al
    /// confirmar sus unidades.
    #[test]
    fn automatic_runs_never_change_human_decisions(
        region_seeds in prop::array::uniform9(seed()),
        human_geometry in any::<bool>(),
        human_kind in any::<bool>(),
        note_human in prop::array::uniform4(any::<bool>()),
        note_destination in seed(),
        human_panel in any::<bool>(),
        band in seed(),
        reenable_geometry in any::<bool>(),
        reenable_kind in any::<bool>(),
        rounds in 1_u8..4,
    ) {
        let mut chapter = chapter_fixture();
        let page_id = chapter.pages[0].page.id();
        let region_id = chapter.pages[0].regions[0].id();
        let text_mask = full_mask(page_id, AssetRole::TextMask, 1);
        let bubble_mask = full_mask(page_id, AssetRole::BubbleMask, 2);
        let mask = |byte| MaskRef { asset: asset(page_id, AssetRole::TextMask, byte), ..text_mask };
        let bubble = |byte| MaskRef { asset: asset(page_id, AssetRole::BubbleMask, byte), ..bubble_mask };
        let point = |v| Point::new(v, v).unwrap();
        let geometry = |x| RegionGeometry::from_bbox(rect(x, 5.0, 50.0, 50.0));

        // Estado inicial de la región.
        let region = &mut chapter.pages[0].regions[0];
        let s = region_seeds;
        seed_optional(region.panel_id_mut(), s[0], panel(1), panel(2));
        seed_optional(region.background_mut(), s[1], BackgroundTreatment::Label, BackgroundTreatment::Ignore);
        seed_optional(region.text_mask_mut(), s[2], mask(3), mask(4));
        seed_optional(region.bubble_mask_mut(), s[3], bubble(3), bubble(4));
        seed_optional(region.source_text_mut(), s[4], text("auto"), text("先輩"));
        seed_optional(region.translation_mut(), s[5], text("auto"), text("¡Senpai!"));
        seed_optional(region.speaker_mut(), s[6], character(1), character(2));
        seed_optional(region.register_mut(), s[7], Register::Usted, Register::Tu);
        seed_optional(region.sfx_anchor_mut(), s[8], point(2.0), point(3.0));
        seed_required(region.geometry_mut(), human_geometry.then(|| geometry(10.0)));
        seed_required(region.kind_mut(), human_kind.then_some(RegionKind::Ignore));
        if reenable_geometry {
            let _ = region.geometry_mut().reenable_proposals();
        }
        if reenable_kind {
            let _ = region.kind_mut().reenable_proposals();
        }

        // Nota anclada a la región.
        let anchor = NoteAnchor::Background { region_id };
        // `Excluded` solo es válido como decisión del editor.
        let disposition = if note_human[3] { NoteDisposition::Excluded } else { NoteDisposition::Candidate };
        let mut note = CulturalNote::new(
            NoteId::from_raw(RawUlid::from_parts(3, 1)),
            chapter.chapter.id,
            region_id,
            tracked(note_human[0], text("término")),
            tracked(note_human[1], text("N. del T.: humano.")),
            tracked(note_human[2], anchor.clone()),
            tracked(note_human[3], disposition),
        )
        .unwrap();
        seed_optional(note.destination_override_mut(), note_destination, NoteDestination::Page, NoteDestination::ChapterEnd);

        // Viñeta y banda de notas de la página.
        let content = &mut chapter.pages[0];
        seed_required(content.panels[0].geometry_mut(), human_panel.then(|| geometry(1.0)));
        seed_optional(content.page.note_band_mut(), band, NoteBandPosition::Bottom, NoteBandPosition::Top);

        let region_before = chapter.pages[0].regions[0].clone();
        let panel_before = chapter.pages[0].panels[0].clone();
        let page_before = chapter.pages[0].page.clone();
        let note_before = note.clone();

        let last = rounds - 1;
        for round in 0..rounds {
            let r = f32::from(round);
            let region = &mut chapter.pages[0].regions[0];
            // `Ignore` nunca entra como propuesta, ni siquiera sobre un tipo automático.
            prop_assert_eq!(
                region.kind_mut().propose(auto(RegionKind::Ignore)),
                ProposalOutcome::RejectedEditorOnlyValue
            );
            let _ = region.geometry_mut().propose(auto(geometry(20.0 + r)));
            let _ = region.kind_mut().propose(auto(RegionKind::SfxFloating));
            let _ = region.panel_id_mut().propose(auto(panel(10 + u128::from(round))));
            let _ = region.background_mut().propose(auto(BackgroundTreatment::Note));
            let _ = region.text_mask_mut().propose(auto(mask(20 + round)));
            let _ = region.bubble_mask_mut().propose(auto(bubble(20 + round)));
            let _ = region.source_text_mut().propose(auto(text(format!("ocr-{round}"))));
            let _ = region.translation_mut().propose(auto(text(format!("auto-{round}"))));
            let _ = region.speaker_mut().propose(auto(character(10 + u128::from(round))));
            let _ = region.register_mut().propose(auto(Register::Ustedes));
            let _ = region.sfx_anchor_mut().propose(auto(point(r)));

            let _ = note.term_mut().propose(auto(text(format!("t-{round}"))));
            let _ = note.explanation_mut().propose(auto(text(format!("N. del T.: {round}"))));
            let _ = note.anchor_mut().propose(auto(NoteAnchor::Background { region_id }));
            prop_assert_eq!(
                note.disposition_mut().propose(auto(NoteDisposition::Excluded)),
                ProposalOutcome::RejectedEditorOnlyValue
            );
            let _ = note.disposition_mut().propose(auto(NoteDisposition::Included));
            let _ = note.destination_override_mut().propose(auto(NoteDestination::Page));

            let content = &mut chapter.pages[0];
            let _ = content.panels[0].geometry_mut().propose(auto(geometry(30.0 + r)));
            let _ = content.page.note_band_mut().propose(auto(NoteBandPosition::Bottom));
        }

        let region = &chapter.pages[0].regions[0];
        let l = u128::from(last);
        let b = &region_before;
        check_required("geometry", b.geometry(), region.geometry(), &geometry(20.0 + f32::from(last)))?;
        check_required("kind", b.kind(), region.kind(), &RegionKind::SfxFloating)?;
        check_optional("panel_id", b.panel_id(), region.panel_id(), &panel(10 + l))?;
        check_optional("background", b.background(), region.background(), &BackgroundTreatment::Note)?;
        check_optional("text_mask", b.text_mask(), region.text_mask(), &mask(20 + last))?;
        check_optional("bubble_mask", b.bubble_mask(), region.bubble_mask(), &bubble(20 + last))?;
        check_optional("source_text", b.source_text(), region.source_text(), &text(format!("ocr-{last}")))?;
        check_optional("translation", b.translation(), region.translation(), &text(format!("auto-{last}")))?;
        check_optional("speaker", b.speaker(), region.speaker(), &character(10 + l))?;
        check_optional("register", b.register(), region.register(), &Register::Ustedes)?;
        check_optional("sfx_anchor", b.sfx_anchor(), region.sfx_anchor(), &point(f32::from(last)))?;

        let n = &note_before;
        check_required("term", n.term(), note.term(), &text(format!("t-{last}")))?;
        check_required("explanation", n.explanation(), note.explanation(), &text(format!("N. del T.: {last}")))?;
        check_required("anchor", n.anchor(), note.anchor(), &anchor)?;
        check_required("disposition", n.disposition(), note.disposition(), &NoteDisposition::Included)?;
        check_optional("destination_override", n.destination_override(), note.destination_override(), &NoteDestination::Page)?;

        let content = &chapter.pages[0];
        check_required("panel.geometry", panel_before.geometry(), content.panels[0].geometry(), &geometry(30.0 + f32::from(last)))?;
        check_optional("page.note_band", page_before.note_band(), content.page.note_band(), &NoteBandPosition::Bottom)?;
        // Las operaciones automáticas preservan el estado protegido de cada entidad.
        prop_assert!(region_before.preserves_human_decisions(region));
        prop_assert!(note_before.preserves_human_decisions(&note));
        prop_assert!(panel_before.preserves_human_decisions(&content.panels[0]));
        prop_assert!(page_before.preserves_human_decisions(&content.page));
    }

    /// Las operaciones del pipeline (`propose`, `retract_proposal`) nunca
    /// alteran el estado protegido desde ningún estado previo.
    #[test]
    fn automatic_operations_preserve_the_protected_decision(
        setup in prop::collection::vec(action(), 0..30),
        value: u8,
        provenance in provenance(),
    ) {
        let mut field = OptionalField::unset();
        for action in setup {
            match action {
                Action::Propose(v, p) => {
                    let _ = field.propose(Proposal::new(v, p));
                }
                Action::SetByHuman(v) => field.set_by_human(v, Some(INPUTS)),
                Action::ClearByHuman => field.clear_by_human(Some(INPUTS)),
                Action::Reenable => {
                    let _ = field.reenable_proposals();
                }
                Action::Confirm => {
                    let _ = field.confirm_by_human(Some(INPUTS));
                }
            }
        }
        let before = field.clone();
        let _ = field.propose(Proposal::new(value, provenance));
        prop_assert!(before.preserves_human_decision(&field));
        let before = field.clone();
        let _ = field.retract_proposal();
        prop_assert!(before.preserves_human_decision(&field));
    }

    /// Las acciones editoriales solo preservan el estado protegido si no
    /// cambian nada; crear, despejar, confirmar o reactivar se detecta.
    #[test]
    fn human_actions_on_optional_fields_are_detected(
        setup in prop::collection::vec(action(), 0..30),
        value: u8,
        input: u8,
    ) {
        let mut field = OptionalField::unset();
        for action in setup {
            match action {
                Action::Propose(v, p) => {
                    let _ = field.propose(Proposal::new(v, p));
                }
                Action::SetByHuman(v) => field.set_by_human(v, Some(INPUTS)),
                Action::ClearByHuman => field.clear_by_human(Some(INPUTS)),
                Action::Reenable => {
                    let _ = field.reenable_proposals();
                }
                Action::Confirm => {
                    let _ = field.confirm_by_human(Some(INPUTS));
                }
            }
        }
        let before = field.clone();
        let mut set = before.clone();
        set.set_by_human(value, Some(hash(input)));
        prop_assert_eq!(before.preserves_human_decision(&set), before == set);
        let mut cleared = before.clone();
        cleared.clear_by_human(Some(hash(input)));
        prop_assert_eq!(
            before.preserves_human_decision(&cleared),
            before == cleared
        );
        let mut confirmed = before.clone();
        let _ = confirmed.confirm_by_human(Some(hash(input)));
        prop_assert_eq!(
            before.preserves_human_decision(&confirmed),
            before == confirmed
        );
        let mut reenabled = before.clone();
        let _ = reenabled.reenable_proposals();
        prop_assert_eq!(
            before.preserves_human_decision(&reenabled),
            before == reenabled
        );
    }

    /// Lo mismo en campos obligatorios: una propuesta siempre preserva y
    /// cualquier acción editorial que cambie algo se detecta.
    #[test]
    fn human_actions_on_required_fields_are_detected(
        human in any::<bool>(),
        released in any::<bool>(),
        before_value: u8,
        value: u8,
        provenance in provenance(),
    ) {
        let mut before = tracked(human, before_value);
        if human && released {
            let _ = before.reenable_proposals();
        }
        let mut proposed = before.clone();
        let _ = proposed.propose(Proposal::new(value, provenance));
        prop_assert!(before.preserves_human_decision(&proposed));

        let mut confirmed = before.clone();
        confirmed.confirm_by_human(Some(INPUTS));
        prop_assert_eq!(
            before.preserves_human_decision(&confirmed),
            before == confirmed
        );
        let mut set = before.clone();
        set.set_by_human(value, Some(INPUTS));
        prop_assert_eq!(before.preserves_human_decision(&set), before == set);
        let mut reenabled = before.clone();
        let _ = reenabled.reenable_proposals();
        prop_assert_eq!(
            before.preserves_human_decision(&reenabled),
            before == reenabled
        );
    }
}

type RegionEdit = (&'static str, fn(&mut TextRegion));

fn fresh_region() -> TextRegion {
    chapter_fixture().pages[0].regions[0].clone()
}

#[test]
fn has_human_field_detects_each_field() {
    assert!(!fresh_region().has_human_field());
    let set: Vec<RegionEdit> = vec![
        ("geometry", |r| {
            r.geometry_mut()
                .set_by_human(RegionGeometry::from_bbox(rect(0.0, 0.0, 5.0, 5.0)), None)
        }),
        ("kind", |r| {
            r.kind_mut().set_by_human(RegionKind::NarrationBox, None)
        }),
        ("panel_id", |r| {
            r.panel_id_mut().set_by_human(panel(1), None)
        }),
        ("background", |r| {
            r.background_mut()
                .set_by_human(BackgroundTreatment::Label, None)
        }),
        ("text_mask", |r| {
            let mask = full_mask(r.page_id(), AssetRole::TextMask, 1);
            r.text_mask_mut().set_by_human(mask, None)
        }),
        ("bubble_mask", |r| {
            let mask = full_mask(r.page_id(), AssetRole::BubbleMask, 1);
            r.bubble_mask_mut().set_by_human(mask, None)
        }),
        ("source_text", |r| {
            r.source_text_mut()
                .set_by_human(EditorialText::new("a"), None)
        }),
        ("translation", |r| {
            r.translation_mut()
                .set_by_human(EditorialText::new("b"), None)
        }),
        ("speaker", |r| {
            r.speaker_mut().set_by_human(character(1), None)
        }),
        ("register", |r| {
            r.register_mut().set_by_human(Register::Tu, None)
        }),
        ("sfx_anchor", |r| {
            r.sfx_anchor_mut()
                .set_by_human(Point::new(1.0, 1.0).unwrap(), None)
        }),
    ];
    for (name, edit) in set {
        let mut region = fresh_region();
        edit(&mut region);
        assert!(
            region.has_human_field(),
            "{name} no cuenta como decisión humana"
        );
    }

    let clear: Vec<RegionEdit> = vec![
        ("panel_id", |r| r.panel_id_mut().clear_by_human(None)),
        ("background", |r| r.background_mut().clear_by_human(None)),
        ("text_mask", |r| r.text_mask_mut().clear_by_human(None)),
        ("bubble_mask", |r| r.bubble_mask_mut().clear_by_human(None)),
        ("source_text", |r| r.source_text_mut().clear_by_human(None)),
        ("translation", |r| r.translation_mut().clear_by_human(None)),
        ("speaker", |r| r.speaker_mut().clear_by_human(None)),
        ("register", |r| r.register_mut().clear_by_human(None)),
        ("sfx_anchor", |r| r.sfx_anchor_mut().clear_by_human(None)),
    ];
    for (name, edit) in clear {
        let mut region = fresh_region();
        edit(&mut region);
        assert!(
            region.has_human_field(),
            "despejar {name} no cuenta como decisión humana"
        );
    }

    // Reactivar deja el valor visible y deja de contar como decisión.
    let mut region = fresh_region();
    region
        .translation_mut()
        .set_by_human(EditorialText::new("b"), None);
    let previous = region.translation_mut().reenable_proposals();
    assert!(previous.is_human_decision());
    assert!(!region.has_human_field());
    assert_eq!(
        region.translation().value().map(EditorialText::as_str),
        Some("b")
    );

    // Lo mismo en campos obligatorios, en un descarte y en varios a la vez.
    let reenable: Vec<RegionEdit> = vec![
        ("geometry", |r| {
            r.geometry_mut()
                .set_by_human(RegionGeometry::from_bbox(rect(0.0, 0.0, 5.0, 5.0)), None);
            let _ = r.geometry_mut().reenable_proposals();
        }),
        ("kind", |r| {
            r.kind_mut().set_by_human(RegionKind::Ignore, None);
            let _ = r.kind_mut().reenable_proposals();
        }),
        ("speaker", |r| {
            r.speaker_mut().clear_by_human(None);
            let _ = r.speaker_mut().reenable_proposals();
        }),
        ("text_mask", |r| {
            let mask = full_mask(r.page_id(), AssetRole::TextMask, 1);
            r.text_mask_mut().set_by_human(mask, None);
            let _ = r.text_mask_mut().reenable_proposals();
        }),
    ];
    let mut all = fresh_region();
    for (name, edit) in reenable {
        let mut region = fresh_region();
        edit(&mut region);
        assert!(
            !region.has_human_field(),
            "{name} reactivado sigue contando como decisión humana"
        );
        edit(&mut all);
    }
    assert!(!all.has_human_field());
    assert_eq!(*all.kind().value(), RegionKind::Ignore);
    assert!(all.speaker().is_unset());
}

type NoteEdit = (&'static str, fn(&mut CulturalNote));

fn fresh_note() -> CulturalNote {
    let chapter = chapter_fixture();
    let region_id = chapter.pages[0].regions[0].id();
    CulturalNote::new(
        NoteId::from_raw(RawUlid::from_parts(3, 1)),
        chapter.chapter.id,
        region_id,
        tracked(false, text("senpai")),
        tracked(false, text("N. del T.: Compañero.")),
        tracked(false, NoteAnchor::Background { region_id }),
        tracked(false, NoteDisposition::Candidate),
    )
    .unwrap()
}

#[test]
fn note_has_human_field_detects_each_field() {
    assert!(!fresh_note().has_human_field());
    let edits: Vec<NoteEdit> = vec![
        ("term", |n| n.term_mut().set_by_human(text("sempai"), None)),
        ("explanation", |n| {
            n.explanation_mut()
                .set_by_human(text("N. del T.: Superior."), None)
        }),
        ("anchor", |n| {
            let region_id = n.origin_region_id();
            n.anchor_mut()
                .set_by_human(NoteAnchor::Background { region_id }, None)
        }),
        ("disposition", |n| {
            n.disposition_mut()
                .set_by_human(NoteDisposition::Included, None)
        }),
        ("destination_override (valor)", |n| {
            n.destination_override_mut()
                .set_by_human(NoteDestination::ChapterEnd, None)
        }),
        ("destination_override (descarte)", |n| {
            n.destination_override_mut().clear_by_human(None)
        }),
    ];
    for (name, edit) in edits {
        let mut note = fresh_note();
        edit(&mut note);
        assert!(
            note.has_human_field(),
            "{name} no cuenta como decisión humana"
        );
    }

    let reenabled: Vec<NoteEdit> = vec![
        ("term", |n| {
            n.term_mut().set_by_human(text("sempai"), None);
            let _ = n.term_mut().reenable_proposals();
        }),
        ("explanation", |n| {
            n.explanation_mut()
                .set_by_human(text("N. del T.: Superior."), None);
            let _ = n.explanation_mut().reenable_proposals();
        }),
        ("anchor", |n| {
            let region_id = n.origin_region_id();
            n.anchor_mut()
                .set_by_human(NoteAnchor::Background { region_id }, None);
            let _ = n.anchor_mut().reenable_proposals();
        }),
        ("disposition", |n| {
            n.disposition_mut()
                .set_by_human(NoteDisposition::Excluded, None);
            let _ = n.disposition_mut().reenable_proposals();
        }),
        ("destination_override (valor)", |n| {
            n.destination_override_mut()
                .set_by_human(NoteDestination::Page, None);
            let _ = n.destination_override_mut().reenable_proposals();
        }),
        ("destination_override (descarte)", |n| {
            n.destination_override_mut().clear_by_human(None);
            let _ = n.destination_override_mut().reenable_proposals();
        }),
    ];
    let mut all = fresh_note();
    for (name, edit) in reenabled {
        let mut note = fresh_note();
        edit(&mut note);
        assert!(
            !note.has_human_field(),
            "{name} reactivado sigue contando como decisión humana"
        );
        edit(&mut all);
    }
    assert!(!all.has_human_field());
}

#[test]
fn only_the_editor_can_exclude_a_note() {
    let mut note = fresh_note();
    assert_eq!(
        note.disposition_mut()
            .propose(auto(NoteDisposition::Excluded)),
        ProposalOutcome::RejectedEditorOnlyValue
    );
    assert_eq!(*note.disposition().value(), NoteDisposition::Candidate);

    // Ni al crearla ni al reconstruirla desde el almacén.
    let mut parts = note.clone().into_parts();
    parts.disposition = tracked(false, NoteDisposition::Excluded);
    assert_eq!(
        CulturalNote::from_persisted(parts.clone()).unwrap_err(),
        StateError::EditorOnlyValue
    );
    assert!(
        CulturalNote::new(
            parts.id,
            parts.chapter_id,
            parts.origin_region_id,
            parts.term.clone(),
            parts.explanation.clone(),
            parts.anchor.clone(),
            parts.disposition.clone(),
        )
        .is_err()
    );

    note.disposition_mut()
        .set_by_human(NoteDisposition::Excluded, Some(hash(1)));
    assert!(note.disposition().is_protected());
    assert!(
        !note
            .disposition_mut()
            .propose(auto(NoteDisposition::Included))
            .is_applied()
    );
    assert!(CulturalNote::from_persisted(note.into_parts()).is_ok());
}

#[test]
fn only_the_editor_can_mark_a_region_as_ignore() {
    let mut region = fresh_region();
    assert_eq!(
        region.kind_mut().propose(auto(RegionKind::Ignore)),
        ProposalOutcome::RejectedEditorOnlyValue
    );
    assert_eq!(*region.kind().value(), RegionKind::DialogueBubble);

    let automatic_ignore = Tracked::from_proposal(auto(RegionKind::Ignore));
    let geometry = region.geometry().clone();
    assert!(TextRegion::new(region.id(), region.page_id(), geometry, automatic_ignore, 0).is_err());

    region
        .kind_mut()
        .set_by_human(RegionKind::Ignore, Some(hash(1)));
    assert!(region.kind().is_protected());
    assert!(
        !region
            .kind_mut()
            .propose(auto(RegionKind::DialogueBubble))
            .is_applied()
    );
}

#[test]
fn unset_proposed_and_cleared_are_distinct_states() {
    let unset: OptionalField<String> = OptionalField::unset();
    let mut proposed = OptionalField::unset();
    let _ = proposed.propose(Proposal::new("hola".to_owned(), AutomaticProvenance::Llm));
    let mut cleared: OptionalField<String> = OptionalField::unset();
    cleared.clear_by_human(None);

    assert_ne!(unset, proposed);
    assert_ne!(unset, cleared);
    assert_ne!(proposed, cleared);
    assert_eq!(unset.state(), FieldState::Unset);
    assert_eq!(
        cleared.state(),
        FieldState::ClearedByHuman { input_hash: None }
    );
    assert!(unset.value().is_none() && cleared.value().is_none());
    assert!(unset.accepts_proposals());
    assert!(proposed.accepts_proposals());
    assert!(!cleared.accepts_proposals());
    assert!(cleared.is_human_decision());
}

#[test]
fn pure_proposal_distinguishes_human_states_and_review() {
    let mut field = OptionalField::unset();
    assert!(field.is_pure_proposal());
    let _ = field.propose(Proposal::new(1_u8, AutomaticProvenance::Model));
    assert!(field.is_pure_proposal());
    field.set_by_human(2, None);
    assert!(!field.is_pure_proposal());
    let _ = field.reenable_proposals();
    assert!(!field.is_pure_proposal());
    field.clear_by_human(None);
    assert!(!field.is_pure_proposal());

    let automatic = Tracked::from_proposal(auto(1_u8));
    assert!(automatic.is_pure_proposal());
    let mut human = Tracked::human(2_u8, None);
    assert!(!human.is_pure_proposal());
    let _ = human.reenable_proposals();
    assert!(!human.is_pure_proposal());

    assert!(fresh_region().is_pure_proposal());
    let mut approved = fresh_region();
    approved.approve(hash(1), hash(1)).unwrap();
    assert!(!approved.is_pure_proposal());
    let mut cleared = fresh_region();
    cleared.background_mut().clear_by_human(None);
    assert!(!cleared.is_pure_proposal());
    let mut released = fresh_region();
    released.register_mut().set_by_human(Register::Tu, None);
    let _ = released.register_mut().reenable_proposals();
    assert!(!released.is_pure_proposal());

    assert!(fresh_note().is_pure_proposal());
    let mut excluded = fresh_note();
    excluded
        .disposition_mut()
        .set_by_human(NoteDisposition::Excluded, None);
    assert!(!excluded.is_pure_proposal());
}
