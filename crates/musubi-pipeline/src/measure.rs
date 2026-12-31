//! Apoyo a la medición con un corpus anotado (§9, S3.6).
//!
//! `musubi bench` importa las páginas anotadas en un proyecto temporal y ejecuta
//! las mismas etapas que `run`. Aquí está lo que no puede hacer con el resto de esta
//! API: leer lo que calcularon ([`measured_pages`], [`read_region_mask`]), ejecutarlas
//! con las cajas de la referencia ([`AnnotatedBoxes`]) y calcular el tipo de fondo de
//! un texto ([`PageBackground`]).

use std::collections::{BTreeMap, BTreeSet};

use musubi_domain::stages::vision::{
    DetectInput, DetectOutput, Detection, DetectionClass, Detector, MaskProposal, TextMaskInput,
    VisionError,
};
use musubi_domain::{
    AssetRole, Confidence, MaskBitmap, MaskRef, OwnedImage, PageContent, PageId, PixelPoint,
    PixelSize, Rect, RegionId, StageKind, UnitResult, UnitScope, UnitStatus,
};
use musubi_store::{Project, StoreError};
use musubi_vision::detector::text_mask;
use musubi_vision::is_background_flat;

use crate::detections::{MAX_DETECTIONS_BYTES, PageDetections};
use crate::error::PipelineError;
use crate::images::decode_png;
use crate::mask::{MAX_MASK_BYTES, TextMask, decode_mask};
use crate::page_image::check_header;

/// Lo que las etapas locales calcularon de una página.
#[derive(Debug, Clone)]
pub struct MeasuredPage {
    pub content: PageContent,
    /// `None` si la detección de la página no terminó.
    pub detections: Option<PageDetections>,
    /// Si `classify` duda entre limpiar y proteger cada región: con duda no se limpia.
    /// Falta la que no terminó de clasificar, que tampoco.
    pub doubts: BTreeMap<RegionId, bool>,
    /// `panels_order` terminó. Si no, el orden es el provisional de la detección.
    pub is_ordered: bool,
}

/// Páginas de un proyecto por su número, con lo que calcularon las etapas locales.
pub fn measured_pages(project: &Project) -> Result<Vec<MeasuredPage>, PipelineError> {
    let mut pages = project.load()?.0.pages;
    pages.sort_by_key(|page| page.page.number());
    let mut stored = BTreeMap::new();
    let (mut doubts, mut ordered) = (BTreeMap::new(), BTreeSet::new());
    for unit in project.unit_states()? {
        if !matches!(unit.state.status, UnitStatus::Current | UnitStatus::Skipped) {
            continue;
        }
        match (unit.state.stage, &unit.state.scope) {
            (StageKind::Detect, UnitScope::Page(page)) => {
                let boxes = unit
                    .outputs
                    .iter()
                    .find(|output| output.role == AssetRole::Detections);
                stored.extend(boxes.map(|boxes| (*page, *boxes)));
            }
            (StageKind::Classify, UnitScope::Region(region)) => {
                if let UnitResult::CleaningDoubt(doubt) = unit.result {
                    doubts.insert(*region, doubt);
                }
            }
            (StageKind::PanelsOrder, UnitScope::Page(page)) => {
                ordered.insert(*page);
            }
            _ => {}
        }
    }
    pages
        .into_iter()
        .map(|content| {
            let detections = stored
                .get(&content.page.id())
                .map(|asset| {
                    let bytes = project.read_asset_within(asset, MAX_DETECTIONS_BYTES)?;
                    PageDetections::decode(&bytes, content.page.dimensions().work())
                        .map_err(|_| StoreError::CorruptAsset)
                })
                .transpose()?;
            let regions = content.regions.iter().map(|region| region.id());
            let doubts = regions
                .filter_map(|region| Some((region, *doubts.get(&region)?)))
                .collect();
            let is_ordered = ordered.contains(&content.page.id());
            Ok(MeasuredPage {
                content,
                detections,
                doubts,
                is_ordered,
            })
        })
        .collect()
}

/// Píxeles de una máscara del proyecto. `page` es el tamaño de su página.
pub fn read_region_mask(
    project: &Project,
    mask: &MaskRef,
    page: PixelSize,
) -> Result<MaskBitmap, PipelineError> {
    let png = project.read_asset_within(&mask.asset, MAX_MASK_BYTES)?;
    decode_mask(&png, mask.extent, page).ok_or_else(|| StoreError::CorruptAsset.into())
}

/// Detector que devuelve las cajas de la referencia. Las demás etapas trabajan así con
/// las cajas correctas, y sus errores no se mezclan con los de la detección. La máscara
/// de texto es la del detector de verdad.
#[derive(Debug, Clone, Default)]
pub struct AnnotatedBoxes {
    pages: BTreeMap<PageId, Vec<Detection>>,
}

impl AnnotatedBoxes {
    /// `texts` son las cajas de los textos y si están en un globo. `detected` aporta las
    /// cajas de los globos, que no se anotan.
    pub fn insert(
        &mut self,
        page: PageId,
        size: PixelSize,
        texts: impl IntoIterator<Item = (Rect, bool)>,
        detected: Option<&PageDetections>,
    ) {
        let certain = |bbox, class| {
            Some(Detection {
                bbox,
                class,
                confidence: Confidence::new(1.0).ok()?,
                is_class_doubtful: false,
            })
        };
        let texts = texts.into_iter().filter_map(|(bbox, in_bubble)| {
            let class = if in_bubble {
                DetectionClass::TextBubble
            } else {
                DetectionClass::TextFree
            };
            certain(within(bbox, size)?, class)
        });
        let bubbles = detected
            .into_iter()
            .flat_map(PageDetections::bubbles)
            .filter_map(|bbox| certain(bbox, DetectionClass::Bubble));
        self.pages.insert(page, texts.chain(bubbles).collect());
    }
}

impl Detector for AnnotatedBoxes {
    fn detect(&self, input: &DetectInput<'_>) -> Result<DetectOutput, VisionError> {
        Ok(DetectOutput {
            detections: self.pages.get(&input.page_id).cloned().unwrap_or_default(),
        })
    }

    fn text_mask(&self, input: &TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        text_mask(input)
    }
}

/// La anotación se comprueba en `f32`, y su borde puede pasar del de la página en el
/// redondeo. Una detección no puede.
fn within(bbox: Rect, page: PixelSize) -> Option<Rect> {
    let fit = |start: f32, length: f32, limit: u32| {
        let limit = f64::from(limit);
        let mut length = length;
        while length > 0.0 && f64::from(start) + f64::from(length) > limit {
            length = length.next_down().min((limit - f64::from(start)) as f32);
        }
        length
    };
    Rect::new(
        bbox.x(),
        bbox.y(),
        fit(bbox.x(), bbox.width(), page.width()),
        fit(bbox.y(), bbox.height(), page.height()),
    )
    .ok()
}

/// Imagen de una página, para mirar el fondo de sus textos.
pub struct PageBackground(OwnedImage);

impl PageBackground {
    /// Lee el PNG de una página guardado por Musubi.
    pub fn read(png: &[u8], size: PixelSize) -> Result<Self, PipelineError> {
        check_header(png, size)?;
        let image = decode_png(png, size).map_err(|_| StoreError::CorruptAsset)?;
        Ok(Self(image))
    }

    /// Si es liso el fondo del texto de una caja ([`is_background_flat`]). `text` son los
    /// trazos de la página, e `is_background` excluye lo que no es fondo de ese texto.
    pub fn is_flat_around(
        &self,
        text: &TextMask,
        bbox: Rect,
        is_background: impl Fn(PixelPoint) -> bool,
    ) -> Option<bool> {
        let is_text = |point: PixelPoint| text.is_set(point.x, point.y);
        is_background_flat(&self.0.view(), bbox, is_text, is_background)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_background_of_a_page_in_color_is_measured() {
        let size = PixelSize::new(60, 60).unwrap();
        let encoded = |color, pixels: &[u8]| {
            let mut out = Vec::new();
            let mut encoder = png::Encoder::new(&mut out, 60, 60);
            encoder.set_color(color);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(pixels).unwrap();
            writer.finish().unwrap();
            out
        };
        let points = || (0..60_u32).flat_map(|y| (0..60_u32).map(move |x| (x, y)));
        let is_text = |(x, y)| (25..35).contains(&x) && (25..35).contains(&y);
        let text: Vec<u8> = points().map(|at| u8::from(is_text(at)) * 255).collect();
        let text = TextMask::read(&encoded(png::ColorType::Grayscale, &text), size).unwrap();
        let bbox = Rect::new(22.0, 22.0, 16.0, 16.0).unwrap();
        for (right, expected) in [([250, 240, 90], true), ([20, 40, 160], false)] {
            let pixels: Vec<u8> = points()
                .flat_map(|(x, y)| match (is_text((x, y)), x < 30) {
                    (true, _) => [0, 0, 0],
                    (false, true) => [250, 240, 90],
                    (false, false) => right,
                })
                .collect();
            let page = PageBackground::read(&encoded(png::ColorType::Rgb, &pixels), size).unwrap();
            assert_eq!(page.is_flat_around(&text, bbox, |_| true), Some(expected));
            assert_eq!(page.is_flat_around(&text, bbox, |_| false), None);
        }
    }

    /// Los textos son los anotados, y los globos, los que encontró el detector.
    #[test]
    fn only_the_balloons_of_the_detector_are_kept() {
        let page = PixelSize::new(100, 100).unwrap();
        let bbox = |x| Rect::new(x, 10.0, 20.0, 20.0).unwrap();
        let found = |bbox, class| Detection {
            bbox,
            class,
            confidence: Confidence::new(0.5).unwrap(),
            is_class_doubtful: false,
        };
        let detected = PageDetections::new(
            page,
            vec![
                found(bbox(5.0), DetectionClass::Bubble),
                found(bbox(40.0), DetectionClass::TextBubble),
                found(bbox(70.0), DetectionClass::TextFree),
            ],
        )
        .unwrap();
        let id = PageId::from_raw(musubi_domain::RawUlid::from_u128(1));
        let mut boxes = AnnotatedBoxes::default();
        let texts = [(bbox(6.0), true), (bbox(60.0), false)];
        boxes.insert(id, page, texts, Some(&detected));
        let kept = boxes.pages[&id].iter().map(|kept| (kept.bbox, kept.class));
        assert_eq!(
            kept.collect::<Vec<_>>(),
            [
                (bbox(6.0), DetectionClass::TextBubble),
                (bbox(60.0), DetectionClass::TextFree),
                (bbox(5.0), DetectionClass::Bubble),
            ]
        );
    }

    /// Una caja anotada hasta el borde no se puede quedar sin detección.
    #[test]
    fn an_annotated_box_never_leaves_the_page() {
        let page = PixelSize::new(1351, 1919).unwrap();
        let mut rounded = 0;
        for step in 1..2000_u16 {
            let x = f32::from(step) * 0.61;
            let bbox = Rect::new(x, 3.0, 1351.0 - x, 1916.0).unwrap();
            rounded += usize::from(f64::from(x) + f64::from(bbox.width()) > 1351.0);
            let mut boxes = AnnotatedBoxes::default();
            let id = PageId::from_raw(musubi_domain::RawUlid::from_u128(1));
            boxes.insert(id, page, [(bbox, true)], None);
            let found = PageDetections::new(page, boxes.pages[&id].clone()).unwrap();
            let fitted = found.detections()[0].bbox;
            assert!(fitted.iou(bbox) > 0.9999, "{bbox:?}");
        }
        assert!(rounded > 0, "ningún caso llega a redondear");
    }
}
