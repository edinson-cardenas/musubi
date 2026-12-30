//! Páginas, viñetas y validación de las referencias de una página (§4.1–§4.3).

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use crate::asset::{AssetRef, AssetRole, MaskRef};
use crate::fingerprint::Fingerprint;
use crate::geometry::{PageDimensions, RegionGeometry};
use crate::history::editorial_fields;
use crate::id::{ChapterId, PageId, PanelId, RegionId};
use crate::region::TextRegion;
use crate::review::{ReviewError, ensure_current};
use crate::tracked::{FieldEditor, OptionalField, RequiredFieldEditor, Tracked};
use crate::validation::{ElementRef, ReferenceError};

/// Procedencia de la resolución de la página: `Declared` es la del origen y
/// `Assumed`, el DPI de ingesta, porque el origen no la traía o no era
/// utilizable (§6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolutionOrigin {
    Declared,
    Assumed,
}

/// Posición de la banda de notas fijada por el editor (§4.3, §6.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoteBandPosition {
    Bottom,
    Top,
}

/// Página de un capítulo.
///
/// Los campos son privados. Las secuencias del editor, la posición de la
/// banda de notas y la confirmación «sin rotulación» solo cambian con las
/// acciones editoriales correspondientes.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    id: PageId,
    chapter_id: ChapterId,
    number: NonZeroU32,
    dimensions: PageDimensions,
    resolution: ResolutionOrigin,
    source: AssetRef,
    region_sequence: Vec<RegionId>,
    panel_sequence: Vec<PanelId>,
    note_band: OptionalField<NoteBandPosition>,
    no_lettering: Option<Fingerprint>,
}

/// Todos los campos de una página, para persistirla y reconstruirla.
#[derive(Debug, Clone, PartialEq)]
pub struct PageParts {
    pub id: PageId,
    pub chapter_id: ChapterId,
    /// Posición en el orden del capítulo, empezando en 1. No es identidad.
    pub number: NonZeroU32,
    pub dimensions: PageDimensions,
    pub resolution: ResolutionOrigin,
    /// Imagen de origen normalizada, inmutable.
    pub source: AssetRef,
    /// Secuencia relativa de regiones fijada por el editor.
    pub region_sequence: Vec<RegionId>,
    /// Secuencia relativa de viñetas fijada por el editor.
    pub panel_sequence: Vec<PanelId>,
    pub note_band: OptionalField<NoteBandPosition>,
    /// Revisión confirmada «sin rotulación», si la hay.
    pub no_lettering: Option<Fingerprint>,
}

impl Page {
    pub fn new(
        id: PageId,
        chapter_id: ChapterId,
        number: NonZeroU32,
        dimensions: PageDimensions,
        resolution: ResolutionOrigin,
        source: AssetRef,
    ) -> Self {
        Self::from_persisted(PageParts {
            id,
            chapter_id,
            number,
            dimensions,
            resolution,
            source,
            region_sequence: Vec::new(),
            panel_sequence: Vec::new(),
            note_band: OptionalField::unset(),
            no_lettering: None,
        })
    }

    /// Reconstrucción desde persistencia.
    pub fn from_persisted(parts: PageParts) -> Self {
        Self {
            id: parts.id,
            chapter_id: parts.chapter_id,
            number: parts.number,
            dimensions: parts.dimensions,
            resolution: parts.resolution,
            source: parts.source,
            region_sequence: parts.region_sequence,
            panel_sequence: parts.panel_sequence,
            note_band: parts.note_band,
            no_lettering: parts.no_lettering,
        }
    }

    pub fn into_parts(self) -> PageParts {
        PageParts {
            id: self.id,
            chapter_id: self.chapter_id,
            number: self.number,
            dimensions: self.dimensions,
            resolution: self.resolution,
            source: self.source,
            region_sequence: self.region_sequence,
            panel_sequence: self.panel_sequence,
            note_band: self.note_band,
            no_lettering: self.no_lettering,
        }
    }

    pub const fn id(&self) -> PageId {
        self.id
    }

    pub const fn chapter_id(&self) -> ChapterId {
        self.chapter_id
    }

    pub const fn number(&self) -> NonZeroU32 {
        self.number
    }

    pub const fn dimensions(&self) -> PageDimensions {
        self.dimensions
    }

    pub const fn resolution(&self) -> ResolutionOrigin {
        self.resolution
    }

    pub const fn source(&self) -> &AssetRef {
        &self.source
    }

    pub fn region_sequence(&self) -> &[RegionId] {
        &self.region_sequence
    }

    /// El editor fija el orden relativo de las regiones. La validación de
    /// [`PageContent`] comprueba que existan y no se repitan.
    pub fn set_region_sequence_by_human(&mut self, sequence: Vec<RegionId>) {
        self.region_sequence = sequence;
    }

    pub fn panel_sequence(&self) -> &[PanelId] {
        &self.panel_sequence
    }

    pub fn set_panel_sequence_by_human(&mut self, sequence: Vec<PanelId>) {
        self.panel_sequence = sequence;
    }

    pub const fn note_band(&self) -> &OptionalField<NoteBandPosition> {
        &self.note_band
    }

    pub fn note_band_mut(&mut self) -> FieldEditor<'_, NoteBandPosition> {
        FieldEditor::new(&mut self.note_band)
    }

    pub const fn no_lettering(&self) -> Option<Fingerprint> {
        self.no_lettering
    }

    /// Confirmación explícita «sin rotulación» ligada a la revisión vista. Si
    /// la revisión vista no es la vigente, el estado no cambia.
    pub fn confirm_no_lettering(
        &mut self,
        seen: Fingerprint,
        current: Fingerprint,
    ) -> Result<(), ReviewError> {
        ensure_current(seen, current)?;
        self.no_lettering = Some(seen);
        Ok(())
    }

    pub fn is_confirmed_without_lettering(&self, current: Fingerprint) -> bool {
        self.no_lettering == Some(current)
    }

    /// Retira la confirmación «sin rotulación» si ya no corresponde a la
    /// revisión vigente.
    pub fn withdraw_no_lettering_if_outdated(&mut self, current: Fingerprint) -> bool {
        if self.no_lettering.is_some_and(|seen| seen != current) {
            self.no_lettering = None;
            true
        } else {
            false
        }
    }

    /// Retira la confirmación «sin rotulación» porque cambió una entrada de
    /// la página. Devuelve `true` si la había.
    pub fn withdraw_no_lettering(&mut self) -> bool {
        self.no_lettering.take().is_some()
    }

    /// Comprueba que el paso de `self` (antes) a `after` (después) es un
    /// efecto derivado de otro cambio (§4.4): solo retira la confirmación
    /// «sin rotulación».
    pub fn allows_derived_change(&self, after: &Self) -> bool {
        let mut expected = self.clone();
        if after.no_lettering.is_none() {
            expected.withdraw_no_lettering();
        }
        expected == *after
    }

    /// `self` y `other` son la misma página del capítulo, con el mismo
    /// número, dimensiones e imagen de origen. Esos datos los fija la ingesta
    /// y no son campos editoriales.
    pub fn same_metadata(&self, other: &Self) -> bool {
        self.id == other.id
            && self.chapter_id == other.chapter_id
            && self.number == other.number
            && self.dimensions == other.dimensions
            && self.resolution == other.resolution
            && self.source == other.source
    }

    /// Comprueba que el paso de `self` (antes) a `after` (después) no altera
    /// el estado reservado al editor (§4.4): identidad y metadatos de la
    /// página, secuencias manuales, banda de notas humana o despejada y la
    /// confirmación «sin rotulación». Una banda de notas automática o con un
    /// valor humano liberado puede recibir propuestas.
    pub fn preserves_human_decisions(&self, after: &Self) -> bool {
        self.same_metadata(after)
            && self.region_sequence == after.region_sequence
            && self.panel_sequence == after.panel_sequence
            && self.note_band.preserves_human_decision(&after.note_band)
            && self.no_lettering == after.no_lettering
    }

    /// Comprueba que la página solo contiene estado de propuesta automática:
    /// sin secuencias manuales, sin banda de notas humana o despejada y sin
    /// confirmación «sin rotulación» (§4.4, §5). Es la condición para crearla
    /// en modo pipeline.
    pub fn is_pure_proposal(&self) -> bool {
        self.region_sequence.is_empty()
            && self.panel_sequence.is_empty()
            && self.note_band.is_pure_proposal()
            && self.no_lettering.is_none()
    }
}

editorial_fields!(Page {
    region_sequence => RegionSequence,
    panel_sequence => PanelSequence,
    note_band => NoteBand,
    no_lettering => NoLettering,
});

/// Viñeta de una página.
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    id: PanelId,
    page_id: PageId,
    geometry: Tracked<RegionGeometry>,
    reading_order: u32,
}

/// Todos los campos de una viñeta, para persistirla y reconstruirla.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelParts {
    pub id: PanelId,
    pub page_id: PageId,
    pub geometry: Tracked<RegionGeometry>,
    /// Ordinal derivado en la página; no es identidad.
    pub reading_order: u32,
}

impl Panel {
    /// Viñeta detectada o creada por el editor, según el origen de
    /// `geometry`.
    pub fn new(
        id: PanelId,
        page_id: PageId,
        geometry: Tracked<RegionGeometry>,
        reading_order: u32,
    ) -> Self {
        Self::from_persisted(PanelParts {
            id,
            page_id,
            geometry,
            reading_order,
        })
    }

    /// Reconstrucción desde persistencia.
    pub fn from_persisted(parts: PanelParts) -> Self {
        Self {
            id: parts.id,
            page_id: parts.page_id,
            geometry: parts.geometry,
            reading_order: parts.reading_order,
        }
    }

    pub fn into_parts(self) -> PanelParts {
        PanelParts {
            id: self.id,
            page_id: self.page_id,
            geometry: self.geometry,
            reading_order: self.reading_order,
        }
    }

    pub const fn id(&self) -> PanelId {
        self.id
    }

    pub const fn page_id(&self) -> PageId {
        self.page_id
    }

    pub const fn geometry(&self) -> &Tracked<RegionGeometry> {
        &self.geometry
    }

    pub fn geometry_mut(&mut self) -> RequiredFieldEditor<'_, RegionGeometry> {
        RequiredFieldEditor::new(&mut self.geometry)
    }

    /// Ordinal derivado en la página; no es identidad.
    pub const fn reading_order(&self) -> u32 {
        self.reading_order
    }

    pub fn set_reading_order(&mut self, reading_order: u32) {
        self.reading_order = reading_order;
    }

    /// Comprueba que el paso de `self` (antes) a `after` (después) no altera
    /// la identidad, la página ni la geometría humana protegida o liberada
    /// (§4.4). El ordinal derivado puede cambiar.
    pub fn preserves_human_decisions(&self, after: &Self) -> bool {
        self.id == after.id
            && self.page_id == after.page_id
            && self.geometry.preserves_human_decision(&after.geometry)
    }

    /// Comprueba que la viñeta solo contiene una geometría propuesta por una
    /// etapa automática (§4.4, §5). El ordinal derivado no cuenta y la viñeta
    /// no tiene revisión propia. Es la condición para crearla en modo
    /// pipeline.
    pub fn is_pure_proposal(&self) -> bool {
        self.geometry.is_pure_proposal()
    }
}

editorial_fields!(Panel {
    geometry => Geometry,
});

/// Página con sus viñetas y regiones.
#[derive(Debug, Clone, PartialEq)]
pub struct PageContent {
    pub page: Page,
    pub panels: Vec<Panel>,
    pub regions: Vec<TextRegion>,
}

impl PageContent {
    /// Comprueba que viñetas, regiones, recursos, máscaras, anclas y
    /// secuencias pertenecen a la página y quedan dentro de ella. Devuelve el
    /// primer error en un orden determinista.
    pub fn validate(&self) -> Result<(), ReferenceError> {
        let page = &self.page;
        let owner = ElementRef::Page(page.id());
        check_asset(owner, page.id(), page.source(), AssetRole::SourceImage)?;

        let mut panels = BTreeMap::new();
        for panel in &self.panels {
            let element = ElementRef::Panel(panel.id());
            if panels.insert(panel.id(), panel).is_some() {
                return Err(ReferenceError::Duplicate { element });
            }
            check_page(element, page.id(), panel.page_id())?;
            if !page
                .dimensions()
                .contains_geometry(panel.geometry().value())
            {
                return Err(ReferenceError::GeometryOutsidePage { element });
            }
        }

        let mut regions = BTreeSet::new();
        for region in &self.regions {
            if !regions.insert(region.id()) {
                return Err(ReferenceError::Duplicate {
                    element: ElementRef::Region(region.id()),
                });
            }
            self.validate_region(region, &panels)?;
        }

        check_sequence(page.id(), page.panel_sequence(), ElementRef::Panel, |id| {
            panels.contains_key(id)
        })?;
        check_sequence(
            page.id(),
            page.region_sequence(),
            ElementRef::Region,
            |id| regions.contains(id),
        )
    }

    fn validate_region(
        &self,
        region: &TextRegion,
        panels: &BTreeMap<PanelId, &Panel>,
    ) -> Result<(), ReferenceError> {
        let page = &self.page;
        let element = ElementRef::Region(region.id());
        check_page(element, page.id(), region.page_id())?;
        if !page
            .dimensions()
            .contains_geometry(region.geometry().value())
        {
            return Err(ReferenceError::GeometryOutsidePage { element });
        }
        if let Some(panel) = region.panel_id().value()
            && !panels.contains_key(panel)
        {
            return Err(ReferenceError::PanelOutsidePage {
                region: region.id(),
                panel: *panel,
            });
        }
        for (mask, role) in [
            (region.text_mask(), AssetRole::TextMask),
            (region.bubble_mask(), AssetRole::BubbleMask),
        ] {
            if let Some(mask) = mask.value() {
                check_mask(element, page, mask, role)?;
            }
        }
        if let Some(anchor) = region.sfx_anchor().value()
            && !page.dimensions().contains_point(*anchor)
        {
            return Err(ReferenceError::AnchorOutsidePage {
                region: region.id(),
            });
        }
        Ok(())
    }
}

fn check_page(element: ElementRef, expected: PageId, actual: PageId) -> Result<(), ReferenceError> {
    if expected == actual {
        Ok(())
    } else {
        Err(ReferenceError::ElementOfOtherPage { element, actual })
    }
}

pub(crate) fn check_asset(
    owner: ElementRef,
    page: PageId,
    asset: &AssetRef,
    expected: AssetRole,
) -> Result<(), ReferenceError> {
    if asset.page_id != page {
        return Err(ReferenceError::AssetOfOtherPage {
            owner,
            asset_page: asset.page_id,
        });
    }
    if asset.role != expected {
        return Err(ReferenceError::WrongAssetRole {
            owner,
            expected,
            found: asset.role,
        });
    }
    Ok(())
}

pub(crate) fn check_mask(
    owner: ElementRef,
    page: &Page,
    mask: &MaskRef,
    expected: AssetRole,
) -> Result<(), ReferenceError> {
    check_asset(owner, page.id(), &mask.asset, expected)?;
    if mask.extent.fits_within(page.dimensions().work()) {
        Ok(())
    } else {
        Err(ReferenceError::MaskOutsidePage { owner })
    }
}

fn check_sequence<Id: Copy + Ord>(
    page: PageId,
    sequence: &[Id],
    element: impl Fn(Id) -> ElementRef,
    exists: impl Fn(&Id) -> bool,
) -> Result<(), ReferenceError> {
    let mut seen = BTreeSet::new();
    for id in sequence {
        if !exists(id) {
            return Err(ReferenceError::UnknownInSequence {
                page,
                element: element(*id),
            });
        }
        if !seen.insert(*id) {
            return Err(ReferenceError::RepeatedInSequence {
                page,
                element: element(*id),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rect;
    use crate::id::SequentialIdGenerator;
    use crate::tracked::{AutomaticProvenance, Proposal};

    #[test]
    fn panel_parts_round_trip_without_losing_provenance() {
        let mut ids = SequentialIdGenerator::new(3);
        let mut panel = Panel::new(
            PanelId::generate(&mut ids),
            PageId::generate(&mut ids),
            Tracked::from_proposal(Proposal::new(
                RegionGeometry::from_bbox(Rect::new(0.0, 0.0, 10.0, 10.0).unwrap()),
                AutomaticProvenance::Heuristic,
            )),
            2,
        );
        panel.geometry_mut().confirm_by_human(None);
        let rebuilt = Panel::from_persisted(panel.clone().into_parts());
        assert_eq!(rebuilt, panel);
        assert!(rebuilt.geometry().is_protected());
        assert_eq!(rebuilt.reading_order(), 2);
    }
}
