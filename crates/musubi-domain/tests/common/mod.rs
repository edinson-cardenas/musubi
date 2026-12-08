//! Datos sintéticos compartidos por las pruebas del dominio.
//!
//! Reproducir un fallo de `proptest`: las propiedades de `tests/` usan
//! [`proptest_config`], que guarda la semilla en
//! `crates/musubi-domain/proptest-regressions/tests/<archivo>.txt`. Ese
//! archivo se versiona y sus casos se ejecutan antes que los nuevos. También
//! se puede fijar `PROPTEST_RNG_SEED=<semilla>` y ejecutar
//! `cargo test -p musubi-domain --test <archivo> <prueba>`.
//!
//! Sin esa configuración, `proptest` no encuentra `lib.rs` por encima de
//! `tests/` y escribe `tests/<archivo>.proptest-regressions` junto a la
//! prueba.
#![allow(dead_code)]

use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU64, Ordering};

use proptest::test_runner::{Config as ProptestConfig, FileFailurePersistence};

use musubi_domain::{
    AssetRef, AssetRole, AutomaticProvenance, Chapter, ChapterContent, ChapterId, ChapterStyle,
    Fingerprint, MaskExtent, MaskQuality, MaskRef, Page, PageContent, PageDimensions, PageId,
    PageParts, Panel, PanelId, PhysicalSize, PixelSize, Proposal, Rect, RegionGeometry, RegionId,
    RegionKind, ResolutionOrigin, SequentialIdGenerator, SeriesId, SourceLanguage, TextRegion,
    TextRegionParts, Tracked,
};

pub fn hash(byte: u8) -> Fingerprint {
    Fingerprint::from_bytes([byte; 32])
}

pub fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::new(x, y, width, height).unwrap()
}

/// Configuración de `proptest` con la ruta de regresiones fija. `file` es
/// relativo a la raíz del crate, que es el directorio de trabajo de
/// `cargo test`; por ejemplo `proptest-regressions/tests/references.txt`.
pub fn proptest_config(file: &'static str) -> ProptestConfig {
    ProptestConfig {
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(file))),
        ..ProptestConfig::default()
    }
}

/// Generador nuevo con una marca de tiempo distinta en cada llamada, para
/// que dos llamadas nunca produzcan el mismo ULID. Las marcas empiezan
/// después de las de [`chapter_fixture`].
pub fn ids() -> SequentialIdGenerator {
    static NEXT_TIMESTAMP: AtomicU64 = AtomicU64::new(1_900_000_000_000);
    SequentialIdGenerator::new(NEXT_TIMESTAMP.fetch_add(1, Ordering::Relaxed))
}

pub fn dimensions() -> PageDimensions {
    PageDimensions::new(
        PixelSize::new(1000, 1500).unwrap(),
        PhysicalSize::new(515.9, 728.5).unwrap(),
    )
}

pub fn asset(page_id: PageId, role: AssetRole, byte: u8) -> AssetRef {
    AssetRef {
        page_id,
        role,
        fingerprint: hash(byte),
    }
}

pub fn full_mask(page_id: PageId, role: AssetRole, byte: u8) -> MaskRef {
    MaskRef {
        asset: asset(page_id, role, byte),
        extent: MaskExtent::FullPage,
        quality: MaskQuality::Usable,
    }
}

pub fn detected_region(id: RegionId, page_id: PageId, order: u32) -> TextRegion {
    let geometry = Tracked::from_proposal(Proposal::new(
        RegionGeometry::from_bbox(rect(100.0, 100.0 + order as f32 * 200.0, 150.0, 120.0)),
        AutomaticProvenance::Model,
    ));
    let kind = Tracked::from_proposal(Proposal::new(
        RegionKind::DialogueBubble,
        AutomaticProvenance::Heuristic,
    ));
    TextRegion::new(id, page_id, geometry, kind, order).unwrap()
}

pub fn detected_panel(id: PanelId, page_id: PageId, bbox: Rect) -> Panel {
    Panel::new(
        id,
        page_id,
        Tracked::from_proposal(Proposal::new(
            RegionGeometry::from_bbox(bbox),
            AutomaticProvenance::Heuristic,
        )),
        0,
    )
}

/// Cambia un campo de identidad de la página reconstruyéndola, como haría
/// un almacén con datos corruptos.
pub fn rebuild_page(content: &mut PageContent, edit: impl FnOnce(&mut PageParts)) {
    let mut parts = content.page.clone().into_parts();
    edit(&mut parts);
    content.page = Page::from_persisted(parts);
}

pub fn rebuild_region(region: &mut TextRegion, edit: impl FnOnce(&mut TextRegionParts)) {
    let mut parts = region.clone().into_parts();
    edit(&mut parts);
    *region = TextRegion::from_persisted(parts).unwrap();
}

/// Capítulo válido con dos páginas. La primera tiene una viñeta y dos
/// regiones; la segunda, una región sin viñeta.
pub fn chapter_fixture() -> ChapterContent {
    let mut ids = SequentialIdGenerator::new(1_764_547_200_000);
    let series_id = SeriesId::generate(&mut ids);
    let chapter_id = ChapterId::generate(&mut ids);
    let pages = (1..=2)
        .map(|number| {
            let page_id = PageId::generate(&mut ids);
            let page = Page::new(
                page_id,
                chapter_id,
                NonZeroU32::new(number).unwrap(),
                dimensions(),
                ResolutionOrigin::Declared,
                asset(page_id, AssetRole::SourceImage, number as u8),
            );
            let panels = if number == 1 {
                vec![detected_panel(
                    PanelId::generate(&mut ids),
                    page_id,
                    rect(0.0, 0.0, 1000.0, 750.0),
                )]
            } else {
                Vec::new()
            };
            let regions = (0..3 - number)
                .map(|order| detected_region(RegionId::generate(&mut ids), page_id, order))
                .collect();
            PageContent {
                page,
                panels,
                regions,
            }
        })
        .collect();
    ChapterContent {
        chapter: Chapter {
            id: chapter_id,
            series_id,
            source_language: SourceLanguage::Japanese,
            style: ChapterStyle::default(),
        },
        pages,
        notes: Vec::new(),
        patches: Vec::new(),
    }
}
