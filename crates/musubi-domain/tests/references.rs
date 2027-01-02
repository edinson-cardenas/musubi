//! Pertenencia de referencias y geometría válida (S1.1, §4.1–§4.3).

mod common;

use common::{
    asset, chapter_fixture, detected_panel, detected_region, dimensions, full_mask, hash, ids,
    proptest_config, rebuild_page, rebuild_region, rect,
};
use musubi_domain::{
    AssetRole, AutomaticProvenance, ChapterContent, ChapterId, CleanPatch, CulturalNote,
    EditorialText, ElementRef, GeometryError, MaskExtent, MaskQuality, MaskRef, NoteAnchor,
    NoteDisposition, NoteId, PageId, PanelId, PatchAction, PatchApplicability, PatchId, PixelPoint,
    PixelRect, PixelSize, Point, Polygon, Proposal, ReferenceError, RegionGeometry, RegionId,
    ReviewError, Series, SeriesId, StyleGuide, TargetLanguage, Tracked,
};
use proptest::prelude::*;

fn note_with(
    id: NoteId,
    chapter_id: ChapterId,
    origin: RegionId,
    anchor: NoteAnchor,
) -> CulturalNote {
    let llm = |text: &str| {
        Tracked::from_proposal(Proposal::new(
            EditorialText::new(text),
            AutomaticProvenance::Llm,
        ))
    };
    CulturalNote::new(
        id,
        chapter_id,
        origin,
        llm("senpai"),
        llm("N. del T.: Compañero de más antigüedad."),
        Tracked::from_proposal(Proposal::new(anchor, AutomaticProvenance::Llm)),
        Tracked::from_proposal(Proposal::new(
            NoteDisposition::Included,
            AutomaticProvenance::Llm,
        )),
    )
    .unwrap()
}

fn note(chapter_id: ChapterId, origin: RegionId, anchor: NoteAnchor) -> CulturalNote {
    note_with(NoteId::generate(&mut ids()), chapter_id, origin, anchor)
}

fn patch(page_id: PageId, mask: MaskRef, action: PatchAction) -> CleanPatch {
    CleanPatch {
        id: PatchId::generate(&mut ids()),
        page_id,
        source_hash: hash(1),
        mask,
        action,
    }
}

fn crop(x: u32, y: u32, width: u32, height: u32) -> MaskExtent {
    MaskExtent::Crop(
        PixelRect::new(PixelPoint { x, y }, PixelSize::new(width, height).unwrap()).unwrap(),
    )
}

fn page_id(chapter: &ChapterContent, index: usize) -> PageId {
    chapter.pages[index].page.id()
}

fn region_id(chapter: &ChapterContent, page: usize, index: usize) -> RegionId {
    chapter.pages[page].regions[index].id()
}

fn other_page() -> PageId {
    PageId::generate(&mut ids())
}

#[test]
fn fixture_id_generators_never_repeat_ids() {
    let first = RegionId::generate(&mut ids());
    let second = RegionId::generate(&mut ids());
    assert_ne!(first, second);
    let fixture = chapter_fixture();
    assert_ne!(first, fixture.pages[0].regions[0].id());
}

#[test]
fn a_consistent_two_page_chapter_is_valid() {
    let mut chapter = chapter_fixture();
    let first = page_id(&chapter, 0);
    let panel_id = chapter.pages[0].panels[0].id();
    let origin = region_id(&chapter, 0, 0);
    let on_second_page = region_id(&chapter, 1, 0);
    let content = &mut chapter.pages[0];
    let region = &mut content.regions[0];
    region.panel_id_mut().set_by_human(panel_id, None);
    region.text_mask_mut().set_by_human(
        MaskRef {
            asset: asset(first, AssetRole::TextMask, 7),
            extent: crop(100, 100, 150, 120),
            quality: MaskQuality::Usable,
        },
        None,
    );
    region.bubble_mask_mut().set_by_human(
        MaskRef {
            quality: MaskQuality::Provisional,
            ..full_mask(first, AssetRole::BubbleMask, 8)
        },
        None,
    );
    let sequence = content.regions.iter().map(|r| r.id()).collect();
    content.page.set_region_sequence_by_human(sequence);
    content.page.set_panel_sequence_by_human(vec![panel_id]);
    // La nota nace en la página 1 y su llamada queda en la página 2.
    chapter.notes.push(note(
        chapter.chapter.id,
        origin,
        NoteAnchor::Background {
            region_id: on_second_page,
        },
    ));
    chapter.patches.push(patch(
        first,
        full_mask(first, AssetRole::PatchMask, 9),
        PatchAction::Paint(asset(first, AssetRole::PatchPaint, 10)),
    ));
    assert_eq!(chapter.validate(), Ok(()));
}

#[test]
fn rejects_a_page_from_another_chapter() {
    let mut chapter = chapter_fixture();
    let other = ChapterId::generate(&mut ids());
    rebuild_page(&mut chapter.pages[1], |page| page.chapter_id = other);
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::PageOfOtherChapter {
            page: page_id(&chapter, 1),
            actual: other
        })
    );
}

#[test]
fn rejects_duplicated_pages_and_page_numbers() {
    let mut chapter = chapter_fixture();
    let copy = chapter.pages[0].clone();
    chapter.pages.push(copy);
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::Duplicate {
            element: ElementRef::Page(page_id(&chapter, 0))
        })
    );

    let mut chapter = chapter_fixture();
    let number = chapter.pages[0].page.number();
    rebuild_page(&mut chapter.pages[1], |page| page.number = number);
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::DuplicatePageNumber { number })
    );
}

#[test]
fn a_panel_id_cannot_live_in_two_pages() {
    let mut chapter = chapter_fixture();
    let shared = chapter.pages[0].panels[0].id();
    let second = page_id(&chapter, 1);
    chapter.pages[1]
        .panels
        .push(detected_panel(shared, second, rect(0.0, 0.0, 10.0, 10.0)));
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::Duplicate {
            element: ElementRef::Panel(shared)
        })
    );
}

#[test]
fn a_region_id_cannot_live_in_two_pages() {
    let mut chapter = chapter_fixture();
    let shared = region_id(&chapter, 0, 0);
    let second = page_id(&chapter, 1);
    chapter.pages[1].regions[0] = detected_region(shared, second, 0);
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::Duplicate {
            element: ElementRef::Region(shared)
        })
    );
}

#[test]
fn rejects_regions_and_panels_of_another_page() {
    let other = other_page();
    let mut chapter = chapter_fixture();
    rebuild_region(&mut chapter.pages[0].regions[1], |region| {
        region.page_id = other
    });
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::ElementOfOtherPage {
            element: ElementRef::Region(region_id(&chapter, 0, 1)),
            actual: other
        })
    );

    let mut chapter = chapter_fixture();
    let panel = chapter.pages[0].panels[0].id();
    chapter.pages[0].panels[0] = detected_panel(panel, other, rect(0.0, 0.0, 10.0, 10.0));
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::ElementOfOtherPage {
            element: ElementRef::Panel(panel),
            actual: other
        })
    );
}

#[test]
fn panels_must_stay_inside_their_page() {
    let mut chapter = chapter_fixture();
    let first = page_id(&chapter, 0);
    let panel = chapter.pages[0].panels[0].id();
    chapter.pages[0].panels[0] = detected_panel(panel, first, rect(0.0, 1400.0, 1000.0, 200.0));
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::GeometryOutsidePage {
            element: ElementRef::Panel(panel)
        })
    );
}

#[test]
fn a_region_can_only_join_a_panel_of_its_page() {
    let mut chapter = chapter_fixture();
    let panel_of_page_one = chapter.pages[0].panels[0].id();
    let region = &mut chapter.pages[1].regions[0];
    let _ = region.panel_id_mut().propose(Proposal::new(
        panel_of_page_one,
        AutomaticProvenance::Heuristic,
    ));
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::PanelOutsidePage {
            region: region_id(&chapter, 1, 0),
            panel: panel_of_page_one
        })
    );
}

#[test]
fn text_masks_must_belong_to_the_page_have_their_role_and_fit() {
    let other = other_page();
    let mut chapter = chapter_fixture();
    let first = page_id(&chapter, 0);
    let id = region_id(&chapter, 0, 0);
    let owner = ElementRef::Region(id);
    let set = |chapter: &mut ChapterContent, mask| {
        chapter.pages[0].regions[0]
            .text_mask_mut()
            .set_by_human(mask, None);
    };

    set(&mut chapter, full_mask(other, AssetRole::TextMask, 3));
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::AssetOfOtherPage {
            owner,
            asset_page: other
        })
    );

    set(&mut chapter, full_mask(first, AssetRole::BubbleMask, 3));
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::WrongAssetRole {
            owner,
            expected: AssetRole::TextMask,
            found: AssetRole::BubbleMask
        })
    );

    set(
        &mut chapter,
        MaskRef {
            extent: crop(990, 0, 20, 20),
            ..full_mask(first, AssetRole::TextMask, 3)
        },
    );
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::MaskOutsidePage { owner })
    );
}

#[test]
fn bubble_masks_must_belong_to_the_page_have_their_role_and_fit() {
    let other = other_page();
    let mut chapter = chapter_fixture();
    let second = page_id(&chapter, 1);
    let owner = ElementRef::Region(region_id(&chapter, 1, 0));
    let set = |chapter: &mut ChapterContent, mask| {
        chapter.pages[1].regions[0]
            .bubble_mask_mut()
            .set_by_human(mask, None);
    };

    set(&mut chapter, full_mask(other, AssetRole::BubbleMask, 3));
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::AssetOfOtherPage {
            owner,
            asset_page: other
        })
    );

    set(&mut chapter, full_mask(second, AssetRole::TextMask, 3));
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::WrongAssetRole {
            owner,
            expected: AssetRole::BubbleMask,
            found: AssetRole::TextMask
        })
    );

    set(
        &mut chapter,
        MaskRef {
            extent: crop(0, 1490, 10, 20),
            ..full_mask(second, AssetRole::BubbleMask, 3)
        },
    );
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::MaskOutsidePage { owner })
    );
}

#[test]
fn the_page_source_must_be_its_own_source_image() {
    let mut chapter = chapter_fixture();
    let first = page_id(&chapter, 0);
    let owner = ElementRef::Page(first);
    rebuild_page(&mut chapter.pages[0], |page| {
        page.source.role = AssetRole::CleanArt
    });
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::WrongAssetRole {
            owner,
            expected: AssetRole::SourceImage,
            found: AssetRole::CleanArt
        })
    );

    let other = other_page();
    let mut chapter = chapter_fixture();
    rebuild_page(&mut chapter.pages[0], |page| {
        page.source = asset(other, AssetRole::SourceImage, 1)
    });
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::AssetOfOtherPage {
            owner,
            asset_page: other
        })
    );
}

#[test]
fn geometry_and_anchors_must_stay_inside_the_page() {
    let mut chapter = chapter_fixture();
    let id = region_id(&chapter, 0, 0);
    chapter.pages[0].regions[0].geometry_mut().set_by_human(
        RegionGeometry::from_bbox(rect(950.0, 10.0, 100.0, 40.0)),
        None,
    );
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::GeometryOutsidePage {
            element: ElementRef::Region(id)
        })
    );

    let mut chapter = chapter_fixture();
    chapter.pages[0].regions[0]
        .sfx_anchor_mut()
        .set_by_human(Point::new(10.0, 1500.5).unwrap(), None);
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::AnchorOutsidePage { region: id })
    );
}

#[test]
fn region_sequences_reference_existing_unique_regions() {
    let mut chapter = chapter_fixture();
    let first = page_id(&chapter, 0);
    let region = region_id(&chapter, 0, 0);
    chapter.pages[0]
        .page
        .set_region_sequence_by_human(vec![region, region]);
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::RepeatedInSequence {
            page: first,
            element: ElementRef::Region(region)
        })
    );

    // Una región de la otra página tampoco pertenece a esta secuencia.
    let foreign = region_id(&chapter, 1, 0);
    chapter.pages[0]
        .page
        .set_region_sequence_by_human(vec![foreign]);
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::UnknownInSequence {
            page: first,
            element: ElementRef::Region(foreign)
        })
    );
}

#[test]
fn panel_sequences_reference_existing_unique_panels() {
    let mut chapter = chapter_fixture();
    let first = page_id(&chapter, 0);
    let panel = chapter.pages[0].panels[0].id();
    chapter.pages[0]
        .page
        .set_panel_sequence_by_human(vec![panel, panel]);
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::RepeatedInSequence {
            page: first,
            element: ElementRef::Panel(panel)
        })
    );

    let stranger = PanelId::generate(&mut ids());
    chapter.pages[0]
        .page
        .set_panel_sequence_by_human(vec![stranger]);
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::UnknownInSequence {
            page: first,
            element: ElementRef::Panel(stranger)
        })
    );
}

#[test]
fn duplicated_regions_notes_and_patches_are_rejected() {
    let mut chapter = chapter_fixture();
    let copy = chapter.pages[0].regions[0].clone();
    chapter.pages[0].regions.push(copy);
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::Duplicate {
            element: ElementRef::Region(region_id(&chapter, 0, 0))
        })
    );

    let mut chapter = chapter_fixture();
    let region = region_id(&chapter, 0, 0);
    let note = note(
        chapter.chapter.id,
        region,
        NoteAnchor::Background { region_id: region },
    );
    let note_id = note.id();
    chapter.notes = vec![note.clone(), note];
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::Duplicate {
            element: ElementRef::Note(note_id)
        })
    );

    let mut chapter = chapter_fixture();
    let first = page_id(&chapter, 0);
    let patch = patch(
        first,
        full_mask(first, AssetRole::PatchMask, 2),
        PatchAction::Restore,
    );
    chapter.patches = vec![patch, patch];
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::Duplicate {
            element: ElementRef::Patch(patch.id)
        })
    );
}

#[test]
fn notes_must_reference_regions_of_their_chapter() {
    let mut chapter = chapter_fixture();
    let region = region_id(&chapter, 0, 0);
    let stranger = RegionId::generate(&mut ids());
    let note_id = NoteId::generate(&mut ids());
    let chapter_id = chapter.chapter.id;

    chapter.notes = vec![note_with(
        note_id,
        chapter_id,
        region,
        NoteAnchor::Background {
            region_id: stranger,
        },
    )];
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::NoteRegionOutsideChapter {
            note: note_id,
            region: stranger
        })
    );

    // Origen ajeno con un anclaje válido.
    chapter.notes = vec![note_with(
        note_id,
        chapter_id,
        stranger,
        NoteAnchor::Background { region_id: region },
    )];
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::NoteRegionOutsideChapter {
            note: note_id,
            region: stranger
        })
    );

    let other_chapter = ChapterId::generate(&mut ids());
    chapter.notes = vec![note_with(
        note_id,
        other_chapter,
        region,
        NoteAnchor::Background { region_id: region },
    )];
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::NoteOfOtherChapter {
            note: note_id,
            actual: other_chapter
        })
    );

    chapter.notes = vec![note_with(
        note_id,
        chapter_id,
        region,
        NoteAnchor::Text {
            region_id: region,
            text_hash: hash(4),
            byte_range: 5..5,
        },
    )];
    assert_eq!(
        chapter.validate(),
        Err(ReferenceError::InvalidNoteRange { note: note_id })
    );
}

#[test]
fn patches_must_use_masks_and_paint_of_their_page() {
    let chapter = chapter_fixture();
    let first = page_id(&chapter, 0);
    let other = other_page();
    let check = |patch: CleanPatch, expected: ReferenceError| {
        let mut chapter = chapter_fixture();
        chapter.patches.push(patch);
        assert_eq!(chapter.validate(), Err(expected));
    };

    let outside = patch(
        other,
        full_mask(other, AssetRole::PatchMask, 2),
        PatchAction::Restore,
    );
    check(
        outside,
        ReferenceError::PatchPageOutsideChapter {
            patch: outside.id,
            page: other,
        },
    );

    let foreign_mask = patch(
        first,
        full_mask(other, AssetRole::PatchMask, 2),
        PatchAction::Restore,
    );
    check(
        foreign_mask,
        ReferenceError::AssetOfOtherPage {
            owner: ElementRef::Patch(foreign_mask.id),
            asset_page: other,
        },
    );

    let wrong_role = patch(
        first,
        full_mask(first, AssetRole::TextMask, 2),
        PatchAction::Restore,
    );
    check(
        wrong_role,
        ReferenceError::WrongAssetRole {
            owner: ElementRef::Patch(wrong_role.id),
            expected: AssetRole::PatchMask,
            found: AssetRole::TextMask,
        },
    );

    let cropped_outside = patch(
        first,
        MaskRef {
            extent: crop(995, 1495, 10, 10),
            ..full_mask(first, AssetRole::PatchMask, 2)
        },
        PatchAction::Restore,
    );
    check(
        cropped_outside,
        ReferenceError::MaskOutsidePage {
            owner: ElementRef::Patch(cropped_outside.id),
        },
    );

    let foreign_paint = patch(
        first,
        full_mask(first, AssetRole::PatchMask, 2),
        PatchAction::Paint(asset(other, AssetRole::PatchPaint, 3)),
    );
    check(
        foreign_paint,
        ReferenceError::AssetOfOtherPage {
            owner: ElementRef::Patch(foreign_paint.id),
            asset_page: other,
        },
    );
}

/// Si cambió la imagen, su máscara puede no caber en la nueva: el parche se conserva (§4.4).
/// Sus recursos siguen teniendo que ser suyos.
#[test]
fn a_patch_of_another_image_may_be_outside_the_page() {
    let chapter = chapter_fixture();
    let first = page_id(&chapter, 0);
    let mut old = patch(
        first,
        MaskRef {
            extent: crop(995, 1495, 10, 10),
            ..full_mask(first, AssetRole::PatchMask, 2)
        },
        PatchAction::Restore,
    );
    old.source_hash = hash(200);
    let check = |patch: CleanPatch| {
        let mut chapter = chapter_fixture();
        chapter.patches.push(patch);
        chapter.validate()
    };
    assert_eq!(check(old), Ok(()));
    old.mask = full_mask(first, AssetRole::TextMask, 2);
    assert!(matches!(
        check(old),
        Err(ReferenceError::WrongAssetRole { .. })
    ));
}

#[test]
fn a_patch_over_a_changed_source_needs_review() {
    let chapter = chapter_fixture();
    let first = page_id(&chapter, 0);
    let patch = patch(
        first,
        full_mask(first, AssetRole::PatchMask, 2),
        PatchAction::Restore,
    );
    assert_eq!(patch.applicability(hash(1)), PatchApplicability::Apply);
    assert_eq!(
        patch.applicability(hash(2)),
        PatchApplicability::NeedsReview
    );
}

#[test]
fn no_lettering_confirmation_is_bound_to_the_seen_revision() {
    let mut chapter = chapter_fixture();
    let page = &mut chapter.pages[1].page;
    assert_eq!(
        page.confirm_no_lettering(hash(1), hash(2)),
        Err(ReviewError::StaleRevision {
            seen: hash(1),
            current: hash(2)
        })
    );
    assert_eq!(page.no_lettering(), None);
    assert!(!page.is_confirmed_without_lettering(hash(2)));

    page.confirm_no_lettering(hash(2), hash(2)).unwrap();
    assert!(page.is_confirmed_without_lettering(hash(2)));
    assert!(!page.is_confirmed_without_lettering(hash(3)));
}

#[test]
fn the_effective_style_requires_the_chapter_series() {
    let chapter = chapter_fixture();
    let mut series = Series {
        id: chapter.chapter.series_id,
        name: "Serie sintética".to_owned(),
        style: StyleGuide::default(),
    };
    let mut chapter = chapter.chapter;
    chapter.style.target = Some(TargetLanguage::EuropeanSpanish);
    assert_eq!(
        chapter.effective_style(&series).unwrap().target,
        TargetLanguage::EuropeanSpanish
    );
    let expected = SeriesId::generate(&mut ids());
    series.id = expected;
    assert_eq!(
        chapter.effective_style(&series),
        Err(ReferenceError::ChapterOfOtherSeries {
            chapter: chapter.id,
            expected,
            actual: chapter.series_id
        })
    );
}

#[test]
fn polygons_must_lie_inside_their_box() {
    let point = |x, y| Point::new(x, y).unwrap();
    let polygon = Polygon::new(vec![point(0.0, 0.0), point(10.0, 0.0), point(10.0, 12.0)]).unwrap();
    assert_eq!(
        RegionGeometry::new(rect(0.0, 0.0, 10.0, 10.0), Some(polygon)),
        Err(GeometryError::PolygonOutsideBbox)
    );
}

proptest! {
    #![proptest_config(proptest_config("proptest-regressions/tests/references.txt"))]

    #[test]
    fn region_boxes_are_valid_exactly_when_they_fit_the_page(
        x in -50.0_f32..1050.0,
        y in -50.0_f32..1550.0,
        width in 1.0_f32..400.0,
        height in 1.0_f32..400.0,
    ) {
        let mut chapter = chapter_fixture();
        let bbox = rect(x, y, width, height);
        chapter.pages[0].regions[0]
            .geometry_mut()
            .set_by_human(RegionGeometry::from_bbox(bbox), None);
        let page = dimensions().work();
        let inside = x >= 0.0
            && y >= 0.0
            && bbox.right() <= page.width() as f32
            && bbox.bottom() <= page.height() as f32;
        prop_assert_eq!(chapter.validate().is_ok(), inside);
    }
}
