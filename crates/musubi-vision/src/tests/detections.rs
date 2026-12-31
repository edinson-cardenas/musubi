//! Decodificación del detector con salidas simuladas.

use musubi_domain::geometry::PixelSize;
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::vision::{Detection, DetectionClass};
use musubi_domain::tracked::Confidence;

use super::lazy::captured;
use crate::comic_detector::COMIC_DETECTOR;
use crate::detections::decode;
use crate::detector::{DetectionSettings, MAX_PAGE_SIDE};
use crate::{Tensor, TensorData};

use DetectionClass::{Bubble, TextBubble, TextFree};

type Candidate = (i64, [f32; 4], f32);

const PAGE: (u32, u32) = (300, 200);

fn outputs(candidates: &[Candidate]) -> [Tensor; 3] {
    let count = candidates.len();
    [
        Tensor {
            shape: vec![1, count],
            data: TensorData::I64(candidates.iter().map(|c| c.0).collect()),
        },
        Tensor {
            shape: vec![1, count, 4],
            data: TensorData::F32(candidates.iter().flat_map(|c| c.1).collect()),
        },
        Tensor {
            shape: vec![1, count],
            data: TensorData::F32(candidates.iter().map(|c| c.2).collect()),
        },
    ]
}

/// `x + ancho` no pasa del borde en ninguna página que se pueda detectar, tampoco
/// donde los `f32` están más separados.
#[test]
fn a_clipped_box_fits_in_the_largest_pages() {
    let settings = DetectionSettings::default();
    for side in [1, 2, 3, 640, 32_769, 65_535, MAX_PAGE_SIDE] {
        let page = PixelSize::new(side, side).unwrap();
        let limit = f64::from(side);
        assert_eq!(f64::from(side as f32), limit);
        for step in 0..500_u32 {
            // Reparte los inicios por toda la página, con todos sus decimales.
            let start = (side as f32 * step as f32 / 500.0).next_up();
            for end in [side as f32, (side as f32).next_down(), 1e9] {
                let boxes = [(1, [start, 0.0, end, 1e9], 0.9)];
                let found = decode(&outputs(&boxes), page, &settings).unwrap();
                let bbox = found[0].bbox;
                let right = f64::from(bbox.x()) + f64::from(bbox.width());
                assert!(right <= limit && f64::from(bbox.right()) <= limit);
                assert!(right > limit * 0.999_999, "{side} {start} {end}");
                assert_eq!(f64::from(bbox.bottom()), limit);
            }
        }
    }
}

fn try_decode(candidates: &[Candidate]) -> Result<Vec<Detection>, AdapterFailure> {
    let page = PixelSize::new(PAGE.0, PAGE.1).unwrap();
    decode(&outputs(candidates), page, &DetectionSettings::default())
}

fn decoded(candidates: &[Candidate]) -> Vec<Detection> {
    try_decode(candidates).unwrap()
}

/// Clase, `[x, y, ancho, alto]` y confianza.
fn summary(detections: &[Detection]) -> Vec<(DetectionClass, [f32; 4], f32)> {
    let parts = |detection: &Detection| {
        let bbox = detection.bbox;
        (
            detection.class,
            [bbox.x(), bbox.y(), bbox.width(), bbox.height()],
            detection.confidence.value(),
        )
    };
    detections.iter().map(parts).collect()
}

#[test]
fn decodes_the_three_classes_in_page_coordinates() {
    let found = decoded(&[
        (2, [200.0, 10.0, 220.0, 50.0], 0.5),
        (0, [10.0, 20.0, 110.0, 180.0], 0.9),
        (1, [30.0, 40.5, 90.0, 160.0], 0.8),
    ]);
    assert_eq!(
        summary(&found),
        [
            (Bubble, [10.0, 20.0, 100.0, 160.0], 0.9),
            (TextBubble, [30.0, 40.5, 60.0, 119.5], 0.8),
            (TextFree, [200.0, 10.0, 20.0, 40.0], 0.5),
        ]
    );
}

#[test]
fn an_unknown_class_is_an_error_whatever_its_score() {
    for label in [3, -1, i64::MAX, i64::MIN] {
        for score in [0.9, 0.0] {
            let result = try_decode(&[(label, [0.0, 0.0, 9.0, 9.0], score)]);
            assert_eq!(result, Err(AdapterFailure::InvalidData), "{label}");
        }
    }
}

#[test]
fn outputs_of_other_lengths_or_types_are_an_error() {
    let page = PixelSize::new(9, 9).unwrap();
    let settings = DetectionSettings::default();
    let good = outputs(&[(0, [0.0, 0.0, 9.0, 9.0], 0.9)]);
    assert_eq!(decode(&good, page, &settings).unwrap().len(), 1);
    let [labels, boxes, scores] = good;
    let none = outputs(&[]);
    let wrong = [
        vec![],
        vec![labels.clone(), boxes.clone()],
        vec![none[0].clone(), boxes.clone(), scores.clone()],
        vec![labels.clone(), none[1].clone(), scores.clone()],
        vec![labels.clone(), boxes.clone(), none[2].clone()],
        vec![labels.clone(), scores.clone(), boxes.clone()],
        vec![scores, boxes, labels],
    ];
    for outputs in wrong {
        let result = decode(&outputs, page, &settings);
        assert_eq!(result, Err(AdapterFailure::InvalidData), "{outputs:?}");
    }
}

#[test]
fn boxes_are_clipped_to_the_page() {
    let found = decoded(&[
        (0, [-20.0, -10.0, 320.0, 260.0], 0.9),
        (1, [290.0, 190.0, 310.0, 210.0], 0.8),
    ]);
    assert_eq!(
        summary(&found),
        [
            (Bubble, [0.0, 0.0, 300.0, 200.0], 0.9),
            (TextBubble, [290.0, 190.0, 10.0, 10.0], 0.8),
        ]
    );
}

/// `x + ancho` no pasa del borde aunque el ancho exacto no quepa en `f32`.
#[test]
fn a_clipped_box_fits_after_rounding() {
    let mut start = 0.013_f32;
    while start < 299.0 {
        let found = decoded(&[(1, [start, start * 0.6, 301.0, 201.0], 0.9)]);
        let bbox = found[0].bbox;
        assert!(bbox.right() <= 300.0 && bbox.bottom() <= 200.0, "{start}");
        assert!(f64::from(bbox.x()) + f64::from(bbox.width()) <= 300.0);
        assert!(bbox.right() > 299.999 && bbox.bottom() > 199.999);
        start = start * 1.07 + 0.0031;
    }
}

#[test]
fn boxes_without_area_are_dropped() {
    let boxes = [
        [310.0, 10.0, 350.0, 50.0],
        [-50.0, 10.0, 0.0, 50.0],
        [10.0, 200.0, 50.0, 240.0],
        [50.0, 50.0, 50.0, 90.0],
        [90.0, 50.0, 60.0, 90.0],
        [60.0, 90.0, 90.0, 50.0],
    ];
    for bbox in boxes {
        assert_eq!(decoded(&[(1, bbox, 0.9)]), [], "{bbox:?}");
    }
}

#[test]
fn values_that_are_not_finite_are_dropped() {
    let good = (1, [10.0, 10.0, 50.0, 50.0], 0.9);
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for side in 0..4 {
            let mut bbox = [100.0, 100.0, 150.0, 150.0];
            bbox[side] = bad;
            assert_eq!(decoded(&[(0, bbox, 0.9), good]).len(), 1, "{bad} {side}");
        }
        assert_eq!(decoded(&[(0, good.1, bad), good]).len(), 1, "{bad}");
    }
    assert_eq!(decoded(&[(1, good.1, 1.5)]), []);
    // Un motor averiado no se confunde con una página sin texto.
    let log = captured(|| assert_eq!(decoded(&[(1, good.1, f32::NAN); 3]), []));
    assert!(log.contains("WARN") && log.contains("invalid=3"), "{log}");
}

#[test]
fn the_minimum_confidence_is_inclusive_and_configurable() {
    let bbox = [10.0, 10.0, 50.0, 50.0];
    assert_eq!(decoded(&[(1, bbox, 0.3)]).len(), 1);
    assert_eq!(decoded(&[(1, bbox, 0.3_f32.next_down())]), []);

    let page = PixelSize::new(PAGE.0, PAGE.1).unwrap();
    let settings = DetectionSettings {
        min_confidence: Confidence::new(0.75).unwrap(),
    };
    let candidates = [(1, bbox, 0.74), (2, [100.0, 100.0, 150.0, 150.0], 0.75)];
    let found = decode(&outputs(&candidates), page, &settings).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].class, TextFree);
}

/// Dos cajas de 40 de alto y 60 de ancho desplazadas 20 tienen un IoU de 0,5.
const HALF: [[f32; 4]; 2] = [[0.0, 0.0, 60.0, 40.0], [20.0, 0.0, 80.0, 40.0]];

#[test]
fn texts_are_duplicates_from_half_iou_whatever_their_class() {
    for (first, second) in [(1, 1), (2, 2), (1, 2), (2, 1)] {
        let found = decoded(&[(first, HALF[0], 0.6), (second, HALF[1], 0.7)]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].confidence.value(), 0.7);
        assert_eq!(found[0].bbox.x(), 20.0);
    }
    let mut apart = HALF[1];
    apart[0] += 0.01;
    assert_eq!(decoded(&[(1, HALF[0], 0.6), (2, apart, 0.7)]).len(), 2);
}

/// Solo duda el que se queda con un duplicado de la otra clase, gane quien gane.
#[test]
fn a_text_seen_with_both_classes_is_doubtful() {
    let doubts = |candidates: &[Candidate]| -> Vec<bool> {
        let found = decoded(candidates);
        found.iter().map(|found| found.is_class_doubtful).collect()
    };
    for (first, second, doubt) in [(1, 1, false), (2, 2, false), (1, 2, true), (2, 1, true)] {
        let same = [(first, HALF[0], 0.6), (second, HALF[1], 0.7)];
        assert_eq!(doubts(&same), [doubt], "{first} {second}");
    }
    // Un globo no contradice a su texto, ni otro texto que no es el mismo.
    assert_eq!(doubts(&[(0, HALF[0], 0.9), (1, HALF[0], 0.8)]), [false; 2]);
    let far = [200.0, 100.0, 260.0, 140.0];
    let page = [(1, HALF[0], 0.9), (2, far, 0.8), (2, HALF[0], 0.7)];
    assert_eq!(doubts(&page), [true, false]);
    // Por debajo del umbral no cuenta.
    assert_eq!(doubts(&[(1, HALF[0], 0.9), (2, HALF[0], 0.29)]), [false]);
    // Una caja entre dos hace dudar a las dos.
    let third = [40.0, 0.0, 100.0, 40.0];
    let chain = [(1, HALF[0], 0.9), (1, third, 0.8), (2, HALF[1], 0.7)];
    assert_eq!(doubts(&chain), [true, true]);
}

#[test]
fn bubbles_are_only_duplicates_of_bubbles() {
    let found = decoded(&[(0, HALF[0], 0.6), (0, HALF[1], 0.7)]);
    assert_eq!(found.len(), 1);
    for text in [1, 2] {
        for scores in [(0.9, 0.4), (0.4, 0.9)] {
            let found = decoded(&[(0, HALF[0], scores.0), (text, HALF[0], scores.1)]);
            assert_eq!(found.len(), 2);
        }
    }
}

/// Una caja eliminada no elimina a otra: la tercera solo se parece a la segunda.
#[test]
fn a_dropped_duplicate_does_not_drop_others() {
    let third = [40.0, 0.0, 100.0, 40.0];
    let found = decoded(&[(1, HALF[0], 0.9), (1, HALF[1], 0.8), (1, third, 0.7)]);
    let x: Vec<_> = found.iter().map(|found| found.bbox.x()).collect();
    assert_eq!(x, [0.0, 40.0]);
}

#[test]
fn the_result_does_not_depend_on_the_order_of_the_model() {
    let candidates = [
        (1, HALF[0], 0.5),
        (2, HALF[0], 0.5),
        (1, HALF[1], 0.5),
        (0, HALF[1], 0.5),
        (0, HALF[0], 0.5),
        (1, [100.0, 100.0, 140.0, 140.0], 0.5),
        (2, [100.0, 90.0, 140.0, 95.0], 0.5),
    ];
    let expected = decoded(&candidates);
    // Con la misma confianza gana el texto libre, y entre iguales, la posición.
    assert_eq!(
        summary(&expected),
        [
            (TextFree, [0.0, 0.0, 60.0, 40.0], 0.5),
            (TextFree, [100.0, 90.0, 40.0, 5.0], 0.5),
            (TextBubble, [100.0, 100.0, 40.0, 40.0], 0.5),
            (Bubble, [0.0, 0.0, 60.0, 40.0], 0.5),
        ]
    );
    let mut order = candidates;
    for step in 0..order.len() * 4 {
        order.rotate_left(1);
        order.swap(step % 7, step * 3 % 7);
        assert_eq!(decoded(&order), expected);
    }
}

#[test]
fn the_identity_has_all_that_decides_the_boxes() {
    let identity = |min_confidence: &str| {
        [
            ("detection_version", "2".to_owned()),
            ("detection_model", "comic-detector".to_owned()),
            ("detection_model_sha256", COMIC_DETECTOR.sha256.to_owned()),
            ("min_confidence", min_confidence.to_owned()),
            ("duplicate_iou", "0.5".to_owned()),
        ]
    };
    assert_eq!(DetectionSettings::default().identity(), identity("0.3"));
    // Dos umbrales distintos nunca dan el mismo texto.
    let other = DetectionSettings {
        min_confidence: Confidence::new(0.3_f32.next_up()).unwrap(),
    };
    assert_eq!(other.identity(), identity("0.30000004"));
}
