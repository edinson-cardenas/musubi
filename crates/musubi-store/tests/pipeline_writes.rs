//! Contrato de `Precondition::CheckedByCaller` y `Precondition::Pipeline`
//! (§5, S1.4): el cierre de un `update_*` no puede cambiar decisiones humanas,
//! revisiones, aprobaciones ni campos de solo editor, y una creación en modo
//! pipeline solo admite propuestas puras. Con `Precondition::Expected` los
//! comandos editoriales sí aplican esas acciones.

mod common;

use std::num::NonZeroU32;

use common::{Fixture, command, fixture, hash, model, rect};
use musubi_domain::{
    AssetRole, AutomaticProvenance, BackgroundTreatment, ChapterId, CleanPatch, CulturalNote,
    EditorialText, MaskQuality, NoteAnchor, NoteBandPosition, NoteDisposition, Page, PageContent,
    PageDimensions, PageId, Panel, PanelId, PatchAction, PatchId, PhysicalSize, PixelSize, Point,
    Proposal, ProposalOutcome, RegionGeometry, RegionId, RegionKind, Register, ResolutionOrigin,
    ReviewStatus, StageKind, TextRegion, Tracked, UnitScope, UnitState, UnitStatus,
};
use musubi_store::{ChapterWriter, Precondition, RevisionScope, StoreError};

/// Intenta una escritura y comprueba que falla con `expected` sin dejar
/// cambios, historial ni revisión.
fn assert_rejected_with(
    fixture: &mut Fixture,
    precondition: Precondition,
    expected: StoreError,
    apply: impl FnOnce(&mut ChapterWriter<'_>) -> Result<(), StoreError>,
) {
    let revision = fixture.project.revision().unwrap();
    let history = fixture.project.history().unwrap();
    let revisions = fixture.project.revisions().unwrap();
    let before = fixture.project.load().unwrap().0;
    let error = fixture
        .project
        .commit(precondition, &command("pipeline.test"), apply)
        .unwrap_err();
    assert_eq!(error, expected);
    assert_eq!(fixture.project.revision().unwrap(), revision);
    assert_eq!(fixture.project.history().unwrap(), history);
    assert_eq!(fixture.project.revisions().unwrap(), revisions);
    assert_eq!(fixture.project.load().unwrap().0, before);
}

/// Intenta una escritura del pipeline y comprueba que se rechaza sin dejar
/// cambios, historial ni revisión.
fn assert_unguarded(
    fixture: &mut Fixture,
    apply: impl FnOnce(&mut ChapterWriter<'_>) -> Result<(), StoreError>,
) {
    assert_rejected_with(
        fixture,
        Precondition::CheckedByCaller,
        StoreError::UnguardedWrite,
        apply,
    );
}

/// Comprueba el rechazo en `CheckedByCaller` y en `Pipeline` con las
/// revisiones vigentes de `scopes`.
fn assert_unguarded_in_pipeline_modes(
    fixture: &mut Fixture,
    scopes: &[RevisionScope],
    mut apply: impl FnMut(&mut ChapterWriter<'_>) -> Result<(), StoreError>,
) {
    assert_rejected_with(
        fixture,
        Precondition::CheckedByCaller,
        StoreError::UnguardedWrite,
        |writer| apply(writer),
    );
    let precondition = fixture
        .project
        .revisions()
        .unwrap()
        .expect_pipeline(scopes.iter().copied())
        .unwrap();
    assert_rejected_with(
        fixture,
        precondition,
        StoreError::UnguardedWrite,
        |writer| apply(writer),
    );
}

/// Aplica un comando editorial con la revisión de partida de su página.
fn commit_editorial(
    fixture: &mut Fixture,
    page: PageId,
    apply: impl FnOnce(&mut ChapterWriter<'_>) -> Result<(), StoreError>,
) -> musubi_store::ProjectRevision {
    let precondition = fixture
        .project
        .revisions()
        .unwrap()
        .expect([RevisionScope::Page(page)])
        .unwrap();
    let committed = fixture
        .project
        .commit(precondition, &command("editor.test"), apply)
        .unwrap();
    assert!(committed.changed);
    committed.version
}

fn region(content: &musubi_domain::ChapterContent, id: RegionId) -> &TextRegion {
    content
        .pages
        .iter()
        .flat_map(|page| &page.regions)
        .find(|region| region.id() == id)
        .unwrap()
}

fn panel(content: &musubi_domain::ChapterContent, id: PanelId) -> &Panel {
    content
        .pages
        .iter()
        .flat_map(|page| &page.panels)
        .find(|panel| panel.id() == id)
        .unwrap()
}

fn note(content: &musubi_domain::ChapterContent, id: musubi_domain::NoteId) -> &CulturalNote {
    content.notes.iter().find(|note| note.id() == id).unwrap()
}

#[test]
fn checked_by_caller_rejects_protected_region_changes() {
    let mut fixture = fixture();
    let region_a = fixture.content.pages[0].regions[0].id();
    let region_b = fixture.content.pages[0].regions[1].id();
    let panel_b = fixture.content.pages[0].panels[1].id();
    let text_mask = *fixture.content.pages[0].regions[0]
        .text_mask()
        .value()
        .unwrap();
    let mut bubble_mask = *fixture.content.pages[0].regions[0]
        .bubble_mask()
        .value()
        .unwrap();
    bubble_mask.quality = MaskQuality::Usable;

    // Cambiar un valor humano protegido.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_a, |region| {
            region
                .translation_mut()
                .set_by_human(EditorialText::new("otra traducción"), Some(hash(71)));
            Ok(())
        })
    });
    // Promocionar un campo automático a humano.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_a, |region| {
            region
                .source_text_mut()
                .set_by_human(EditorialText::new("humano"), Some(hash(72)));
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_a, |region| {
            region.geometry_mut().confirm_by_human(Some(hash(73)));
            Ok(())
        })
    });
    // Crear un descarte en un campo vacío.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_b, |region| {
            region.translation_mut().clear_by_human(Some(hash(74)));
            Ok(())
        })
    });
    // Cambiar un descarte existente.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_a, |region| {
            region.background_mut().clear_by_human(Some(hash(75)));
            Ok(())
        })
    });
    // Reactivar propuestas sobre un valor protegido lo libera.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_a, |region| {
            let _ = region.translation_mut().reenable_proposals();
            Ok(())
        })
    });
    // Revisión y aprobación.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_b, |region| {
            region.mark_reviewed(hash(76), hash(76)).unwrap();
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_b, |region| {
            assert!(region.withdraw_review_if_outdated(hash(77)));
            Ok(())
        })
    });
    // Asociación humana a una viñeta.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_a, |region| {
            region.panel_id_mut().set_by_human(panel_b, None);
            Ok(())
        })
    });
    // Página de la región.
    let mut parts = fixture.content.pages[0].regions[0].clone().into_parts();
    parts.page_id = fixture.page_id(1);
    let moved = TextRegion::from_persisted(parts).unwrap();
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_a, |region| {
            *region = moved.clone();
            Ok(())
        })
    });
    // Campos protegidos restantes: tipo, máscaras, voz, registro y ancla.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_a, |region| {
            region
                .kind_mut()
                .set_by_human(RegionKind::SfxFloating, Some(hash(104)));
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_a, |region| {
            region
                .kind_mut()
                .set_by_human(RegionKind::Ignore, Some(hash(105)));
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_a, |region| {
            region
                .text_mask_mut()
                .set_by_human(text_mask, Some(hash(106)));
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_a, |region| {
            region
                .bubble_mask_mut()
                .set_by_human(bubble_mask, Some(hash(107)));
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_a, |region| {
            let _ = region.speaker_mut().confirm_by_human(Some(hash(108)));
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_a, |region| {
            region
                .register_mut()
                .set_by_human(Register::Tu, Some(hash(109)));
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_region(region_a, |region| {
            region
                .sfx_anchor_mut()
                .set_by_human(Point::new(10.0, 10.0).unwrap(), Some(hash(110)));
            Ok(())
        })
    });
}

#[test]
fn checked_by_caller_rejects_protected_panel_and_patch_changes() {
    let mut fixture = fixture();
    let panel_a = fixture.content.pages[0].panels[0].id();
    let panel_b = fixture.content.pages[0].panels[1].id();
    let page2 = fixture.page_id(1);
    let original_patch = *fixture
        .content
        .patches
        .iter()
        .find(|patch| patch.page_id == fixture.page_id(0))
        .unwrap();
    let patch_id = original_patch.id;
    let mut patch_mask = original_patch.mask;
    patch_mask.quality = MaskQuality::Provisional;

    // Geometría humana protegida y valor liberado.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_panel(panel_a, |panel| {
            panel.geometry_mut().set_by_human(
                RegionGeometry::from_bbox(rect(0.0, 0.0, 1000.0, 690.0)),
                Some(hash(78)),
            );
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_panel(panel_a, |panel| {
            let _ = panel.geometry_mut().reenable_proposals();
            Ok(())
        })
    });
    // Promocionar una geometría automática a humana.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_panel(panel_b, |panel| {
            panel.geometry_mut().confirm_by_human(Some(hash(79)));
            Ok(())
        })
    });
    // Identidad y página de la viñeta.
    let mut parts = fixture.content.pages[0].panels[0].clone().into_parts();
    parts.id = PanelId::generate(&mut fixture.ids);
    let reidentified = Panel::from_persisted(parts);
    assert_unguarded(&mut fixture, |writer| {
        writer.update_panel(panel_a, |panel| {
            *panel = reidentified.clone();
            Ok(())
        })
    });
    let mut parts = fixture.content.pages[0].panels[0].clone().into_parts();
    parts.page_id = page2;
    let moved = Panel::from_persisted(parts);
    assert_unguarded(&mut fixture, |writer| {
        writer.update_panel(panel_a, |panel| {
            *panel = moved.clone();
            Ok(())
        })
    });

    // Un parche es una edición humana: cualquier cambio se rechaza.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_patch(patch_id, |patch| {
            patch.source_hash = hash(80);
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_patch(patch_id, |patch| {
            patch.page_id = page2;
            Ok(())
        })
    });
    let new_patch_id = PatchId::generate(&mut fixture.ids);
    assert_unguarded(&mut fixture, |writer| {
        writer.update_patch(patch_id, |patch| {
            patch.id = new_patch_id;
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_patch(patch_id, |patch| {
            patch.mask = patch_mask;
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_patch(patch_id, |patch| {
            patch.action = PatchAction::Restore;
            Ok(())
        })
    });
}

#[test]
fn checked_by_caller_rejects_protected_note_changes() {
    let mut fixture = fixture();
    let note_a = fixture.content.notes[0].id();
    let note_b = fixture.content.notes[1].id();
    let region_a = fixture.content.pages[0].regions[0].id();
    let region_c = fixture.content.pages[1].regions[0].id();

    // Cambiar un valor humano protegido y promocionar un campo automático.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_note(note_a, |note| {
            note.explanation_mut().set_by_human(
                EditorialText::new("N. del T.: otra explicación."),
                Some(hash(81)),
            );
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_note(note_a, |note| {
            note.term_mut()
                .set_by_human(EditorialText::new("sempai"), Some(hash(82)));
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_note(note_a, |note| {
            note.term_mut().confirm_by_human(Some(hash(83)));
            Ok(())
        })
    });
    // Cambiar el destino humano fijado.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_note(note_a, |note| {
            note.destination_override_mut()
                .clear_by_human(Some(hash(84)));
            Ok(())
        })
    });
    // Crear, cambiar o quitar un descarte.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_note(note_b, |note| {
            let _ = note.destination_override_mut().reenable_proposals();
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_note(note_b, |note| {
            note.destination_override_mut()
                .clear_by_human(Some(hash(85)));
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_note(note_b, |note| {
            note.destination_override_mut()
                .set_by_human(musubi_domain::NoteDestination::Page, None);
            Ok(())
        })
    });
    // Disposición humana excluida.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_note(note_b, |note| {
            note.disposition_mut()
                .set_by_human(NoteDisposition::Included, Some(hash(86)));
            Ok(())
        })
    });
    // Revisión y aprobación.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_note(note_a, |note| {
            note.approve(hash(87), hash(87)).unwrap();
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_note(note_b, |note| {
            note.mark_reviewed(hash(88), hash(88)).unwrap();
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_note(note_a, |note| {
            assert!(note.withdraw_review_if_outdated(hash(89)));
            Ok(())
        })
    });
    // Identidad, capítulo y región de origen.
    let mut parts = fixture.content.notes[0].clone().into_parts();
    parts.origin_region_id = region_c;
    let moved = CulturalNote::from_persisted(parts).unwrap();
    assert_unguarded(&mut fixture, |writer| {
        writer.update_note(note_a, |note| {
            *note = moved.clone();
            Ok(())
        })
    });
    let mut parts = fixture.content.notes[0].clone().into_parts();
    parts.chapter_id = ChapterId::generate(&mut fixture.ids);
    let other_chapter = CulturalNote::from_persisted(parts).unwrap();
    assert_unguarded(&mut fixture, |writer| {
        writer.update_note(note_a, |note| {
            *note = other_chapter.clone();
            Ok(())
        })
    });
    // Anclaje automático promocionado a humano.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_note(note_a, |note| {
            note.anchor_mut().set_by_human(
                NoteAnchor::Background {
                    region_id: region_a,
                },
                Some(hash(111)),
            );
            Ok(())
        })
    });
}

#[test]
fn checked_by_caller_rejects_protected_page_changes() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let page2 = fixture.page_id(1);
    let region_a = fixture.content.pages[0].regions[0].id();
    let panel_a = fixture.content.pages[0].panels[0].id();

    // Secuencias manuales.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_page(page1, |page| {
            page.set_region_sequence_by_human(vec![region_a]);
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_page(page1, |page| {
            page.set_panel_sequence_by_human(vec![panel_a]);
            Ok(())
        })
    });
    // Banda de notas humana protegida.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_page(page1, |page| {
            page.note_band_mut()
                .set_by_human(NoteBandPosition::Bottom, Some(hash(90)));
            Ok(())
        })
    });
    // Banda de notas despejada: cambiar el descarte o quitarlo.
    assert_unguarded(&mut fixture, |writer| {
        writer.update_page(page2, |page| {
            page.note_band_mut().clear_by_human(Some(hash(91)));
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_page(page2, |page| {
            let _ = page.note_band_mut().reenable_proposals();
            Ok(())
        })
    });
    // Confirmación «sin rotulación».
    assert_unguarded(&mut fixture, |writer| {
        writer.update_page(page2, |page| {
            page.confirm_no_lettering(hash(92), hash(92)).unwrap();
            Ok(())
        })
    });
    assert_unguarded(&mut fixture, |writer| {
        writer.update_page(page1, |page| {
            page.confirm_no_lettering(hash(93), hash(93)).unwrap();
            Ok(())
        })
    });
    // Identidad y metadatos de la página.
    let mut parts = fixture.content.pages[0].page.clone().into_parts();
    parts.number = NonZeroU32::new(5).unwrap();
    let renumbered = Page::from_persisted(parts);
    assert_unguarded(&mut fixture, |writer| {
        writer.update_page(page1, |page| {
            *page = renumbered.clone();
            Ok(())
        })
    });
    let mut parts = fixture.content.pages[0].page.clone().into_parts();
    parts.chapter_id = ChapterId::generate(&mut fixture.ids);
    let other_chapter = Page::from_persisted(parts);
    assert_unguarded(&mut fixture, |writer| {
        writer.update_page(page1, |page| {
            *page = other_chapter.clone();
            Ok(())
        })
    });
    let mut parts = fixture.content.pages[0].page.clone().into_parts();
    parts.source.fingerprint = hash(94);
    let other_source = Page::from_persisted(parts);
    assert_unguarded(&mut fixture, |writer| {
        writer.update_page(page1, |page| {
            *page = other_source.clone();
            Ok(())
        })
    });
    let mut parts = fixture.content.pages[0].page.clone().into_parts();
    parts.resolution = ResolutionOrigin::Assumed;
    let other_resolution = Page::from_persisted(parts);
    assert_unguarded(&mut fixture, |writer| {
        writer.update_page(page1, |page| {
            *page = other_resolution.clone();
            Ok(())
        })
    });
    let mut parts = fixture.content.pages[0].page.clone().into_parts();
    parts.dimensions = PageDimensions::new(
        PixelSize::new(1200, 1800).unwrap(),
        PhysicalSize::new(619.0, 854.0).unwrap(),
    );
    let resized = Page::from_persisted(parts);
    assert_unguarded(&mut fixture, |writer| {
        writer.update_page(page1, |page| {
            *page = resized.clone();
            Ok(())
        })
    });
}

#[test]
fn checked_by_caller_allows_proposals_and_retractions() {
    let mut fixture = fixture();
    let region_a = fixture.content.pages[0].regions[0].id();
    let region_b = fixture.content.pages[0].regions[1].id();
    let panel_a = fixture.content.pages[0].panels[0].id();
    let panel_b = fixture.content.pages[0].panels[1].id();
    let note_a = fixture.content.notes[0].id();
    let note_b = fixture.content.notes[1].id();

    let region_before = fixture.content.pages[0].regions[0].clone();
    let region_b_before = fixture.content.pages[0].regions[1].clone();
    let panel_before = fixture.content.pages[0].panels[0].clone();
    let note_before = fixture.content.notes[0].clone();

    let committed = fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.translate"),
            |writer| {
                writer.update_region(region_a, |region| {
                    assert_eq!(
                        region.source_text_mut().propose(Proposal::new(
                            EditorialText::new("propuesta"),
                            AutomaticProvenance::Model,
                        )),
                        ProposalOutcome::Applied
                    );
                    // Un valor humano liberado acepta la propuesta.
                    assert_eq!(
                        region
                            .register_mut()
                            .propose(Proposal::new(Register::Ustedes, AutomaticProvenance::Llm,)),
                        ProposalOutcome::Applied
                    );
                    // Las decisiones protegidas y los descartes se conservan.
                    assert_eq!(
                        region.translation_mut().propose(Proposal::new(
                            EditorialText::new("no"),
                            AutomaticProvenance::Llm,
                        )),
                        ProposalOutcome::RejectedHumanValue
                    );
                    assert_eq!(
                        region.background_mut().propose(Proposal::new(
                            BackgroundTreatment::Label,
                            AutomaticProvenance::Heuristic,
                        )),
                        ProposalOutcome::RejectedClearedByHuman
                    );
                    assert_eq!(
                        region.text_mask_mut().retract_proposal(),
                        ProposalOutcome::Applied
                    );
                    assert_eq!(
                        region.translation_mut().retract_proposal(),
                        ProposalOutcome::RejectedHumanValue
                    );
                    assert_eq!(
                        region.background_mut().retract_proposal(),
                        ProposalOutcome::RejectedClearedByHuman
                    );
                    Ok(())
                })?;
                writer.update_region(region_b, |region| {
                    assert_eq!(
                        region.translation_mut().retract_proposal(),
                        ProposalOutcome::Unchanged
                    );
                    Ok(())
                })?;
                writer.update_panel(panel_b, |panel| {
                    assert_eq!(
                        panel.geometry_mut().propose(Proposal::new(
                            RegionGeometry::from_bbox(rect(0.0, 700.0, 1000.0, 780.0)),
                            AutomaticProvenance::Model,
                        )),
                        ProposalOutcome::Applied
                    );
                    panel.set_reading_order(3);
                    Ok(())
                })?;
                writer.update_panel(panel_a, |panel| {
                    assert_eq!(
                        panel.geometry_mut().propose(Proposal::new(
                            RegionGeometry::from_bbox(rect(0.0, 0.0, 1000.0, 690.0)),
                            AutomaticProvenance::Model,
                        )),
                        ProposalOutcome::RejectedHumanValue
                    );
                    Ok(())
                })?;
                writer.update_note(note_a, |note| {
                    assert_eq!(
                        note.term_mut().propose(Proposal::new(
                            EditorialText::new("sempai"),
                            AutomaticProvenance::Llm,
                        )),
                        ProposalOutcome::Applied
                    );
                    assert_eq!(
                        note.explanation_mut().propose(Proposal::new(
                            EditorialText::new("no"),
                            AutomaticProvenance::Llm,
                        )),
                        ProposalOutcome::RejectedHumanValue
                    );
                    assert_eq!(
                        note.disposition_mut().propose(Proposal::new(
                            NoteDisposition::Excluded,
                            AutomaticProvenance::Llm,
                        )),
                        ProposalOutcome::RejectedEditorOnlyValue
                    );
                    note.set_layout_flags(false, true);
                    Ok(())
                })?;
                writer.update_note(note_b, |note| {
                    assert_eq!(
                        note.destination_override_mut().propose(Proposal::new(
                            musubi_domain::NoteDestination::Page,
                            AutomaticProvenance::Llm,
                        )),
                        ProposalOutcome::RejectedClearedByHuman
                    );
                    assert_eq!(
                        note.disposition_mut().propose(Proposal::new(
                            NoteDisposition::Included,
                            AutomaticProvenance::Llm,
                        )),
                        ProposalOutcome::RejectedHumanValue
                    );
                    Ok(())
                })
            },
        )
        .unwrap();
    assert!(committed.changed);

    let (loaded, _) = fixture.project.load().unwrap();
    let stored_region = region(&loaded, region_a);
    assert_eq!(stored_region.translation(), region_before.translation());
    assert_eq!(stored_region.background(), region_before.background());
    assert_eq!(stored_region.bubble_mask(), region_before.bubble_mask());
    assert_eq!(stored_region.panel_id(), region_before.panel_id());
    assert_eq!(stored_region.review(), region_before.review());
    assert_eq!(stored_region.register().value(), Some(&Register::Ustedes));
    assert!(!stored_region.register().is_human_decision());
    assert_eq!(
        stored_region
            .source_text()
            .value()
            .map(EditorialText::as_str),
        Some("propuesta")
    );
    assert!(stored_region.text_mask().is_unset());
    let stored_region_b = region(&loaded, region_b);
    assert_eq!(stored_region_b.translation(), region_b_before.translation());
    assert_eq!(stored_region_b.kind(), region_b_before.kind());

    let stored_panel = panel(&loaded, panel_a);
    assert_eq!(stored_panel, &panel_before);
    let stored_panel_b = panel(&loaded, panel_b);
    assert_eq!(
        stored_panel_b.geometry().value(),
        &RegionGeometry::from_bbox(rect(0.0, 700.0, 1000.0, 780.0))
    );
    assert!(!stored_panel_b.geometry().has_human_provenance());
    assert_eq!(stored_panel_b.reading_order(), 3);

    let stored_note = note(&loaded, note_a);
    assert_eq!(stored_note.explanation(), note_before.explanation());
    assert_eq!(stored_note.disposition(), note_before.disposition());
    assert_eq!(
        stored_note.destination_override(),
        note_before.destination_override()
    );
    assert_eq!(stored_note.review(), note_before.review());
    assert_eq!(stored_note.term().value().as_str(), "sempai");
    assert!(!stored_note.term().has_human_provenance());
    assert!(!stored_note.overflow());
    assert!(stored_note.collision());
    let stored_note_b = note(&loaded, note_b);
    assert_eq!(
        stored_note_b.disposition().value(),
        &NoteDisposition::Excluded
    );
    assert!(stored_note_b.destination_override().is_cleared_by_human());
}

#[test]
fn checked_by_caller_allows_page_note_band_proposal_after_release() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let released_version = commit_editorial(&mut fixture, page1, |writer| {
        writer.update_page(page1, |page| {
            let _ = page.note_band_mut().reenable_proposals();
            Ok(())
        })
    });
    let released = fixture.project.load().unwrap().0.pages[0]
        .page
        .note_band()
        .clone();
    assert!(released.tracked().unwrap().is_released());

    let committed = fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.notes"),
            |writer| {
                writer.update_page(page1, |page| {
                    assert_eq!(
                        page.note_band_mut().propose(Proposal::new(
                            NoteBandPosition::Bottom,
                            AutomaticProvenance::Heuristic,
                        )),
                        ProposalOutcome::Applied
                    );
                    Ok(())
                })
            },
        )
        .unwrap();
    assert!(committed.changed);
    assert!(committed.version > released_version);
    let stored = fixture.project.load().unwrap().0.pages[0]
        .page
        .note_band()
        .clone();
    assert_eq!(stored.value(), Some(&NoteBandPosition::Bottom));
    assert!(!stored.is_human_decision());
}

#[test]
fn expected_revision_allows_editorial_closures() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let region_a = fixture.content.pages[0].regions[0].id();
    let region_b = fixture.content.pages[0].regions[1].id();
    let panel_a = fixture.content.pages[0].panels[0].id();
    let panel_b = fixture.content.pages[0].panels[1].id();
    let note_a = fixture.content.notes[0].id();
    let patch_id = fixture
        .content
        .patches
        .iter()
        .find(|patch| patch.page_id == page1)
        .unwrap()
        .id;

    let version = commit_editorial(&mut fixture, page1, |writer| {
        writer.update_region(region_a, |region| {
            region
                .translation_mut()
                .set_by_human(EditorialText::new("traducción editorial"), Some(hash(95)));
            region.approve(hash(96), hash(96)).unwrap();
            Ok(())
        })?;
        writer.update_panel(panel_b, |panel| {
            panel.geometry_mut().set_by_human(
                RegionGeometry::from_bbox(rect(0.0, 700.0, 1000.0, 780.0)),
                Some(hash(97)),
            );
            Ok(())
        })?;
        writer.update_note(note_a, |note| {
            note.term_mut()
                .set_by_human(EditorialText::new("sempai"), Some(hash(98)));
            note.mark_reviewed(hash(99), hash(99)).unwrap();
            Ok(())
        })?;
        writer.update_patch(patch_id, |patch| {
            patch.source_hash = hash(100);
            Ok(())
        })?;
        writer.update_page(page1, |page| {
            page.set_region_sequence_by_human(vec![region_a, region_b]);
            page.set_panel_sequence_by_human(vec![panel_a, panel_b]);
            page.note_band_mut()
                .set_by_human(NoteBandPosition::Bottom, Some(hash(101)));
            page.confirm_no_lettering(hash(102), hash(102)).unwrap();
            Ok(())
        })
    });

    let (loaded, revisions) = fixture.project.load().unwrap();
    assert_eq!(revisions.commit(), version);
    let stored_region = region(&loaded, region_a);
    assert_eq!(
        stored_region
            .translation()
            .value()
            .map(EditorialText::as_str),
        Some("traducción editorial")
    );
    assert_eq!(
        stored_region.review().status(),
        ReviewStatus::Approved { revision: hash(96) }
    );
    let stored_panel = panel(&loaded, panel_b);
    assert!(stored_panel.geometry().is_protected());
    let stored_note = note(&loaded, note_a);
    assert!(stored_note.term().is_protected());
    assert_eq!(
        stored_note.review().status(),
        ReviewStatus::Reviewed { revision: hash(99) }
    );
    let stored_patch = loaded
        .patches
        .iter()
        .find(|patch| patch.id == patch_id)
        .unwrap();
    assert_eq!(stored_patch.source_hash, hash(100));
    let stored_page = &loaded.pages[0].page;
    assert_eq!(stored_page.region_sequence(), &[region_a, region_b]);
    assert_eq!(stored_page.panel_sequence(), &[panel_a, panel_b]);
    assert_eq!(
        stored_page.note_band().value(),
        Some(&NoteBandPosition::Bottom)
    );
    assert_eq!(stored_page.no_lettering(), Some(hash(102)));
}

#[test]
fn pipeline_precondition_rejects_outdated_scope_without_writing() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let region_a = fixture.content.pages[0].regions[0].id();
    let fresh = fixture
        .project
        .revisions()
        .unwrap()
        .expect_pipeline([RevisionScope::Page(page1)])
        .unwrap();
    let stale = fresh.clone();
    let committed = fixture
        .project
        .commit(fresh, &command("pipeline.translate"), |writer| {
            writer.update_region(region_a, |region| {
                let outcome = region.source_text_mut().propose(Proposal::new(
                    EditorialText::new("propuesta"),
                    AutomaticProvenance::Model,
                ));
                assert!(outcome.is_applied());
                Ok(())
            })
        })
        .unwrap();
    assert!(committed.changed);

    let revision = fixture.project.revision().unwrap();
    let history = fixture.project.history().unwrap();
    let before = fixture.project.load().unwrap().0;
    let mut ran = false;
    let error = fixture
        .project
        .commit(stale, &command("pipeline.ocr"), |writer| {
            ran = true;
            writer.update_region(region_a, |region| {
                let _ = region.source_text_mut().propose(Proposal::new(
                    EditorialText::new("tarde"),
                    AutomaticProvenance::Model,
                ));
                Ok(())
            })
        })
        .unwrap_err();
    assert!(matches!(
        error,
        StoreError::ScopeConflict {
            scope: RevisionScope::Page(page),
            ..
        } if page == page1
    ));
    assert!(!ran);
    assert_eq!(fixture.project.revision().unwrap(), revision);
    assert_eq!(fixture.project.history().unwrap(), history);
    assert_eq!(fixture.project.load().unwrap().0, before);
}

#[test]
fn pipeline_precondition_rejects_editorial_updates_and_guarded_operations() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let panel_a = fixture.content.pages[0].panels[0].id();
    let region_a = fixture.content.pages[0].regions[0].id();
    let region_b = fixture.content.pages[0].regions[1].id();
    let note_a = fixture.content.notes[0].id();
    let existing_page = fixture.content.pages[0].page.clone();
    let existing_region = fixture.content.pages[0].regions[0].clone();
    let patch_id = fixture
        .content
        .patches
        .iter()
        .find(|patch| patch.page_id == page1)
        .unwrap()
        .id;
    let base = fixture
        .project
        .revisions()
        .unwrap()
        .expect_pipeline([RevisionScope::Page(page1)])
        .unwrap();

    // El cierre de `update_*` no puede cambiar valores humanos ni revisiones.
    assert_rejected_with(
        &mut fixture,
        base.clone(),
        StoreError::UnguardedWrite,
        |writer| {
            writer.update_region(region_a, |region| {
                region
                    .translation_mut()
                    .set_by_human(EditorialText::new("otra traducción"), Some(hash(150)));
                Ok(())
            })
        },
    );
    assert_rejected_with(
        &mut fixture,
        base.clone(),
        StoreError::UnguardedWrite,
        |writer| {
            writer.update_region(region_b, |region| {
                region.mark_reviewed(hash(151), hash(151)).unwrap();
                Ok(())
            })
        },
    );
    assert_rejected_with(
        &mut fixture,
        base.clone(),
        StoreError::UnguardedWrite,
        |writer| {
            writer.update_patch(patch_id, |patch| {
                patch.source_hash = hash(152);
                Ok(())
            })
        },
    );

    // Sustituir, borrar, archivar o cambiar el capítulo exige revisión de
    // partida: en modo Pipeline no está permitido.
    assert_rejected_with(
        &mut fixture,
        base.clone(),
        StoreError::UnguardedWrite,
        |writer| writer.put_region(&existing_region),
    );
    assert_rejected_with(
        &mut fixture,
        base.clone(),
        StoreError::UnguardedWrite,
        |writer| writer.put_page(&existing_page),
    );
    assert_rejected_with(
        &mut fixture,
        base.clone(),
        StoreError::UnguardedWrite,
        |writer| writer.remove_region(region_a),
    );
    assert_rejected_with(
        &mut fixture,
        base.clone(),
        StoreError::UnguardedWrite,
        |writer| writer.archive_region(region_a),
    );
    assert_rejected_with(
        &mut fixture,
        base.clone(),
        StoreError::UnguardedWrite,
        |writer| writer.archive_note(note_a),
    );
    assert_rejected_with(
        &mut fixture,
        base.clone(),
        StoreError::UnguardedWrite,
        |writer| writer.archive_panel(panel_a),
    );
    let mut chapter = fixture.content.chapter.clone();
    chapter.style.target = None;
    assert_rejected_with(&mut fixture, base, StoreError::UnguardedWrite, |writer| {
        writer.put_chapter(&chapter)
    });
}

#[test]
fn pipeline_precondition_allows_proposals_retractions_and_unit_state() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let region_a = fixture.content.pages[0].regions[0].id();
    let region_before = fixture.content.pages[0].regions[0].clone();
    let published = fixture
        .project
        .assets()
        .publish(page1, b"salida confirmada")
        .unwrap();
    let pure_region = detected_region(&mut fixture, page1, 15);
    let pure_region_id = pure_region.id();
    let unit = UnitState {
        stage: StageKind::Ocr,
        scope: UnitScope::Page(page1),
        status: UnitStatus::Current,
        input_key: Some(hash(153)),
    };
    let precondition = fixture
        .project
        .revisions()
        .unwrap()
        .expect_pipeline([RevisionScope::Page(page1)])
        .unwrap();
    let committed = fixture
        .project
        .commit(precondition, &command("pipeline.translate"), |writer| {
            writer.confirm_asset(&published)?;
            writer.update_region(region_a, |region| {
                assert_eq!(
                    region.source_text_mut().propose(Proposal::new(
                        EditorialText::new("propuesta"),
                        AutomaticProvenance::Model,
                    )),
                    ProposalOutcome::Applied
                );
                assert_eq!(
                    region.text_mask_mut().retract_proposal(),
                    ProposalOutcome::Applied
                );
                assert_eq!(
                    region.translation_mut().propose(Proposal::new(
                        EditorialText::new("no"),
                        AutomaticProvenance::Llm,
                    )),
                    ProposalOutcome::RejectedHumanValue
                );
                Ok(())
            })?;
            writer.put_region(&pure_region)?;
            writer.put_unit_state(&unit, &[], musubi_domain::UnitResult::None)
        })
        .unwrap();
    assert!(committed.changed);

    let revisions = fixture.project.revisions().unwrap();
    assert_eq!(revisions.commit(), committed.version);
    assert_eq!(revisions.page(page1), Some(committed.version));
    let (loaded, revisions) = fixture.project.load().unwrap();
    assert_eq!(revisions.commit(), committed.version);
    let stored = region(&loaded, region_a);
    assert_eq!(
        stored.source_text().value().map(EditorialText::as_str),
        Some("propuesta")
    );
    assert!(stored.text_mask().is_unset());
    assert_eq!(stored.translation(), region_before.translation());
    assert!(region(&loaded, pure_region_id).is_pure_proposal());
    assert!(
        fixture
            .project
            .unit_states()
            .unwrap()
            .iter()
            .any(|stored| stored.state.stage == StageKind::Ocr
                && stored.state.scope == UnitScope::Page(page1))
    );
}

#[test]
fn pipeline_creations_with_editorial_decisions_are_rejected() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let region_a = fixture.content.pages[0].regions[0].id();
    let chapter = fixture.content.chapter.id;
    let scopes = [RevisionScope::Page(page1)];

    // Región nueva con campo humano, aprobación, descarte, `Ignore` y valor
    // liberado.
    let mut human_region = detected_region(&mut fixture, page1, 10);
    human_region
        .geometry_mut()
        .confirm_by_human(Some(hash(130)));
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.put_region(&human_region)
    });
    let mut approved_region = detected_region(&mut fixture, page1, 11);
    approved_region.approve(hash(131), hash(131)).unwrap();
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.put_region(&approved_region)
    });
    let mut cleared_region = detected_region(&mut fixture, page1, 12);
    cleared_region.background_mut().clear_by_human(None);
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.put_region(&cleared_region)
    });
    let mut human_kind_region = detected_region(&mut fixture, page1, 13);
    human_kind_region
        .kind_mut()
        .set_by_human(RegionKind::SfxFloating, Some(hash(137)));
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.put_region(&human_kind_region)
    });
    let mut ignore_region = detected_region(&mut fixture, page1, 14);
    ignore_region
        .kind_mut()
        .set_by_human(RegionKind::Ignore, Some(hash(132)));
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.put_region(&ignore_region)
    });
    let mut released_region = detected_region(&mut fixture, page1, 15);
    released_region
        .register_mut()
        .set_by_human(Register::Tu, None);
    let _ = released_region.register_mut().reenable_proposals();
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.put_region(&released_region)
    });

    // Viñeta nueva con geometría humana.
    let mut human_panel = detected_panel(&mut fixture, page1);
    human_panel.geometry_mut().confirm_by_human(None);
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.put_panel(&human_panel)
    });

    // Nota nueva con campo humano, aprobación y exclusión humana.
    let mut human_note = detected_note(&mut fixture, chapter, region_a);
    human_note
        .explanation_mut()
        .set_by_human(EditorialText::new("N. del T.: humana."), Some(hash(133)));
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.put_note(&human_note)
    });
    let mut approved_note = detected_note(&mut fixture, chapter, region_a);
    approved_note.approve(hash(134), hash(134)).unwrap();
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.put_note(&approved_note)
    });
    let mut excluded_note = detected_note(&mut fixture, chapter, region_a);
    excluded_note
        .disposition_mut()
        .set_by_human(NoteDisposition::Excluded, Some(hash(135)));
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.put_note(&excluded_note)
    });

    // Página nueva con secuencia manual.
    let page_id = PageId::generate(&mut fixture.ids);
    let source = fixture
        .project
        .assets()
        .publish(page_id, b"tercera p?gina")
        .unwrap();
    let mut page = Page::new(
        page_id,
        chapter,
        NonZeroU32::new(3).unwrap(),
        common::dimensions(),
        ResolutionOrigin::Declared,
        common::asset_ref(&source, AssetRole::SourceImage),
    );
    page.set_region_sequence_by_human(vec![region_a]);
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.confirm_asset(&source)?;
        writer.put_page(&page)
    });

    // Página nueva con confirmación «sin rotulación».
    let page2_id = PageId::generate(&mut fixture.ids);
    let source2 = fixture
        .project
        .assets()
        .publish(page2_id, b"cuarta p?gina")
        .unwrap();
    let mut page_without_lettering = Page::new(
        page2_id,
        chapter,
        NonZeroU32::new(4).unwrap(),
        common::dimensions(),
        ResolutionOrigin::Declared,
        common::asset_ref(&source2, AssetRole::SourceImage),
    );
    page_without_lettering
        .confirm_no_lettering(hash(136), hash(136))
        .unwrap();
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.confirm_asset(&source2)?;
        writer.put_page(&page_without_lettering)
    });

    // Página nueva con banda de notas humana.
    let page_band_id = PageId::generate(&mut fixture.ids);
    let source_band = fixture
        .project
        .assets()
        .publish(page_band_id, b"p?gina con banda humana")
        .unwrap();
    let mut page_with_band = Page::new(
        page_band_id,
        chapter,
        NonZeroU32::new(7).unwrap(),
        common::dimensions(),
        ResolutionOrigin::Declared,
        common::asset_ref(&source_band, AssetRole::SourceImage),
    );
    page_with_band
        .note_band_mut()
        .set_by_human(NoteBandPosition::Top, Some(hash(138)));
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.confirm_asset(&source_band)?;
        writer.put_page(&page_with_band)
    });

    // `insert_page_content` con una página no pura (secuencia manual) y con
    // una región humana.
    let page3_id = PageId::generate(&mut fixture.ids);
    let source3 = fixture
        .project
        .assets()
        .publish(page3_id, b"quinta p?gina")
        .unwrap();
    let pure_region = detected_region(&mut fixture, page3_id, 0);
    let mut page_with_sequence = Page::new(
        page3_id,
        chapter,
        NonZeroU32::new(5).unwrap(),
        common::dimensions(),
        ResolutionOrigin::Declared,
        common::asset_ref(&source3, AssetRole::SourceImage),
    );
    page_with_sequence.set_region_sequence_by_human(vec![pure_region.id()]);
    let content = PageContent {
        page: page_with_sequence,
        panels: Vec::new(),
        regions: vec![pure_region],
    };
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.confirm_asset(&source3)?;
        writer.insert_page_content(&content)
    });
    let page4_id = PageId::generate(&mut fixture.ids);
    let source4 = fixture
        .project
        .assets()
        .publish(page4_id, b"sexta p?gina")
        .unwrap();
    let mut human_region_on_page = detected_region(&mut fixture, page4_id, 0);
    human_region_on_page.geometry_mut().confirm_by_human(None);
    let content = PageContent {
        page: Page::new(
            page4_id,
            chapter,
            NonZeroU32::new(6).unwrap(),
            common::dimensions(),
            ResolutionOrigin::Declared,
            common::asset_ref(&source4, AssetRole::SourceImage),
        ),
        panels: Vec::new(),
        regions: vec![human_region_on_page],
    };
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.confirm_asset(&source4)?;
        writer.insert_page_content(&content)
    });

    // Un parche nuevo es una creación editorial: el pipeline no lo crea.
    let mut new_patch = *fixture
        .content
        .patches
        .iter()
        .find(|patch| patch.page_id == page1)
        .unwrap();
    new_patch.id = PatchId::generate(&mut fixture.ids);
    assert!(!new_patch.is_pure_proposal());
    assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
        writer.put_patch(&new_patch)
    });
}

#[test]
fn pure_proposal_creations_are_allowed_in_pipeline_modes() {
    for pipeline in [false, true] {
        let mut fixture = fixture();
        let page1 = fixture.page_id(0);
        let region_a = fixture.content.pages[0].regions[0].id();
        let chapter = fixture.content.chapter.id;
        let pure_region = detected_region(&mut fixture, page1, 20);
        let mut pure_panel = detected_panel(&mut fixture, page1);
        // `reading_order` es derivado: no convierte la viñeta en editorial.
        pure_panel.set_reading_order(4);
        let pure_note = detected_note(&mut fixture, chapter, region_a);
        let region_id = pure_region.id();
        let panel_id = pure_panel.id();
        let note_id = pure_note.id();
        let new_page_id = PageId::generate(&mut fixture.ids);
        let source = fixture
            .project
            .assets()
            .publish(new_page_id, b"p?gina pura")
            .unwrap();
        let content = PageContent {
            page: Page::new(
                new_page_id,
                chapter,
                NonZeroU32::new(3).unwrap(),
                common::dimensions(),
                ResolutionOrigin::Declared,
                common::asset_ref(&source, AssetRole::SourceImage),
            ),
            panels: vec![detected_panel(&mut fixture, new_page_id)],
            regions: vec![detected_region(&mut fixture, new_page_id, 0)],
        };
        let precondition = if pipeline {
            fixture
                .project
                .revisions()
                .unwrap()
                .expect_pipeline([RevisionScope::Page(page1)])
                .unwrap()
        } else {
            Precondition::CheckedByCaller
        };
        let committed = fixture
            .project
            .commit(precondition, &command("pipeline.create"), |writer| {
                writer.confirm_asset(&source)?;
                writer.insert_page_content(&content)?;
                writer.put_region(&pure_region)?;
                writer.put_panel(&pure_panel)?;
                writer.put_note(&pure_note)
            })
            .unwrap();
        assert!(committed.changed);
        let (loaded, _) = fixture.project.load().unwrap();
        assert!(region(&loaded, region_id).is_pure_proposal());
        assert!(panel(&loaded, panel_id).is_pure_proposal());
        assert!(note(&loaded, note_id).is_pure_proposal());
        assert!(
            loaded
                .pages
                .iter()
                .any(|page| page.page.id() == new_page_id && page.page.is_pure_proposal())
        );
    }
}

#[test]
fn expected_precondition_allows_editorial_creations() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let mut new_region = detected_region(&mut fixture, page1, 30);
    new_region.geometry_mut().confirm_by_human(Some(hash(160)));
    new_region.approve(hash(161), hash(161)).unwrap();
    let region_id = new_region.id();
    let mut patch = *fixture
        .content
        .patches
        .iter()
        .find(|patch| patch.page_id == page1)
        .unwrap();
    patch.id = PatchId::generate(&mut fixture.ids);
    let patch_id = patch.id;
    let precondition = fixture
        .project
        .revisions()
        .unwrap()
        .expect([RevisionScope::Page(page1)])
        .unwrap();
    let committed = fixture
        .project
        .commit(precondition, &command("editor.create"), |writer| {
            writer.put_region(&new_region)?;
            writer.put_patch(&patch)
        })
        .unwrap();
    assert!(committed.changed);
    let (loaded, _) = fixture.project.load().unwrap();
    let stored = region(&loaded, region_id);
    assert!(stored.geometry().is_protected());
    assert_eq!(
        stored.review().status(),
        ReviewStatus::Approved {
            revision: hash(161)
        }
    );
    assert!(!stored.is_pure_proposal());
    assert!(loaded.patches.iter().any(|stored| stored.id == patch_id));
}

fn detected_region(fixture: &mut Fixture, page: PageId, order: u32) -> TextRegion {
    TextRegion::new(
        RegionId::generate(&mut fixture.ids),
        page,
        Tracked::from_proposal(model(
            RegionGeometry::from_bbox(rect(10.0, 10.0, 50.0, 50.0)),
            0.9,
            120,
        )),
        Tracked::from_proposal(model(RegionKind::DialogueBubble, 0.9, 121)),
        order,
    )
    .unwrap()
}

fn detected_panel(fixture: &mut Fixture, page: PageId) -> Panel {
    Panel::new(
        PanelId::generate(&mut fixture.ids),
        page,
        Tracked::from_proposal(model(
            RegionGeometry::from_bbox(rect(10.0, 10.0, 50.0, 50.0)),
            0.9,
            122,
        )),
        0,
    )
}

fn detected_note(fixture: &mut Fixture, chapter: ChapterId, region: RegionId) -> CulturalNote {
    CulturalNote::new(
        musubi_domain::NoteId::generate(&mut fixture.ids),
        chapter,
        region,
        Tracked::from_proposal(model(EditorialText::new("término"), 0.7, 123)),
        Tracked::from_proposal(model(EditorialText::new("N. del T.: nota."), 0.7, 124)),
        Tracked::from_proposal(model(
            NoteAnchor::Background { region_id: region },
            0.7,
            125,
        )),
        Tracked::from_proposal(model(NoteDisposition::Candidate, 0.7, 126)),
    )
    .unwrap()
}

fn region_case(
    fixture: &mut Fixture,
    page: PageId,
    order: u32,
    edit: impl FnOnce(&mut TextRegion),
) -> TextRegion {
    let mut region = detected_region(fixture, page, order);
    edit(&mut region);
    region
}

fn note_case(
    fixture: &mut Fixture,
    chapter: ChapterId,
    region: RegionId,
    edit: impl FnOnce(&mut CulturalNote),
) -> CulturalNote {
    let mut note = detected_note(fixture, chapter, region);
    edit(&mut note);
    note
}

#[test]
fn pipeline_precondition_restricts_writes_to_declared_scopes() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let page2 = fixture.page_id(1);
    let region_a = fixture.content.pages[0].regions[0].id();
    let region_c = fixture.content.pages[1].regions[0].id();
    let chapter = fixture.content.chapter.id;
    let precondition = fixture
        .project
        .revisions()
        .unwrap()
        .expect_pipeline([RevisionScope::Page(page1)])
        .unwrap();

    // `update_*` sobre una región de la página no declarada.
    assert_rejected_with(
        &mut fixture,
        precondition.clone(),
        StoreError::UnguardedWrite,
        |writer| {
            writer.update_region(region_c, |region| {
                let _ = region.translation_mut().propose(Proposal::new(
                    EditorialText::new("propuesta"),
                    AutomaticProvenance::Llm,
                ));
                Ok(())
            })
        },
    );
    // Creación pura de una región en la página no declarada.
    let pure_page2 = detected_region(&mut fixture, page2, 41);
    assert_rejected_with(
        &mut fixture,
        precondition.clone(),
        StoreError::UnguardedWrite,
        |writer| writer.put_region(&pure_page2),
    );
    // Creación pura de una nota anclada en la página no declarada.
    let pure_note_page2 = detected_note(&mut fixture, chapter, region_c);
    assert_rejected_with(
        &mut fixture,
        precondition.clone(),
        StoreError::UnguardedWrite,
        |writer| writer.put_note(&pure_note_page2),
    );

    // La misma escritura en el alcance declarado sí se permite.
    let pure_page1 = detected_region(&mut fixture, page1, 42);
    let pure_page1_id = pure_page1.id();
    let committed = fixture
        .project
        .commit(precondition, &command("pipeline.create"), |writer| {
            writer.put_region(&pure_page1)?;
            writer.update_region(region_a, |region| {
                assert_eq!(
                    region.source_text_mut().propose(Proposal::new(
                        EditorialText::new("propuesta"),
                        AutomaticProvenance::Model,
                    )),
                    ProposalOutcome::Applied
                );
                Ok(())
            })
        })
        .unwrap();
    assert!(committed.changed);
    let (loaded, revisions) = fixture.project.load().unwrap();
    assert_eq!(revisions.page(page1), Some(committed.version));
    assert!(region(&loaded, pure_page1_id).is_pure_proposal());
    assert_eq!(
        region(&loaded, region_a)
            .source_text()
            .value()
            .map(EditorialText::as_str),
        Some("propuesta")
    );
}

#[test]
fn pipeline_region_creation_rejects_every_editorial_field() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let panel_a = fixture.content.pages[0].panels[0].id();
    let existing_region = fixture.content.pages[0].regions[0].clone();
    let text_mask = *existing_region.text_mask().value().unwrap();
    let bubble_mask = *existing_region.bubble_mask().value().unwrap();
    let speaker = *existing_region.speaker().value().unwrap();
    let scopes = [RevisionScope::Page(page1)];

    let cases = vec![
        (
            "panel_id humano",
            region_case(&mut fixture, page1, 50, |region| {
                region.panel_id_mut().set_by_human(panel_a, Some(hash(170)));
            }),
        ),
        (
            "text_mask humana",
            region_case(&mut fixture, page1, 51, |region| {
                region
                    .text_mask_mut()
                    .set_by_human(text_mask, Some(hash(171)));
            }),
        ),
        (
            "bubble_mask humana",
            region_case(&mut fixture, page1, 52, |region| {
                region
                    .bubble_mask_mut()
                    .set_by_human(bubble_mask, Some(hash(172)));
            }),
        ),
        (
            "source_text humano",
            region_case(&mut fixture, page1, 53, |region| {
                region
                    .source_text_mut()
                    .set_by_human(EditorialText::new("humano"), Some(hash(173)));
            }),
        ),
        (
            "translation humana",
            region_case(&mut fixture, page1, 54, |region| {
                region
                    .translation_mut()
                    .set_by_human(EditorialText::new("humana"), Some(hash(174)));
            }),
        ),
        (
            "speaker humano",
            region_case(&mut fixture, page1, 55, |region| {
                region.speaker_mut().set_by_human(speaker, Some(hash(175)));
            }),
        ),
        (
            "speaker confirmado",
            region_case(&mut fixture, page1, 56, |region| {
                let _ = region
                    .speaker_mut()
                    .propose(Proposal::new(speaker, AutomaticProvenance::Model));
                let _ = region.speaker_mut().confirm_by_human(None);
            }),
        ),
        (
            "register humano",
            region_case(&mut fixture, page1, 57, |region| {
                region
                    .register_mut()
                    .set_by_human(Register::Tu, Some(hash(176)));
            }),
        ),
        (
            "register liberado",
            region_case(&mut fixture, page1, 58, |region| {
                region.register_mut().set_by_human(Register::Tu, None);
                let _ = region.register_mut().reenable_proposals();
            }),
        ),
        (
            "sfx_anchor humano",
            region_case(&mut fixture, page1, 59, |region| {
                region
                    .sfx_anchor_mut()
                    .set_by_human(Point::new(10.0, 10.0).unwrap(), Some(hash(177)));
            }),
        ),
        (
            "kind Ignore",
            region_case(&mut fixture, page1, 60, |region| {
                region
                    .kind_mut()
                    .set_by_human(RegionKind::Ignore, Some(hash(178)));
            }),
        ),
        (
            "review Approved",
            region_case(&mut fixture, page1, 61, |region| {
                region.approve(hash(179), hash(179)).unwrap();
            }),
        ),
        (
            "review Reviewed",
            region_case(&mut fixture, page1, 62, |region| {
                region.mark_reviewed(hash(180), hash(180)).unwrap();
            }),
        ),
        (
            "background humano",
            region_case(&mut fixture, page1, 63, |region| {
                region
                    .background_mut()
                    .set_by_human(BackgroundTreatment::Label, Some(hash(181)));
            }),
        ),
        (
            "background despejado",
            region_case(&mut fixture, page1, 64, |region| {
                region.background_mut().clear_by_human(None);
            }),
        ),
        (
            "geometry humana",
            region_case(&mut fixture, page1, 65, |region| {
                region.geometry_mut().set_by_human(
                    RegionGeometry::from_bbox(rect(10.0, 10.0, 40.0, 40.0)),
                    Some(hash(182)),
                );
            }),
        ),
        (
            "geometry confirmada",
            region_case(&mut fixture, page1, 66, |region| {
                region.geometry_mut().confirm_by_human(None);
            }),
        ),
    ];

    for (_name, region) in &cases {
        assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
            writer.put_region(region)
        });
    }
}

#[test]
fn pipeline_note_creation_rejects_every_editorial_field() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let region_a = fixture.content.pages[0].regions[0].id();
    let chapter = fixture.content.chapter.id;
    let scopes = [RevisionScope::Page(page1)];

    let cases = vec![
        (
            "term humano",
            note_case(&mut fixture, chapter, region_a, |note| {
                note.term_mut()
                    .set_by_human(EditorialText::new("término humano"), Some(hash(190)));
            }),
        ),
        (
            "anchor humano",
            note_case(&mut fixture, chapter, region_a, |note| {
                note.anchor_mut().set_by_human(
                    NoteAnchor::Background {
                        region_id: region_a,
                    },
                    Some(hash(191)),
                );
            }),
        ),
        (
            "explanation humano",
            note_case(&mut fixture, chapter, region_a, |note| {
                note.explanation_mut()
                    .set_by_human(EditorialText::new("N. del T.: humana."), Some(hash(192)));
            }),
        ),
        (
            "disposition Excluded",
            note_case(&mut fixture, chapter, region_a, |note| {
                note.disposition_mut()
                    .set_by_human(NoteDisposition::Excluded, Some(hash(193)));
            }),
        ),
        (
            "destination_override humano",
            note_case(&mut fixture, chapter, region_a, |note| {
                note.destination_override_mut()
                    .set_by_human(musubi_domain::NoteDestination::Page, None);
            }),
        ),
        (
            "destination_override despejado",
            note_case(&mut fixture, chapter, region_a, |note| {
                note.destination_override_mut().clear_by_human(None);
            }),
        ),
        (
            "review Approved",
            note_case(&mut fixture, chapter, region_a, |note| {
                note.approve(hash(194), hash(194)).unwrap();
            }),
        ),
        (
            "review Reviewed",
            note_case(&mut fixture, chapter, region_a, |note| {
                note.mark_reviewed(hash(195), hash(195)).unwrap();
            }),
        ),
    ];

    for (_name, note) in &cases {
        assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| writer.put_note(note));
    }
}

#[test]
fn pipeline_page_creation_rejects_every_editorial_field() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let region_a = fixture.content.pages[0].regions[0].id();
    let panel_a = fixture.content.pages[0].panels[0].id();
    let chapter = fixture.content.chapter.id;
    let page_id = PageId::generate(&mut fixture.ids);
    let source = fixture
        .project
        .assets()
        .publish(page_id, b"p?gina editorial")
        .unwrap();
    let base = Page::new(
        page_id,
        chapter,
        NonZeroU32::new(3).unwrap(),
        common::dimensions(),
        ResolutionOrigin::Declared,
        common::asset_ref(&source, AssetRole::SourceImage),
    );
    let scopes = [RevisionScope::Page(page1)];

    let mut with_region_sequence = base.clone();
    with_region_sequence.set_region_sequence_by_human(vec![region_a]);
    let mut with_panel_sequence = base.clone();
    with_panel_sequence.set_panel_sequence_by_human(vec![panel_a]);
    let mut with_human_band = base.clone();
    with_human_band
        .note_band_mut()
        .set_by_human(NoteBandPosition::Top, Some(hash(196)));
    let mut with_cleared_band = base.clone();
    with_cleared_band.note_band_mut().clear_by_human(None);
    let mut with_no_lettering = base;
    with_no_lettering
        .confirm_no_lettering(hash(197), hash(197))
        .unwrap();

    let cases = [
        ("region_sequence manual", with_region_sequence),
        ("panel_sequence manual", with_panel_sequence),
        ("note_band humana", with_human_band),
        ("note_band despejada", with_cleared_band),
        ("no_lettering", with_no_lettering),
    ];
    for (_name, page) in &cases {
        assert_unguarded_in_pipeline_modes(&mut fixture, &scopes, |writer| {
            writer.confirm_asset(&source)?;
            writer.put_page(page)
        });
    }
}

/// Una escritura fuera de los alcances declarados no persiste aunque el
/// cierre ignore el error y confirme lo demás (§6.2).
#[test]
fn an_ignored_scope_rejection_leaves_nothing_written() {
    type Write<'a> = (
        &'static str,
        &'a dyn Fn(&mut ChapterWriter<'_>) -> Result<(), StoreError>,
    );
    let mut fixture = fixture();
    let chapter = fixture.content.chapter.id;
    // Se declara solo la página 2; todo lo demás toca la 1.
    let (undeclared, declared) = (fixture.page_id(0), fixture.page_id(1));
    let far_region = fixture.content.pages[0].regions[0].id();
    let near_region = fixture.content.pages[1].regions[0].id();
    let automatic_panel = fixture.content.pages[0].panels[1].id();
    let near_note = fixture.content.notes[1].id();
    let patch = fixture.content.patches[1];
    assert_eq!(patch.page_id, undeclared);
    let new_region = detected_region(&mut fixture, undeclared, 5);
    let new_panel = detected_panel(&mut fixture, undeclared);
    let new_note = detected_note(&mut fixture, chapter, far_region);
    let new_patch = CleanPatch {
        id: PatchId::generate(&mut fixture.ids),
        ..patch
    };

    let put_region = |writer: &mut ChapterWriter<'_>| writer.put_region(&new_region);
    let put_panel = |writer: &mut ChapterWriter<'_>| writer.put_panel(&new_panel);
    let put_note = |writer: &mut ChapterWriter<'_>| writer.put_note(&new_note);
    let update_region = |writer: &mut ChapterWriter<'_>| {
        writer.update_region(far_region, |region| {
            let _ = region.source_text_mut().propose(model(
                EditorialText::new("otra lectura"),
                0.9,
                90,
            ));
            Ok(())
        })
    };
    let update_panel = |writer: &mut ChapterWriter<'_>| {
        writer.update_panel(automatic_panel, |panel| {
            panel.set_reading_order(9);
            Ok(())
        })
    };
    let update_page = |writer: &mut ChapterWriter<'_>| {
        writer.update_page(undeclared, |page| {
            page.set_region_sequence_by_human(Vec::new());
            Ok(())
        })
    };
    // La nota está en la página declarada y su anclaje pasa a la otra.
    let move_note = |writer: &mut ChapterWriter<'_>| {
        writer.update_note(near_note, |note| {
            note.anchor_mut().set_by_human(
                NoteAnchor::Background {
                    region_id: far_region,
                },
                None,
            );
            Ok(())
        })
    };
    let put_patch = |writer: &mut ChapterWriter<'_>| writer.put_patch(&new_patch);
    let update_patch = |writer: &mut ChapterWriter<'_>| {
        writer.update_patch(patch.id, |patch| {
            patch.source_hash = hash(91);
            Ok(())
        })
    };
    let automatic: [Write<'_>; 5] = [
        ("put_region", &put_region),
        ("put_panel", &put_panel),
        ("put_note", &put_note),
        ("update_region", &update_region),
        ("update_panel", &update_panel),
    ];
    let editorial: [Write<'_>; 4] = [
        ("update_page", &update_page),
        ("move_note", &move_note),
        ("put_patch", &put_patch),
        ("update_patch", &update_patch),
    ];
    let cases = automatic
        .iter()
        .flat_map(|write| [(write, true), (write, false)])
        .chain(editorial.iter().map(|write| (write, false)));
    for (index, ((name, write), pipeline)) in cases.enumerate() {
        let (mut expected, revisions) = fixture.project.load().unwrap();
        let scopes = [RevisionScope::Page(declared)];
        let precondition = if pipeline {
            revisions.expect_pipeline(scopes)
        } else {
            revisions.expect(scopes)
        }
        .unwrap();
        let text = EditorialText::new(format!("propuesta {index}"));
        let committed = fixture
            .project
            .commit(precondition, &command("pipeline.translate"), |writer| {
                assert_eq!(write(writer), Err(StoreError::UnguardedWrite), "{name}");
                writer.update_region(near_region, |region| {
                    let outcome = region
                        .translation_mut()
                        .propose(model(text.clone(), 0.9, 92));
                    assert!(outcome.is_applied());
                    Ok(())
                })
            })
            .unwrap();

        // Solo se confirmó la escritura permitida, también en el historial.
        let _ = expected.pages[1].regions[0]
            .translation_mut()
            .propose(model(text, 0.9, 92));
        let (after, after_revisions) = fixture.project.load().unwrap();
        assert_eq!(after, expected, "{name}, pipeline: {pipeline}");
        assert_eq!(after_revisions.page(undeclared), revisions.page(undeclared));
        assert_eq!(after_revisions.page(declared), Some(committed.version));
        let history = fixture.project.history().unwrap();
        let changes = &history.last().unwrap().changes;
        assert_eq!(changes.len(), 1, "{name}, pipeline: {pipeline}");
        assert_eq!(changes[0].entity_id, near_region.to_string());
    }
}

/// Una página nueva con un elemento de otra página no declarada se rechaza
/// entera: tampoco queda la página si el cierre ignora el error.
#[test]
fn an_ignored_rejection_of_new_page_content_leaves_no_page() {
    let mut fixture = fixture();
    let undeclared = fixture.page_id(0);
    let near_region = fixture.content.pages[1].regions[0].id();
    let page_id = PageId::generate(&mut fixture.ids);
    let source = fixture
        .project
        .assets()
        .publish(page_id, b"tercera")
        .unwrap();
    let page = Page::new(
        page_id,
        fixture.content.chapter.id,
        NonZeroU32::new(3).unwrap(),
        common::dimensions(),
        ResolutionOrigin::Declared,
        common::asset_ref(&source, AssetRole::SourceImage),
    );
    let content = PageContent {
        page,
        panels: vec![detected_panel(&mut fixture, undeclared)],
        regions: Vec::new(),
    };
    let (mut expected, revisions) = fixture.project.load().unwrap();
    let text = model(EditorialText::new("propuesta"), 0.9, 93);
    let precondition = revisions
        .expect_pipeline([RevisionScope::Page(fixture.page_id(1))])
        .unwrap();
    fixture
        .project
        .commit(precondition, &command("pipeline.ingest"), |writer| {
            writer.confirm_asset(&source)?;
            assert_eq!(
                writer.insert_page_content(&content),
                Err(StoreError::UnguardedWrite)
            );
            assert_eq!(writer.page(page_id)?, None);
            writer.update_region(near_region, |region| {
                let _ = region.translation_mut().propose(text.clone());
                Ok(())
            })
        })
        .unwrap();
    let _ = expected.pages[1].regions[0].translation_mut().propose(text);
    assert_eq!(fixture.project.load().unwrap().0, expected);
}
