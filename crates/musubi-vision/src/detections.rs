//! De las salidas del detector a cajas de la imagen de trabajo.

use std::cmp::Reverse;

use musubi_domain::geometry::{PixelSize, Rect};
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::vision::{Detection, DetectionClass};
use musubi_domain::tracked::Confidence;

use crate::Tensor;
use crate::comic_detector::CLASSES;
use crate::detector::{DUPLICATE_IOU, DetectionSettings};

fn class_of(label: i64) -> Option<DetectionClass> {
    match *CLASSES.get(usize::try_from(label).ok()?)? {
        "bubble" => Some(DetectionClass::Bubble),
        "text_bubble" => Some(DetectionClass::TextBubble),
        "text_free" => Some(DetectionClass::TextFree),
        _ => None,
    }
}

/// Cajas de una página, de mayor a menor confianza y sin duplicados. El orden no
/// depende del que dé el modelo.
///
/// Una caja o una puntuación no finita se descarta y se avisa en el registro. Una
/// clase desconocida es un error aunque su puntuación sea baja: el modelo no es
/// el que se esperaba.
pub(crate) fn decode(
    outputs: &[Tensor],
    page: PixelSize,
    settings: &DetectionSettings,
) -> Result<Vec<Detection>, AdapterFailure> {
    let [labels, boxes, scores] = outputs else {
        return Err(AdapterFailure::InvalidData);
    };
    let (Some(labels), Some(boxes), Some(scores)) = (labels.i64(), boxes.f32(), scores.f32())
    else {
        return Err(AdapterFailure::InvalidData);
    };
    let (boxes, rest) = boxes.as_chunks::<4>();
    if !rest.is_empty() || labels.len() != boxes.len() || labels.len() != scores.len() {
        return Err(AdapterFailure::InvalidData);
    }

    let mut invalid = 0_usize;
    let mut found = Vec::new();
    for ((&label, bbox), &score) in labels.iter().zip(boxes).zip(scores) {
        let class = class_of(label).ok_or(AdapterFailure::InvalidData)?;
        let confidence = match Confidence::new(score) {
            Ok(confidence) if bbox.iter().all(|side| side.is_finite()) => confidence,
            _ => {
                invalid += 1;
                continue;
            }
        };
        if score < settings.min_confidence.value() {
            continue;
        }
        if let Some(bbox) = clip(*bbox, page) {
            found.push(Detection {
                bbox,
                class,
                confidence,
                is_class_doubtful: false,
            });
        }
    }
    if invalid > 0 {
        tracing::warn!(invalid, "el detector devolvió valores no válidos");
    }
    Ok(without_duplicates(found))
}

/// Parte de la caja `[x0, y0, x1, y1]` que cae en la página, si tiene área.
fn clip([x0, y0, x1, y1]: [f32; 4], page: PixelSize) -> Option<Rect> {
    let (x, width) = clip_side(x0, x1, page.width())?;
    let (y, height) = clip_side(y0, y1, page.height())?;
    Rect::new(x, y, width, height).ok()
}

/// Origen y longitud. `origen + longitud` nunca pasa del final, tampoco al
/// redondear.
fn clip_side(start: f32, end: f32, limit: u32) -> Option<(f32, f32)> {
    let start = start.max(0.0);
    let end = end.min(limit as f32);
    let mut length = end - start;
    while length > 0.0 && f64::from(start) + f64::from(length) > f64::from(end) {
        length = length.next_down();
    }
    (length > 0.0).then_some((start, length))
}

/// Con la misma confianza gana `text_free`, que protege el arte; después decide
/// la posición. Un texto visto con las dos clases queda marcado como dudoso.
fn without_duplicates(mut found: Vec<Detection>) -> Vec<Detection> {
    found.sort_by(|a, b| {
        let position = |detection: &Detection| {
            let bbox = detection.bbox;
            [bbox.y(), bbox.x(), bbox.height(), bbox.width()]
        };
        b.confidence
            .value()
            .total_cmp(&a.confidence.value())
            .then_with(|| Reverse(a.class).cmp(&Reverse(b.class)))
            .then_with(|| {
                position(a)
                    .iter()
                    .zip(position(b))
                    .map(|(a, b)| a.total_cmp(&b))
                    .find(|order| order.is_ne())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    let is_bubble = |detection: &Detection| detection.class == DetectionClass::Bubble;
    let mut kept: Vec<Detection> = Vec::new();
    for candidate in found {
        let mut is_duplicate = false;
        for other in &mut kept {
            if is_bubble(other) == is_bubble(&candidate)
                && other.bbox.iou(candidate.bbox) >= DUPLICATE_IOU
            {
                is_duplicate = true;
                other.is_class_doubtful |= other.class != candidate.class;
            }
        }
        if !is_duplicate {
            kept.push(candidate);
        }
    }
    kept
}
