//! La base rechaza vínculos inválidos y revisiones de partida obsoletas.
//! Ninguna confirmación rechazada deja cambios (S1.2).

mod common;

use std::num::NonZeroU32;

use common::{Fixture, command, fixture, hash};
use musubi_domain::{
    AssetRole, AutomaticProvenance, CulturalNote, EditorialText, ElementRef, MaskExtent,
    MaskQuality, NoteAnchor, NoteDisposition, NoteId, Page, PageContent, PageId, Panel, Proposal,
    ProposalOutcome, ReferenceError, RegionGeometry, RegionId, ResolutionOrigin, StageKind,
    TextRegion, Tracked, UnitScope, UnitState, UnitStatus,
};
use musubi_store::{
    ChapterWriter, ConstraintKind, Precondition, ProjectRevision, RevisionScope, StoreError,
};

fn current(fixture: &Fixture) -> Precondition {
    fixture.project.revisions().unwrap().expect_all()
}

/// Aplica `edit` y comprueba que falla con `expected` sin cambiar nada.
fn assert_rejected(
    fixture: &mut Fixture,
    expected: StoreError,
    edit: impl FnOnce(&mut ChapterWriter<'_>) -> Result<(), StoreError>,
) {
    let revision = fixture.project.revision().unwrap();
    let history = fixture.project.history().unwrap().len();
    let units = fixture.project.unit_states().unwrap();
    let precondition = current(fixture);
    let error = fixture
        .project
        .commit(precondition, &command("test.edit"), edit)
        .unwrap_err();
    assert_eq!(error, expected);
    assert_eq!(fixture.project.revision().unwrap(), revision);
    assert_eq!(fixture.project.history().unwrap().len(), history);
    assert_eq!(fixture.project.load().unwrap().0, fixture.content);
    assert_eq!(fixture.project.unit_states().unwrap(), units);
}

const FOREIGN_KEY: StoreError = StoreError::Constraint {
    constraint: ConstraintKind::ForeignKey,
};
const CHECK: StoreError = StoreError::Constraint {
    constraint: ConstraintKind::Check,
};

#[test]
fn a_region_cannot_join_a_panel_of_another_page() {
    let mut fixture = fixture();
    let panel_of_page_1 = fixture.content.pages[0].panels[0].id();
    let mut region = fixture.content.pages[1].regions[0].clone();
    region.panel_id_mut().set_by_human(panel_of_page_1, None);
    assert_rejected(&mut fixture, FOREIGN_KEY, |writer| {
        writer.put_region(&region)
    });
}

#[test]
fn a_note_cannot_reference_a_missing_region() {
    let mut fixture = fixture();
    let chapter = fixture.content.chapter.id;
    let missing = RegionId::generate(&mut fixture.ids);
    let note = CulturalNote::new(
        NoteId::generate(&mut fixture.ids),
        chapter,
        missing,
        Tracked::human(EditorialText::new("término"), None),
        Tracked::human(EditorialText::new("N. del T.: explicación."), None),
        Tracked::human(NoteAnchor::Background { region_id: missing }, None),
        Tracked::human(NoteDisposition::Included, None),
    )
    .unwrap();
    assert_rejected(&mut fixture, FOREIGN_KEY, |writer| writer.put_note(&note));
}

#[test]
fn a_mask_cannot_use_an_asset_of_another_page() {
    let mut fixture = fixture();
    let foreign = fixture.asset("text-mask-1");
    let mut region = fixture.content.pages[1].regions[0].clone();
    region.text_mask_mut().set_by_human(
        common::mask_ref(
            &foreign,
            AssetRole::TextMask,
            MaskExtent::FullPage,
            MaskQuality::Usable,
        ),
        None,
    );
    assert_rejected(&mut fixture, CHECK, |writer| writer.put_region(&region));
}

#[test]
fn a_patch_cannot_paint_with_an_asset_of_another_page() {
    let mut fixture = fixture();
    let mut patch = fixture.content.patches[1];
    let foreign = fixture.asset("source-2");
    patch.action =
        musubi_domain::PatchAction::Paint(common::asset_ref(&foreign, AssetRole::PatchPaint));
    assert_rejected(&mut fixture, CHECK, |writer| writer.put_patch(&patch));
}

#[test]
fn an_unconfirmed_asset_cannot_be_referenced() {
    let mut fixture = fixture();
    let page_id = fixture.page_id(1);
    let unconfirmed = fixture
        .project
        .assets()
        .publish(page_id, b"sin confirmar")
        .unwrap();
    let mut region = fixture.content.pages[1].regions[0].clone();
    region.bubble_mask_mut().set_by_human(
        common::mask_ref(
            &unconfirmed,
            AssetRole::BubbleMask,
            MaskExtent::FullPage,
            MaskQuality::Usable,
        ),
        None,
    );
    assert_rejected(&mut fixture, FOREIGN_KEY, |writer| {
        writer.put_region(&region)
    });
}

#[test]
fn a_sequence_cannot_contain_a_region_of_another_page() {
    let mut fixture = fixture();
    let mut page = fixture.content.pages[0].page.clone();
    let foreign = fixture.content.pages[1].regions[0].id();
    page.set_region_sequence_by_human(vec![foreign]);
    assert_rejected(&mut fixture, FOREIGN_KEY, |writer| writer.put_page(&page));
}

#[test]
fn referenced_regions_and_panels_cannot_be_removed() {
    let mut fixture = fixture();
    // La región 0 de la página 1 origina una nota y está en la secuencia.
    let noted = fixture.content.pages[0].regions[0].id();
    assert_rejected(&mut fixture, FOREIGN_KEY, |writer| {
        writer.remove_region(noted)
    });
    // La viñeta 0 la usa una región y la secuencia.
    let panel = fixture.content.pages[0].panels[0].id();
    assert_rejected(&mut fixture, FOREIGN_KEY, |writer| {
        writer.remove_panel(panel)
    });
}

#[test]
fn page_numbers_and_identities_are_unique() {
    let mut fixture = fixture();
    let page_id = PageId::generate(&mut fixture.ids);
    let source = fixture
        .project
        .assets()
        .publish(page_id, b"tercera")
        .unwrap();
    let page = Page::new(
        page_id,
        fixture.content.chapter.id,
        NonZeroU32::new(1).unwrap(),
        common::dimensions(),
        ResolutionOrigin::Declared,
        common::asset_ref(&source, AssetRole::SourceImage),
    );
    let content = PageContent {
        page,
        panels: Vec::new(),
        regions: Vec::new(),
    };
    assert_rejected(
        &mut fixture,
        StoreError::Constraint {
            constraint: ConstraintKind::Unique,
        },
        |writer| {
            writer.confirm_asset(&source)?;
            writer.insert_page_content(&content)
        },
    );

    // Una región no cambia de página conservando su ID.
    let mut moved = fixture.content.pages[1].regions[0].clone().into_parts();
    moved.page_id = fixture.page_id(0);
    let moved = TextRegion::from_persisted(moved).unwrap();
    assert_rejected(&mut fixture, StoreError::IdentityMismatch, |writer| {
        writer.put_region(&moved)
    });
}

#[test]
fn the_domain_rejects_what_the_schema_cannot_express() {
    let mut fixture = fixture();
    let mut region = fixture.content.pages[1].regions[0].clone();
    let region_id = region.id();
    let _ = region.geometry_mut().propose(Proposal::new(
        RegionGeometry::from_bbox(common::rect(900.0, 1400.0, 500.0, 500.0)),
        AutomaticProvenance::Model,
    ));
    assert_rejected(
        &mut fixture,
        StoreError::InvalidReference(ReferenceError::GeometryOutsidePage {
            element: ElementRef::Region(region_id),
        }),
        |writer| writer.put_region(&region),
    );

    let mut region = fixture.content.pages[1].regions[0].clone();
    let text_mask = fixture.asset("text-mask-2");
    region.bubble_mask_mut().set_by_human(
        common::mask_ref(
            &text_mask,
            AssetRole::TextMask,
            MaskExtent::FullPage,
            MaskQuality::Usable,
        ),
        None,
    );
    assert_rejected(
        &mut fixture,
        StoreError::InvalidReference(ReferenceError::WrongAssetRole {
            owner: ElementRef::Region(region_id),
            expected: AssetRole::BubbleMask,
            found: AssetRole::TextMask,
        }),
        |writer| writer.put_region(&region),
    );
}

#[test]
fn a_stale_base_revision_is_rejected_without_running_the_command() {
    let mut fixture = fixture();
    let page = fixture.page_id(1);
    let stale = Precondition::expected([(RevisionScope::Page(page), ProjectRevision::FIRST)]);
    let mut ran = false;
    let error = fixture
        .project
        .commit(stale, &command("region.edit"), |_| {
            ran = true;
            Ok(())
        })
        .unwrap_err();
    assert_eq!(
        error,
        StoreError::ScopeConflict {
            scope: RevisionScope::Page(page),
            expected: 1,
            current: 2
        }
    );
    assert!(!ran);

    // Un comando sobre la revisión vigente se aplica; repetirlo con la misma
    // revisión de partida ya no.
    let mut region = fixture.content.pages[1].regions[0].clone();
    region
        .translation_mut()
        .set_by_human(EditorialText::new("Festival cultural"), Some(hash(90)));
    let base = current(&fixture);
    fixture
        .project
        .commit(base.clone(), &command("region.edit"), |writer| {
            writer.put_region(&region)
        })
        .unwrap();
    let error = fixture
        .project
        .commit(base, &command("region.edit"), |writer| {
            writer.put_region(&region)
        })
        .unwrap_err();
    assert_eq!(
        error,
        StoreError::ScopeConflict {
            scope: RevisionScope::Page(page),
            expected: 2,
            current: 3
        }
    );
}

#[test]
fn a_failing_command_leaves_no_partial_writes() {
    let mut fixture = fixture();
    let mut region = fixture.content.pages[1].regions[0].clone();
    region
        .translation_mut()
        .set_by_human(EditorialText::new("Cambio que no se confirma"), None);
    let page_id = fixture.page_id(1);
    let derived = fixture
        .project
        .assets()
        .publish(page_id, b"derivado")
        .unwrap();
    assert_rejected(
        &mut fixture,
        StoreError::NotFound { entity: "la nota" },
        |writer| {
            writer.confirm_asset(&derived)?;
            writer.put_region(&region)?;
            writer.remove_note(NoteId::generate(
                &mut musubi_domain::SequentialIdGenerator::new(77),
            ))
        },
    );
    let report = fixture
        .project
        .check_assets(musubi_store::CheckDepth::Full)
        .unwrap();
    assert_eq!(report.orphans, vec![derived.key()]);
}

#[test]
fn confirming_a_damaged_publication_is_rejected() {
    let mut fixture = fixture();
    let page_id = fixture.page_id(0);
    let published = fixture
        .project
        .assets()
        .publish(page_id, b"arte limpio")
        .unwrap();
    let path = common::asset_path(&fixture.root, &published);
    common::make_writable(&path);
    std::fs::write(&path, b"arte ajeno!").unwrap();
    assert_rejected(&mut fixture, StoreError::CorruptAsset, |writer| {
        writer.confirm_asset(&published)
    });
}

#[test]
fn the_pipeline_precondition_cannot_overwrite_a_human_edit_made_after_its_read() {
    let mut fixture = fixture();
    let region_id = fixture.content.pages[1].regions[0].id();
    // El pipeline lee la región y prepara su propuesta.
    let (read, _) = fixture.project.load().unwrap();
    let mut stale = read.pages[1].regions[0].clone();
    assert!(
        stale
            .translation_mut()
            .propose(Proposal::new(
                EditorialText::new("Festival"),
                AutomaticProvenance::Llm
            ))
            .is_applied()
    );
    // Entretanto el editor fija la traducción y aprueba la región.
    let mut human = read.pages[1].regions[0].clone();
    human
        .translation_mut()
        .set_by_human(EditorialText::new("Festival cultural"), Some(hash(91)));
    human.approve(hash(92), hash(92)).unwrap();
    let base = current(&fixture);
    let edited = fixture
        .project
        .commit(base, &command("region.edit"), |writer| {
            writer.put_region(&human)
        })
        .unwrap();

    // La copia leída antes se rechaza sin escribir nada.
    let error = fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.translate"),
            |writer| writer.put_region(&stale),
        )
        .unwrap_err();
    assert_eq!(error, StoreError::UnguardedWrite);
    assert_eq!(fixture.project.revision().unwrap(), edited.version);
    // Borrar también exige revisión de partida.
    assert_eq!(
        fixture
            .project
            .commit(
                Precondition::CheckedByCaller,
                &command("pipeline.detect"),
                |writer| writer.remove_patch(fixture.content.patches[0].id),
            )
            .unwrap_err(),
        StoreError::UnguardedWrite
    );

    // La vía del pipeline aplica la propuesta sobre el estado vigente: la
    // decisión humana sobrevive, se conserva el registro de la aprobación
    // (su vigencia frente a la huella vista la decide el dominio) y la
    // revisión avanza.
    let committed = fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.translate"),
            |writer| {
                writer.update_region(region_id, |region| {
                    let outcome = region.translation_mut().propose(Proposal::new(
                        EditorialText::new("Festival"),
                        AutomaticProvenance::Llm,
                    ));
                    assert_eq!(outcome, ProposalOutcome::RejectedHumanValue);
                    assert!(
                        region
                            .background_mut()
                            .propose(Proposal::new(
                                musubi_domain::BackgroundTreatment::Label,
                                AutomaticProvenance::Heuristic,
                            ))
                            .is_applied()
                    );
                    Ok(())
                })
            },
        )
        .unwrap();
    assert!(committed.changed);
    assert!(committed.version > edited.version);
    let (loaded, revision) = fixture.project.load().unwrap();
    assert_eq!(revision.commit(), committed.version);
    let stored = &loaded.pages[1].regions[0];
    assert_eq!(stored.translation(), human.translation());
    assert_eq!(stored.review(), human.review());
    assert_eq!(
        stored.background().value(),
        Some(&musubi_domain::BackgroundTreatment::Label)
    );
}

#[test]
fn a_unit_cannot_record_an_unconfirmed_output() {
    let mut fixture = fixture();
    let page_id = fixture.page_id(0);
    let published = fixture
        .project
        .assets()
        .publish(page_id, b"publicado sin confirmar")
        .unwrap();
    let unit = UnitState {
        stage: StageKind::Clean,
        scope: UnitScope::Page(page_id),
        status: UnitStatus::Current,
        input_key: Some(hash(93)),
    };
    assert_rejected(&mut fixture, FOREIGN_KEY, |writer| {
        writer.put_unit_state(
            &unit,
            &[common::asset_ref(&published, AssetRole::CleanArt)],
            musubi_domain::UnitResult::None,
        )
    });
    assert!(fixture.project.unit_states().unwrap().is_empty());
}

#[test]
fn a_panel_sequence_cannot_contain_a_panel_of_another_page() {
    let mut fixture = fixture();
    let panel = fixture.content.pages[0].panels[0].id();
    let mut page = fixture.content.pages[1].page.clone();
    page.set_panel_sequence_by_human(vec![panel]);
    assert_rejected(&mut fixture, FOREIGN_KEY, |writer| writer.put_page(&page));
}

#[test]
fn a_patch_mask_must_be_confirmed() {
    let mut fixture = fixture();
    let page_id = fixture.page_id(0);
    let unconfirmed = fixture
        .project
        .assets()
        .publish(page_id, b"mascara sin confirmar")
        .unwrap();
    let mut patch = fixture.content.patches[1];
    patch.mask = common::mask_ref(
        &unconfirmed,
        AssetRole::PatchMask,
        MaskExtent::FullPage,
        MaskQuality::Usable,
    );
    assert_rejected(&mut fixture, FOREIGN_KEY, |writer| writer.put_patch(&patch));
}

#[test]
fn panels_and_patches_cannot_change_page() {
    let mut fixture = fixture();
    let mut panel = fixture.content.pages[0].panels[1].clone().into_parts();
    panel.page_id = fixture.page_id(1);
    let panel = Panel::from_persisted(panel);
    assert_rejected(&mut fixture, StoreError::IdentityMismatch, |writer| {
        writer.put_panel(&panel)
    });
    let mut patch = fixture.content.patches[0];
    patch.page_id = fixture.page_id(0);
    assert_rejected(&mut fixture, StoreError::IdentityMismatch, |writer| {
        writer.put_patch(&patch)
    });
}

#[test]
fn a_page_source_must_belong_to_the_page() {
    let mut fixture = fixture();
    let page_id = PageId::generate(&mut fixture.ids);
    let foreign_source = fixture.asset("source-1");
    let page = Page::new(
        page_id,
        fixture.content.chapter.id,
        NonZeroU32::new(3).unwrap(),
        common::dimensions(),
        ResolutionOrigin::Declared,
        common::asset_ref(&foreign_source, AssetRole::SourceImage),
    );
    let content = PageContent {
        page,
        panels: Vec::new(),
        regions: Vec::new(),
    };
    assert_rejected(&mut fixture, CHECK, |writer| {
        writer.insert_page_content(&content)
    });
}
