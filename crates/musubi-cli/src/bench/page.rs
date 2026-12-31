//! Compara lo que calcularon las etapas en una página con su anotación.

use std::collections::{BTreeMap, BTreeSet};

use musubi_pipeline::{
    BalloonMask, CancellationToken, DetectionClass, MaskBitmap, MaskExtent, MaskRef, MeasuredPage,
    PageBackground, PipelineError, PixelPoint, PixelSize, Project, Rect, RegionKind,
    SourceLanguage, TextMask, TextRegion, Tracked, read_page_image, read_region_mask,
};

use super::metrics::{
    AtConfidence, Background, BalloonMasks, Balloons, CONFIDENCES, Classification, Combine, Counts,
    Detection, Ocr, Order, Reading, TextPixels, Trust, kept_pairs, pair_boxes,
};
use super::text::{comparable, distance, has_symbols};
use crate::corpus::{LoadedPage, PageMasks};

/// Texto anotado. Una región `Ignore` no lo es.
pub(super) struct Reference<'a> {
    pub(super) kind: RegionKind,
    pub(super) bbox: Rect,
    /// `None` si no hay nada que leer.
    text: Option<&'a str>,
    /// Gris de su globo.
    balloon: Option<u8>,
}

/// Textos de una página. El lector del corpus exige que estén en su orden de lectura.
pub(super) fn references(page: &LoadedPage) -> Vec<Reference<'_>> {
    let regions = page.annotation.regions.iter().enumerate();
    regions
        .filter_map(|(index, region)| {
            // También comprobó el tipo y la caja.
            let kind = RegionKind::from_wire_name(&region.kind)?;
            let bbox = region.bbox;
            (kind != RegionKind::Ignore).then_some(Reference {
                kind,
                bbox: Rect::new(bbox.x, bbox.y, bbox.width, bbox.height).ok()?,
                text: region.source_text.value.as_deref(),
                balloon: page.balloons.as_ref().and_then(|balloons| balloons[index]),
            })
        })
        .collect()
}

/// Una página de un proyecto, ya procesada.
#[derive(Clone, Copy)]
pub(super) struct Computed<'a> {
    pub(super) project: &'a Project,
    pub(super) page: &'a MeasuredPage,
}

impl<'a> Computed<'a> {
    fn size(self) -> PixelSize {
        self.page.content.page.dimensions().work()
    }

    fn regions(self) -> &'a [TextRegion] {
        &self.page.content.regions
    }

    /// Región que corresponde a cada referencia.
    fn pairs(self, references: &[Reference<'_>]) -> Vec<Option<&'a TextRegion>> {
        let expected: Vec<Rect> = references.iter().map(|reference| reference.bbox).collect();
        let found: Vec<Rect> = self.regions().iter().map(bbox).collect();
        pair_boxes(&expected, &found)
            .into_iter()
            .map(|pair| pair.map(|index| &self.regions()[index]))
            .collect()
    }

    fn mask(self, mask: Option<&MaskRef>) -> Result<Option<MaskBitmap>, PipelineError> {
        mask.map(|mask| read_region_mask(self.project, mask, self.size()))
            .transpose()
    }

    fn text_mask(self, region: &TextRegion) -> Result<Option<MaskBitmap>, PipelineError> {
        self.mask(region.text_mask().value())
    }

    /// Píxeles que la limpieza borraría de una región sin duda: los de su texto dentro de
    /// su globo, si las dos máscaras son aptas (§6.4).
    fn cleaned_pixels(self, region: &TextRegion) -> Result<u64, PipelineError> {
        let masks = [region.text_mask(), region.bubble_mask()];
        let is_usable =
            |mask: Option<&Tracked<MaskRef>>| mask.is_some_and(Tracked::allows_cleaning);
        if !masks.into_iter().all(|mask| is_usable(mask.tracked())) {
            return Ok(0);
        }
        let text = self.text_mask(region)?;
        let balloon = self.mask(region.bubble_mask().value())?;
        let (Some(text), Some(balloon)) = (text, balloon) else {
            return Ok(0);
        };
        let mut pixels = 0;
        for_each_set(&text, |point| {
            pixels += u64::from(balloon.is_set_at_page(point));
        });
        Ok(pixels)
    }
}

fn bbox(region: &TextRegion) -> Rect {
    region.geometry().value().bbox()
}

/// Recuentos de una página. `detected` se procesó de principio a fin, y `annotated`, con
/// las cajas de la referencia.
pub(super) fn measure_page(
    page: &LoadedPage,
    masks: &PageMasks,
    language: SourceLanguage,
    detected: Computed<'_>,
    annotated: Computed<'_>,
    cancel: &CancellationToken,
) -> Result<Counts, PipelineError> {
    let references = references(page);
    let found = detected.pairs(&references);
    let read = annotated.pairs(&references);
    let mut counts = Counts {
        pages: 1,
        detection: detection(&references, &found, detected.page),
        classification: classification(&references, &found, detected)?,
        order: order(
            (&found, detected.page.is_ordered),
            (&read, annotated.page.is_ordered),
        ),
        ocr: ocr(&references, &found, &read, language),
        ..Counts::default()
    };
    if let Some(balloons) = &masks.balloons {
        let mut coverage = Coverage::new(annotated.size(), balloons, cancel);
        counts.balloons = coverage.balloons(&references, &found, detected)?;
        counts.balloons_with_reference_boxes = coverage.balloons(&references, &read, annotated)?;
    }
    if let Some(text) = &masks.text {
        counts.text_mask = text_pixels(&references, &read, annotated, text, masks, cancel)?;
    }
    Ok(counts)
}

fn detection(
    references: &[Reference<'_>],
    found: &[Option<&TextRegion>],
    page: &MeasuredPage,
) -> Detection {
    let mut detection = Detection {
        references: references.len() as u64,
        detections: page.content.regions.len() as u64,
        matched: found.iter().flatten().count() as u64,
        ..Detection::default()
    };
    for (reference, found) in references.iter().zip(found) {
        let kind = detection
            .by_kind
            .entry(reference.kind.wire_name())
            .or_default();
        kind.references += 1;
        kind.matched += u64::from(found.is_some());
    }
    let expected: Vec<Rect> = references.iter().map(|reference| reference.bbox).collect();
    let boxes = page.detections.iter().flat_map(|found| found.detections());
    let texts: Vec<_> = boxes
        .filter(|found| found.class != DetectionClass::Bubble)
        .collect();
    for (minimum, name) in CONFIDENCES {
        let kept: Vec<Rect> = texts
            .iter()
            .filter(|found| found.confidence.value() >= minimum)
            .map(|found| found.bbox)
            .collect();
        let matched = pair_boxes(&expected, &kept).iter().flatten().count();
        let result = AtConfidence {
            detections: kept.len() as u64,
            matched: matched as u64,
        };
        detection.by_confidence.insert(name, result);
    }
    detection
}

fn classification(
    references: &[Reference<'_>],
    found: &[Option<&TextRegion>],
    computed: Computed<'_>,
) -> Result<Classification, PipelineError> {
    let mut result = Classification::default();
    // `None` si no se llegó a clasificar: su tipo es el provisional del detector.
    let doubt = |region: &TextRegion| computed.page.doubts.get(&region.id()).copied();
    // Regiones que corresponden a un texto que sí se limpia.
    let mut cleaned = BTreeSet::new();
    let mut protected = BTreeSet::new();
    for (reference, region) in references.iter().zip(found) {
        let Some(region) = region else { continue };
        let kind = *region.kind().value();
        let is_classified = doubt(region).is_some();
        let is_correct = is_classified && kind.is_cleanable() == reference.kind.is_cleanable();
        result.matched += 1;
        result.correct_group += u64::from(is_correct);
        let by_kind = result
            .by_kind
            .entry(reference.kind.wire_name())
            .or_default();
        by_kind.matched += 1;
        by_kind.correct_group += u64::from(is_correct);
        by_kind.same_kind += u64::from(is_classified && kind == reference.kind);
        by_kind.doubtful += u64::from(doubt(region) == Some(true));
        if reference.kind.is_cleanable() {
            cleaned.insert(region.id());
        } else {
            protected.insert(region.id());
        }
    }
    let wrong = &mut result.wrongly_cleanable;
    let regions = computed.regions().iter();
    for region in regions
        .filter(|region| region.kind().value().is_cleanable() && !cleaned.contains(&region.id()))
    {
        // Sin clasificar no se limpia.
        let Some(is_doubtful) = doubt(region) else {
            continue;
        };
        if protected.contains(&region.id()) {
            wrong.protected_regions += 1;
        } else {
            wrong.false_detections += 1;
        }
        if is_doubtful {
            wrong.doubtful += 1;
        } else {
            wrong.pixels += computed.cleaned_pixels(region)?;
        }
    }
    Ok(result)
}

/// Cada lista lleva si su orden llegó a calcularse: el provisional no cuenta.
fn order(
    (found, is_found_ordered): (&[Option<&TextRegion>], bool),
    (read, is_read_ordered): (&[Option<&TextRegion>], bool),
) -> Order {
    let kept = |regions: &[Option<&TextRegion>], is_ordered: bool| {
        if !is_ordered {
            return 0;
        }
        let places: Vec<Option<u32>> = regions
            .iter()
            .map(|region| region.map(TextRegion::reading_order))
            .collect();
        kept_pairs(&places)
    };
    Order {
        pairs: found.len().saturating_sub(1) as u64,
        kept: kept(found, is_found_ordered),
        kept_with_reference_boxes: kept(read, is_read_ordered),
    }
}

fn ocr(
    references: &[Reference<'_>],
    found: &[Option<&TextRegion>],
    read: &[Option<&TextRegion>],
    language: SourceLanguage,
) -> Ocr {
    let mut result = Ocr::default();
    for ((reference, found), read) in references.iter().zip(found).zip(read) {
        let Some(text) = reference.text else { continue };
        let expected = comparable(text, language);
        result.texts_with_symbols += u64::from(has_symbols(text));
        if expected.is_empty() {
            result.only_symbols += 1;
            continue;
        }
        let kind = reference.kind.wire_name();
        let reading = |region: &Option<&TextRegion>| {
            let text = region.and_then(|region| region.source_text().value());
            let read = comparable(text.map_or("", |text| text.as_str()), language);
            let errors = distance(&expected, &read) as u64;
            Reading {
                texts: 1,
                exact: u64::from(errors == 0),
                missing: u64::from(read.is_empty()),
                characters: expected.len() as u64,
                errors,
            }
        };
        let isolated = reading(read);
        let confidence = read
            .and_then(|region| region.source_text().tracked())
            .and_then(Tracked::confidence);
        for (minimum, name) in CONFIDENCES {
            let is_accepted = confidence.is_some_and(|found| found.value() >= minimum);
            let trusted = result.by_confidence.entry(kind).or_default();
            trusted
                .entry(name)
                .or_default()
                .combine(&Trust::of(is_accepted, isolated.errors == 0));
        }
        let boxes = &mut result.with_reference_boxes;
        boxes.entry(kind).or_default().combine(&isolated);
        let boxes = &mut result.with_detected_boxes;
        boxes.entry(kind).or_default().combine(&reading(found));
    }
    result
}

/// Máscara de globos de una página, y lo ya contado al unir las de un mismo globo.
struct Coverage<'a> {
    expected: &'a BalloonMask,
    areas: [u64; 256],
    size: PixelSize,
    /// Último globo que marcó cada píxel. Son como mucho 255 en cada pasada.
    marks: Vec<u16>,
    current: u16,
    cancel: &'a CancellationToken,
}

impl<'a> Coverage<'a> {
    fn new(size: PixelSize, expected: &'a BalloonMask, cancel: &'a CancellationToken) -> Self {
        Self {
            expected,
            areas: expected.areas(),
            size,
            marks: vec![0; size.width() as usize * size.height() as usize],
            current: 0,
            cancel,
        }
    }

    /// Compara cada globo de la referencia con la unión de las máscaras de sus textos.
    fn balloons(
        &mut self,
        references: &[Reference<'_>],
        found: &[Option<&TextRegion>],
        computed: Computed<'_>,
    ) -> Result<Balloons, PipelineError> {
        let mut texts: BTreeMap<u8, Vec<&TextRegion>> = BTreeMap::new();
        for (reference, region) in references.iter().zip(found) {
            if let Some(gray) = reference.balloon {
                texts.entry(gray).or_default().extend(region);
            }
        }
        let mut result = Balloons::default();
        for (gray, regions) in texts {
            self.current += 1;
            let (mut predicted, mut common) = (0_u64, 0_u64);
            for region in regions {
                check_cancelled(self.cancel)?;
                let reference = region.bubble_mask().value();
                let Some(mask) = computed.mask(reference)? else {
                    continue;
                };
                let mut outside = 0;
                for_each_set(&mask, |point| {
                    let is_common = self.expected.value(point.x, point.y) == gray;
                    outside += u64::from(!is_common);
                    let index = point.y as usize * self.size.width() as usize + point.x as usize;
                    if self.marks[index] != self.current {
                        self.marks[index] = self.current;
                        predicted += 1;
                        common += u64::from(is_common);
                    }
                });
                let is_usable = reference.is_some_and(MaskRef::is_usable);
                result.masks.combine(&BalloonMasks {
                    masks: 1,
                    usable: u64::from(is_usable),
                    usable_with_outside: u64::from(is_usable && outside > 0),
                    outside_pixels: if is_usable { outside } else { 0 },
                });
            }
            result.references += 1;
            result.missing += u64::from(predicted == 0);
            // El globo existe: su gris ocupa la mayor parte de una caja.
            let union = predicted + self.areas[usize::from(gray)] - common;
            result.iou_sum += common as f64 / union.max(1) as f64;
        }
        Ok(result)
    }
}

fn check_cancelled(cancel: &CancellationToken) -> Result<(), PipelineError> {
    if cancel.is_cancelled() {
        Err(PipelineError::Cancelled)
    } else {
        Ok(())
    }
}

/// Píxeles de la página dentro de una máscara.
fn for_each_set(mask: &MaskBitmap, mut each: impl FnMut(PixelPoint)) {
    let origin = match mask.extent() {
        MaskExtent::FullPage => PixelPoint { x: 0, y: 0 },
        MaskExtent::Crop(area) => area.origin(),
    };
    let width = mask.size().width() as usize;
    for (y, row) in (origin.y..).zip(mask.bits().chunks_exact(width)) {
        for (x, _) in (origin.x..).zip(row).filter(|(_, is_set)| **is_set) {
            each(PixelPoint { x, y });
        }
    }
}

/// Compara la máscara de cada diálogo, pensamiento y narración dentro de su caja.
fn text_pixels(
    references: &[Reference<'_>],
    read: &[Option<&TextRegion>],
    computed: Computed<'_>,
    text: &TextMask,
    masks: &PageMasks,
    cancel: &CancellationToken,
) -> Result<BTreeMap<Background, TextPixels>, PipelineError> {
    let mut result: BTreeMap<Background, TextPixels> = BTreeMap::new();
    let page = computed.page.content.page.id();
    let image = PageBackground::read(&read_page_image(computed.project, page)?, computed.size())?;
    let texts = references.iter().zip(read);
    for (reference, region) in texts.filter(|(reference, _)| reference.kind.is_cleanable()) {
        check_cancelled(cancel)?;
        let mask = match region {
            Some(region) => computed.text_mask(region)?,
            None => None,
        };
        let (mut expected, mut predicted, mut common) = (0_u64, 0_u64, 0_u64);
        for point in pixels(reference.bbox, computed.size()) {
            let is_text = text.is_set(point.x, point.y);
            let is_marked = mask.as_ref().is_some_and(|mask| mask.is_set_at_page(point));
            expected += u64::from(is_text);
            predicted += u64::from(is_marked);
            common += u64::from(is_text && is_marked);
        }
        // Fuera del globo empieza el dibujo, que la limpieza no toca.
        let is_inside = |point: PixelPoint| match (&masks.balloons, reference.balloon) {
            (Some(balloons), Some(gray)) => balloons.value(point.x, point.y) == gray,
            _ => true,
        };
        let background = match image.is_flat_around(text, reference.bbox, is_inside) {
            Some(true) => Background::Flat,
            Some(false) => Background::NotFlat,
            None => Background::Unknown,
        };
        let mut region_pixels = TextPixels::region(expected, predicted, common);
        region_pixels.missing = u64::from(mask.is_none());
        region_pixels.usable = u64::from(
            region
                .and_then(|region| region.text_mask().value())
                .is_some_and(MaskRef::is_usable),
        );
        result
            .entry(background)
            .or_default()
            .combine(&region_pixels);
    }
    Ok(result)
}

/// Píxeles que toca una caja.
fn pixels(bbox: Rect, page: PixelSize) -> impl Iterator<Item = PixelPoint> {
    // La conversión a entero satura.
    let right = (bbox.right().ceil() as u32).min(page.width());
    let bottom = (bbox.bottom().ceil() as u32).min(page.height());
    let left = bbox.x() as u32;
    (bbox.y() as u32..bottom).flat_map(move |y| (left..right).map(move |x| PixelPoint { x, y }))
}
