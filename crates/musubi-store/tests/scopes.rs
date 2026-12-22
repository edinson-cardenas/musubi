//! Revisión de partida por página y por capítulo (§6.2, decisión del
//! 2026-12-18). Un comando comprueba solo los alcances que toca.

mod common;

use common::{Fixture, command, fixture, hash, model, rect};
use musubi_domain::{
    AutomaticProvenance, EditorialText, NoteAnchor, NoteBandPosition, Panel, PanelId, Proposal,
    RegionGeometry, RegionId, RegionKind, StageKind, TextRegion, Tracked, UnitScope, UnitState,
    UnitStatus,
};
use musubi_store::{
    ChapterWriter, Precondition, Project, ProjectRevision, RevisionScope, StoreError,
};

fn rejected(
    project: &mut Project,
    precondition: Precondition,
    expected: StoreError,
    apply: impl FnOnce(&mut ChapterWriter<'_>) -> Result<(), StoreError>,
) {
    let revision = project.revision().unwrap();
    let history = project.history().unwrap().len();
    let revisions = project.revisions().unwrap();
    let error = project
        .commit(precondition, &command("scope.test"), apply)
        .unwrap_err();
    assert_eq!(error, expected);
    assert_eq!(project.revision().unwrap(), revision);
    assert_eq!(project.history().unwrap().len(), history);
    assert_eq!(project.revisions().unwrap(), revisions);
}

fn only_page(
    project: &mut Project,
    page: musubi_domain::PageId,
    precondition: Precondition,
    apply: impl FnOnce(&mut ChapterWriter<'_>) -> Result<(), StoreError>,
) -> ProjectRevision {
    let before = project.revisions().unwrap();
    let committed = project
        .commit(precondition, &command("scope.test"), apply)
        .unwrap();
    assert!(committed.changed);
    let after = project.revisions().unwrap();
    assert_eq!(after.page(page), Some(committed.version));
    for (scope, revision) in before.scopes() {
        if *scope != RevisionScope::Page(page) {
            assert_eq!(after.get(*scope), Some(*revision), "{scope}");
        }
    }
    committed.version
}

fn other_page(fixture: &Fixture, page: musubi_domain::PageId) -> Precondition {
    fixture
        .project
        .revisions()
        .unwrap()
        .expect([RevisionScope::Page(page)])
        .unwrap()
}

fn page_guard(fixture: &Fixture, page: musubi_domain::PageId) -> Precondition {
    fixture
        .project
        .revisions()
        .unwrap()
        .expect([RevisionScope::Page(page)])
        .unwrap()
}

fn set_translation(
    text: &str,
) -> impl Fn(&mut musubi_domain::TextRegion) -> Result<(), StoreError> {
    let text = text.to_owned();
    move |region| {
        region
            .translation_mut()
            .set_by_human(EditorialText::new(text.clone()), None);
        Ok(())
    }
}

#[test]
fn a_command_on_page_a_ignores_commits_on_page_b_but_not_on_page_a() {
    let mut fixture = fixture();
    let page_a = fixture.page_id(0);
    let page_b = fixture.page_id(1);
    let region_a = fixture.content.pages[0].regions[0].id();
    let region_b = fixture.content.pages[1].regions[0].id();

    // El editor lee la página A.
    let (read_a, revisions_a) = fixture.project.page(page_a).unwrap();
    let base_a = revisions_a.expect([RevisionScope::Page(page_a)]).unwrap();

    // Entretanto el pipeline confirma en la página B.
    let on_b = fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.translate"),
            |writer| {
                writer.update_region(region_b, |region| {
                    let outcome = region.translation_mut().propose(Proposal::new(
                        EditorialText::new("Festival"),
                        AutomaticProvenance::Llm,
                    ));
                    assert!(outcome.is_applied());
                    Ok(())
                })
            },
        )
        .unwrap();
    assert!(on_b.changed);
    let revisions = fixture.project.revisions().unwrap();
    assert_eq!(revisions.page(page_b), Some(on_b.version));
    assert_eq!(revisions.page(page_a), revisions_a.page(page_a));

    // El comando sobre A se aplica, incluso sustituyendo la región leída.
    let mut edited = read_a.regions[0].clone();
    edited
        .translation_mut()
        .set_by_human(EditorialText::new("¡Llegas tarde!"), Some(hash(80)));
    let on_a = fixture
        .project
        .commit(base_a.clone(), &command("region.edit"), |writer| {
            writer.put_region(&edited)
        })
        .unwrap();
    assert!(on_a.changed);
    assert!(on_a.version > on_b.version);

    // Repetirlo con la misma revisión de partida choca con la confirmación
    // anterior sobre A y no ejecuta nada.
    let history = fixture.project.history().unwrap().len();
    let mut ran = false;
    let error = fixture
        .project
        .commit(base_a, &command("region.edit"), |writer| {
            ran = true;
            writer.update_region(region_a, set_translation("otra"))
        })
        .unwrap_err();
    assert_eq!(
        error,
        StoreError::ScopeConflict {
            scope: RevisionScope::Page(page_a),
            expected: revisions_a.page(page_a).unwrap().get(),
            current: on_a.version.get(),
        }
    );
    assert!(!ran);
    assert_eq!(fixture.project.history().unwrap().len(), history);

    // Una confirmación del pipeline sobre A también la hace chocar.
    let (_, fresh) = fixture.project.page(page_a).unwrap();
    let base = fresh.expect([RevisionScope::Page(page_a)]).unwrap();
    // El OCR propone un texto nuevo para un campo automático.
    let ocr = fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.ocr"),
            |writer| {
                writer.update_region(region_a, |region| {
                    let outcome = region.source_text_mut().propose(Proposal::new(
                        EditorialText::new("先輩、遅い！"),
                        AutomaticProvenance::Model,
                    ));
                    assert!(outcome.is_applied());
                    Ok(())
                })
            },
        )
        .unwrap();
    assert!(ocr.changed);
    assert!(matches!(
        fixture
            .project
            .commit(base, &command("region.edit"), |writer| writer
                .update_region(region_a, set_translation("x")))
            .unwrap_err(),
        StoreError::ScopeConflict { scope: RevisionScope::Page(page), .. } if page == page_a
    ));
}

#[test]
fn chapter_settings_have_their_own_revision() {
    let mut fixture = fixture();
    let page = fixture.page_id(0);
    let region = fixture.content.pages[0].regions[0].id();
    let revisions = fixture.project.revisions().unwrap();
    assert_eq!(revisions.chapter(), Some(ProjectRevision::FIRST));

    // Cambiar los ajustes del capítulo exige su revisión.
    let mut chapter = fixture.content.chapter.clone();
    chapter.style.target = None;
    let base_page = revisions.expect([RevisionScope::Page(page)]).unwrap();
    assert_eq!(
        fixture
            .project
            .commit(base_page.clone(), &command("chapter.edit"), |writer| writer
                .put_chapter(&chapter))
            .unwrap_err(),
        StoreError::UnguardedWrite
    );
    let base_chapter = revisions.expect([RevisionScope::Chapter]).unwrap();
    let edited = fixture
        .project
        .commit(base_chapter.clone(), &command("chapter.edit"), |writer| {
            writer.put_chapter(&chapter)
        })
        .unwrap();
    let after = fixture.project.revisions().unwrap();
    assert_eq!(after.chapter(), Some(edited.version));
    assert_eq!(after.page(page), revisions.page(page));

    // Un comando de página no choca con el cambio del capítulo; uno del
    // capítulo, sí.
    fixture
        .project
        .commit(base_page, &command("region.edit"), |writer| {
            writer.update_region(region, set_translation("Hola"))
        })
        .unwrap();
    assert_eq!(
        fixture
            .project
            .commit(base_chapter, &command("chapter.edit"), |writer| writer
                .put_chapter(&fixture.content.chapter))
            .unwrap_err(),
        StoreError::ScopeConflict {
            scope: RevisionScope::Chapter,
            expected: 1,
            current: edited.version.get(),
        }
    );
}

#[test]
fn replacements_need_the_revision_of_their_own_scope() {
    let mut fixture = fixture();
    let page_a = fixture.page_id(0);
    let revisions = fixture.project.revisions().unwrap();
    let base_a = revisions.expect([RevisionScope::Page(page_a)]).unwrap();
    let mut region_b = fixture.content.pages[1].regions[0].clone();
    region_b
        .translation_mut()
        .set_by_human(EditorialText::new("Festival"), None);
    // Sustituir o borrar en la página B con la revisión de A no se admite.
    assert_eq!(
        fixture
            .project
            .commit(base_a.clone(), &command("region.edit"), |writer| writer
                .put_region(&region_b))
            .unwrap_err(),
        StoreError::UnguardedWrite
    );
    assert_eq!(
        fixture
            .project
            .commit(base_a.clone(), &command("patch.remove"), |writer| writer
                .remove_patch(fixture.content.patches[0].id))
            .unwrap_err(),
        StoreError::UnguardedWrite
    );
    // Con revisiones de partida, un comando no puede cambiar un alcance que
    // no declaró, ni siquiera con `update_*` o creando.
    let new_region = musubi_domain::TextRegion::new(
        musubi_domain::RegionId::generate(&mut fixture.ids),
        region_b.page_id(),
        region_b.geometry().clone(),
        region_b.kind().clone(),
        5,
    )
    .unwrap();
    for error in [
        fixture
            .project
            .commit(base_a.clone(), &command("region.edit"), |writer| {
                writer.update_region(region_b.id(), set_translation("Festival"))
            })
            .unwrap_err(),
        fixture
            .project
            .commit(base_a.clone(), &command("region.add"), |writer| {
                writer.put_region(&new_region)
            })
            .unwrap_err(),
    ] {
        assert_eq!(error, StoreError::UnguardedWrite);
    }
    assert_eq!(fixture.project.revisions().unwrap(), revisions);

    // Declarando B se aplica y solo cambia la revisión de B.
    let both = revisions
        .expect([
            RevisionScope::Page(page_a),
            RevisionScope::Page(fixture.page_id(1)),
        ])
        .unwrap();
    let committed = fixture
        .project
        .commit(both, &command("region.edit"), |writer| {
            writer.update_region(region_b.id(), set_translation("Festival"))
        })
        .unwrap();
    let after = fixture.project.revisions().unwrap();
    assert_eq!(after.page(fixture.page_id(1)), Some(committed.version));
    assert_eq!(after.page(page_a), revisions.page(page_a));

    // `CheckedByCaller` conserva sus reglas: `update_*` en cualquier página
    // con propuestas automáticas que no tocan decisiones humanas.
    let checked = fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.translate"),
            |writer| {
                writer.update_region(region_b.id(), |region| {
                    let outcome = region.background_mut().propose(Proposal::new(
                        musubi_domain::BackgroundTreatment::Label,
                        AutomaticProvenance::Heuristic,
                    ));
                    assert!(outcome.is_applied());
                    Ok(())
                })
            },
        )
        .unwrap();
    assert!(checked.changed);
}

#[test]
fn notes_change_the_pages_of_their_regions_and_units_change_no_scope() {
    let mut fixture = fixture();
    let page_1 = fixture.page_id(0);
    let page_2 = fixture.page_id(1);
    let before = fixture.project.revisions().unwrap();
    // La primera nota se origina y se ancla en la página 1.
    let note = fixture.content.notes[0].id();
    let committed = fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.notes"),
            |writer| {
                writer.update_note(note, |note| {
                    let outcome = note.term_mut().propose(Proposal::new(
                        EditorialText::new("sempai"),
                        AutomaticProvenance::Llm,
                    ));
                    assert!(outcome.is_applied());
                    Ok(())
                })
            },
        )
        .unwrap();
    assert!(committed.changed);
    let after = fixture.project.revisions().unwrap();
    assert_eq!(after.page(page_1), Some(committed.version));
    assert_eq!(after.page(page_2), before.page(page_2));
    assert_eq!(after.chapter(), before.chapter());

    // Una unidad de trabajo avanza el contador global y ningún alcance.
    let unit = fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("pipeline.ocr"),
            |writer| {
                writer.put_unit_state(
                    &UnitState {
                        stage: StageKind::Ocr,
                        scope: UnitScope::Page(page_2),
                        status: UnitStatus::Current,
                        input_key: Some(hash(81)),
                    },
                    &[],
                    musubi_domain::UnitResult::None,
                )
            },
        )
        .unwrap();
    assert!(unit.changed);
    let latest = fixture.project.revisions().unwrap();
    assert_eq!(latest.commit(), unit.version);
    assert_eq!(latest.scopes(), after.scopes());
}

#[test]
fn page_and_panel_commands_require_only_their_page() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let page2 = fixture.page_id(1);

    // put_page existente.
    let mut page = fixture.content.pages[0].page.clone();
    page.note_band_mut()
        .set_by_human(NoteBandPosition::Bottom, None);
    let wrong = other_page(&fixture, page2);
    rejected(
        &mut fixture.project,
        wrong,
        StoreError::UnguardedWrite,
        |writer| writer.put_page(&page),
    );
    let guard = page_guard(&fixture, page1);
    only_page(&mut fixture.project, page1, guard, |writer| {
        writer.put_page(&page)
    });

    // update_page.
    let wrong = other_page(&fixture, page2);
    rejected(
        &mut fixture.project,
        wrong,
        StoreError::UnguardedWrite,
        |writer| {
            writer.update_page(page1, |page| {
                page.note_band_mut()
                    .set_by_human(NoteBandPosition::Top, None);
                Ok(())
            })
        },
    );
    let guard = page_guard(&fixture, page1);
    only_page(&mut fixture.project, page1, guard, |writer| {
        writer.update_page(page1, |page| {
            page.note_band_mut()
                .set_by_human(NoteBandPosition::Top, None);
            Ok(())
        })
    });

    // put_panel existente y update_panel.
    let mut panel = fixture.content.pages[0].panels[1].clone();
    panel.geometry_mut().confirm_by_human(Some(hash(70)));
    let wrong = other_page(&fixture, page2);
    rejected(
        &mut fixture.project,
        wrong,
        StoreError::UnguardedWrite,
        |writer| writer.put_panel(&panel),
    );
    let guard = page_guard(&fixture, page1);
    only_page(&mut fixture.project, page1, guard, |writer| {
        writer.put_panel(&panel)
    });
    let panel_id = panel.id();
    let wrong = other_page(&fixture, page2);
    rejected(
        &mut fixture.project,
        wrong,
        StoreError::UnguardedWrite,
        |writer| {
            writer.update_panel(panel_id, |panel| {
                panel.set_reading_order(4);
                Ok(())
            })
        },
    );
    let guard = page_guard(&fixture, page1);
    only_page(&mut fixture.project, page1, guard, |writer| {
        writer.update_panel(panel_id, |panel| {
            panel.set_reading_order(5);
            Ok(())
        })
    });

    // remove_panel, archive_panel y restore_panel sobre una viñeta nueva de
    // la página 2, sin secuencia ni regiones que la referencien.
    let added = PanelId::generate(&mut fixture.ids);
    let panel = Panel::new(
        added,
        page2,
        Tracked::from_proposal(model(
            RegionGeometry::from_bbox(rect(10.0, 10.0, 100.0, 100.0)),
            0.9,
            71,
        )),
        0,
    );
    fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("panel.add"),
            |writer| writer.put_panel(&panel),
        )
        .unwrap();
    for operation in 0u8..3 {
        match operation {
            0 => {
                let wrong = other_page(&fixture, page1);
                rejected(
                    &mut fixture.project,
                    wrong,
                    StoreError::UnguardedWrite,
                    |writer| writer.archive_panel(added),
                );
                let guard = page_guard(&fixture, page2);
                only_page(&mut fixture.project, page2, guard, |writer| {
                    writer.archive_panel(added)
                });
            }
            1 => {
                let wrong = other_page(&fixture, page1);
                rejected(
                    &mut fixture.project,
                    wrong,
                    StoreError::UnguardedWrite,
                    |writer| writer.restore_panel(added),
                );
                let guard = page_guard(&fixture, page2);
                only_page(&mut fixture.project, page2, guard, |writer| {
                    writer.restore_panel(added)
                });
            }
            _ => {
                let wrong = other_page(&fixture, page1);
                rejected(
                    &mut fixture.project,
                    wrong,
                    StoreError::UnguardedWrite,
                    |writer| writer.remove_panel(added),
                );
                let guard = page_guard(&fixture, page2);
                only_page(&mut fixture.project, page2, guard, |writer| {
                    writer.remove_panel(added)
                });
            }
        }
    }
}

#[test]
fn region_and_patch_commands_require_their_page() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let page2 = fixture.page_id(1);

    let added = RegionId::generate(&mut fixture.ids);
    let region = TextRegion::new(
        added,
        page2,
        Tracked::from_proposal(model(
            RegionGeometry::from_bbox(rect(10.0, 10.0, 50.0, 50.0)),
            0.9,
            91,
        )),
        Tracked::from_proposal(model(RegionKind::DialogueBubble, 0.9, 92)),
        0,
    )
    .unwrap();
    fixture
        .project
        .commit(
            Precondition::CheckedByCaller,
            &command("region.add"),
            |writer| writer.put_region(&region),
        )
        .unwrap();
    let wrong = other_page(&fixture, page1);
    rejected(
        &mut fixture.project,
        wrong,
        StoreError::UnguardedWrite,
        |writer| writer.remove_region(added),
    );
    let guard = page_guard(&fixture, page2);
    only_page(&mut fixture.project, page2, guard, |writer| {
        writer.remove_region(added)
    });

    let patch = *fixture
        .content
        .patches
        .iter()
        .find(|patch| patch.page_id == page1)
        .unwrap();
    let patch_id = patch.id;
    let mut edited = patch;
    edited.source_hash = hash(111);
    let wrong = other_page(&fixture, page2);
    rejected(
        &mut fixture.project,
        wrong,
        StoreError::UnguardedWrite,
        |writer| writer.put_patch(&edited),
    );
    let guard = page_guard(&fixture, page1);
    only_page(&mut fixture.project, page1, guard, |writer| {
        writer.put_patch(&edited)
    });
    let wrong = other_page(&fixture, page2);
    rejected(
        &mut fixture.project,
        wrong,
        StoreError::UnguardedWrite,
        |writer| {
            writer.update_patch(patch_id, |patch| {
                patch.source_hash = hash(112);
                Ok(())
            })
        },
    );
    let guard = page_guard(&fixture, page1);
    only_page(&mut fixture.project, page1, guard, |writer| {
        writer.update_patch(patch_id, |patch| {
            patch.source_hash = hash(113);
            Ok(())
        })
    });
}

#[test]
fn existing_note_commands_require_the_pages_of_their_regions() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let page2 = fixture.page_id(1);
    let region_c = fixture.content.pages[1].regions[0].id();
    let mut note = fixture
        .content
        .notes
        .iter()
        .find(|note| note.origin_region_id() == region_c)
        .unwrap()
        .clone();
    let note_id = note.id();
    note.explanation_mut()
        .set_by_human(EditorialText::new("N. del T.: otra explicación."), None);

    let wrong = other_page(&fixture, page1);
    rejected(
        &mut fixture.project,
        wrong,
        StoreError::UnguardedWrite,
        |writer| writer.put_note(&note),
    );
    let guard = page_guard(&fixture, page2);
    only_page(&mut fixture.project, page2, guard, |writer| {
        writer.put_note(&note)
    });

    for operation in 0u8..3 {
        match operation {
            0 => {
                let wrong = other_page(&fixture, page1);
                rejected(
                    &mut fixture.project,
                    wrong,
                    StoreError::UnguardedWrite,
                    |writer| writer.archive_note(note_id),
                );
                let guard = page_guard(&fixture, page2);
                only_page(&mut fixture.project, page2, guard, |writer| {
                    writer.archive_note(note_id)
                });
            }
            1 => {
                let wrong = other_page(&fixture, page1);
                rejected(
                    &mut fixture.project,
                    wrong,
                    StoreError::UnguardedWrite,
                    |writer| writer.restore_note(note_id),
                );
                let guard = page_guard(&fixture, page2);
                only_page(&mut fixture.project, page2, guard, |writer| {
                    writer.restore_note(note_id)
                });
            }
            _ => {
                let wrong = other_page(&fixture, page1);
                rejected(
                    &mut fixture.project,
                    wrong,
                    StoreError::UnguardedWrite,
                    |writer| writer.remove_note(note_id),
                );
                let guard = page_guard(&fixture, page2);
                only_page(&mut fixture.project, page2, guard, |writer| {
                    writer.remove_note(note_id)
                });
            }
        }
    }
}

#[test]
fn moving_a_note_anchor_advances_both_pages_and_not_the_chapter() {
    let mut fixture = fixture();
    let page1 = fixture.page_id(0);
    let page2 = fixture.page_id(1);
    let region_c = fixture.content.pages[1].regions[0].id();
    let mut note = fixture.content.notes[0].clone();
    note.anchor_mut().set_by_human(
        NoteAnchor::Background {
            region_id: region_c,
        },
        Some(hash(81)),
    );

    // Declarando solo la página de origen no basta: el anclaje también
    // cambia de página.
    let only_origin = fixture
        .project
        .revisions()
        .unwrap()
        .expect([RevisionScope::Page(page1)])
        .unwrap();
    rejected(
        &mut fixture.project,
        only_origin,
        StoreError::UnguardedWrite,
        |writer| writer.put_note(&note),
    );

    let before = fixture.project.revisions().unwrap();
    let precondition = before
        .expect([RevisionScope::Page(page1), RevisionScope::Page(page2)])
        .unwrap();
    let committed = fixture
        .project
        .commit(precondition, &command("note.edit"), |writer| {
            writer.put_note(&note)
        })
        .unwrap();
    assert!(committed.changed);
    let after = fixture.project.revisions().unwrap();
    assert_eq!(after.page(page1), Some(committed.version));
    assert_eq!(after.page(page2), Some(committed.version));
    assert_eq!(after.chapter(), before.chapter());
}

#[test]
fn unknown_scopes_are_rejected() {
    let mut fixture = fixture();
    let (_, page_revisions) = fixture.project.page(fixture.page_id(0)).unwrap();
    // La lectura de una página no incluye las demás ni el capítulo.
    assert_eq!(
        page_revisions
            .expect([RevisionScope::Page(fixture.page_id(1))])
            .unwrap_err(),
        StoreError::NotFound {
            entity: "la revisión del alcance"
        }
    );
    assert_eq!(page_revisions.chapter(), None);
    let missing = musubi_domain::PageId::generate(&mut fixture.ids);
    assert_eq!(
        fixture
            .project
            .commit(
                Precondition::expected([(RevisionScope::Page(missing), ProjectRevision::FIRST)]),
                &command("region.edit"),
                |_| Ok(())
            )
            .unwrap_err(),
        StoreError::NotFound {
            entity: "la página"
        }
    );
}
