//! Comandos del editor, campos obsoletos, aprobación e historial (S1.5,
//! §4.3, §4.4 y §5.1).
//!
//! Cada caso parte de un capítulo con todas las etapas vigentes, edita por la
//! API del orquestador y reabre el proyecto después de cada comando. Las
//! escenas son las del doble de `support::scene`.

mod support;

use EditorialField::*;
use musubi_domain::stages::translation::{Gender, GlossaryEntry, KnownCharacter};
use musubi_domain::{CharacterId, Issue, OptionalField, Register as Voice, ReviewError};
use musubi_pipeline::{
    ConflictResolution, EditOutcome, EditedMask, EditorialCommand, EffectiveReview, FieldEdit,
    NoteEdit, OptionalFieldEdit, PageEdit, RegionEdit, ReviewAction, ReviewBlock, ReviewTarget,
    SceneFingerprints, SceneOutput, SceneReader, StaleField, stale_fields,
};
use support::chain::*;
use support::scene::*;
use support::*;

const P1: usize = 0;
const P2: usize = 1;

fn stale(region: RegionId, field: EditorialField, human: bool) -> StaleField {
    StaleField {
        element: ElementRef::Region(region),
        field,
        human,
    }
}

/// Decisión del editor, valor visible y huella de un campo.
#[derive(Debug, Clone, PartialEq)]
struct Field {
    human: bool,
    value: Option<String>,
    inputs: Option<Fingerprint>,
}

fn optional<T>(field: &OptionalField<T>, show: impl Fn(&T) -> String) -> Field {
    use musubi_domain::FieldState;
    Field {
        human: field.is_human_decision(),
        value: field.value().map(show),
        inputs: match field.state() {
            FieldState::Unset => None,
            FieldState::Set(tracked) => tracked.input_hash(),
            FieldState::ClearedByHuman { input_hash } => input_hash,
        },
    }
}

fn required<T>(field: &Tracked<T>, show: impl Fn(&T) -> String) -> Field {
    Field {
        human: field.is_protected(),
        value: Some(show(field.value())),
        inputs: field.input_hash(),
    }
}

fn debug<T: std::fmt::Debug>(value: &T) -> String {
    format!("{value:?}")
}

fn plain(value: &EditorialText) -> String {
    value.as_str().to_owned()
}

fn region_field(region: &TextRegion, field: EditorialField) -> Field {
    match field {
        Geometry => required(region.geometry(), debug),
        Kind => required(region.kind(), debug),
        Background => optional(region.background(), debug),
        EditorialField::Panel => optional(region.panel_id(), debug),
        TextMask => optional(region.text_mask(), debug),
        BubbleMask => optional(region.bubble_mask(), debug),
        SourceText => optional(region.source_text(), plain),
        Translation => optional(region.translation(), plain),
        Speaker => optional(region.speaker(), debug),
        EditorialField::Register => optional(region.register(), debug),
        SfxAnchor => optional(region.sfx_anchor(), debug),
        other => panic!("no es un campo de región: {other:?}"),
    }
}

fn note_field(note: &CulturalNote, field: EditorialField) -> Field {
    match field {
        Term => required(note.term(), plain),
        Explanation => required(note.explanation(), plain),
        Anchor => required(note.anchor(), debug),
        Disposition => required(note.disposition(), debug),
        Destination => optional(note.destination_override(), debug),
        other => panic!("no es un campo de nota: {other:?}"),
    }
}

/// Unidades guardadas que no están vigentes.
fn pending_units(desk: &Desk) -> BTreeMap<UnitKey, UnitStatus> {
    desk.chain
        .project
        .unit_states()
        .unwrap()
        .into_iter()
        .filter(|unit| unit.state.status != UnitStatus::Current)
        .map(|unit| {
            (
                unit_key(unit.state.stage, unit.state.scope),
                unit.state.status,
            )
        })
        .collect()
}

fn character() -> CharacterId {
    CharacterId::generate(&mut SequentialIdGenerator::new(1_764_547_300_000))
}

fn box_at(x: f32, y: f32, width: f32, height: f32) -> RegionGeometry {
    RegionGeometry::from_bbox(rect(x, y, width, height))
}

/// Máscara pintada por el editor.
fn painted(desk: &Desk, page: usize, content: &str) -> EditedMask {
    EditedMask {
        asset: desk
            .chain
            .project
            .assets()
            .publish(desk.chain.pages[page], content.as_bytes())
            .unwrap(),
        extent: MaskExtent::FullPage,
    }
}

fn batch(desk: &Desk, page: usize) -> UnitKey {
    unit_key(
        StageKind::Translate,
        UnitScope::Batch(vec![desk.chain.pages[page]]),
    )
}

// ---------------------------------------------------------------------------
// Criterio de cierre del plan

#[test]
fn commands_survive_reopening_and_a_correction_keeps_the_previous_value() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    desk.edit_region(bubble, set_translation("mi traducción"));
    let before = desk.revisions();

    // Corregir el texto fuente conserva la traducción del editor y la marca.
    desk.edit_region(bubble, set_source("otra fuente"));
    let region = desk.region(bubble);
    assert_eq!(
        plain(region.translation().value().unwrap()),
        "mi traducción"
    );
    assert!(region.translation().is_human_decision());
    assert!(region.issues().contains(&Issue::StaleHumanField));
    // También la explicación automática de su nota.
    let note = desk.chain.note(P1);
    let mut expected = BTreeSet::from(stale_note(note));
    expected.insert(stale(bubble, Translation, true));
    assert_eq!(desk.stale(), expected);

    // Un comando basado en la lectura anterior no se aplica.
    let corrected = desk.content();
    let late = EditorialCommand::EditRegion {
        region: bubble,
        edit: set_translation("tarde"),
    };
    let error = desk.try_edit(&late, &before).unwrap_err();
    let page = RevisionScope::Page(desk.chain.pages[P1]);
    assert!(
        matches!(
            error,
            PipelineError::Store(StoreError::ScopeConflict { scope, expected, current })
                if scope == page && expected != 0 && current > expected
        ),
        "{error:?}"
    );
    desk.reopen();
    assert_eq!(desk.content(), corrected);
    assert_eq!(desk.undoable(), 2);

    // El historial también se recupera tras reabrir.
    desk.undo();
    let region = desk.region(bubble);
    assert!(!region.issues().contains(&Issue::StaleHumanField));
    assert_eq!(
        plain(region.translation().value().unwrap()),
        "mi traducción"
    );
    desk.redo();
    assert_eq!(desk.content(), corrected);
}

// ---------------------------------------------------------------------------
// B1. Alcances

#[test]
fn a_command_needs_the_current_revision_of_every_page_it_touches() {
    let mut desk = Desk::new();
    let [p1, p2] = desk.chain.pages;
    let note = desk.chain.note(P1);
    let other = desk.region(desk.chain.bubble(P2));
    // La nota pasa a la página 2: hacen falta las dos.
    let command = EditorialCommand::EditNote {
        note,
        edit: NoteEdit::Anchor(FieldEdit::Set(anchor(&other).unwrap())),
    };
    for (known, missing) in [(p1, p2), (p2, p1)] {
        let (_, seen) = desk.chain.project.page(known).unwrap();
        let error = desk.try_edit(&command, &seen).unwrap_err();
        assert!(
            matches!(
                error,
                PipelineError::Store(StoreError::ScopeConflict { scope, expected: 0, .. })
                    if scope == RevisionScope::Page(missing)
            ),
            "{error:?}"
        );
    }
    desk.edit(command);

    // Ahora archivar su región de origen toca también la página del ancla.
    let archive = EditorialCommand::ArchiveRegion(desk.chain.bubble(P1));
    let (_, seen) = desk.chain.project.page(p1).unwrap();
    assert!(desk.try_edit(&archive, &seen).is_err());
    let outcome = desk.edit(archive);
    assert!(outcome.archived.contains(&ElementRef::Note(note)));

    // Una edición en otra página no estorba.
    let seen = desk.revisions();
    desk.edit_region(desk.chain.bubble(P2), set_translation("otra página"));
    let command = EditorialCommand::EditRegion {
        region: desk.chain.label(P1),
        edit: set_translation("esta página"),
    };
    desk.try_edit(&command, &seen).unwrap();
}

/// La huella de un texto o de una traducción lee los idiomas, y la revisión
/// de un elemento también la guía: el editor debe haber visto el capítulo.
#[test]
fn a_command_that_reads_the_settings_needs_the_revision_of_the_chapter() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let note = desk.chain.note(P1);
    let edit = |edit| EditorialCommand::EditRegion {
        region: bubble,
        edit,
    };
    let approve = |desk: &Desk, target| {
        let revision = desk.state(target).revision.unwrap();
        review(target, ReviewAction::Approve, revision)
    };
    let commands = [
        edit(set_source("a mano")),
        edit(set_translation("a mano")),
        approve(&desk, ReviewTarget::Region(bubble)),
        approve(&desk, ReviewTarget::Note(note)),
    ];
    let needs_chapter = |desk: &mut Desk, seen: &Revisions| {
        for command in &commands {
            let error = desk.try_edit(command, seen).unwrap_err();
            assert!(
                matches!(
                    error,
                    PipelineError::Store(StoreError::ScopeConflict {
                        scope: RevisionScope::Chapter,
                        ..
                    })
                ),
                "{command:?}: {error:?}"
            );
        }
    };
    // Sin haber leído el capítulo, y con una lectura anterior a un ajuste.
    let (_, page) = desk.chain.project.page(desk.chain.pages[P1]).unwrap();
    needs_chapter(&mut desk, &page);
    let before = desk.revisions();
    desk.edit_chapter(|chapter| chapter.source_language = SourceLanguage::Korean);
    needs_chapter(&mut desk, &before);
    // Los demás comandos solo dependen de la página.
    let speaker = edit(RegionEdit::Speaker(OptionalFieldEdit::Clear));
    desk.try_edit(&speaker, &page).unwrap();
}

#[test]
fn undo_needs_the_scopes_of_the_edit_and_the_next_target() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let first = desk.edit_region(bubble, set_translation("una"));
    desk.edit_region(bubble, set_translation("dos"));
    let orchestrator = desk.orchestrator();
    let (history, seen) = orchestrator.history(&desk.chain.project, 10).unwrap();
    assert_eq!(history.undo.len(), 2);
    let target = history.next_undo().unwrap().revision;

    // Si no es la siguiente, eso es lo que se indica, aunque además falten
    // revisiones.
    let (_, other) = desk.chain.project.page(desk.chain.pages[P2]).unwrap();
    for seen in [&seen, &other] {
        let error = orchestrator
            .undo(&mut desk.chain.project, first.revision, seen)
            .unwrap_err();
        assert!(
            matches!(
                error,
                PipelineError::Store(StoreError::HistoryConflict { next, .. })
                    if next == Some(target.get())
            ),
            "{error:?}"
        );
    }
    let error = orchestrator
        .undo(&mut desk.chain.project, target, &other)
        .unwrap_err();
    assert!(
        matches!(
            error,
            PipelineError::Store(StoreError::ScopeConflict { expected: 0, .. })
        ),
        "{error:?}"
    );
    assert_eq!(desk.undoable(), 2);
    orchestrator
        .undo(&mut desk.chain.project, target, &seen)
        .unwrap();
    let region = desk.region(bubble);
    assert_eq!(plain(region.translation().value().unwrap()), "una");
}

// ---------------------------------------------------------------------------
// B2 y B8. Cada campo con sus acciones

/// Caso de un campo: cómo se fija, se despeja, se confirma y se reactiva, y
/// qué unidad vuelve a proponerlo según las etapas de §5.
struct Case<E> {
    field: EditorialField,
    set: E,
    clear: Option<E>,
    confirm: E,
    reactivate: E,
    producer: Option<UnitKey>,
}

/// Fija, repite, despeja, reactiva y confirma un campo, y lo deshace todo.
fn check_field<E: Clone + std::fmt::Debug>(
    case: Case<E>,
    element: ElementRef,
    edit: impl Fn(E) -> EditorialCommand,
    read: impl Fn(&Desk) -> Field,
    desk: &mut Desk,
) {
    let field = case.field;
    let start = desk.content();
    let expected_inputs = |desk: &Desk| {
        let series = desk.chain.project.applied_series().unwrap();
        decision_inputs(&desk.content(), &series, element, field)
    };
    let is_stale = |desk: &Desk| {
        desk.stale()
            .iter()
            .any(|stale| stale.element == element && stale.field == field)
    };

    let original = read(desk);
    assert!(!original.human, "{field:?}");
    desk.edit(edit(case.set.clone()));
    let fixed = read(desk);
    assert!(fixed.human, "{field:?}");
    assert!(fixed.value.is_some(), "{field:?}");
    assert_ne!(fixed.value, original.value, "{field:?}");
    assert_eq!(fixed.inputs, expected_inputs(desk), "{field:?}");
    assert!(!is_stale(desk), "{field:?}");

    // Repetirlo no cambia nada ni entra en la pila.
    let depth = desk.undoable();
    assert!(!desk.edit(edit(case.set)).changed, "{field:?}");
    assert!(!desk.edit(edit(case.confirm.clone())).changed, "{field:?}");
    assert_eq!(desk.undoable(), depth, "{field:?}");
    let mut edits = 1;

    if let Some(clear) = case.clear {
        desk.edit(edit(clear));
        let cleared = read(desk);
        assert!(cleared.human && cleared.value.is_none(), "{field:?}");
        assert_eq!(cleared.inputs, expected_inputs(desk), "{field:?}");
        // Vuelve el valor fijado.
        desk.undo();
        assert_eq!(read(desk), fixed, "{field:?}");
    }

    // Reactivar conserva el valor visible y solo deja por repetir la unidad
    // que lo produce: una local, pendiente; una remota, obsoleta (§5.1).
    assert!(pending_units(desk).is_empty(), "{field:?}");
    desk.edit(edit(case.reactivate.clone()));
    edits += 1;
    let open = read(desk);
    assert!(!open.human, "{field:?}");
    assert_eq!(open.value, fixed.value, "{field:?}");
    let expected: BTreeMap<UnitKey, UnitStatus> = case
        .producer
        .into_iter()
        .map(|key| {
            let status = if key.stage.is_remote() {
                UnitStatus::Stale
            } else {
                UnitStatus::Pending
            };
            (key, status)
        })
        .collect();
    assert_eq!(pending_units(desk), expected, "{field:?}");
    assert!(!desk.edit(edit(case.reactivate)).changed, "{field:?}");

    // Confirmar vuelve a proteger el valor visible.
    desk.edit(edit(case.confirm));
    edits += 1;
    assert_eq!(read(desk), fixed, "{field:?}");

    // Ningún comando ejecutó nada.
    assert_eq!(desk.chain.log.take(), [], "{field:?}");
    for _ in 0..edits {
        desk.undo();
    }
    assert_eq!(desk.content(), start, "{field:?}");
}

macro_rules! case {
    ($field:expr, $edit:path, $value:expr, $producer:expr) => {
        Case {
            field: $field,
            set: $edit(FieldEdit::Set($value)),
            clear: None,
            confirm: $edit(FieldEdit::Confirm),
            reactivate: $edit(FieldEdit::Reactivate),
            producer: $producer,
        }
    };
    (optional $field:expr, $edit:path, $value:expr, $producer:expr) => {
        Case {
            field: $field,
            set: $edit(OptionalFieldEdit::Set($value)),
            clear: Some($edit(OptionalFieldEdit::Clear)),
            confirm: $edit(OptionalFieldEdit::Confirm),
            reactivate: $edit(OptionalFieldEdit::Reactivate),
            producer: $producer,
        }
    };
}

#[test]
fn every_region_field_is_set_cleared_reactivated_and_confirmed() {
    use RegionEdit as E;
    let cases = 11;
    for index in 0..cases {
        // Con dos viñetas la región puede cambiar de una a otra.
        let mut desk = Desk::with_config(|config| {
            config.set_stage_setting(StageKind::PanelsOrder, "viñetas", "2");
        });
        let id = desk.chain.label(P1);
        let page = desk.chain.pages[P1];
        let on_region = |stage| Some(unit_key(stage, UnitScope::Region(id)));
        let on_page = |stage| Some(unit_key(stage, UnitScope::Page(page)));
        let translate = Some(batch(&desk, P1));
        let current_panel = *desk.region(id).panel_id().value().unwrap();
        let panel = desk
            .chain
            .page(P1)
            .panels
            .iter()
            .map(|panel| panel.id())
            .find(|panel| *panel != current_panel)
            .unwrap();
        let mask = painted(&desk, P1, "máscara del editor");
        let case = match index {
            0 => case!(
                Geometry,
                E::Geometry,
                box_at(610.0, 1010.0, 110.0, 190.0),
                on_page(StageKind::Detect)
            ),
            1 => case!(
                Kind,
                E::Kind,
                RegionKind::NarrationBox,
                on_region(StageKind::Classify)
            ),
            2 => {
                case!(optional Background, E::Background, BackgroundTreatment::Note, on_region(StageKind::Classify))
            }
            3 => {
                case!(optional EditorialField::Panel, E::Panel, panel, on_page(StageKind::PanelsOrder))
            }
            4 => case!(optional TextMask, E::TextMask, mask, on_region(StageKind::Detect)),
            5 => case!(optional BubbleMask, E::BubbleMask, mask, on_region(StageKind::BubbleSeg)),
            6 => {
                case!(optional SourceText, E::SourceText, text("leído"), on_region(StageKind::Ocr))
            }
            7 => case!(optional Translation, E::Translation, text("traducido"), translate),
            8 => case!(optional Speaker, E::Speaker, character(), translate),
            9 => {
                case!(optional EditorialField::Register, E::Register, Voice::Usted, translate)
            }
            _ => {
                let point = Point::new(500.0, 900.0).unwrap();
                case!(optional SfxAnchor, E::SfxAnchor, point, on_page(StageKind::SfxAnchor))
            }
        };
        let field = case.field;
        check_field(
            case,
            ElementRef::Region(id),
            |edit| EditorialCommand::EditRegion { region: id, edit },
            |desk| region_field(&desk.region(id), field),
            &mut desk,
        );
    }
}

#[test]
fn every_note_field_is_set_cleared_reactivated_and_confirmed() {
    use NoteEdit as E;
    for index in 0..5 {
        let mut desk = Desk::new();
        let id = desk.chain.note(P1);
        let translate = Some(batch(&desk, P1));
        let resolve = Some(unit_key(
            StageKind::ResolveNotes,
            UnitScope::Chapter(desk.chain.chapter),
        ));
        let case = match index {
            0 => case!(Term, E::Term, text("término"), translate),
            1 => case!(Explanation, E::Explanation, text("otra"), translate),
            2 => {
                let region = desk.region(desk.chain.bubble(P1));
                let Some(NoteAnchor::Text {
                    region_id,
                    text_hash,
                    ..
                }) = anchor(&region)
                else {
                    panic!("el globo tiene el término");
                };
                let anchor = NoteAnchor::Text {
                    region_id,
                    text_hash,
                    byte_range: 0..3,
                };
                case!(Anchor, E::Anchor, anchor, resolve)
            }
            3 => case!(
                Disposition,
                E::Disposition,
                NoteDisposition::Excluded,
                resolve
            ),
            _ => {
                case!(optional Destination, E::Destination, NoteDestination::ChapterEnd, None)
            }
        };
        let field = case.field;
        check_field(
            case,
            ElementRef::Note(id),
            |edit| EditorialCommand::EditNote { note: id, edit },
            |desk| note_field(&desk.note(id), field),
            &mut desk,
        );
    }
}

#[test]
fn panel_geometry_and_note_band_have_the_same_actions() {
    let mut desk = Desk::new();
    let page = desk.chain.pages[P1];
    let panel = desk.chain.page(P1).panels[0].id();
    let order = Some(unit_key(StageKind::PanelsOrder, UnitScope::Page(page)));
    check_field(
        Case {
            field: Geometry,
            set: FieldEdit::Set(box_at(10.0, 10.0, 900.0, 1400.0)),
            clear: None,
            confirm: FieldEdit::Confirm,
            reactivate: FieldEdit::Reactivate,
            producer: order,
        },
        ElementRef::Panel(panel),
        |geometry| EditorialCommand::EditPanel { panel, geometry },
        |desk| required(desk.chain.page(P1).panels[0].geometry(), debug),
        &mut desk,
    );
    let mut desk = Desk::new();
    let page = desk.chain.pages[P1];
    check_field(
        case!(optional NoteBand, PageEdit::NoteBand, NoteBandPosition::Top, None),
        ElementRef::Page(page),
        |edit| EditorialCommand::EditPage { page, edit },
        |desk| optional(desk.chain.page(P1).page.note_band(), debug),
        &mut desk,
    );
}

#[test]
fn a_manual_sequence_renumbers_and_is_undone() {
    let mut desk = Desk::new();
    let page = desk.chain.pages[P1];
    let (bubble, label) = (desk.chain.bubble(P1), desk.chain.label(P1));
    let order = |desk: &Desk| -> Vec<RegionId> {
        sorted(&desk.chain.page(P1))
            .iter()
            .map(|region| region.id())
            .collect()
    };
    assert_eq!(order(&desk), [bubble, label]);
    let start = desk.content();
    desk.edit(EditorialCommand::EditPage {
        page,
        edit: PageEdit::RegionSequence(vec![label, bubble]),
    });
    assert_eq!(order(&desk), [label, bubble]);
    desk.undo();
    assert_eq!(desk.content(), start);

    // Mover el globo bajo la otra región también renumera.
    desk.edit_region(
        bubble,
        RegionEdit::Geometry(FieldEdit::Set(box_at(100.0, 1300.0, 200.0, 150.0))),
    );
    assert_eq!(order(&desk), [label, bubble]);
}

#[test]
fn panels_are_ordered_by_hand() {
    let mut desk = Desk::with_config(|config| {
        config.set_stage_setting(StageKind::PanelsOrder, "viñetas", "2");
    });
    let page = desk.chain.pages[P1];
    let order = |desk: &Desk| -> Vec<PanelId> {
        let mut panels = desk.chain.page(P1).panels;
        panels.sort_by_key(|panel| panel.reading_order());
        panels.iter().map(|panel| panel.id()).collect()
    };
    let mut reversed = order(&desk);
    reversed.reverse();
    let start = desk.content();
    desk.edit(EditorialCommand::EditPage {
        page,
        edit: PageEdit::PanelSequence(reversed.clone()),
    });
    assert_eq!(order(&desk), reversed);
    let ordered = desk.content();

    // Archivar una la quita de la secuencia, y deshacer la devuelve a su
    // sitio.
    desk.edit(EditorialCommand::ArchivePanel(reversed[0]));
    assert_eq!(order(&desk), reversed[1..]);
    assert_eq!(desk.chain.page(P1).page.panel_sequence(), &reversed[1..]);
    desk.undo();
    assert_eq!(desk.content(), ordered);
    desk.undo();
    assert_eq!(desk.content(), start);
}

/// Cambiar el orden no retira ninguna aprobación, y cambiar una región de viñeta solo
/// la suya, aunque renumere las demás.
#[test]
fn another_order_only_withdraws_the_region_that_changed_panel() {
    let mut desk = Desk::with_config(|config| {
        config.set_stage_setting(StageKind::PanelsOrder, "viñetas", "2");
    });
    let page = desk.chain.pages[P1];
    let (bubble, label) = (desk.chain.bubble(P1), desk.chain.label(P1));
    let regions = [bubble, label].map(ReviewTarget::Region);
    for target in regions {
        desk.approve(target);
    }
    let order = |desk: &Desk| [bubble, label].map(|id| desk.region(id).reading_order());
    assert_eq!(order(&desk), [0, 1]);
    let outcome = desk.edit(EditorialCommand::EditPage {
        page,
        edit: PageEdit::RegionSequence(vec![label, bubble]),
    });
    assert_eq!(order(&desk), [1, 0]);
    assert_eq!(outcome.withdrawn, []);
    desk.undo();

    // Al leerse antes la viñeta de abajo, su texto va primero. Pasa a la de arriba y
    // se lee después del globo.
    let lower = *desk.region(label).panel_id().value().unwrap();
    let upper = *desk.region(bubble).panel_id().value().unwrap();
    assert_ne!(lower, upper);
    let panels = desk.edit(EditorialCommand::EditPage {
        page,
        edit: PageEdit::PanelSequence(vec![lower, upper]),
    });
    assert_eq!((order(&desk), panels.withdrawn), ([1, 0], Vec::new()));
    let outcome = desk.edit_region(label, RegionEdit::Panel(OptionalFieldEdit::Set(upper)));
    assert_eq!(order(&desk), [0, 1]);
    assert_eq!(outcome.withdrawn, [ReviewTarget::Region(label)]);
}

#[test]
fn a_reactivated_field_accepts_the_proposal_of_its_unit() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let original = desk.region(bubble);
    desk.edit_region(bubble, set_source("leído a mano"));
    desk.edit_region(
        bubble,
        RegionEdit::SourceText(OptionalFieldEdit::Reactivate),
    );
    desk.run();
    let ocr = unit_key(StageKind::Ocr, UnitScope::Region(bubble));
    assert!(desk.chain.log.take().contains(&ocr));
    assert_eq!(
        desk.region(bubble).source_text().value(),
        original.source_text().value()
    );
}

#[test]
fn a_reactivated_remote_field_waits_for_an_explicit_relaunch() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let key = batch(&desk, P1);
    let proposed = desk.region(bubble);
    desk.edit_region(bubble, set_translation("a mano"));
    desk.edit_region(
        bubble,
        RegionEdit::Translation(OptionalFieldEdit::Reactivate),
    );
    for _ in 0..2 {
        // Con consentimiento, pero sin pedir el relanzamiento.
        let report = desk.run();
        assert_eq!(report.outcome_for(&key), Some(UnitOutcome::PendingRelaunch));
        assert!(
            desk.chain
                .log
                .take()
                .iter()
                .all(|key| !key.stage.is_remote())
        );
        desk.reopen();
    }
    assert_eq!(
        plain(desk.region(bubble).translation().value().unwrap()),
        "a mano"
    );

    // Deshacer la reactivación repone el lote: ni espera ni se envía.
    desk.undo();
    assert!(pending_units(&desk).is_empty());
    // Las etapas locales vuelven a contar con su resultado.
    let report = desk.run();
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Reused));
    assert!(
        desk.chain
            .log
            .take()
            .iter()
            .all(|key| !key.stage.is_remote())
    );
    second_run_does_nothing(&mut desk);
    desk.redo();
    assert_eq!(
        pending_units(&desk),
        BTreeMap::from([(key.clone(), UnitStatus::Stale)])
    );

    desk.chain.log.take();
    desk.run_with(&desk.chain.authorized().relaunch(key.clone()));
    let remote: Vec<UnitKey> = desk.chain.log.take();
    assert_eq!(remote.iter().filter(|unit| **unit == key).count(), 1);
    assert_eq!(
        desk.region(bubble).translation().value(),
        proposed.translation().value()
    );
}

/// Un envío incierto no pasa a «por repetir»: perdería el aviso de que pudo
/// tener coste (§5).
#[test]
fn reactivating_a_field_keeps_an_uncertain_batch_uncertain() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let key = batch(&desk, P1);
    desk.edit_region(bubble, set_translation("a mano"));
    let mut unit = desk.unit(&key);
    unit.state.status = UnitStatus::Uncertain;
    desk.chain
        .edit(|writer| writer.put_unit_state(&unit.state, &unit.outputs, unit.result));
    desk.edit_region(
        bubble,
        RegionEdit::Translation(OptionalFieldEdit::Reactivate),
    );
    assert_eq!(desk.unit(&key).state, unit.state);
    desk.undo();
    assert_eq!(desk.unit(&key).state, unit.state);
}

/// Mientras estaba fijada se relanzó el lote y su propuesta se rechazó. Al
/// deshacer vuelve la propuesta anterior, que sigue valiendo: no se pide otro
/// envío.
#[test]
fn undoing_a_fixed_translation_after_a_relaunch_keeps_the_batch_current() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let key = batch(&desk, P1);
    let proposed = desk.region(bubble);
    desk.edit_region(bubble, set_translation("a mano"));
    desk.chain
        .config
        .set_version(StageVersion::new(StageKind::Translate, "otra", "", "", ""));
    desk.run_with(&desk.chain.authorized().relaunch(key.clone()));
    assert!(desk.chain.log.take().contains(&key));
    desk.reopen();
    desk.undo();
    assert_eq!(desk.unit(&key).state.status, UnitStatus::Current);
    assert_eq!(desk.region(bubble).translation(), proposed.translation());
    assert!(desk.stale().is_empty());
    let report = desk.run();
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Reused));
}

#[test]
fn undoing_over_a_later_proposal_repeats_the_local_unit() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let original = desk.region(bubble);
    // Nada cambió desde que se propuso: no hay que repetir nada.
    desk.edit_region(bubble, set_source("a mano"));
    desk.undo();
    assert!(pending_units(&desk).is_empty());

    // Mientras estaba fijado, el OCR se repitió y su lectura se rechazó.
    desk.edit_region(bubble, set_source("a mano"));
    desk.chain
        .config
        .set_version(StageVersion::new(StageKind::Ocr, "otra", "", "", ""));
    desk.run();
    desk.undo();
    let ocr = unit_key(StageKind::Ocr, UnitScope::Region(bubble));
    assert_eq!(pending_units(&desk).get(&ocr), Some(&UnitStatus::Pending));
    desk.run();
    assert_eq!(
        desk.region(bubble).source_text().value(),
        original.source_text().value()
    );
}

#[test]
fn a_painted_mask_is_registered_and_read_by_its_stages() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let mask = painted(&desk, P1, "globo pintado");
    desk.edit_region(bubble, RegionEdit::BubbleMask(OptionalFieldEdit::Set(mask)));
    let stored = *desk.region(bubble).bubble_mask().value().unwrap();
    assert_eq!(stored.asset.role, AssetRole::BubbleMask);
    assert_eq!(stored.quality, MaskQuality::Usable);
    assert_eq!(
        desk.chain.project.read_asset(&stored.asset).unwrap(),
        "globo pintado".as_bytes()
    );
    desk.run();
    let clean = unit_key(StageKind::Clean, UnitScope::Page(desk.chain.pages[P1]));
    assert!(desk.chain.log.take().contains(&clean));
}

// ---------------------------------------------------------------------------
// B3 y B4. Entradas de cada campo y marcas

/// Capítulo con todos los campos del globo, su viñeta y su nota fijados.
fn all_fixed() -> (Desk, RegionId, NoteId, PanelId) {
    use RegionEdit as E;
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let note = desk.chain.note(P1);
    let panel = desk.chain.page(P1).panels[0].id();
    let text_mask = painted(&desk, P1, "texto fijado");
    let bubble_mask = painted(&desk, P1, "globo fijado");
    desk.edit(EditorialCommand::EditPanel {
        panel,
        geometry: FieldEdit::Confirm,
    });
    for edit in [
        E::Geometry(FieldEdit::Confirm),
        E::Kind(FieldEdit::Confirm),
        E::Background(OptionalFieldEdit::Clear),
        E::Panel(OptionalFieldEdit::Confirm),
        E::TextMask(OptionalFieldEdit::Set(text_mask)),
        E::BubbleMask(OptionalFieldEdit::Set(bubble_mask)),
        E::SourceText(OptionalFieldEdit::Confirm),
        // Un descarte también es una decisión.
        E::Speaker(OptionalFieldEdit::Clear),
        E::Register(OptionalFieldEdit::Set(Voice::Tu)),
        E::Translation(OptionalFieldEdit::Confirm),
        E::SfxAnchor(OptionalFieldEdit::Clear),
    ] {
        desk.edit_region(bubble, edit);
    }
    for edit in [
        NoteEdit::Term(FieldEdit::Confirm),
        NoteEdit::Explanation(FieldEdit::Confirm),
        NoteEdit::Anchor(FieldEdit::Confirm),
        NoteEdit::Disposition(FieldEdit::Confirm),
        NoteEdit::Destination(OptionalFieldEdit::Clear),
    ] {
        desk.edit_note(note, edit);
    }
    assert!(desk.stale().is_empty(), "{:?}", desk.stale());
    (desk, bubble, note, panel)
}

/// Cada fila de la tabla de entradas: el cambio y los campos fijados que deja
/// obsoletos. Los demás no cambian.
#[test]
fn each_change_marks_only_the_fields_that_read_it() {
    let (desk, bubble, note, panel) = all_fixed();
    let content = desk.content();
    let series = desk.chain.project.applied_series().unwrap();
    let units = desk.chain.project.unit_states().unwrap();
    let check = |name: &str,
                 change: &dyn Fn(&mut ChapterContent),
                 region_fields: &[EditorialField],
                 note_fields: &[EditorialField],
                 panel_fields: &[EditorialField]| {
        let mut changed = content.clone();
        change(&mut changed);
        let human = |element, fields: &[EditorialField]| -> Vec<StaleField> {
            fields
                .iter()
                .map(|field| StaleField {
                    element,
                    field: *field,
                    human: true,
                })
                .collect()
        };
        let mut expected = human(ElementRef::Region(bubble), region_fields);
        expected.extend(human(ElementRef::Note(note), note_fields));
        expected.extend(human(ElementRef::Panel(panel), panel_fields));
        // Las traducciones automáticas tienen su propia marca y otra prueba.
        let actual: BTreeSet<StaleField> = stale_fields(&changed, &series, &units)
            .into_iter()
            .filter(|field| field.human)
            .collect();
        assert_eq!(actual, expected.into_iter().collect(), "{name}");
    };
    fn on_region(id: RegionId, edit: impl Fn(&mut TextRegion)) -> impl Fn(&mut ChapterContent) {
        move |content| {
            let mut regions = content.pages.iter_mut().flat_map(|page| &mut page.regions);
            edit(regions.find(|region| region.id() == id).unwrap());
        }
    }
    /// Cambia el valor y conserva la huella con la que se decidió, como si la
    /// entrada cambiara después.
    macro_rules! replace {
        ($field:ident, $mut:ident, $value:expr) => {
            |region: &mut TextRegion| {
                let inputs = region_inputs_of(region.$field());
                region.$mut().set_by_human($value, inputs);
            }
        };
    }
    fn region_inputs_of<T>(field: &OptionalField<T>) -> Option<Fingerprint> {
        optional(field, |_| String::new()).inputs
    }
    let other_mask = |role| {
        let asset = painted(&desk, P1, "otra máscara").asset;
        mask_ref(&asset, role, MaskQuality::Usable)
    };
    let (text_mask, bubble_mask) = (
        other_mask(AssetRole::TextMask),
        other_mask(AssetRole::BubbleMask),
    );

    check(
        "imagen de origen",
        &|content| {
            let page = &mut content.pages[P1].page;
            let mut parts = page.clone().into_parts();
            parts.source.fingerprint = hash(9);
            *page = Page::from_persisted(parts);
        },
        &[
            Geometry, Kind, Background, TextMask, BubbleMask, SourceText, SfxAnchor,
        ],
        &[],
        &[Geometry],
    );
    check(
        "geometría",
        &on_region(bubble, |region| {
            let inputs = region.geometry().input_hash();
            let moved = box_at(90.0, 100.0, 200.0, 150.0);
            region.geometry_mut().set_by_human(moved, inputs);
        }),
        &[
            Kind,
            Background,
            EditorialField::Panel,
            TextMask,
            BubbleMask,
            SourceText,
            SfxAnchor,
        ],
        &[],
        &[],
    );
    check(
        "geometría de otra región",
        &on_region(desk.chain.label(P1), |region| {
            let moved = box_at(500.0, 1000.0, 200.0, 150.0);
            region.geometry_mut().set_by_human(moved, None);
            // Solo interesa el globo: la otra región vuelve a ser propuesta.
            let _ = region.geometry_mut().reenable_proposals();
        }),
        &[],
        &[],
        &[],
    );
    check(
        "tipo",
        &on_region(bubble, |region| {
            let inputs = region.kind().input_hash();
            region
                .kind_mut()
                .set_by_human(RegionKind::NarrationBox, inputs);
        }),
        &[Translation],
        &[],
        &[],
    );
    check(
        "tratamiento de fondo",
        &on_region(
            bubble,
            replace!(background, background_mut, BackgroundTreatment::Note),
        ),
        &[Translation],
        &[],
        &[],
    );
    check(
        "máscara de texto",
        &on_region(bubble, replace!(text_mask, text_mask_mut, text_mask)),
        &[BubbleMask],
        &[],
        &[],
    );
    check(
        "máscara de globo",
        &on_region(bubble, replace!(bubble_mask, bubble_mask_mut, bubble_mask)),
        &[],
        &[],
        &[],
    );
    check(
        "texto fuente",
        &on_region(bubble, replace!(source_text, source_text_mut, text("otra"))),
        &[Speaker, EditorialField::Register, Translation],
        &[Term, Explanation],
        &[],
    );
    check(
        "personaje",
        &on_region(bubble, replace!(speaker, speaker_mut, character())),
        &[Translation],
        &[],
        &[],
    );
    check(
        "registro",
        &on_region(bubble, replace!(register, register_mut, Voice::Usted)),
        &[Translation],
        &[],
        &[],
    );
    check(
        "traducción",
        &on_region(bubble, replace!(translation, translation_mut, text("otra"))),
        &[SfxAnchor],
        &[Anchor],
        &[],
    );
    check(
        "ancla",
        &on_region(
            bubble,
            replace!(sfx_anchor, sfx_anchor_mut, Point::new(1.0, 1.0).unwrap()),
        ),
        &[],
        &[],
        &[],
    );
    check(
        "geometría de la viñeta",
        &|content| {
            let panel = &mut content.pages[P1].panels[0];
            let inputs = panel.geometry().input_hash();
            let moved = box_at(5.0, 5.0, 900.0, 1400.0);
            panel.geometry_mut().set_by_human(moved, inputs);
        },
        &[EditorialField::Panel],
        &[],
        &[],
    );
    check(
        "idioma de origen",
        &|content| content.chapter.source_language = SourceLanguage::Korean,
        &[SourceText],
        &[],
        &[],
    );
    check(
        "idioma de destino",
        &|content| content.chapter.style.target = Some(TargetLanguage::EuropeanSpanish),
        &[Translation],
        &[],
        &[],
    );
    check(
        "término",
        &|content| {
            let mut notes = content.notes.iter_mut();
            let note = notes.find(|other| other.id() == note).unwrap();
            let inputs = note.term().input_hash();
            note.term_mut().set_by_human(text("otro"), inputs);
        },
        &[],
        &[Disposition],
        &[],
    );
    check(
        "explicación, destino, banda, secuencias y procedencia",
        &|content| {
            let mut notes = content.notes.iter_mut();
            let note = notes.find(|other| other.id() == note).unwrap();
            let inputs = note.explanation().input_hash();
            note.explanation_mut().set_by_human(text("otra"), inputs);
            note.destination_override_mut()
                .set_by_human(NoteDestination::ChapterEnd, None);
            let page = &mut content.pages[P1].page;
            page.note_band_mut()
                .set_by_human(NoteBandPosition::Top, None);
            page.set_region_sequence_by_human(vec![bubble]);
            page.set_panel_sequence_by_human(vec![panel]);
        },
        &[],
        &[],
        &[],
    );
}

/// Cambios del contexto con el que se traduce el capítulo.
type ContextChange = (&'static str, fn(&mut Desk));

/// El glosario y la guía no son entradas de una decisión del
/// editor. El idioma de destino sí (§5.1).
const CONTEXT_CHANGES: [ContextChange; 3] = [
    ("glosario", |desk| {
        adopt(desk, |writer| {
            writer.set_glossary(&[GlossaryEntry {
                source: text("源"),
                target: text("fuente"),
            }])
        });
    }),
    ("guía", |desk| {
        adopt(desk, |writer| {
            let mut style = StyleGuide::default();
            style.honorifics.preserve = !style.honorifics.preserve;
            writer.set_style(&style)
        });
    }),
    ("destino", |desk| {
        desk.edit_chapter(|chapter| chapter.style.target = Some(TargetLanguage::EuropeanSpanish));
    }),
];

fn adopt(desk: &mut Desk, change: impl FnOnce(&mut SeriesWriter<'_>) -> Result<(), StoreError>) {
    adopt_series(&mut desk.chain.project, &desk.chain.series_path, change);
}

#[test]
fn the_glossary_and_the_guide_do_not_mark_human_decisions() {
    for (name, change) in CONTEXT_CHANGES {
        let (mut desk, bubble, ..) = all_fixed();
        let automatic: BTreeSet<StaleField> = desk
            .content()
            .pages
            .iter()
            .flat_map(|page| &page.regions)
            .filter(|region| region.id() != bubble)
            .map(|region| stale(region.id(), Translation, false))
            .chain(stale_note(desk.chain.note(P2)))
            .collect();
        assert_eq!(automatic.len(), 5);
        change(&mut desk);
        let mut expected = automatic;
        if name == "destino" {
            expected.insert(stale(bubble, Translation, true));
        }
        assert_eq!(desk.stale(), expected, "{name}");
    }
}

/// El término y la explicación automáticos de una nota, obsoletos.
fn stale_note(note: NoteId) -> [StaleField; 2] {
    [Term, Explanation].map(|field| StaleField {
        element: ElementRef::Note(note),
        field,
        human: false,
    })
}

/// Una nota automática sigue la regla de las traducciones: el contexto deja
/// obsoletos su término y su explicación y retira su aprobación, también antes
/// de ejecutar nada. Los textos que decidió el editor no cambian (§4.4).
#[test]
fn the_context_of_the_chapter_withdraws_automatic_notes() {
    use EffectiveReview::{Approved, AwaitingScene, Pending, Reviewed};
    for (index, (name, change)) in CONTEXT_CHANGES.into_iter().enumerate() {
        let mut desk = Desk::new();
        let [automatic, fixed] = [P1, P2].map(|page| desk.chain.note(page));
        for edit in [
            NoteEdit::Term(FieldEdit::Confirm),
            NoteEdit::Explanation(FieldEdit::Confirm),
        ] {
            desk.edit_note(fixed, edit);
        }
        desk.run();
        let targets = [automatic, fixed].map(ReviewTarget::Note);
        assert!(desk.stale().is_empty());
        if index == 0 {
            let revision = desk.state(targets[0]).revision.unwrap();
            desk.edit(review(targets[0], ReviewAction::MarkReviewed, revision));
            assert_eq!(desk.status(targets[0]), Reviewed);
        } else {
            desk.approve(targets[0]);
        }
        desk.approve(targets[1]);
        desk.chain.log.take();

        change(&mut desk);
        let stale: BTreeSet<StaleField> = desk.stale();
        assert!(
            stale_note(automatic)
                .iter()
                .all(|field| stale.contains(field))
        );
        assert!(
            !stale
                .iter()
                .any(|field| field.element == ElementRef::Note(fixed))
        );
        assert_eq!(statuses(&desk, targets), [Pending, AwaitingScene], "{name}");

        desk.run();
        assert!(
            desk.chain
                .log
                .take()
                .iter()
                .all(|key| !key.stage.is_remote())
        );
        assert_eq!(statuses(&desk, targets), [Pending, Approved], "{name}");
        let note = desk.note(automatic);
        assert_eq!(note.review().status(), ReviewStatus::Pending);
        second_run_does_nothing(&mut desk);

        // Aprobarla así la acepta para este contexto, sin adoptar sus textos.
        desk.approve(targets[0]);
        desk.run();
        second_run_does_nothing(&mut desk);
        assert_eq!(desk.status(targets[0]), Approved);
        assert!(!desk.note(automatic).term().is_protected());
        assert!(
            stale_note(automatic)
                .iter()
                .all(|field| desk.stale().contains(field))
        );
        // Editar otra cosa solo la hace esperar a la escena.
        desk.edit_region(desk.chain.label(P1), set_translation("a mano"));
        assert_eq!(desk.status(targets[0]), AwaitingScene);
        desk.run();
        assert_eq!(desk.status(targets[0]), Approved);
        // El siguiente la retira.
        let (_, next) = CONTEXT_CHANGES[(index + 1) % CONTEXT_CHANGES.len()];
        next(&mut desk);
        assert_eq!(desk.status(targets[0]), Pending, "{name}");
        desk.run();
        assert_eq!(statuses(&desk, targets), [Pending, Approved], "{name}");
        second_run_does_nothing(&mut desk);

        // Relanzar el lote los pone al día.
        let bible = unit_key(StageKind::Bible, UnitScope::Chapter(desk.chain.chapter));
        let options = desk.chain.authorized().relaunch(bible);
        desk.run_with(&options.relaunch(batch(&desk, P1)));
        let stale = desk.stale();
        assert!(
            !stale_note(automatic)
                .iter()
                .any(|field| stale.contains(field))
        );
    }
}

/// La ejecución guarda la retirada de una nota al empezar: no depende de que
/// su escena se llegue a componer.
#[test]
fn a_run_withdraws_an_outdated_note_even_if_its_scene_fails() {
    let mut desk = Desk::new();
    let note = desk.chain.note(P1);
    desk.approve(ReviewTarget::Note(note));
    desk.edit_region(desk.chain.label(P1), set_translation("a mano"));
    assert_ne!(desk.note(note).review().status(), ReviewStatus::Pending);
    (CONTEXT_CHANGES[0].1)(&mut desk);
    let mut orchestrator = desk.orchestrator();
    orchestrator.register_shared(TestDriver::new(StageKind::Typeset, |_| {
        Err(StageError::Rejected)
    }));
    let options = desk.chain.authorized();
    orchestrator
        .run_blocking(&mut desk.chain.project, &options, None)
        .unwrap();
    desk.reopen();
    assert_eq!(
        desk.state(ReviewTarget::Note(note)).revision,
        Err(ReviewBlock::SceneOutdated)
    );
    assert_eq!(desk.note(note).review().status(), ReviewStatus::Pending);
}

/// Los personajes de la serie solo cuentan a través de la biblia: adoptar uno
/// la deja obsoleta, y retira aprobaciones si al relanzarla dice otra cosa
/// (§4.4).
#[test]
fn a_new_character_only_counts_through_the_bible() {
    use EffectiveReview::{Approved, AwaitingScene, Pending};
    let mut desk = Desk::new();
    let targets = approve_page(&mut desk);
    adopt(&mut desk, |writer| {
        writer.set_characters(&[KnownCharacter {
            id: character(),
            name: text("Aki"),
            gender: Gender::Unknown,
        }])
    });
    assert!(desk.stale().is_empty());
    assert_eq!(statuses(&desk, targets), [AwaitingScene; 3]);
    desk.run();
    assert_eq!(statuses(&desk, targets), [Approved; 3]);
    let bible = unit_key(StageKind::Bible, UnitScope::Chapter(desk.chain.chapter));
    let previous = desk.unit(&bible);
    assert_eq!(previous.state.status, UnitStatus::Stale);
    second_run_does_nothing(&mut desk);

    // Con el mismo contenido no cambia nada.
    let options = desk.chain.authorized().relaunch(bible.clone());
    let report = desk.run_with(&options);
    assert_eq!(report.outcome_for(&bible), Some(UnitOutcome::Executed));
    assert_eq!(desk.unit(&bible).result, previous.result);
    assert_eq!(statuses(&desk, targets), [Approved; 3]);
    assert!(desk.stale().is_empty());

    // Con otro, sí.
    let config = &mut desk.chain.config;
    config.set_stage_setting(StageKind::Bible, "respuesta", "otra");
    desk.run_with(&options);
    assert_ne!(desk.unit(&bible).result, previous.result);
    assert_eq!(statuses(&desk, targets), [Pending; 3]);
    second_run_does_nothing(&mut desk);
}

/// Un cambio del contexto retira la aprobación de una traducción automática,
/// también antes de ejecutar nada. La de una decisión del editor solo la
/// retira el idioma de destino (§4.4).
#[test]
fn the_context_of_the_chapter_withdraws_automatic_translations() {
    use EffectiveReview::{Approved, AwaitingScene, Pending};
    for (name, change) in CONTEXT_CHANGES {
        let mut desk = Desk::new();
        let (bubble, label) = (desk.chain.bubble(P1), desk.chain.label(P1));
        desk.edit_region(label, set_translation("a mano"));
        desk.run();
        let targets = [bubble, label].map(ReviewTarget::Region);
        for target in targets {
            desk.approve(target);
        }
        desk.chain.log.take();
        change(&mut desk);
        // Al quedar obsoletos los lotes hay que repetir la composición local.
        let (waiting, human) = if name == "destino" {
            (Pending, Pending)
        } else {
            (AwaitingScene, Approved)
        };
        assert_eq!(statuses(&desk, targets), [Pending, waiting], "{name}");
        assert_eq!(
            desk.state(targets[0]).revision,
            Err(ReviewBlock::SceneOutdated)
        );

        // La ejecución lo guarda, no envía nada y no lo repite.
        let report = desk.run();
        assert!(
            desk.chain
                .log
                .take()
                .iter()
                .all(|key| !key.stage.is_remote())
        );
        assert_eq!(statuses(&desk, targets), [Pending, human], "{name}");
        let region = desk.region(bubble);
        assert_eq!(region.review().status(), ReviewStatus::Pending);
        assert!(region.issues().contains(&Issue::StaleTranslation));
        assert!(
            !desk
                .region(label)
                .issues()
                .contains(&Issue::StaleTranslation)
        );
        let key = batch(&desk, P1);
        assert_eq!(report.outcome_for(&key), Some(UnitOutcome::PendingRelaunch));
        second_run_does_nothing(&mut desk);

        // El editor puede aprobar la traducción que ve, o relanzarla.
        desk.approve(targets[0]);
        let bible = unit_key(StageKind::Bible, UnitScope::Chapter(desk.chain.chapter));
        let options = desk.chain.authorized().relaunch(bible).relaunch(key);
        desk.run_with(&options);
        desk.reopen();
        assert!(
            !desk
                .region(bubble)
                .issues()
                .contains(&Issue::StaleTranslation),
            "{name}"
        );
        assert_eq!(desk.status(targets[0]), Pending, "{name}");
    }
}

/// Aprobar una traducción automática marcada como obsoleta es aceptarla: vale
/// para exportar, sin adoptarla. Otro cambio del contexto la retira (§4.4).
#[test]
fn approving_an_outdated_translation_accepts_it_until_the_context_changes() {
    use EffectiveReview::{Approved, Pending};
    let accepted = |desk: &Desk, bubble| {
        let region = desk.region(bubble);
        assert!(region.issues().contains(&Issue::StaleTranslation));
        assert!(!region.translation().is_human_decision());
        assert_eq!(desk.status(ReviewTarget::Region(bubble)), Approved);
    };
    let relaunch_bible = |desk: &mut Desk| {
        let bible = unit_key(StageKind::Bible, UnitScope::Chapter(desk.chain.chapter));
        desk.edit_region(desk.chain.bubble(P2), set_source("corregida"));
        desk.run_with(&desk.chain.authorized().relaunch(bible));
    };
    let changes = CONTEXT_CHANGES.into_iter().skip(1);
    for (name, change) in changes.chain([("biblia", relaunch_bible as fn(&mut Desk))]) {
        // El segundo caso cambia además una nota de otra página: la escena de
        // esta queda obsoleta y vuelve a estar vigente sin recomponerse.
        for edits_note in [false, true] {
            let mut desk = Desk::new();
            let bubble = desk.chain.bubble(P1);
            let target = ReviewTarget::Region(bubble);
            (CONTEXT_CHANGES[0].1)(&mut desk);
            desk.run();
            let outcome = desk.approve(target);
            assert_eq!(outcome.withdrawn, []);
            accepted(&desk, bubble);
            desk.reopen();
            desk.run();
            accepted(&desk, bubble);
            second_run_does_nothing(&mut desk);

            if edits_note {
                let note = desk.chain.note(P2);
                desk.edit_note(note, NoteEdit::Term(FieldEdit::Set(text("otro"))));
            }
            change(&mut desk);
            assert_ne!(desk.status(target), Approved, "{name}");
            desk.run();
            assert_eq!(desk.status(target), Pending, "{name}");
            let region = desk.region(bubble);
            assert_eq!(region.review().status(), ReviewStatus::Pending, "{name}");
            assert!(region.issues().contains(&Issue::StaleTranslation), "{name}");
            second_run_does_nothing(&mut desk);
        }
    }
}

/// Una biblia nueva retira también la traducción aceptada con la marca ya
/// puesta, en su misma confirmación: la escena no llega a componerse.
#[test]
fn a_new_bible_withdraws_an_accepted_translation_at_once() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    (CONTEXT_CHANGES[0].1)(&mut desk);
    desk.run();
    let note = desk.chain.note(P1);
    desk.approve(ReviewTarget::Region(bubble));
    desk.approve(ReviewTarget::Note(note));
    desk.edit_region(desk.chain.label(P1), set_translation("a mano"));
    desk.edit_region(desk.chain.bubble(P2), set_source("corregida"));
    let mut orchestrator = desk.orchestrator();
    orchestrator.register_shared(TestDriver::new(StageKind::Typeset, |_| {
        Err(StageError::Rejected)
    }));
    let bible = unit_key(StageKind::Bible, UnitScope::Chapter(desk.chain.chapter));
    let options = desk.chain.authorized().relaunch(bible.clone());
    let report = orchestrator
        .run_blocking(&mut desk.chain.project, &options, None)
        .unwrap();
    assert_eq!(report.outcome_for(&bible), Some(UnitOutcome::Executed));
    desk.reopen();
    assert_eq!(
        desk.state(ReviewTarget::Region(bubble)).revision,
        Err(ReviewBlock::SceneOutdated)
    );
    let region = desk.region(bubble);
    assert_eq!(region.review().status(), ReviewStatus::Pending);
    assert!(region.issues().contains(&Issue::StaleTranslation));
    assert_eq!(desk.note(note).review().status(), ReviewStatus::Pending);
}

/// Corregir el texto de una región no retira la aprobación de otras, aunque
/// su lote quede obsoleto (§4.4). Es lo que consulta la exportación.
#[test]
fn correcting_another_region_keeps_the_approval_of_its_batch() {
    use EffectiveReview::{Approved, AwaitingScene};
    let mut desk = Desk::new();
    let targets = approve_page(&mut desk);
    let other = desk.chain.bubble(P2);
    let outcome = desk.edit_region(other, set_source("corregida"));
    assert_eq!(outcome.withdrawn, []);
    // Solo esperan a las etapas locales, que no necesitan relanzar el lote.
    assert_eq!(statuses(&desk, targets), [AwaitingScene; 3]);
    let report = desk.run();
    assert_eq!(statuses(&desk, targets), [Approved; 3]);
    for page in [P1, P2] {
        let key = batch(&desk, page);
        assert_eq!(desk.unit(&key).state.status, UnitStatus::Stale);
        assert_ne!(report.outcome_for(&key), Some(UnitOutcome::Reused));
    }
    let mut expected = BTreeSet::from(stale_note(desk.chain.note(P2)));
    expected.insert(stale(other, Translation, false));
    assert_eq!(desk.stale(), expected);
    second_run_does_nothing(&mut desk);
}

/// Al relanzar la biblia con otro contenido se marcan todas las traducciones
/// automáticas en la misma confirmación, una sola vez.
#[test]
fn a_new_bible_marks_every_automatic_translation_at_once() {
    use EffectiveReview::{Approved, Pending};
    let mut desk = Desk::new();
    let targets = approve_page(&mut desk);
    let fixed = ReviewTarget::Region(desk.chain.label(P2));
    desk.edit_region(desk.chain.label(P2), set_translation("a mano"));
    desk.run();
    desk.approve(fixed);
    desk.edit_region(desk.chain.bubble(P2), set_source("corregida"));
    desk.run();
    desk.chain.log.take();
    let bible = unit_key(StageKind::Bible, UnitScope::Chapter(desk.chain.chapter));
    let report = desk.run_with(&desk.chain.authorized().relaunch(bible.clone()));
    assert_eq!(report.outcome_for(&bible), Some(UnitOutcome::Executed));
    let remote: Vec<UnitKey> = desk
        .chain
        .log
        .take()
        .into_iter()
        .filter(|key| key.stage.is_remote())
        .collect();
    assert_eq!(remote, std::slice::from_ref(&bible));
    desk.reopen();
    // También la nota: su término y su explicación son automáticos.
    assert_eq!(statuses(&desk, targets), [Pending; 3]);
    assert_eq!(desk.status(fixed), Approved);
    for region in [desk.chain.bubble(P1), desk.chain.label(P1)] {
        let region = desk.region(region);
        assert_eq!(region.review().status(), ReviewStatus::Pending);
        assert!(region.issues().contains(&Issue::StaleTranslation));
    }
    second_run_does_nothing(&mut desk);

    // Una biblia repetida con el mismo contenido no marca nada.
    let targets = approve_page_again(&mut desk, targets);
    desk.run_with(&desk.chain.authorized().relaunch(bible));
    assert_eq!(statuses(&desk, targets), [Approved; 3]);
}

/// La huella de una traducción se calcula con el personaje y el registro de
/// su misma respuesta, o con los que fijó el editor.
#[test]
fn a_translation_is_not_outdated_by_its_own_reply() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let region = desk.region(bubble);
    assert_eq!(region.speaker().value(), Some(&speaker()));
    assert_eq!(region.register().value(), Some(&Voice::Ustedes));
    assert!(desk.stale().is_empty());
    assert!(!region.issues().contains(&Issue::StaleTranslation));

    // Otro personaje deja obsoleta la traducción; la respuesta del lote no lo
    // cambia si lo fijó el editor, y se vuelve a proponer si lo reactivó.
    let set = OptionalFieldEdit::Set(character());
    for (version, edit, expected) in [
        ("otra", set, character()),
        ("otra-2", OptionalFieldEdit::Reactivate, speaker()),
    ] {
        desk.edit_region(bubble, RegionEdit::Speaker(edit));
        let version = StageVersion::new(StageKind::Translate, version, "", "", "");
        desk.chain.config.set_version(version);
        desk.run_with(&desk.chain.authorized().relaunch(batch(&desk, P1)));
        desk.reopen();
        let region = desk.region(bubble);
        assert_eq!(region.speaker().value(), Some(&expected));
        assert!(!region.issues().contains(&Issue::StaleTranslation));
        assert!(desk.stale().is_empty());
    }
}

#[test]
fn an_automatic_translation_is_marked_kept_and_adopted() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let automatic = desk.region(bubble);
    let marks = |desk: &Desk| {
        let region = desk.region(bubble);
        (
            region.issues().contains(&Issue::StaleHumanField),
            region.issues().contains(&Issue::StaleTranslation),
        )
    };
    desk.edit_region(bubble, set_source("corregida"));
    assert_eq!(marks(&desk), (false, true));
    assert_eq!(
        desk.region(bubble).translation(),
        automatic.translation(),
        "la traducción anterior queda como referencia"
    );
    let mut expected = BTreeSet::from(stale_note(desk.chain.note(P1)));
    expected.insert(stale(bubble, Translation, false));
    assert_eq!(desk.stale(), expected);
    // Volver a las mismas entradas la retira.
    desk.undo();
    assert_eq!(marks(&desk), (false, false));
    desk.redo();
    assert_eq!(marks(&desk), (false, true));

    // Adoptarla la convierte en una decisión del editor.
    desk.edit_region(bubble, RegionEdit::Translation(OptionalFieldEdit::Confirm));
    assert_eq!(marks(&desk), (false, false));
    let adopted = desk.region(bubble);
    assert!(adopted.translation().is_human_decision());
    assert_eq!(
        adopted.translation().value(),
        automatic.translation().value()
    );
    // Y otra corrección la marca como tal, hasta editarla.
    desk.edit_region(bubble, set_source("corregida otra vez"));
    assert_eq!(marks(&desk), (true, false));
    desk.edit_region(bubble, set_translation("nueva"));
    assert_eq!(marks(&desk), (false, false));
}

#[test]
fn a_dismissed_field_is_protected_and_marked_too() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    desk.edit_region(bubble, RegionEdit::Speaker(OptionalFieldEdit::Clear));
    desk.edit_region(bubble, set_source("corregida"));
    let region = desk.region(bubble);
    assert!(region.issues().contains(&Issue::StaleHumanField));
    assert!(region.speaker().is_human_decision());
    desk.edit_region(bubble, RegionEdit::Speaker(OptionalFieldEdit::Confirm));
    let region = desk.region(bubble);
    assert!(!region.issues().contains(&Issue::StaleHumanField));
    assert!(region.speaker().value().is_none());
}

#[test]
fn moving_a_panel_marks_the_regions_of_its_page() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let panel = desk.chain.page(P1).panels[0].id();
    desk.edit_region(bubble, RegionEdit::Panel(OptionalFieldEdit::Confirm));
    desk.edit(EditorialCommand::EditPanel {
        panel,
        geometry: FieldEdit::Set(box_at(0.0, 0.0, 900.0, 1500.0)),
    });
    assert!(
        desk.region(bubble)
            .issues()
            .contains(&Issue::StaleHumanField)
    );
}

/// Mover una viñeta cambia la vigencia de la asociación que confirmó el
/// editor, y con ella la revisión de su región. Una asociación automática no
/// se marca.
#[test]
fn moving_a_panel_withdraws_the_regions_the_editor_put_in_it() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let label = desk.chain.label(P1);
    let panel = desk.chain.page(P1).panels[0].id();
    desk.edit_region(bubble, RegionEdit::Panel(OptionalFieldEdit::Confirm));
    desk.run();
    desk.approve(ReviewTarget::Region(bubble));
    desk.approve(ReviewTarget::Region(label));
    let outcome = desk.edit(EditorialCommand::EditPanel {
        panel,
        geometry: FieldEdit::Set(box_at(0.0, 0.0, 900.0, 1500.0)),
    });
    assert_eq!(outcome.withdrawn, [ReviewTarget::Region(bubble)]);
    assert_eq!(desk.region(bubble).review().status(), ReviewStatus::Pending);
    assert_ne!(desk.region(label).review().status(), ReviewStatus::Pending);
}

/// B4 al confirmar una unidad: la lectura nueva deja obsoleta la traducción
/// que fijó el editor.
#[test]
fn a_confirmed_unit_marks_the_decisions_that_read_it() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    desk.edit_region(bubble, set_source("leído a mano"));
    desk.edit_region(bubble, set_translation("traducido a mano"));
    desk.edit_region(
        bubble,
        RegionEdit::SourceText(OptionalFieldEdit::Reactivate),
    );
    assert!(!desk.stale().iter().any(|field| field.human));
    desk.run();
    desk.reopen();
    let region = desk.region(bubble);
    assert!(region.issues().contains(&Issue::StaleHumanField));
    assert_eq!(
        plain(region.translation().value().unwrap()),
        "traducido a mano"
    );
    second_run_does_nothing(&mut desk);
}

/// Una segunda ejecución ni ejecuta, ni envía, ni escribe.
fn second_run_does_nothing(desk: &mut Desk) {
    desk.reopen();
    desk.chain.log.take();
    let before = (desk.revisions(), desk.content());
    let options = desk.chain.authorized();
    desk.run_with(&options);
    assert_eq!(desk.chain.log.take(), []);
    assert_eq!((desk.revisions(), desk.content()), before);
}

// ---------------------------------------------------------------------------
// B5 y B6. Revisión vigente y aprobación

fn assert_blocked(result: Result<EditOutcome, PipelineError>, expected: ReviewBlock) {
    match result {
        Err(PipelineError::Review { block, .. }) => assert_eq!(block, expected),
        other => panic!("se esperaba {expected:?}: {other:?}"),
    }
}

#[test]
fn an_approval_needs_the_revision_that_is_current_now() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let target = ReviewTarget::Region(bubble);
    let old = desk.state(target).revision.unwrap();
    // El cambio no lo lee la escena, que sigue vigente.
    desk.edit_region(
        bubble,
        RegionEdit::Speaker(OptionalFieldEdit::Set(character())),
    );
    let current = desk.state(target).revision.unwrap();
    assert_ne!(old, current);

    // Con las revisiones de página vigentes, pero una revisión antigua.
    for action in [ReviewAction::Approve, ReviewAction::MarkReviewed] {
        let seen = desk.revisions();
        let error = desk
            .try_edit(&review(target, action, old), &seen)
            .unwrap_err();
        assert!(
            matches!(
                error,
                PipelineError::Store(StoreError::Review(ReviewError::StaleRevision { .. }))
            ),
            "{error:?}"
        );
    }
    assert_eq!(desk.status(target), EffectiveReview::Pending);

    desk.edit(review(target, ReviewAction::MarkReviewed, current));
    assert_eq!(desk.status(target), EffectiveReview::Reviewed);
    desk.edit(review(target, ReviewAction::Approve, current));
    assert_eq!(desk.status(target), EffectiveReview::Approved);
    // Cada paso se deshace.
    desk.undo();
    assert_eq!(desk.status(target), EffectiveReview::Reviewed);
    desk.undo();
    assert_eq!(desk.status(target), EffectiveReview::Pending);
    desk.redo();
    desk.redo();
    assert_eq!(desk.status(target), EffectiveReview::Approved);
}

fn assert_stale_revision(result: Result<EditOutcome, PipelineError>) {
    match result {
        Err(PipelineError::Store(StoreError::Review(ReviewError::StaleRevision { .. }))) => {}
        other => panic!("se esperaba una revisión antigua: {other:?}"),
    }
}

#[test]
fn a_note_needs_the_revision_that_is_current_now() {
    let mut desk = Desk::new();
    let id = desk.chain.note(P1);
    let target = ReviewTarget::Note(id);
    let old = desk.state(target).revision.unwrap();
    desk.edit_note(id, NoteEdit::Explanation(FieldEdit::Set(text("otra"))));
    desk.run();
    assert_ne!(desk.state(target).revision, Ok(old));
    for action in [ReviewAction::Approve, ReviewAction::MarkReviewed] {
        let seen = desk.revisions();
        assert_stale_revision(desk.try_edit(&review(target, action, old), &seen));
    }
    assert_eq!(desk.note(id).review().status(), ReviewStatus::Pending);
    desk.approve(target);
}

/// Lector que no entiende la escena.
struct BrokenReader;

impl SceneReader for BrokenReader {
    fn read(
        &self,
        _unit: &UnitKey,
        _outputs: &[SceneOutput],
        _result: UnitResult,
    ) -> Result<SceneFingerprints, AdapterFailure> {
        Err(AdapterFailure::InvalidData)
    }
}

#[test]
fn nothing_is_approved_without_a_current_and_readable_scene() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let target = ReviewTarget::Region(bubble);
    let revision = desk.state(target).revision.unwrap();
    let approve = review(target, ReviewAction::Approve, revision);
    let seen = desk.revisions();

    let without_reader = chain(&desk.chain.config, &desk.chain.log);
    assert_blocked(
        without_reader.edit(&mut desk.chain.project, &approve, &seen),
        ReviewBlock::NoSceneReader,
    );
    let mut broken = chain(&desk.chain.config, &desk.chain.log);
    broken.register_scene_reader(Arc::new(BrokenReader));
    assert_blocked(
        broken.edit(&mut desk.chain.project, &approve, &seen),
        ReviewBlock::SceneUnreadable(AdapterFailure::InvalidData),
    );

    // Otra configuración de composición: la escena guardada ya no es suya.
    let mut config = desk.chain.config.clone();
    config.set_version(StageVersion::new(StageKind::Typeset, "otra", "", "", ""));
    let mut newer = chain(&config, &desk.chain.log);
    newer.register_scene_reader(Arc::new(TextSceneReader));
    assert_blocked(
        newer.edit(&mut desk.chain.project, &approve, &seen),
        ReviewBlock::SceneOutdated,
    );

    // Editar otra región de la página deja obsoleta la escena de todas.
    desk.edit_region(desk.chain.label(P1), set_translation("otra"));
    let seen = desk.revisions();
    assert_blocked(desk.try_edit(&approve, &seen), ReviewBlock::SceneOutdated);
    desk.undo();
    assert_eq!(desk.state(target).revision, Ok(revision));

    // Una dependencia de la escena perdida: el arte limpio.
    let outputs = |desk: &Desk, stage| {
        let key = unit_key(stage, UnitScope::Page(desk.chain.pages[P1]));
        desk.chain
            .project
            .unit_states()
            .unwrap()
            .into_iter()
            .find(|unit| unit.state.stage == key.stage && unit.state.scope == key.scope)
            .unwrap()
            .outputs
    };
    for stage in [StageKind::Typeset, StageKind::Clean] {
        let path = asset_ref_path(&desk.chain.root, &outputs(&desk, stage)[0]);
        let bytes = std::fs::read(&path).unwrap();
        make_writable(&path);
        std::fs::remove_file(&path).unwrap();
        let seen = desk.revisions();
        assert_blocked(desk.try_edit(&approve, &seen), ReviewBlock::SceneOutdated);
        std::fs::write(&path, bytes).unwrap();
    }
    assert_eq!(desk.status(target), EffectiveReview::Pending);
    desk.approve(target);
}

#[test]
fn a_region_and_a_note_are_approved_separately() {
    let mut desk = Desk::new();
    let region = ReviewTarget::Region(desk.chain.bubble(P1));
    let note = ReviewTarget::Note(desk.chain.note(P1));
    let revision = desk.state(region).revision;
    desk.approve(note);
    assert_eq!(desk.state(region).revision, revision);
    assert_eq!(desk.status(region), EffectiveReview::Pending);
    let revision = desk.state(note).revision;
    desk.approve(region);
    assert_eq!(desk.state(note).revision, revision);

    // Editar la nota solo retira su aprobación.
    let outcome = desk.edit_note(
        desk.chain.note(P1),
        NoteEdit::Explanation(FieldEdit::Set(text("explicación corregida"))),
    );
    assert_eq!(outcome.withdrawn, [note]);
    desk.run();
    assert_eq!(desk.status(note), EffectiveReview::Pending);
    assert_eq!(desk.status(region), EffectiveReview::Approved);

    // Y editar la región retira la de la nota solo si toca lo que la nota lee.
    desk.approve(note);
    let outcome = desk.edit_region(
        desk.chain.bubble(P1),
        RegionEdit::Speaker(OptionalFieldEdit::Set(character())),
    );
    assert_eq!(outcome.withdrawn, [region]);
    assert_eq!(desk.status(note), EffectiveReview::Approved);
}

/// Una nota depende del texto de origen que explica y de la traducción que
/// lleva su llamada: si cambian vuelve a `Pending` en la misma confirmación,
/// sea su anclaje automático o del editor (§4.4).
#[test]
fn a_note_is_withdrawn_when_the_texts_it_reads_change() {
    for fixed in [false, true] {
        let mut desk = Desk::new();
        let (bubble, label) = (desk.chain.bubble(P1), desk.chain.label(P1));
        let id = desk.chain.note(P1);
        let note = ReviewTarget::Note(id);
        if fixed {
            // Se explica el globo y la llamada va en la otra región.
            let other = anchor(&desk.region(label)).unwrap();
            desk.edit_note(id, NoteEdit::Anchor(FieldEdit::Set(other)));
            desk.run();
        }
        let anchored = if fixed { label } else { bubble };
        for (region, edit) in [
            (bubble, set_source("corregida")),
            (anchored, set_translation("traducción corregida")),
        ] {
            desk.approve(note);
            let outcome = desk.edit_region(region, edit);
            assert_eq!(outcome.withdrawn, [note]);
            assert_eq!(desk.note(id).review().status(), ReviewStatus::Pending);
            // Deshacer la recupera: se ve lo mismo que se aprobó.
            assert_eq!(desk.undo().withdrawn, []);
            assert_eq!(desk.status(note), EffectiveReview::Approved);
            desk.redo();
            desk.run();
            assert_eq!(desk.status(note), EffectiveReview::Pending);
        }
        // Lo que no lee no la retira.
        desk.approve(note);
        let (region, edit) = if fixed {
            (bubble, set_translation("otra"))
        } else {
            (label, set_source("otra"))
        };
        assert_eq!(desk.edit_region(region, edit).withdrawn, []);
        desk.run();
        assert_eq!(desk.status(note), EffectiveReview::Approved);
    }
}

/// El número de la llamada y la banda de la página también se revisan.
#[test]
fn a_note_is_withdrawn_when_its_call_or_its_band_changes() {
    use EffectiveReview::{Approved, Pending};
    let mut desk = Desk::new();
    let page = desk.chain.pages[P1];
    let (bubble, label) = (desk.chain.bubble(P1), desk.chain.label(P1));
    let region = desk.region(label);
    let first = desk.note(desk.chain.note(P1));
    let second = CulturalNote::new(
        NoteId::generate(&mut musubi_store::SystemIdGenerator::new().unwrap()),
        desk.chain.chapter,
        label,
        first.term().clone(),
        first.explanation().clone(),
        Tracked::from_proposal(Proposal::new(
            anchor(&region).unwrap(),
            AutomaticProvenance::Model,
        )),
        first.disposition().clone(),
    )
    .unwrap();
    desk.chain.edit(|writer| writer.put_note(&second));
    desk.run();
    let notes = [first.id(), second.id()].map(ReviewTarget::Note);
    let bubble_target = ReviewTarget::Region(bubble);
    let changes = [
        PageEdit::RegionSequence(vec![label, bubble]),
        PageEdit::NoteBand(OptionalFieldEdit::Set(NoteBandPosition::Top)),
    ];
    for edit in changes {
        for note in notes {
            desk.approve(note);
        }
        let banded = matches!(edit, PageEdit::NoteBand(_));
        if banded {
            desk.approve(bubble_target);
        }
        desk.edit(EditorialCommand::EditPage { page, edit });
        desk.run();
        assert_eq!(statuses(&desk, notes), [Pending; 2]);
        if banded {
            assert_eq!(desk.status(bubble_target), Approved);
        }
    }
}

/// Confirmar un campo obsoleto cambia la vigencia de sus entradas, no su
/// valor: el elemento se revisa otra vez.
#[test]
fn confirming_an_outdated_field_withdraws_the_review() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let id = desk.chain.note(P1);
    desk.edit_note(id, NoteEdit::Anchor(FieldEdit::Confirm));
    desk.edit_region(bubble, set_translation("una traducción"));
    desk.edit_region(bubble, set_source("corregida"));
    desk.run();
    let (region, note) = (ReviewTarget::Region(bubble), ReviewTarget::Note(id));
    let human = |desk: &Desk| desk.stale().iter().filter(|field| field.human).count();
    assert_eq!(human(&desk), 2);
    desk.approve(region);
    desk.approve(note);
    let shown = desk.note(id).anchor().value().clone();
    let outcome = desk.edit_note(id, NoteEdit::Anchor(FieldEdit::Confirm));
    assert_eq!(outcome.withdrawn, [note]);
    assert_eq!(desk.note(id).anchor().value(), &shown);
    let outcome = desk.edit_region(bubble, RegionEdit::Translation(OptionalFieldEdit::Confirm));
    assert_eq!(outcome.withdrawn, [region]);
    assert_eq!(human(&desk), 0);
    // Adoptar los textos obsoletos de la nota también la retira.
    desk.approve(note);
    for edit in [
        NoteEdit::Term(FieldEdit::Confirm),
        NoteEdit::Explanation(FieldEdit::Confirm),
    ] {
        assert_eq!(desk.edit_note(id, edit).withdrawn, [note]);
        desk.run();
        desk.approve(note);
    }
    assert!(desk.stale().is_empty());
}

#[test]
fn a_note_at_the_end_of_the_chapter_also_waits_for_that_section() {
    let mut desk = Desk::new();
    let id = desk.chain.note(P1);
    desk.edit_note(
        id,
        NoteEdit::Destination(OptionalFieldEdit::Set(NoteDestination::ChapterEnd)),
    );
    let target = ReviewTarget::Note(id);
    assert_eq!(desk.state(target).revision, Err(ReviewBlock::SceneOutdated));
    desk.run();
    desk.approve(target);
    // Otra nota al final cambia la sección, pero va detrás: esta entrada
    // conserva su número.
    let other = desk.chain.note(P2);
    let outcome = desk.edit_note(
        other,
        NoteEdit::Destination(OptionalFieldEdit::Set(NoteDestination::ChapterEnd)),
    );
    assert_eq!(outcome.withdrawn, []);
    assert_eq!(desk.status(target), EffectiveReview::AwaitingScene);
    desk.run();
    assert_eq!(desk.status(target), EffectiveReview::Approved);

    // Al volver la primera a su página, la segunda cambia de número en la
    // sección. En su página no cambia nada.
    let second = ReviewTarget::Note(other);
    desk.approve(second);
    let scene = unit_key(StageKind::Typeset, UnitScope::Page(desk.chain.pages[P2]));
    let page_scene = desk.unit(&scene).outputs;
    let outcome = desk.edit_note(
        id,
        NoteEdit::Destination(OptionalFieldEdit::Set(NoteDestination::Page)),
    );
    assert_eq!(outcome.withdrawn, [target]);
    assert_eq!(desk.status(second), EffectiveReview::AwaitingScene);
    desk.run();
    assert_eq!(desk.unit(&scene).outputs, page_scene);
    assert_eq!(desk.status(second), EffectiveReview::Pending);
    assert_eq!(desk.note(other).review().status(), ReviewStatus::Pending);
    second_run_does_nothing(&mut desk);
}

// ---------------------------------------------------------------------------
// B7. Retirada

/// Aprueba el globo, la otra región y la nota de la página 1.
fn approve_page(desk: &mut Desk) -> [ReviewTarget; 3] {
    let targets = [
        ReviewTarget::Region(desk.chain.bubble(P1)),
        ReviewTarget::Region(desk.chain.label(P1)),
        ReviewTarget::Note(desk.chain.note(P1)),
    ];
    for target in targets {
        desk.approve(target);
    }
    targets
}

/// Vuelve a aprobar los elementos retirados.
fn approve_page_again(desk: &mut Desk, targets: [ReviewTarget; 3]) -> [ReviewTarget; 3] {
    for target in targets {
        if desk.status(target) != EffectiveReview::Approved {
            desk.approve(target);
        }
    }
    targets
}

fn statuses<const N: usize>(desk: &Desk, targets: [ReviewTarget; N]) -> [EffectiveReview; N] {
    targets.map(|target| desk.status(target))
}

#[test]
fn an_edit_only_withdraws_what_changes_and_the_new_scene_decides_the_rest() {
    use EffectiveReview::{Approved, AwaitingScene, Pending};
    let mut desk = Desk::new();
    let targets = approve_page(&mut desk);
    let edited = targets[1];
    let label = desk.chain.label(P1);

    // Escena igual para los demás.
    let outcome = desk.edit_region(label, set_translation("¡PUM!"));
    assert_eq!(outcome.withdrawn, [edited]);
    assert_eq!(
        statuses(&desk, targets),
        [AwaitingScene, Pending, AwaitingScene]
    );
    desk.run();
    desk.reopen();
    assert_eq!(statuses(&desk, targets), [Approved, Pending, Approved]);
    second_run_does_nothing(&mut desk);
}

/// Cancela la ejecución en cuanto se confirma una unidad.
struct CancelAfter(UnitKey, CancellationToken);

impl ProgressSink for CancelAfter {
    fn emit(&self, event: ProgressEvent) {
        if event.unit == self.0 && event.state == UnitProgress::Confirmed {
            self.1.cancel();
        }
    }
}

#[test]
fn a_scene_that_changes_other_elements_withdraws_them() {
    use EffectiveReview::{Approved, AwaitingScene, Pending};
    let mut desk = Desk::with_config(|config| {
        config.set_stage_setting(StageKind::Typeset, COUPLED, "sí");
    });
    let targets = approve_page(&mut desk);
    let other_page = ReviewTarget::Region(desk.chain.bubble(P2));
    desk.approve(other_page);
    desk.edit_region(desk.chain.label(P1), set_translation("¡PUM!"));
    assert_eq!(
        statuses(&desk, targets),
        [AwaitingScene, Pending, AwaitingScene]
    );
    // Se retira en la confirmación de la escena, aunque la ejecución no
    // llegue a terminar.
    let options = desk.chain.authorized();
    let scene = unit_key(StageKind::Typeset, UnitScope::Page(desk.chain.pages[P1]));
    let sink = CancelAfter(scene, options.cancellation());
    let report = desk
        .orchestrator()
        .run_blocking(&mut desk.chain.project, &options, Some(&sink))
        .unwrap();
    assert!(report.cancelled);
    desk.reopen();
    assert_eq!(
        desk.region(desk.chain.bubble(P1)).review().status(),
        ReviewStatus::Pending
    );
    // La nota conserva su presentación.
    assert_eq!(statuses(&desk, targets), [Pending, Pending, Approved]);
    desk.run();
    assert_eq!(desk.status(other_page), Approved);
    second_run_does_nothing(&mut desk);
}

/// La revisión de una región incorpora la base de arte de su página (§4.4),
/// aunque lo que cambie sea la limpieza de otra región. La de una nota no.
#[test]
fn another_art_base_withdraws_the_regions_of_the_page() {
    use EffectiveReview::{Approved, Pending};
    let mut desk = Desk::new();
    let [_, label, note] = approve_page(&mut desk);
    let mask = painted(&desk, P1, "otro globo");
    let outcome = desk.edit_region(
        desk.chain.bubble(P1),
        RegionEdit::BubbleMask(OptionalFieldEdit::Set(mask)),
    );
    assert_eq!(
        outcome.withdrawn,
        [ReviewTarget::Region(desk.chain.bubble(P1))]
    );
    desk.run();
    assert_eq!(statuses(&desk, [label, note]), [Pending, Approved]);
}

#[test]
fn undo_recovers_an_identical_approval() {
    use EffectiveReview::{Approved, AwaitingScene, Pending};
    let mut desk = Desk::new();
    let targets = approve_page(&mut desk);
    let label = desk.chain.label(P1);

    // Sin recomponer entre medias la escena vuelve a ser la vigente.
    desk.edit_region(label, set_translation("¡PUM!"));
    let outcome = desk.undo();
    assert_eq!(outcome.withdrawn, []);
    assert_eq!(statuses(&desk, targets), [Approved; 3]);

    // Si se recompuso, espera a la escena siguiente.
    desk.redo();
    assert_eq!(desk.status(targets[1]), Pending);
    desk.run();
    desk.undo();
    assert_eq!(statuses(&desk, targets), [AwaitingScene; 3]);
    desk.run();
    desk.reopen();
    assert_eq!(statuses(&desk, targets), [Approved; 3]);
    second_run_does_nothing(&mut desk);
}

#[test]
fn undo_does_not_recover_an_approval_of_something_else() {
    use EffectiveReview::{Approved, AwaitingScene, Pending};
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let target = ReviewTarget::Region(bubble);
    desk.approve(target);
    let speaker = |desk: &mut Desk| {
        desk.edit_region(
            bubble,
            RegionEdit::Speaker(OptionalFieldEdit::Set(character())),
        )
    };

    // La escena no lee el personaje: sigue vigente y la aprobación vuelve ya.
    assert_eq!(speaker(&mut desk).withdrawn, [target]);
    assert_eq!(desk.undo().withdrawn, []);
    assert_eq!(desk.status(target), Approved);

    // Entre medias cambia el arte: al deshacer ya no es lo aprobado.
    desk.redo();
    let mask = painted(&desk, P1, "otro globo");
    desk.chain.edit(|writer| {
        writer.confirm_asset(&mask.asset)?;
        writer.update_region(bubble, |region| {
            let mask = mask_ref(&mask.asset, AssetRole::BubbleMask, MaskQuality::Usable);
            region.bubble_mask_mut().set_by_human(mask, None);
            Ok(())
        })
    });
    desk.run();
    let outcome = desk.undo();
    assert_eq!(outcome.withdrawn, [target]);
    assert_eq!(desk.status(target), Pending);
    assert_eq!(desk.region(bubble).review().status(), ReviewStatus::Pending);

    // Con la escena obsoleta al deshacer, la retira la escena nueva.
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let target = ReviewTarget::Region(bubble);
    desk.approve(target);
    desk.edit_region(bubble, set_translation("otra"));
    desk.chain
        .config
        .set_stage_setting(StageKind::Typeset, COUPLED, "sí");
    desk.undo();
    assert_eq!(desk.status(target), AwaitingScene);
    desk.run();
    assert_eq!(desk.status(target), Pending);
}

#[test]
fn a_page_without_lettering_is_confirmed_until_it_gains_a_region() {
    let mut desk = Desk::new();
    let page = desk.chain.pages[P2];
    let target = ReviewTarget::Page(page);
    assert_eq!(
        desk.state(target).revision,
        Err(ReviewBlock::PublishableRegions)
    );
    let seen = desk.revisions();
    let confirm = |revision| review(target, ReviewAction::Approve, revision);
    assert_blocked(
        desk.try_edit(&confirm(hash(1)), &seen),
        ReviewBlock::PublishableRegions,
    );

    // Descartar todo lo detectado la deja sin rotulación.
    let label = desk.chain.label(P2);
    for region in [desk.chain.bubble(P2), label] {
        desk.edit_region(region, RegionEdit::Kind(FieldEdit::Set(RegionKind::Ignore)));
    }
    desk.run();
    desk.approve(target);

    let create = |x| EditorialCommand::CreateRegion {
        page,
        geometry: box_at(x, 400.0, 100.0, 100.0),
        kind: RegionKind::DialogueBubble,
    };
    let outcome = desk.edit(create(300.0));
    assert_eq!(outcome.withdrawn, [target]);
    assert!(matches!(outcome.activated[..], [ElementRef::Region(_)]));
    assert_eq!(desk.status(target), EffectiveReview::Pending);
    // Deshacer la creación recupera la confirmación.
    let outcome = desk.undo();
    assert!(matches!(outcome.archived[..], [ElementRef::Region(_)]));
    assert_eq!(desk.status(target), EffectiveReview::Approved);

    // Volver a publicar una región descartada también la retira.
    let outcome = desk.edit_region(
        label,
        RegionEdit::Kind(FieldEdit::Set(RegionKind::NarrationBox)),
    );
    assert_eq!(outcome.withdrawn, [target]);
}

/// Página 2 con todo descartado y su confirmación «sin rotulación».
fn page_without_lettering(configure: impl FnOnce(&mut PipelineConfig)) -> (Desk, ReviewTarget) {
    let mut desk = Desk::with_config(configure);
    let page = desk.chain.pages[P2];
    for region in [desk.chain.bubble(P2), desk.chain.label(P2)] {
        desk.edit_region(region, RegionEdit::Kind(FieldEdit::Set(RegionKind::Ignore)));
    }
    desk.run();
    desk.approve(ReviewTarget::Page(page));
    (desk, ReviewTarget::Page(page))
}

/// La confirmación vale para una imagen de origen y una base de arte (§4.4).
#[test]
fn the_confirmation_without_lettering_is_of_an_art_and_an_origin() {
    use EffectiveReview::{Approved, AwaitingScene, Pending};
    // Otro arte con el mismo origen.
    let (mut desk, target) = page_without_lettering(|_| {});
    desk.edit_region(
        desk.chain.label(P2),
        RegionEdit::Geometry(FieldEdit::Set(box_at(600.0, 900.0, 120.0, 200.0))),
    );
    // Conserva la confirmación, pero espera a la escena para valer.
    assert_eq!(desk.status(target), AwaitingScene);
    let old = desk.chain.page(P2).page.no_lettering().unwrap();
    desk.run();
    assert_eq!(desk.status(target), Pending);
    assert_eq!(desk.chain.page(P2).page.no_lettering(), None);
    // La revisión anterior ya no sirve para confirmarla.
    let seen = desk.revisions();
    assert_stale_revision(desk.try_edit(&review(target, ReviewAction::Approve, old), &seen));
    assert_eq!(desk.chain.page(P2).page.no_lettering(), None);
    desk.approve(target);

    // Otro origen con el mismo arte.
    let (mut desk, target) = page_without_lettering(|config| {
        config.set_stage_setting(StageKind::Clean, FIXED_ART, "sí");
    });
    let page = desk.chain.pages[P2];
    let clean = unit_key(StageKind::Clean, UnitScope::Page(page));
    let art = desk.unit(&clean).outputs;
    let assets = desk.chain.project.assets();
    let source = assets.publish(page, "otra página".as_bytes()).unwrap();
    desk.chain.edit(|writer| {
        writer.confirm_asset(&source)?;
        let mut parts = writer.page(page)?.unwrap().into_parts();
        parts.source.fingerprint = source.fingerprint();
        writer.put_page(&Page::from_persisted(parts))
    });
    desk.run();
    assert_eq!(desk.unit(&clean).outputs, art);
    assert_eq!(desk.status(target), Pending);

    // Y sin cambios sigue valiendo.
    let (mut desk, target) = page_without_lettering(|_| {});
    second_run_does_nothing(&mut desk);
    assert_eq!(desk.status(target), Approved);
}

/// Un tratamiento `Ignore` propuesto no quita una región de la publicación;
/// confirmado por el editor sí (§2.4).
#[test]
fn only_a_confirmed_ignore_treatment_leaves_the_page_without_lettering() {
    let mut desk = Desk::new();
    let label = desk.chain.label(P2);
    let target = ReviewTarget::Page(desk.chain.pages[P2]);
    desk.edit_region(
        desk.chain.bubble(P2),
        RegionEdit::Kind(FieldEdit::Set(RegionKind::Ignore)),
    );
    desk.chain.edit_region(label, |region| {
        let _ = region.background_mut().propose(Proposal::new(
            BackgroundTreatment::Ignore,
            AutomaticProvenance::Model,
        ));
    });
    desk.run();
    let region = desk.region(label);
    assert_eq!(*region.kind().value(), RegionKind::BackgroundText);
    assert_eq!(
        region.background().value(),
        Some(&BackgroundTreatment::Ignore)
    );
    assert_eq!(
        desk.state(target).revision,
        Err(ReviewBlock::PublishableRegions)
    );
    desk.edit_region(label, RegionEdit::Background(OptionalFieldEdit::Confirm));
    desk.run();
    desk.approve(target);
}

#[test]
fn a_new_detection_withdraws_the_confirmation_without_lettering() {
    let mut desk = Desk::new();
    let page = desk.chain.pages[P2];
    for region in [desk.chain.bubble(P2), desk.chain.label(P2)] {
        desk.edit_region(region, RegionEdit::Kind(FieldEdit::Set(RegionKind::Ignore)));
    }
    desk.run();
    desk.approve(ReviewTarget::Page(page));
    // El detector nuevo encuentra otro globo. Sin componer después: basta con
    // confirmar la detección.
    let config = &mut desk.chain.config;
    config.set_stage_setting(StageKind::Detect, "globos", "1");
    let mut orchestrator = desk.orchestrator();
    orchestrator.register_shared(TestDriver::new(StageKind::BubbleSeg, |_| {
        Err(StageError::Rejected)
    }));
    let options = desk.chain.authorized();
    orchestrator
        .run_blocking(&mut desk.chain.project, &options, None)
        .unwrap();
    desk.reopen();
    assert_eq!(desk.chain.page(P2).regions.len(), 3);
    assert_eq!(desk.chain.page(P2).page.no_lettering(), None);
}

#[test]
fn a_run_withdraws_reviews_that_another_writer_left_outdated() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let label = desk.chain.label(P1);
    desk.approve(ReviewTarget::Region(label));
    desk.chain.edit_region(bubble, |region| {
        region.approve(hash(9), hash(9)).unwrap();
        region.translation_mut().confirm_by_human(None).unwrap();
    });
    let report = desk.run();
    desk.reopen();
    // Solo se escribe esa retirada y su marca: nada se ejecuta.
    assert_eq!(desk.chain.log.take(), [], "{report:?}");
    let region = desk.region(bubble);
    assert_eq!(region.review().status(), ReviewStatus::Pending);
    assert!(region.issues().contains(&Issue::StaleHumanField));
    assert_eq!(
        desk.status(ReviewTarget::Region(label)),
        EffectiveReview::Approved
    );
    second_run_does_nothing(&mut desk);
}

#[test]
fn a_run_marks_what_a_new_series_version_leaves_outdated() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    desk.edit_region(bubble, set_translation("a mano"));
    desk.run();
    desk.approve(ReviewTarget::Region(bubble));
    desk.chain.log.take();
    adopt_series(&mut desk.chain.project, &desk.chain.series_path, |writer| {
        writer.set_style(&StyleGuide {
            target: TargetLanguage::EuropeanSpanish,
            ..StyleGuide::default()
        })
    });
    desk.run();
    let region = desk.region(bubble);
    assert!(region.issues().contains(&Issue::StaleHumanField));
    assert_eq!(region.review().status(), ReviewStatus::Pending);
    let region = desk.region(desk.chain.label(P1));
    assert!(region.issues().contains(&Issue::StaleTranslation));
    // Nada remoto se envió, y repetir no hace nada.
    assert!(
        desk.chain
            .log
            .take()
            .iter()
            .all(|key| !key.stage.is_remote())
    );
    second_run_does_nothing(&mut desk);
}

// ---------------------------------------------------------------------------
// Crear, archivar, restaurar y resolver conflictos

#[test]
fn created_elements_are_human_and_undone_by_archiving() {
    let mut desk = Desk::new();
    let page = desk.chain.pages[P1];
    let outcome = desk.edit(EditorialCommand::CreateRegion {
        page,
        geometry: box_at(300.0, 400.0, 100.0, 100.0),
        kind: RegionKind::NarrationBox,
    });
    let [ElementRef::Region(id)] = outcome.activated[..] else {
        panic!("{outcome:?}");
    };
    let region = desk.region(id);
    assert!(region.geometry().is_protected() && region.kind().is_protected());
    assert!(desk.stale().is_empty());
    // Entre el globo y el SFX según el orden de lectura.
    assert_eq!(region.reading_order(), 1);
    let outcome = desk.edit(EditorialCommand::CreatePanel {
        page,
        geometry: box_at(0.0, 0.0, 500.0, 500.0),
    });
    assert!(matches!(outcome.activated[..], [ElementRef::Panel(_)]));
    assert!(desk.stale().is_empty());
    desk.undo();
    let outcome = desk.undo();
    assert_eq!(outcome.archived, [ElementRef::Region(id)]);
    desk.redo();
    assert_eq!(desk.region(id), region);
}

#[test]
fn archiving_takes_the_notes_and_the_sequence_and_is_undone() {
    let mut desk = Desk::new();
    let page = desk.chain.pages[P1];
    let (bubble, label) = (desk.chain.bubble(P1), desk.chain.label(P1));
    let note = desk.chain.note(P1);
    desk.edit(EditorialCommand::EditPage {
        page,
        edit: PageEdit::RegionSequence(vec![label, bubble]),
    });
    let start = desk.content();
    let outcome = desk.edit(EditorialCommand::ArchiveRegion(bubble));
    assert_eq!(
        outcome.archived.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([ElementRef::Region(bubble), ElementRef::Note(note)])
    );
    assert_eq!(desk.chain.page(P1).page.region_sequence(), [label]);
    desk.undo();
    assert_eq!(desk.content(), start);

    let panel = desk.chain.page(P1).panels[0].id();
    desk.edit_region(bubble, RegionEdit::Panel(OptionalFieldEdit::Confirm));
    let start = desk.content();
    desk.edit(EditorialCommand::ArchivePanel(panel));
    assert!(desk.region(bubble).panel_id().is_unset());
    desk.undo();
    assert_eq!(desk.content(), start);
}

#[test]
fn an_archived_panel_does_not_come_back_by_itself() {
    let mut desk = Desk::new();
    let panel = desk.chain.page(P1).panels[0].id();
    desk.edit(EditorialCommand::ArchivePanel(panel));
    desk.run();
    assert!(desk.chain.page(P1).panels.is_empty());
    let bubble = desk.region(desk.chain.bubble(P1));
    assert!(bubble.panel_id().is_unset());
}

/// El editor archiva una viñeta mal detectada y dibuja las correctas encima.
/// Repetir la detección mala no la recupera ni pregunta nada (§4.4). Si la
/// detección mejora, se empareja con lo dibujado.
#[test]
fn drawing_over_a_dismissed_panel_and_detecting_again() {
    let mut desk = Desk::new();
    let page = desk.chain.pages[P1];
    let wrong = desk.chain.page(P1).panels[0].id();
    desk.edit(EditorialCommand::ArchivePanel(wrong));
    assert_eq!(dismissed(&desk), [wrong]);
    let mut drawn = Vec::new();
    for y in [0.0, 750.0] {
        let outcome = desk.edit(EditorialCommand::CreatePanel {
            page,
            geometry: box_at(0.0, y, 1000.0, 750.0),
        });
        drawn.extend(outcome.activated);
    }
    let panels = |desk: &Desk| -> Vec<ElementRef> {
        let page = desk.chain.page(P1);
        let ids = page
            .panels
            .iter()
            .map(|panel| ElementRef::Panel(panel.id()));
        ids.collect()
    };
    let conflicts = |desk: &Desk| desk.chain.project.conflicts(page).unwrap().0.panels.len();
    let before = desk.chain.page(P1).panels;
    let order = unit_key(StageKind::PanelsOrder, UnitScope::Page(page));
    let mut seen = Vec::new();
    for round in ["otra", "otra-2", "otra-3", "mejor"] {
        let config = &mut desk.chain.config;
        if round == "mejor" {
            // El doble devuelve entonces las dos viñetas que se dibujaron.
            config.set_stage_setting(StageKind::PanelsOrder, "viñetas", "2");
        }
        config.set_version(StageVersion::new(StageKind::PanelsOrder, round, "", "", ""));
        desk.run();
        desk.reopen();
        assert!(desk.chain.log.take().contains(&order), "{round}");
        seen.push(conflicts(&desk));
        assert_eq!(panels(&desk), drawn, "{round}");
        // Tampoco cambian su geometría ni su procedencia.
        assert_eq!(desk.chain.page(P1).panels, before, "{round}");
        assert_eq!(dismissed(&desk), [wrong], "{round}");
    }
    assert_eq!(seen, [0, 0, 0, 0]);
}

fn dismissed(desk: &Desk) -> Vec<PanelId> {
    let page = desk.chain.pages[P1];
    let panels = desk.chain.project.dismissed_panels(page).unwrap().0;
    panels.iter().map(|panel| panel.id()).collect()
}

/// Archivar un elemento con un conflicto pendiente descarta sus propuestas:
/// se repite la detección local que las propuso, también al deshacer.
#[test]
fn archiving_an_element_in_conflict_repeats_its_detection() {
    let mut desk = Desk::new();
    let page = desk.chain.pages[P1];
    let bubble = split_bubble(&mut desk);
    let detect = unit_key(StageKind::Detect, UnitScope::Page(page));
    let previous = desk.unit(&detect);
    desk.edit(EditorialCommand::ArchiveRegion(bubble));
    let unit = desk.unit(&detect);
    assert_eq!(unit.state.status, UnitStatus::Pending);
    assert_eq!(
        (unit.outputs, unit.result),
        (previous.outputs, previous.result)
    );
    desk.run();
    assert!(desk.chain.log.take().contains(&detect));
    assert_eq!(desk.unit(&detect).state.status, UnitStatus::Current);

    let mut desk = Desk::new();
    let (page, panel) = split_panel(&mut desk);
    let order = unit_key(StageKind::PanelsOrder, UnitScope::Page(page));
    desk.edit(EditorialCommand::ArchivePanel(panel));
    assert_eq!(desk.unit(&order).state.status, UnitStatus::Pending);
    let detect = unit_key(StageKind::Detect, UnitScope::Page(page));
    assert_eq!(desk.unit(&detect).state.status, UnitStatus::Current);
    desk.run();
    assert!(desk.chain.log.take().contains(&order));
}

/// Al archivar una viñeta, sus regiones se vuelven a asociar a la que las
/// contiene. Si no tenía ninguna no se repite nada.
#[test]
fn archiving_a_panel_repeats_the_order_only_if_it_had_regions() {
    let mut desk = Desk::with_config(|config| {
        config.set_stage_setting(StageKind::PanelsOrder, "viñetas", NESTED);
    });
    let page = desk.chain.pages[P1];
    let bubble = desk.chain.bubble(P1);
    let order = unit_key(StageKind::PanelsOrder, UnitScope::Page(page));
    let inner = *desk.region(bubble).panel_id().value().unwrap();
    let outer = *desk
        .region(desk.chain.label(P1))
        .panel_id()
        .value()
        .unwrap();
    assert_ne!(inner, outer);

    // Una viñeta sin regiones.
    let outcome = desk.edit(EditorialCommand::CreatePanel {
        page,
        geometry: box_at(700.0, 100.0, 200.0, 200.0),
    });
    let [ElementRef::Panel(empty)] = outcome.activated[..] else {
        panic!("se esperaba una viñeta: {outcome:?}");
    };
    desk.run();
    desk.chain.log.take();
    desk.edit(EditorialCommand::ArchivePanel(empty));
    assert_eq!(desk.unit(&order).state.status, UnitStatus::Current);

    let before = (desk.content(), desk.unit(&order).state);
    desk.edit(EditorialCommand::ArchivePanel(inner));
    assert!(desk.region(bubble).panel_id().is_unset());
    assert_eq!(desk.unit(&order).state.status, UnitStatus::Pending);
    // Deshacer repone la asociación y la unidad.
    desk.undo();
    assert_eq!((desk.content(), desk.unit(&order).state), before);
    desk.redo();
    assert_eq!(desk.unit(&order).state.status, UnitStatus::Pending);
    desk.run();
    assert!(desk.chain.log.take().contains(&order));
    assert_eq!(desk.region(bubble).panel_id().value(), Some(&outer));
    let panels = desk.chain.page(P1).panels;
    assert_eq!(
        panels.iter().map(|panel| panel.id()).collect::<Vec<_>>(),
        [outer]
    );
    assert_eq!(
        dismissed(&desk).into_iter().collect::<BTreeSet<_>>(),
        BTreeSet::from([empty, inner])
    );
    second_run_does_nothing(&mut desk);
}

/// Sin restaurar, un elemento archivado fuera de la pila la dejaría detenida.
#[test]
fn restoring_an_archived_element_unblocks_undo() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let note = desk.chain.note(P1);
    let before = desk.region(bubble);
    desk.edit_region(bubble, set_translation("a mano"));
    desk.chain.edit(|writer| {
        writer.archive_note(note)?;
        writer.archive_region(bubble)
    });
    let error = desk.try_undo().unwrap_err();
    // El error señala el elemento.
    assert!(
        matches!(
            error,
            PipelineError::Store(StoreError::LaterChange {
                element: ElementRef::Region(id),
                ..
            }) if id == bubble
        ),
        "{error:?}"
    );
    let archived_edit = EditorialCommand::EditRegion {
        region: bubble,
        edit: set_translation("otra"),
    };
    let seen = desk.revisions();
    let error = desk.try_edit(&archived_edit, &seen).unwrap_err();
    assert!(
        matches!(
            error,
            PipelineError::Element {
                element: ElementRef::Region(id),
                error: StoreError::Archived { .. },
            } if id == bubble
        ),
        "{error:?}"
    );

    // La nota necesita antes su región.
    let error = desk
        .try_edit(&EditorialCommand::RestoreNote(note), &seen)
        .unwrap_err();
    assert!(
        matches!(error, PipelineError::Store(StoreError::InvalidReference(_))),
        "{error:?}"
    );
    let outcome = desk.edit(EditorialCommand::RestoreRegion(bubble));
    assert_eq!(outcome.activated, [ElementRef::Region(bubble)]);
    let outcome = desk.edit(EditorialCommand::RestoreNote(note));
    assert_eq!(outcome.activated, [ElementRef::Note(note)]);
    // Restaurar no entra en la pila: se puede seguir deshaciendo.
    assert_eq!(desk.undoable(), 1);
    desk.undo();
    assert_eq!(desk.region(bubble).translation(), before.translation());

    let seen = desk.revisions();
    let error = desk
        .try_edit(&EditorialCommand::RestoreRegion(bubble), &seen)
        .unwrap_err();
    assert!(
        matches!(
            error,
            PipelineError::Element {
                error: StoreError::NotArchived { .. },
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn a_restored_panel_and_a_restored_approval_are_checked_again() {
    let mut desk = Desk::new();
    let panel = desk.chain.page(P1).panels[0].id();
    let label = desk.chain.label(P1);
    let target = ReviewTarget::Region(label);
    desk.approve(target);
    desk.chain.edit(|writer| writer.archive_region(label));
    desk.run();
    desk.edit(EditorialCommand::RestoreRegion(label));
    // La escena se compuso sin la región: la aprobación espera otra.
    assert_eq!(desk.status(target), EffectiveReview::AwaitingScene);
    desk.run();
    assert_eq!(desk.status(target), EffectiveReview::Approved);

    desk.edit(EditorialCommand::ArchivePanel(panel));
    assert_eq!(dismissed(&desk), [panel]);
    let undoable = desk.undoable();
    let outcome = desk.edit(EditorialCommand::RestorePanel(panel));
    assert_eq!(outcome.activated, [ElementRef::Panel(panel)]);
    // Retira el descarte y no entra en la pila de deshacer.
    assert_eq!(dismissed(&desk), []);
    assert_eq!(desk.undoable(), undoable);
}

/// Una detección nueva parte el globo en dos: conflicto pendiente.
fn split_bubble(desk: &mut Desk) -> RegionId {
    use musubi_domain::reconcile::RegionDetection;
    let bubble = desk.chain.bubble(P1);
    let page = desk.chain.pages[P1];
    let detections = [
        ([100.0, 100.0, 100.0, 150.0], RegionKind::DialogueBubble),
        ([200.0, 100.0, 100.0, 150.0], RegionKind::DialogueBubble),
        ([600.0, 1000.0, 120.0, 200.0], RegionKind::SfxFloating),
    ]
    .map(|([x, y, width, height], kind)| RegionDetection {
        geometry: Proposal::new(box_at(x, y, width, height), AutomaticProvenance::Model),
        kind: Proposal::new(kind, AutomaticProvenance::Model),
    });
    // El globo tiene una decisión del editor: no se reemplaza solo.
    desk.edit_region(bubble, set_translation("a mano"));
    let precondition = desk.revisions().expect_all_pipeline();
    desk.chain
        .project
        .commit(precondition, &command("test.detect"), |writer| {
            let mut ids = musubi_store::SystemIdGenerator::new()?;
            let changes = writer.reconcile_regions(page, detections.to_vec(), &mut ids)?;
            assert_eq!(changes.conflicts.len(), 1);
            Ok(())
        })
        .unwrap();
    bubble
}

#[test]
fn conflicts_are_resolved_reported_and_undone() {
    let mut desk = Desk::new();
    let bubble = split_bubble(&mut desk);
    let note = desk.chain.note(P1);
    let page = desk.chain.pages[P1];
    let conflicts = |desk: &Desk| desk.chain.project.conflicts(page).unwrap().0;
    let start = (desk.content(), conflicts(&desk));
    assert_eq!(start.1.regions.len(), 1);

    let resolve = |resolution| EditorialCommand::ResolveRegionConflict {
        region: bubble,
        resolution,
    };
    desk.edit(resolve(ConflictResolution::KeepExisting));
    assert!(conflicts(&desk).regions.is_empty());
    desk.undo();
    assert_eq!((desk.content(), conflicts(&desk)), start);

    let outcome = desk.edit(resolve(ConflictResolution::AcceptDetections));
    assert_eq!(
        outcome.archived.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([ElementRef::Region(bubble), ElementRef::Note(note)])
    );
    assert_eq!(outcome.activated.len(), 2);
    assert!(conflicts(&desk).regions.is_empty());
    desk.undo();
    assert_eq!((desk.content(), conflicts(&desk)), start);
}

/// Una detección nueva parte en dos una viñeta del editor.
fn split_panel(desk: &mut Desk) -> (PageId, PanelId) {
    use musubi_domain::reconcile::PanelDetection;
    let page = desk.chain.pages[P1];
    let panel = desk.chain.page(P1).panels[0].id();
    desk.edit(EditorialCommand::EditPanel {
        panel,
        geometry: FieldEdit::Confirm,
    });
    let halves = [0.0, 500.0].map(|x| PanelDetection {
        geometry: Proposal::new(box_at(x, 0.0, 500.0, 1500.0), AutomaticProvenance::Model),
    });
    let precondition = desk.revisions().expect_all_pipeline();
    desk.chain
        .project
        .commit(precondition, &command("test.detect"), |writer| {
            let mut ids = musubi_store::SystemIdGenerator::new()?;
            writer.reconcile_panels(page, halves.to_vec(), &mut ids)?;
            Ok(())
        })
        .unwrap();
    (page, panel)
}

#[test]
fn panel_conflicts_are_resolved_and_undone() {
    let mut desk = Desk::new();
    let (page, panel) = split_panel(&mut desk);
    let conflicts = |desk: &Desk| desk.chain.project.conflicts(page).unwrap().0;
    let start = (desk.content(), conflicts(&desk));
    assert_eq!(start.1.panels.len(), 1);

    for (resolution, created) in [
        (ConflictResolution::KeepExisting, 0),
        (ConflictResolution::AcceptDetections, 2),
    ] {
        let outcome = desk.edit(EditorialCommand::ResolvePanelConflict { panel, resolution });
        assert_eq!(outcome.activated.len(), created);
        let archived = outcome.archived.contains(&ElementRef::Panel(panel));
        assert_eq!(archived, created > 0);
        assert!(conflicts(&desk).panels.is_empty());
        desk.undo();
        assert_eq!((desk.content(), conflicts(&desk)), start);
    }
}

// ---------------------------------------------------------------------------
// Ediciones y ejecuciones

#[test]
fn an_edit_during_a_run_wins_and_its_scene_is_composed_again() {
    let mut desk = Desk::new();
    let targets = approve_page(&mut desk);
    let label = desk.chain.label(P1);
    let bubble = desk.chain.bubble(P1);
    desk.edit_region(label, set_translation("primera"));
    let (started, gate) = (Gate::new(), Gate::new());
    let mut orchestrator = desk.orchestrator();
    orchestrator.register_shared(typeset_driver(
        &desk.chain.log,
        Some((Arc::clone(&started), Arc::clone(&gate))),
    ));
    let options = desk.chain.authorized();
    let root = desk.chain.root.clone();
    let editor = desk.orchestrator();
    let report = std::thread::scope(|scope| {
        let run = scope.spawn(|| {
            orchestrator
                .run_blocking(&mut desk.chain.project, &options, None)
                .unwrap()
        });
        assert!(started.wait(Duration::from_secs(30)));
        // Desktop edita desde otra apertura mientras se compone la página.
        let (mut other, _) = Project::open(&root).unwrap();
        let seen = other.revisions().unwrap();
        let command = EditorialCommand::EditRegion {
            region: bubble,
            edit: set_translation("segunda"),
        };
        let outcome = editor.edit(&mut other, &command, &seen).unwrap();
        // Su globo y la nota que lo lee (§4.4).
        assert_eq!(outcome.withdrawn, [targets[0], targets[2]]);
        gate.release();
        run.join().unwrap()
    });
    desk.reopen();
    assert_eq!(
        plain(desk.region(bubble).translation().value().unwrap()),
        "segunda"
    );
    let executed = desk.chain.log.take();
    assert!(executed.iter().all(|key| !key.stage.is_remote()));
    // La escena que se componía no se confirmó con las entradas de antes.
    let scene = unit_key(StageKind::Typeset, UnitScope::Page(desk.chain.pages[P1]));
    let composed = executed.iter().filter(|key| **key == scene).count();
    assert_eq!(composed, 1);
    assert_ne!(report.outcome_for(&scene), Some(UnitOutcome::Executed));
    desk.run();
    // Las dos regiones se editaron, y con el globo cambió lo que lee la nota.
    assert_eq!(statuses(&desk, targets), [EffectiveReview::Pending; 3]);
    second_run_does_nothing(&mut desk);
}

/// Mientras una ejecución compone otra escena de la página, otra apertura
/// aprueba la que ve. La escena confirmada después retira esa aprobación.
#[test]
fn an_approval_given_while_another_scene_is_confirmed_is_checked() {
    let mut desk = Desk::new();
    let target = ReviewTarget::Region(desk.chain.bubble(P1));
    let other = ReviewTarget::Region(desk.chain.bubble(P2));
    let revision = desk.state(target).revision.unwrap();
    let editor = desk.orchestrator();
    let config = &mut desk.chain.config;
    config.set_stage_setting(StageKind::Typeset, COUPLED, "sí");
    let (started, gate) = (Gate::new(), Gate::new());
    let mut orchestrator = desk.orchestrator();
    orchestrator.register_shared(typeset_driver(
        &desk.chain.log,
        Some((Arc::clone(&started), Arc::clone(&gate))),
    ));
    let options = desk.chain.authorized();
    let root = desk.chain.root.clone();
    let report = std::thread::scope(|scope| {
        let run = scope.spawn(|| {
            orchestrator
                .run_blocking(&mut desk.chain.project, &options, None)
                .unwrap()
        });
        assert!(started.wait(Duration::from_secs(30)));
        let (mut second, _) = Project::open(&root).unwrap();
        let (states, seen) = editor.review_states(&second, &[target]).unwrap();
        assert_eq!(states[0].revision, Ok(revision));
        let approve = review(target, ReviewAction::Approve, revision);
        editor.edit(&mut second, &approve, &seen).unwrap();
        let (states, _) = editor.review_states(&second, &[target]).unwrap();
        assert_eq!(states[0].status, EffectiveReview::Approved);
        gate.release();
        run.join().unwrap()
    });
    assert_eq!(report.failed, 0);
    desk.reopen();
    let scene = unit_key(StageKind::Typeset, UnitScope::Page(desk.chain.pages[P1]));
    assert_eq!(report.outcome_for(&scene), Some(UnitOutcome::Executed));
    assert_eq!(
        desk.region(desk.chain.bubble(P1)).review().status(),
        ReviewStatus::Pending
    );
    assert_eq!(desk.status(other), EffectiveReview::Pending);
    second_run_does_nothing(&mut desk);
}

#[test]
fn undo_and_redo_between_runs_never_send_anything_again() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let approved = ReviewTarget::Region(desk.chain.bubble(P2));
    desk.approve(approved);
    desk.edit_region(bubble, set_source("corregida"));
    desk.edit_region(bubble, set_translation("a mano"));
    let edited = desk.content();
    let steps: [fn(&mut Desk) -> EditOutcome; 4] = [Desk::undo, Desk::undo, Desk::redo, Desk::redo];
    for step in steps {
        step(&mut desk);
        desk.run();
        assert!(
            desk.chain
                .log
                .take()
                .iter()
                .all(|key| !key.stage.is_remote())
        );
        second_run_does_nothing(&mut desk);
    }
    let region = desk.region(bubble);
    let expected = edited.pages[P1]
        .regions
        .iter()
        .find(|region| region.id() == bubble)
        .unwrap();
    assert_eq!(region.source_text(), expected.source_text());
    assert_eq!(region.translation(), expected.translation());
    assert_eq!(desk.status(approved), EffectiveReview::Approved);
}

#[test]
fn errors_of_a_command_do_not_show_editorial_text() {
    let mut desk = Desk::new();
    let bubble = desk.chain.bubble(P1);
    let secret = "texto muy privado";
    let command = EditorialCommand::EditRegion {
        region: bubble,
        edit: set_translation(secret),
    };
    assert!(!format!("{command:?}").contains(secret));
    assert_eq!(command.name(), "edit.region.translation.set");
    let (_, seen) = desk.chain.project.page(desk.chain.pages[P2]).unwrap();
    let error = desk.try_edit(&command, &seen).unwrap_err();
    assert!(!format!("{error:?} {error}").contains(secret));
    let output = SceneOutput {
        asset: *desk.chain.page(P1).page.source(),
        bytes: secret.as_bytes().to_vec(),
    };
    assert!(!format!("{output:?}").contains(secret));
}

/// Coste de editar y revisar un capítulo de 40 páginas con 10 regiones cada
/// una.
///
/// `cargo test --release -p musubi-pipeline --test editorial -- --ignored --nocapture`
#[test]
#[ignore = "medición manual"]
fn measure_editing_a_large_chapter() {
    const ROUNDS: u32 = 10;
    let mut desk = Desk::large(40, |_| {});
    let bubble = desk.chain.bubble(P1);
    let orchestrator = desk.orchestrator();
    let seen = |desk: &Desk| desk.revisions();
    let mut times: BTreeMap<&str, Duration> = BTreeMap::new();
    let mut time = |name: &'static str, start: Instant| {
        *times.entry(name).or_default() += start.elapsed();
    };
    let all: Vec<ReviewTarget> = desk
        .content()
        .pages
        .iter()
        .flat_map(|page| &page.regions)
        .map(|region| ReviewTarget::Region(region.id()))
        .collect();
    assert_eq!(all.len(), 400);
    for round in 0..ROUNDS {
        let project = &mut desk.chain.project;
        let start = Instant::now();
        let (states, revisions) = orchestrator.review_states(project, &all).unwrap();
        time("review_states de 400 regiones", start);
        let start = Instant::now();
        let target = ReviewTarget::Region(bubble);
        orchestrator.review_states(project, &[target]).unwrap();
        time("review_states de una región", start);
        let state = states.iter().find(|state| state.target == target).unwrap();
        let command = review(target, ReviewAction::Approve, state.revision.unwrap());
        let start = Instant::now();
        orchestrator.edit(project, &command, &revisions).unwrap();
        time("aprobar", start);
        let edit = EditorialCommand::EditRegion {
            region: bubble,
            edit: set_translation(&format!("edición {round}")),
        };
        let revisions = seen(&desk);
        let project = &mut desk.chain.project;
        let start = Instant::now();
        let outcome = orchestrator.edit(project, &edit, &revisions).unwrap();
        time("editar", start);
        for target in [outcome.revision, revisions_before(outcome.revision)] {
            let revisions = seen(&desk);
            let project = &mut desk.chain.project;
            let start = Instant::now();
            orchestrator.undo(project, target, &revisions).unwrap();
            time("deshacer", start);
        }
    }
    for (name, total) in &times {
        let count = if *name == "deshacer" {
            2 * ROUNDS
        } else {
            ROUNDS
        };
        println!("{name}: {:?}", *total / count);
    }
}

fn revisions_before(revision: ProjectRevision) -> ProjectRevision {
    ProjectRevision::new(revision.get() - 1).unwrap()
}
