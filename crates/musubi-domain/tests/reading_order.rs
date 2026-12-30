//! Orden de lectura con viñetas y asociación de regiones (S3.4, §6.4).

mod common;

use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;

use common::{
    asset, chapter_fixture, detected_panel, detected_region, dimensions, proptest_config, rect,
};
use musubi_domain::order::{
    PageOrder, READING_ORDER_VERSION, associate_panel, page_order, preserves_sequence,
    reading_order, renumber,
};
use musubi_domain::{
    AssetRole, AutomaticProvenance, Page, PageContent, PageId, Panel, PanelChanges, PanelDetection,
    PanelId, Proposal, Provenance, Rect, RegionGeometry, RegionId, ResolutionOrigin,
    SequentialIdGenerator, TextRegion, reconcile_panels,
};

const REGRESSIONS: &str = "proptest-regressions/tests/reading_order.txt";

struct Scene {
    ids: SequentialIdGenerator,
    content: PageContent,
}

impl Scene {
    fn new() -> Self {
        let mut ids = SequentialIdGenerator::new(1_800_000_000_000);
        let chapter = chapter_fixture().chapter.id;
        let id = PageId::generate(&mut ids);
        let page = Page::new(
            id,
            chapter,
            1.try_into().unwrap(),
            dimensions(),
            ResolutionOrigin::Declared,
            asset(id, AssetRole::SourceImage, 1),
        );
        Self {
            ids,
            content: PageContent {
                page,
                panels: Vec::new(),
                regions: Vec::new(),
            },
        }
    }

    /// Página de 1000 × 1500 con cuatro viñetas, en orden de lectura.
    fn grid() -> (Self, [PanelId; 4]) {
        let mut scene = Self::new();
        // Los ID no siguen el orden de lectura.
        let d = scene.panel(rect(0.0, 760.0, 490.0, 740.0));
        let b = scene.panel(rect(0.0, 0.0, 490.0, 740.0));
        let a = scene.panel(rect(510.0, 0.0, 490.0, 740.0));
        let c = scene.panel(rect(510.0, 760.0, 490.0, 740.0));
        (scene, [a, b, c, d])
    }

    fn panel(&mut self, bbox: Rect) -> PanelId {
        let id = PanelId::generate(&mut self.ids);
        let panel = detected_panel(id, self.content.page.id(), bbox);
        self.content.panels.push(panel);
        id
    }

    fn region(&mut self, bbox: Rect) -> RegionId {
        let id = RegionId::generate(&mut self.ids);
        let mut region = detected_region(id, self.content.page.id(), 0);
        let geometry = RegionGeometry::from_bbox(bbox);
        let _ = region
            .geometry_mut()
            .propose(Proposal::new(geometry, AutomaticProvenance::Model));
        self.content.regions.push(region);
        id
    }

    /// Región de 100 × 100 con esa esquina.
    fn text(&mut self, x: f32, y: f32) -> RegionId {
        self.region(rect(x, y, 100.0, 100.0))
    }

    fn get(&mut self, id: RegionId) -> &mut TextRegion {
        self.content
            .regions
            .iter_mut()
            .find(|region| region.id() == id)
            .unwrap()
    }

    /// El mismo orden con los elementos en cualquier posición y al numerar.
    fn order(&self) -> PageOrder {
        let content = &self.content;
        let order = page_order(&content.page, &content.panels, &content.regions);
        let reversed = page_order(
            &content.page,
            content.panels.iter().rev(),
            content.regions.iter().rev(),
        );
        assert_eq!(order, reversed);
        let mut numbered = content.clone();
        renumber(&mut numbered);
        numbered.panels.sort_by_key(Panel::reading_order);
        numbered.regions.sort_by_key(TextRegion::reading_order);
        let panels: Vec<_> = numbered.panels.iter().map(Panel::id).collect();
        let regions: Vec<_> = numbered.regions.iter().map(TextRegion::id).collect();
        assert_eq!((&order.panels, &order.regions), (&panels, &regions));
        order
    }

    /// Repite la detección de las viñetas que ya hay, más `new`.
    fn detect_panels(&mut self, boxes: &[Rect]) -> PanelChanges {
        let detections = boxes
            .iter()
            .map(|bbox| PanelDetection {
                geometry: Proposal::new(
                    RegionGeometry::from_bbox(*bbox),
                    AutomaticProvenance::Heuristic,
                ),
            })
            .collect();
        reconcile_panels(&self.content, &[], detections, &[], &mut self.ids)
            .unwrap()
            .apply(&self.content)
            .unwrap()
    }
}

// ---------------------------------------------------------------------------
// Orden de la página

#[test]
fn regions_follow_their_panels() {
    let (mut scene, panels) = Scene::grid();
    // La de la segunda viñeta empieza más arriba que las de la primera.
    let second = scene.text(100.0, 20.0);
    let fourth = scene.text(100.0, 800.0);
    let first_low = scene.text(550.0, 500.0);
    let first_left = scene.text(600.0, 100.0);
    let first_right = scene.text(850.0, 110.0);
    let third = scene.text(600.0, 1300.0);
    let order = scene.order();
    assert_eq!(order.panels, panels);
    assert_eq!(
        order.regions,
        [first_right, first_left, first_low, second, third, fourth]
    );
}

#[test]
fn without_panels_the_regions_use_the_same_criterion() {
    let mut scene = Scene::new();
    let left_top = scene.text(100.0, 100.0);
    let left_low = scene.text(100.0, 300.0);
    let tall_right = scene.region(rect(700.0, 90.0, 100.0, 320.0));
    let last = scene.text(800.0, 900.0);
    assert_eq!(
        scene.order().regions,
        [tall_right, left_top, left_low, last]
    );
    assert_eq!(Scene::new().order().regions, []);
}

#[test]
fn a_region_without_a_panel_enters_the_page_by_its_position() {
    let (mut scene, panels) = Scene::grid();
    // En el centro, repartida entre las cuatro.
    let loose = scene.region(rect(400.0, 700.0, 200.0, 100.0));
    let texts = [
        (600.0, 100.0),
        (100.0, 100.0),
        (600.0, 900.0),
        (100.0, 900.0),
    ]
    .map(|(x, y)| scene.text(x, y));
    let order = scene.order();
    assert_eq!(order.panels, panels);
    assert_eq!(
        order.regions,
        [texts[0], texts[1], loose, texts[2], texts[3]]
    );
    // Lejos de la única viñeta de la página, encima y debajo.
    let mut scene = Scene::new();
    scene.panel(rect(0.0, 500.0, 1000.0, 400.0));
    let inside = scene.text(500.0, 600.0);
    let below = scene.text(500.0, 1300.0);
    let above = scene.text(500.0, 100.0);
    assert_eq!(scene.order().regions, [above, inside, below]);
}

#[test]
fn a_partial_panel_sequence_moves_the_regions_with_it() {
    let (mut scene, [a, b, c, d]) = Scene::grid();
    let [ra, rb, rc, rd] = [
        (600.0, 100.0),
        (100.0, 100.0),
        (600.0, 900.0),
        (100.0, 900.0),
    ]
    .map(|(x, y)| scene.text(x, y));
    // El editor lee antes la columna derecha y deja `d` sin fijar.
    scene
        .content
        .page
        .set_panel_sequence_by_human(vec![a, c, b]);
    let order = scene.order();
    assert_eq!(order.panels, [a, c, d, b]);
    assert_eq!(order.regions, [ra, rc, rd, rb]);
    // La secuencia de regiones manda sobre la de viñetas.
    scene
        .content
        .page
        .set_region_sequence_by_human(vec![rb, ra]);
    let order = scene.order();
    assert_eq!(order.panels, [a, c, d, b]);
    assert_eq!(order.regions, [rb, ra, rc, rd]);
}

#[test]
fn a_loose_region_follows_its_panel_in_the_manual_sequence() {
    let (mut scene, [a, b, c, d]) = Scene::grid();
    // Repartida entre las cuatro: en el orden automático va detrás de `b`.
    let loose = scene.region(rect(400.0, 700.0, 200.0, 100.0));
    let [ra, rb, rc, rd] = [
        (600.0, 100.0),
        (100.0, 100.0),
        (600.0, 900.0),
        (100.0, 900.0),
    ]
    .map(|(x, y)| scene.text(x, y));
    let page = &mut scene.content.page;
    page.set_panel_sequence_by_human(vec![d, b, a, c]);
    let order = scene.order();
    assert_eq!(order.panels, [d, b, a, c]);
    assert_eq!(order.regions, [rd, rb, loose, ra, rc]);
    // Con `c` y `d` sin fijar, que también van detrás de `b`.
    let page = &mut scene.content.page;
    page.set_panel_sequence_by_human(vec![b, a]);
    let order = scene.order();
    assert_eq!(order.panels, [b, c, d, a]);
    assert_eq!(order.regions, [rb, loose, rc, rd, ra]);
}

#[test]
fn a_new_region_enters_between_the_fixed_ones() {
    let (mut scene, _) = Scene::grid();
    let first = scene.text(600.0, 100.0);
    let second = scene.text(100.0, 100.0);
    let third = scene.text(600.0, 900.0);
    let sequence = vec![third, first, second];
    scene
        .content
        .page
        .set_region_sequence_by_human(sequence.clone());
    // Nueva en la primera viñeta, debajo de `first`.
    let new = scene.text(600.0, 400.0);
    let order = scene.order().regions;
    assert_eq!(order, [third, first, new, second]);
    assert!(preserves_sequence(&sequence, &order));
}

#[test]
fn only_a_human_decision_overrides_the_panel_given_by_the_geometry() {
    let (mut scene, [_, _, _, d]) = Scene::grid();
    let first = scene.text(600.0, 100.0);
    let moved = scene.text(700.0, 300.0);
    let second = scene.text(100.0, 100.0);
    let last = scene.text(100.0, 1000.0);
    let expected = [first, moved, second, last];
    // Un valor automático obsoleto no cuenta.
    let _ = scene
        .get(moved)
        .panel_id_mut()
        .propose(Proposal::new(d, AutomaticProvenance::Heuristic));
    assert_eq!(scene.order().regions, expected);
    scene.get(moved).panel_id_mut().set_by_human(d, None);
    assert_eq!(scene.order().regions, [first, second, moved, last]);
    // Liberado, sigue visible y cuenta hasta que otra propuesta lo reemplace.
    let _ = scene.get(moved).panel_id_mut().reenable_proposals();
    assert_eq!(scene.order().regions, [first, second, moved, last]);
    let _ = scene
        .get(moved)
        .panel_id_mut()
        .propose(Proposal::new(d, AutomaticProvenance::Heuristic));
    assert_eq!(scene.order().regions, expected);
    // Despejada, se lee por su posición en la página: detrás de su viñeta.
    scene.get(moved).panel_id_mut().clear_by_human(None);
    assert_eq!(scene.order().regions, expected);
    scene.get(first).panel_id_mut().clear_by_human(None);
    let below = scene.text(700.0, 500.0);
    assert_eq!(scene.order().regions, [below, first, moved, second, last]);
}

// ---------------------------------------------------------------------------
// Asociación al reconciliar viñetas

const LEFT: [f32; 4] = [0.0, 0.0, 490.0, 700.0];
const RIGHT: [f32; 4] = [510.0, 0.0, 490.0, 700.0];

/// Si esta prueba falla, el orden o la viñeta de alguna región han cambiado: sube
/// [`READING_ORDER_VERSION`] para que el pipeline los recalcule y actualiza la huella.
#[test]
fn the_version_identifies_the_result() {
    // Cajas repetibles, con los bordes cada 10 píxeles.
    let mut state = 1_u64;
    let mut next = |limit: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963);
        (state >> 33) % limit
    };
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut associated = 0;
    let mut add = |value: usize| {
        hash = (hash ^ value as u64).wrapping_mul(0x0100_0000_01b3);
    };
    for _ in 0..400 {
        let mut random_box = |least: u64, most: u64| {
            let edges = [next(70), next(120), least + next(most), least + next(most)];
            let [x, y, width, height] = edges.map(|side| 10.0 * side as f32);
            rect(x, y, width, height)
        };
        let panels: Vec<(usize, Rect)> = (0..5).map(|id| (id, random_box(15, 40))).collect();
        reading_order(panels.iter().copied())
            .into_iter()
            .for_each(&mut add);
        for _ in 0..8 {
            let panel = associate_panel(random_box(2, 12), &panels);
            associated += usize::from(panel.is_some());
            add(panel.unwrap_or(usize::MAX));
        }
    }
    // Hay regiones con viñeta clara y sin ella.
    assert!((800..2400).contains(&associated), "{associated}");
    assert_eq!(
        (READING_ORDER_VERSION, hash),
        ("1", 11_402_273_754_299_437_128)
    );
}

fn boxes(edges: &[[f32; 4]]) -> Vec<Rect> {
    edges
        .iter()
        .map(|[x, y, width, height]| rect(*x, *y, *width, *height))
        .collect()
}

#[test]
fn applying_panels_associates_and_numbers_the_regions_at_once() {
    let mut scene = Scene::new();
    let left = scene.text(100.0, 100.0);
    let right = scene.text(600.0, 200.0);
    let shared = scene.region(rect(400.0, 300.0, 200.0, 100.0));
    let changes = scene.detect_panels(&boxes(&[LEFT, RIGHT]));
    let panel = |x: f32| {
        let found = changes
            .created
            .iter()
            .find(|panel| panel.geometry().value().bbox().x() == x);
        found.unwrap()
    };
    assert_eq!(
        (panel(510.0).reading_order(), panel(0.0).reading_order()),
        (0, 1)
    );
    let found: BTreeMap<RegionId, (Option<PanelId>, u32)> = changes
        .updated_regions
        .iter()
        .map(|region| {
            let panel = region.panel_id().value().copied();
            (region.id(), (panel, region.reading_order()))
        })
        .collect();
    // La repartida no cambia de ordinal ni tiene viñeta.
    assert_eq!(
        found,
        BTreeMap::from([
            (right, (Some(panel(510.0).id()), 0)),
            (left, (Some(panel(0.0).id()), 1)),
            (shared, (None, 2)),
        ])
    );
}

#[test]
fn an_automatic_association_is_withdrawn_and_a_human_one_stays() {
    let mut scene = Scene::new();
    let left = scene.panel(rect(0.0, 0.0, 490.0, 700.0));
    let right = scene.panel(rect(510.0, 0.0, 490.0, 700.0));
    // Todas están en la derecha, menos la última, repartida.
    let [automatic, human, cleared, released, valid] =
        [100.0, 220.0, 340.0, 460.0, 580.0].map(|y| scene.text(600.0, y));
    let shared = scene.region(rect(400.0, 300.0, 200.0, 100.0));
    let kept = scene.region(rect(400.0, 420.0, 200.0, 100.0));
    let model = |panel| Proposal::new(panel, AutomaticProvenance::Model);
    let _ = scene.get(automatic).panel_id_mut().propose(model(left));
    let _ = scene.get(shared).panel_id_mut().propose(model(left));
    let _ = scene.get(valid).panel_id_mut().propose(model(right));
    scene.get(human).panel_id_mut().set_by_human(left, None);
    scene.get(cleared).panel_id_mut().clear_by_human(None);
    for region in [released, kept] {
        scene.get(region).panel_id_mut().set_by_human(left, None);
        let _ = scene.get(region).panel_id_mut().reenable_proposals();
    }
    let changes = scene.detect_panels(&boxes(&[LEFT, RIGHT]));
    let before = scene.content.clone();
    let after = |id: RegionId| {
        let mut all = changes.updated_regions.iter().chain(&before.regions);
        all.find(|region| region.id() == id).unwrap().panel_id()
    };
    let automatic_value = |id| {
        let tracked = after(id).tracked().unwrap();
        (*tracked.value(), tracked.provenance())
    };
    assert_eq!(automatic_value(automatic), (right, Provenance::Heuristic));
    assert_eq!(automatic_value(released), (right, Provenance::Heuristic));
    // La propuesta que sigue siendo válida conserva su procedencia.
    assert_eq!(automatic_value(valid), (right, Provenance::Model));
    assert!(after(shared).is_unset());
    // Sin propuesta que lo reemplace, un valor liberado sigue visible.
    assert_eq!(automatic_value(kept), (left, Provenance::Human));
    assert_eq!(automatic_value(human), (left, Provenance::Human));
    assert!(after(cleared).is_cleared_by_human());
}

// ---------------------------------------------------------------------------
// Propiedades

/// Decisión sobre la viñeta de una región.
#[derive(Debug, Clone, Copy)]
enum Link {
    None,
    Automatic(usize),
    Human(usize),
    Released(usize),
    Cleared,
}

fn any_box() -> impl Strategy<Value = [u16; 4]> {
    // En una rejilla de 50 píxeles para que haya bordes y cajas iguales.
    (0_u16..19, 0_u16..29, 1_u16..12, 1_u16..12).prop_map(|(x, y, width, height)| {
        [x, y, width.min(20 - x), height.min(30 - y)].map(|value| value * 50)
    })
}

fn any_link() -> impl Strategy<Value = Link> {
    prop_oneof![
        3 => Just(Link::None),
        1 => (0_usize..8).prop_map(Link::Automatic),
        1 => (0_usize..8).prop_map(Link::Human),
        1 => (0_usize..8).prop_map(Link::Released),
        1 => Just(Link::Cleared),
    ]
}

fn to_rect(edges: [u16; 4]) -> Rect {
    let [x, y, width, height] = edges.map(f32::from);
    rect(x, y, width, height)
}

/// Cualquier caja que admite el dominio, también fuera de una página.
fn extreme_box() -> impl Strategy<Value = Rect> {
    let position = prop_oneof![
        Just(0.0_f32),
        Just(-0.0),
        Just(f32::MAX / 4.0),
        Just(f32::MIN / 4.0),
        Just(f32::MIN_POSITIVE),
        -1e30_f32..1e30,
        -10.0_f32..10.0,
    ];
    let size = prop_oneof![
        Just(f32::from_bits(1)),
        Just(f32::MIN_POSITIVE),
        Just(f32::MAX / 2.0),
        1.0_f32..1e30,
        0.1_f32..10.0,
    ];
    (position.clone(), position, size.clone(), size)
        .prop_map(|(x, y, width, height)| rect(x, y, width, height))
}

proptest! {
    #![proptest_config(proptest_config(REGRESSIONS))]

    #[test]
    fn a_page_has_one_total_order_that_keeps_the_human_sequences(
        panels in prop::collection::vec(any_box(), 0..8),
        regions in prop::collection::vec((any_box(), any_link()), 0..14),
        fixed_panels in prop::collection::vec(0_usize..8, 0..5),
        fixed_regions in prop::collection::vec(0_usize..14, 0..6),
        seed in any::<u64>(),
    ) {
        let mut scene = Scene::new();
        let panel_ids: Vec<PanelId> =
            panels.iter().map(|edges| scene.panel(to_rect(*edges))).collect();
        let region_ids: Vec<RegionId> =
            regions.iter().map(|(edges, _)| scene.region(to_rect(*edges))).collect();
        for (id, (_, link)) in region_ids.iter().zip(&regions) {
            let mut field = scene.get(*id).panel_id_mut();
            match link {
                Link::Automatic(index) if *index < panels.len() => {
                    let panel = panel_ids[*index];
                    let _ = field.propose(Proposal::new(panel, AutomaticProvenance::Heuristic));
                }
                Link::Human(index) if *index < panels.len() => {
                    field.set_by_human(panel_ids[*index], None);
                }
                Link::Released(index) if *index < panels.len() => {
                    field.set_by_human(panel_ids[*index], None);
                    let _ = field.reenable_proposals();
                }
                Link::Cleared => field.clear_by_human(None),
                _ => {}
            }
        }
        let mut seen = BTreeSet::new();
        let panel_sequence: Vec<PanelId> = fixed_panels
            .iter()
            .filter_map(|index| panel_ids.get(*index).copied())
            .filter(|id| seen.insert(*id))
            .collect();
        let mut seen = BTreeSet::new();
        let region_sequence: Vec<RegionId> = fixed_regions
            .iter()
            .filter_map(|index| region_ids.get(*index).copied())
            .filter(|id| seen.insert(*id))
            .collect();
        scene.content.page.set_panel_sequence_by_human(panel_sequence.clone());
        scene.content.page.set_region_sequence_by_human(region_sequence.clone());

        let order = scene.order();
        let sorted = |ids: &[PanelId]| ids.iter().copied().collect::<BTreeSet<_>>();
        prop_assert_eq!(order.panels.len(), panel_ids.len());
        prop_assert_eq!(sorted(&order.panels), sorted(&panel_ids));
        prop_assert_eq!(order.regions.len(), region_ids.len());
        prop_assert_eq!(
            order.regions.iter().collect::<BTreeSet<_>>(),
            region_ids.iter().collect::<BTreeSet<_>>()
        );
        prop_assert!(preserves_sequence(&panel_sequence, &order.panels));
        prop_assert!(preserves_sequence(&region_sequence, &order.regions));

        // Cualquier permutación da el mismo orden.
        let mut shuffled = scene.content.clone();
        let mix = |index: u128| (index ^ u128::from(seed)).wrapping_mul(0x9E37_79B9_7F4A_7C15) % 101;
        let key = |text: String| mix(text.bytes().fold(7, |sum: u128, byte| sum * 31 % (1 << 90) + u128::from(byte)));
        shuffled.panels.sort_by_key(|panel| key(panel.id().to_string()));
        shuffled.regions.sort_by_key(|region| key(region.id().to_string()));
        prop_assert_eq!(
            &page_order(&shuffled.page, &shuffled.panels, &shuffled.regions),
            &order
        );

        // Un `panel_id` automático no influye.
        for region in &mut shuffled.regions {
            if region.panel_id().is_pure_proposal() {
                let _ = region.panel_id_mut().retract_proposal();
            }
        }
        prop_assert_eq!(
            page_order(&shuffled.page, &shuffled.panels, &shuffled.regions),
            order
        );
    }

    /// Sin secuencia manual, las regiones de una viñeta quedan seguidas y en el
    /// orden de las viñetas.
    #[test]
    fn regions_are_grouped_in_the_order_of_their_panels(
        panels in prop::collection::vec(any_box(), 1..8),
        regions in prop::collection::vec(any_box(), 0..14),
    ) {
        let mut scene = Scene::new();
        for edges in &panels {
            scene.panel(to_rect(*edges));
        }
        let boxes: Vec<(PanelId, Rect)> = scene
            .content
            .panels
            .iter()
            .map(|panel| (panel.id(), panel.geometry().value().bbox()))
            .collect();
        let owners: BTreeMap<RegionId, Option<PanelId>> = regions
            .iter()
            .map(|edges| {
                let bbox = to_rect(*edges);
                (scene.region(bbox), associate_panel(bbox, &boxes))
            })
            .collect();
        let order = scene.order();
        let position = |id: &PanelId| order.panels.iter().position(|panel| panel == id);
        let owned: Vec<Option<usize>> =
            order.regions.iter().filter_map(|id| owners[id].as_ref()).map(position).collect();
        prop_assert!(owned.is_sorted());
        // Entre dos regiones de la misma viñeta no hay ninguna otra.
        let mut groups: Vec<Option<PanelId>> =
            order.regions.iter().map(|id| owners[id]).collect();
        groups.dedup();
        let grouped: Vec<PanelId> = groups.into_iter().flatten().collect();
        prop_assert_eq!(grouped.iter().collect::<BTreeSet<_>>().len(), grouped.len());
    }

    #[test]
    fn extreme_boxes_have_a_deterministic_order(
        rects in prop::collection::vec(extreme_box(), 0..24),
    ) {
        let items: Vec<(usize, Rect)> = rects.into_iter().enumerate().collect();
        let order = reading_order(items.iter().copied());
        prop_assert_eq!(&reading_order(items.iter().rev().copied()), &order);
        prop_assert_eq!(order.iter().collect::<BTreeSet<_>>().len(), items.len());
        for (_, region) in &items {
            let found = associate_panel(*region, &items);
            let reversed: Vec<_> = items.iter().rev().copied().collect();
            prop_assert_eq!(associate_panel(*region, &reversed), found);
        }
    }
}
