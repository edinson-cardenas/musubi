//! Los casos conocidos no pueden pasar vacíos.

use crate::known::{REFERENCE, Sample, compare};

#[test]
fn only_close_values_match() {
    let check = |found| compare("y", 7, found, 1.0, 0.5);
    assert_eq!(check(Some(1.5)), Ok(()));
    assert_eq!(check(Some(0.5)), Ok(()));
    let mismatch = check(Some(1.75)).unwrap_err();
    assert_eq!((mismatch.index, mismatch.found), (7, 1.75));
    for found in [None, Some(f32::NAN), Some(f32::INFINITY)] {
        assert!(check(found).is_err(), "{found:?}");
    }
}

#[test]
fn the_reference_is_complete() {
    let detections = &REFERENCE.detector.detections;
    assert_eq!(detections.len(), 4);
    let ocr = &REFERENCE.ocr;
    let steps = &ocr.decoder_of_pattern;
    assert_eq!((steps.ids.len(), steps.steps.len()), (4, 4));

    let complete = |sample: &Sample, elements: usize| {
        assert_eq!(sample.index.len(), sample.value.len());
        assert!(sample.index.len() >= 8);
        assert!(sample.index.is_sorted_by(|a, b| a < b));
        // Llega hasta el último elemento del tensor.
        assert_eq!(sample.index.last(), Some(&(elements - 1)));
    };
    complete(&ocr.encoder, 197 * 768);
    complete(&ocr.cross_kv_of_pattern, 2 * 2 * 12 * 197 * 64);
    for step in &steps.steps {
        complete(step, 6144);
    }
    let paddle_ocr = &REFERENCE.paddle_ocr;
    complete(&paddle_ocr.line_detector, 96 * 320);
    // Los valores cercanos a 0 o a 1 apenas cambian con otra normalización.
    let middle = paddle_ocr.line_detector.value.iter();
    assert_eq!(
        middle.filter(|value| (0.2..0.8).contains(*value)).count(),
        5
    );
    complete(&paddle_ocr.recognizer, 40 * 18_710);
    complete(&REFERENCE.lama_manga, 3 * 512 * 512);
}
