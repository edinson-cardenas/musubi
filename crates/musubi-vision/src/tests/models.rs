//! Modelos reales en CPU.

use std::thread;

use serde_json::Value;

use super::{
    CROSS_KV, DECODER_STEP, DETECTOR, ENCODER, LINE_DETECTOR, RECOGNIZER, RUNTIME, installed,
};
use crate::comic_detector::{self, INPUT_SIZE};
use crate::identity::{self, IDENTITY};
use crate::known::REFERENCE;
use crate::{
    Model, ModelError, Provider, Tensor, TensorData, TensorProblem, TensorView, manga_ocr,
    paddle_ocr,
};

fn reference() -> Value {
    serde_json::from_str(include_str!("../known/reference.json")).unwrap()
}

/// Todos los nodos están en CPU.
fn assert_cpu(model: &Model) {
    let providers = model.providers();
    assert_eq!(providers.active, Provider::Cpu);
    assert_eq!(providers.fallback, None);
    let [group] = &providers.nodes[..] else {
        panic!("{:?}", providers.nodes);
    };
    assert_eq!(group.provider, "CPUExecutionProvider");
    assert!(group.nodes > 0);
}

#[test]
fn detector_reproduces_its_known_case() {
    comic_detector::check(&DETECTOR).unwrap();
    assert_cpu(&DETECTOR);
}

#[test]
fn encoder_reproduces_its_known_case() {
    manga_ocr::check_encoder(&ENCODER).unwrap();
    assert_cpu(&ENCODER);
}

#[test]
fn decoder_reproduces_its_known_case_from_several_threads() {
    thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                manga_ocr::check_cross_kv(&CROSS_KV).unwrap();
                manga_ocr::check_decoder_step(&DECODER_STEP, &CROSS_KV).unwrap();
            });
        }
    });
    assert_cpu(&CROSS_KV);
    assert_cpu(&DECODER_STEP);
}

#[test]
fn english_models_reproduce_their_known_cases() {
    paddle_ocr::check_line_detector(&LINE_DETECTOR).unwrap();
    assert_cpu(&LINE_DETECTOR);
    paddle_ocr::check_recognizer(&RECOGNIZER).unwrap();
    assert_cpu(&RECOGNIZER);
}

#[test]
fn each_thread_receives_its_own_output() {
    let model = identity::open(&RUNTIME, &installed(IDENTITY.id), Provider::Cpu).unwrap();
    identity::check(&model).unwrap();
    thread::scope(|scope| {
        for thread in 0..2_u8 {
            let model = &model;
            scope.spawn(move || {
                for run in 0..200_u8 {
                    let data = [f32::from(thread), f32::from(run), 0.5, -1.0];
                    let input = TensorView::F32 {
                        shape: &[1, 1, 2, 2],
                        data: &data,
                    };
                    let outputs = model.run(&[("x", input)]).unwrap();
                    assert_eq!(outputs[0].view(), input);
                }
            });
        }
    });
}

/// `orig_target_sizes` lleva el ancho y después el alto de cada imagen del lote.
#[test]
fn boxes_scale_to_the_width_and_height_requested() {
    let pages = comic_detector::known_page().repeat(2);
    let images = TensorView::F32 {
        shape: &[2, 3, INPUT_SIZE, INPUT_SIZE],
        data: &pages,
    };
    let sizes = TensorView::I64 {
        shape: &[2, 2],
        data: &[640, 640, 1280, 320],
    };
    let outputs = DETECTOR
        .run(&[("images", images), ("orig_target_sizes", sizes)])
        .unwrap();
    let boxes = &outputs[1].f32().unwrap()[comic_detector::QUERIES * 4..];
    for (i, expected) in REFERENCE.detector.detections.iter().enumerate() {
        for (side, scale) in [2.0, 0.5, 2.0, 0.5].into_iter().enumerate() {
            let (found, expected) = (boxes[i * 4 + side], expected.bbox[side] * scale);
            assert!((found - expected).abs() < 0.5, "{found} {expected}");
        }
    }
}

#[test]
fn greedy_decoding_reads_the_known_text() {
    let crop = manga_ocr::known_crop();
    let side = manga_ocr::INPUT_SIZE;
    let pixels = TensorView::F32 {
        shape: &[1, 3, side, side],
        data: &crop,
    };
    let states = ENCODER.run(&[("pixel_values", pixels)]).unwrap();
    let cross = CROSS_KV
        .run(&[("encoder_hidden_states", states[0].view())])
        .unwrap();

    let mut ids = vec![manga_ocr::START_TOKEN];
    let mut cache = manga_ocr::empty_cache();
    while ids.last() != Some(&manga_ocr::END_TOKEN) && ids.len() < 50 {
        let id = [ids[ids.len() - 1]];
        let outputs = DECODER_STEP
            .run(&manga_ocr::step_inputs(&id, &cache, &cross[0]))
            .unwrap();
        let [logits, present]: [Tensor; 2] = outputs.try_into().unwrap();
        assert_eq!(present.shape, [1, 2, 2, 12, ids.len(), 64]);
        let logits = logits.f32().unwrap().iter().enumerate();
        let (best, _) = logits.max_by(|a, b| a.1.total_cmp(b.1)).unwrap();
        ids.push(best as i64);
        cache = present;
    }

    let expected = &reference()["ocr"];
    assert_eq!(serde_json::json!(ids), expected["greedy_ids"]);
    let vocabulary = std::fs::read_to_string(installed(manga_ocr::VOCABULARY_ID)).unwrap();
    let tokens: Vec<_> = vocabulary.lines().collect();
    // Los cinco primeros son especiales.
    let text: String = ids
        .iter()
        .filter(|&&id| id > 4)
        .map(|&id| tokens[id as usize])
        .collect();
    assert_eq!(expected["greedy_text"], text);
}

#[test]
fn rejects_inputs_outside_the_contract() {
    let problem = |inputs: &[_]| match CROSS_KV.run(inputs) {
        Err(ModelError::InvalidInput { problem, .. }) => problem,
        result => panic!("{result:?}"),
    };
    let name = "encoder_hidden_states";
    let shape = &[1, 1, 767];
    let data = &[0.0; 767];
    assert!(matches!(
        problem(&[(name, TensorView::F32 { shape, data })]),
        TensorProblem::Shape { .. }
    ));
    let (shape, data) = (&[1, 1, 768], &[0; 768]);
    assert!(matches!(
        problem(&[(name, TensorView::I64 { shape, data })]),
        TensorProblem::Element { .. }
    ));
    assert!(matches!(problem(&[]), TensorProblem::Missing { .. }));
}

#[test]
fn the_decoder_step_accepts_only_known_tokens_and_positions() {
    let cache = |batch: usize, past: usize| Tensor {
        shape: vec![batch, 2, 2, 12, past, 64],
        data: TensorData::F32(vec![0.0; batch * 2 * 2 * 12 * past * 64]),
    };
    let cross = cache(1, 1);
    let run =
        |id: i64, past| DECODER_STEP.run(&manga_ocr::step_inputs(&[id], &cache(1, past), &cross));
    let last = manga_ocr::VOCABULARY_SIZE as i64 - 1;
    let outputs = run(last, manga_ocr::MAX_POSITIONS - 1).unwrap();
    assert_eq!(outputs[1].shape[4], manga_ocr::MAX_POSITIONS);

    let problem = |result: Result<Vec<Tensor>, ModelError>| match result {
        Err(ModelError::InvalidInput { problem, .. }) => problem.to_string(),
        result => panic!("{result:?}"),
    };
    for id in [-1, last + 1] {
        let expected = format!("el tensor 'input_ids' contiene {id} y sus valores van de 0 a 6143");
        assert_eq!(problem(run(id, 0)), expected);
    }
    assert_eq!(
        problem(run(0, manga_ocr::MAX_POSITIONS)),
        "la dimensión past del tensor 'self_kv' es 512 y como máximo puede ser 511"
    );
    let ids = TensorView::I64 {
        shape: &[0, 1],
        data: &[],
    };
    let empty = cache(0, 1);
    let inputs = [
        ("input_ids", ids),
        ("self_kv", empty.view()),
        ("cross_kv", empty.view()),
    ];
    assert_eq!(
        problem(DECODER_STEP.run(&inputs)),
        "la dimensión batch del tensor 'input_ids' no puede ser 0"
    );
}

#[test]
#[cfg(not(any(feature = "directml", feature = "cuda")))]
fn explains_an_accelerator_left_out_of_the_build() {
    let provider = Provider::Cuda;
    let model = identity::open(&RUNTIME, &installed(IDENTITY.id), provider).unwrap();
    let providers = model.providers();
    assert_eq!(
        (providers.requested, providers.active),
        (provider, Provider::Cpu)
    );
    assert!(providers.fallback.is_some());
    identity::check(&model).unwrap();
}
