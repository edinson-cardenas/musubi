//! Recorte, preproceso, descodificación y lectura con los modelos reales. Los valores
//! esperados se calcularon con Pillow y con los pesos originales de PyTorch.

use std::fs;
use std::path::Path;
use std::sync::LazyLock;
use std::thread;

use musubi_domain::geometry::{PixelSize, Rect};
use musubi_domain::image::{ImageView, OwnedImage, PixelFormat};
use musubi_domain::language::SourceLanguage;
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::vision::{
    InvalidVisionInput, OcrEngine, OcrInput, OcrOutput, VisionError,
};
use sha2::{Digest, Sha256};

use super::detector::color_page;
use super::lazy::{captured, ids};
use super::{THREADS, installed};
use crate::manga_ocr::{
    self, DEVIATION, END_TOKEN, INPUT_SIZE, MEAN, START_TOKEN, VOCABULARY_ID, VOCABULARY_SIZE,
};
use crate::ocr::{MAX_TOKENS, crop, decode, prepare};
use crate::{
    InferenceConfig, LoadError, MangaOcr, MangaOcrFiles, ModelError, Provider, Tensor, TensorData,
};

/// La mayor diferencia medida con PyTorch, en 330 recortes, fue de 0,001 (S3.5).
const CONFIDENCE_TOLERANCE: f32 = 0.005;

fn installed_files() -> MangaOcrFiles {
    MangaOcrFiles {
        encoder: installed(manga_ocr::ENCODER.id),
        cross_kv: installed(manga_ocr::CROSS_KV.id),
        decoder_step: installed(manga_ocr::DECODER_STEP.id),
        vocabulary: installed(VOCABULARY_ID),
    }
}

fn reader(files: MangaOcrFiles) -> MangaOcr {
    let config = InferenceConfig {
        library: installed("onnxruntime.dll"),
        threads: THREADS,
        provider: Provider::Cpu,
    };
    MangaOcr::new(config, files)
}

static READER: LazyLock<MangaOcr> = LazyLock::new(|| reader(installed_files()));

fn recognize(
    reader: &MangaOcr,
    image: ImageView<'_>,
    bbox: Rect,
    language: SourceLanguage,
) -> Result<OcrOutput, VisionError> {
    let (page_id, region_id) = ids();
    reader.recognize(&OcrInput {
        page_id,
        region_id,
        image,
        bbox,
        polygon: None,
        language,
    })
}

fn rect([x, y, width, height]: [f32; 4]) -> Rect {
    Rect::new(x, y, width, height).unwrap()
}

/// Una región de `color.png`.
struct Case {
    bbox: [f32; 4],
    /// SHA-256 de un plano, con el nivel de gris de cada píxel.
    plane: &'static str,
    text: &'static str,
    confidence: f32,
}

/// Dos globos en vertical y una onomatopeya con contorno en horizontal.
const CASES: [Case; 3] = [
    Case {
        bbox: [255.5, 88.25, 105.25, 134.25],
        plane: "c2647b8ab6f40d1163915e1170cf9f74fe1c500476582b52ba54e99c41b345cd",
        text: "今日はいい天気ですね",
        confidence: 0.99945,
    },
    Case {
        bbox: [88.0, 488.0, 72.0, 130.0],
        plane: "97e509e66a61dfbd7a9a4b68f757d796819930ce264b092892dc3383e148dcf0",
        text: "どこへ行くの?",
        confidence: 0.998501,
    },
    Case {
        bbox: [250.0, 526.0, 144.0, 78.0],
        plane: "3a5a7144b85d493c0ef01d4f24f433211e8b7c8902567054938ed1e8ae3f497f",
        text: "ドン",
        confidence: 0.999871,
    },
];

/// Una franja sin texto.
const EMPTY: ([f32; 4], &str) = (
    [170.0, 20.0, 55.0, 350.0],
    "180df50d6c9f3477fcb4f9348fbff646daa372879df1ab4e9c87d5b6e73cdafe",
);

fn assert_reads(case: &Case, output: &OcrOutput) {
    assert_eq!(output.text.as_str(), case.text);
    assert_eq!(output.raw_text, None);
    let found = output.confidence.unwrap().value();
    let difference = (found - case.confidence).abs();
    assert!(difference < CONFIDENCE_TOLERANCE, "{}: {found}", case.text);
}

#[test]
fn a_crop_is_prepared_as_in_pillow() {
    let page = color_page();
    let texts = CASES.iter().map(|case| (case.bbox, case.plane));
    for (bbox, plane) in texts.chain([EMPTY]) {
        let area = crop(rect(bbox), page.size()).unwrap();
        let planes = prepare(&page.view(), area);
        assert_eq!(planes.len(), 3 * INPUT_SIZE * INPUT_SIZE);
        let (first, others) = planes.split_at(INPUT_SIZE * INPUT_SIZE);
        assert_eq!(first.repeat(2), others);
        let levels: Vec<u8> = first
            .iter()
            .map(|value| ((value * DEVIATION + MEAN) * 255.0).round() as u8)
            .collect();
        assert_eq!(format!("{:x}", Sha256::digest(&levels)), plane);
    }
}

/// `convert("L")` de Pillow sobre ocho colores, y los extremos de la normalización. Con
/// los dos últimos, `raster::luma` da un nivel más.
#[test]
fn levels_go_from_minus_one_to_one() {
    let level = |format, pixel: &[u8]| {
        let size = PixelSize::new(1, 1).unwrap();
        let area = crop(rect([0.0, 0.0, 1.0, 1.0]), size).unwrap();
        prepare(&ImageView::new(size, format, pixel).unwrap(), area)[0]
    };
    assert_eq!(level(PixelFormat::Gray8, &[0]), -1.0);
    assert_eq!(level(PixelFormat::Gray8, &[255]), 1.0);
    let colors = [
        ([255, 0, 0], 76),
        ([0, 255, 0], 150),
        ([0, 0, 255], 29),
        ([255, 128, 0], 151),
        ([31, 59, 200], 67),
        ([255, 235, 120], 228),
        ([230, 156, 247], 188),
        ([237, 147, 82], 166),
    ];
    for (color, gray) in colors {
        let found = level(PixelFormat::Rgb8, &color);
        assert_eq!(found, level(PixelFormat::Gray8, &[gray]), "{color:?}");
    }
}

#[test]
fn the_margin_stays_within_the_page() {
    let page = PixelSize::new(400, 300).unwrap();
    let area = |bbox| {
        crop(rect(bbox), page).map(|area| {
            let (origin, size) = (area.origin(), area.size());
            [origin.x, origin.y, size.width(), size.height()]
        })
    };
    // El lado menor mide 40: dos píxeles por lado.
    assert_eq!(area([100.0, 50.0, 40.0, 200.0]), Some([98, 48, 44, 204]));
    assert_eq!(area([100.0, 50.0, 200.0, 40.0]), Some([98, 48, 204, 44]));
    assert_eq!(area([0.0, 0.0, 400.0, 300.0]), Some([0, 0, 400, 300]));
    assert_eq!(area([390.0, 290.0, 40.0, 40.0]), Some([388, 288, 12, 12]));
    // Fuera de la página, aunque el margen la toque.
    assert_eq!(area([400.0, 0.0, 40.0, 40.0]), None);
}

#[test]
fn reads_vertical_and_horizontal_text_as_pytorch() {
    let page = color_page();
    for case in &CASES {
        let output = recognize(
            &READER,
            page.view(),
            rect(case.bbox),
            SourceLanguage::Japanese,
        );
        assert_reads(case, &output.unwrap());
    }
    assert!(READER.is_loaded() && READER.load_error().is_none());
}

/// El modelo inventa un texto. En PyTorch, su confianza es 0,19.
#[test]
fn a_crop_without_text_has_low_confidence() {
    let page = color_page();
    let output = recognize(
        &READER,
        page.view(),
        rect(EMPTY.0),
        SourceLanguage::Japanese,
    );
    assert!(output.unwrap().confidence.unwrap().value() < 0.5);
}

#[test]
fn several_threads_read_their_own_text() {
    let page = color_page();
    thread::scope(|scope| {
        for case in &CASES {
            let page = &page;
            scope.spawn(move || {
                let bbox = rect(case.bbox);
                let output = recognize(&READER, page.view(), bbox, SourceLanguage::Japanese);
                assert_reads(case, &output.unwrap());
            });
        }
    });
}

/// Nada de esto llega a los modelos: sus rutas no existen.
#[test]
fn a_request_it_cannot_serve_does_not_load_the_models() {
    let nowhere = || "no existe".into();
    let files = MangaOcrFiles {
        encoder: nowhere(),
        cross_kv: nowhere(),
        decoder_step: nowhere(),
        vocabulary: nowhere(),
    };
    let reader = MangaOcr::new(InferenceConfig::new(nowhere()), files);
    let page = color_page();
    let bbox = rect(CASES[0].bbox);
    for language in [SourceLanguage::English, SourceLanguage::Korean] {
        let error = recognize(&reader, page.view(), bbox, language).unwrap_err();
        assert!(
            matches!(error, VisionError::UnsupportedLanguage(found) if found == language),
            "{error:?}"
        );
    }
    let japanese = SourceLanguage::Japanese;
    let outside = rect([5000.0, 0.0, 20.0, 20.0]);
    let error = recognize(&reader, page.view(), outside, japanese).unwrap_err();
    assert!(matches!(
        error,
        VisionError::InvalidInput(InvalidVisionInput::BoxOutsideImage)
    ));
    let size = PixelSize::new(1, 1).unwrap();
    let transparent = OwnedImage::new(size, PixelFormat::Rgba8, vec![0; 4]).unwrap();
    let whole = rect([0.0, 0.0, 1.0, 1.0]);
    let error = recognize(&reader, transparent.view(), whole, japanese).unwrap_err();
    assert!(matches!(
        error,
        VisionError::InvalidInput(InvalidVisionInput::UnsupportedPixelFormat)
    ));
    assert!(reader.load_error().is_none() && !reader.is_loaded());
}

#[test]
fn a_missing_or_altered_file_is_diagnosed_without_paths() {
    let folder = tempfile::tempdir().unwrap();
    let missing = folder.path().join("privada");
    let altered = folder.path().join("privada-vocabulario");
    let longer = folder.path().join("privada-larga");
    let vocabulary = fs::read_to_string(installed(VOCABULARY_ID)).unwrap();
    fs::write(&altered, vocabulary.replacen('今', "明", 1)).unwrap();
    fs::write(&longer, format!("{vocabulary}\n")).unwrap();

    let missing_from = |change: fn(&mut MangaOcrFiles, &Path)| {
        let mut files = installed_files();
        change(&mut files, &missing);
        files
    };
    let cases = [
        (
            missing_from(|files, path| files.encoder = path.into()),
            "manga-ocr-encoder",
        ),
        (
            missing_from(|files, path| files.cross_kv = path.into()),
            "manga-ocr-cross-kv",
        ),
        (
            missing_from(|files, path| files.decoder_step = path.into()),
            "manga-ocr-decoder-step",
        ),
        (
            missing_from(|files, path| files.vocabulary = path.into()),
            VOCABULARY_ID,
        ),
        (
            MangaOcrFiles {
                vocabulary: altered,
                ..installed_files()
            },
            VOCABULARY_ID,
        ),
        (
            MangaOcrFiles {
                vocabulary: longer,
                ..installed_files()
            },
            VOCABULARY_ID,
        ),
    ];
    let page = color_page();
    let bbox = rect(CASES[0].bbox);
    for (index, (files, id)) in cases.into_iter().enumerate() {
        assert!(!format!("{files:?}").contains("privada"));
        let reader = reader(files);
        let log = captured(|| {
            for _ in 0..2 {
                let error = recognize(&reader, page.view(), bbox, SourceLanguage::Japanese);
                assert!(matches!(error, Err(VisionError::ModelUnavailable)));
            }
        });
        let error = reader.load_error().unwrap();
        match error {
            LoadError::Model(ModelError::FingerprintMismatch { id: found }) if index >= 4 => {
                assert_eq!(*found, id);
            }
            LoadError::Model(ModelError::Missing { id: found }) if index < 4 => {
                assert_eq!(*found, id);
            }
            _ => panic!("{error:?}"),
        }
        assert!(!reader.is_loaded());
        assert!(!format!("{log}{error}{error:?}").contains("privada"));
    }
}

#[test]
fn a_reading_does_not_log_its_text() {
    let page = color_page();
    let case = &CASES[0];
    let log = captured(|| {
        let output = recognize(
            &READER,
            page.view(),
            rect(case.bbox),
            SourceLanguage::Japanese,
        );
        assert!(!format!("{:?}", output.unwrap()).contains("天気"));
    });
    assert!(!log.contains("天気") && !log.contains("downloads"), "{log}");
}

/// `logits` en los que cada token de `likely` tiene esa probabilidad y el resto se
/// reparten lo que falta.
fn logits(likely: &[(i64, f32)]) -> Tensor {
    let left = 1.0
        - likely
            .iter()
            .map(|(_, probability)| probability)
            .sum::<f32>();
    let other = (left / (VOCABULARY_SIZE - likely.len()) as f32).ln();
    let mut data = vec![other + 7.0; VOCABULARY_SIZE];
    for &(token, probability) in likely {
        data[token as usize] = probability.ln() + 7.0;
    }
    Tensor {
        shape: vec![1, VOCABULARY_SIZE],
        data: TensorData::F32(data),
    }
}

#[test]
fn decoding_stops_at_the_end_token() {
    let steps = [
        logits(&[(START_TOKEN, 0.9)]),
        logits(&[(40, 0.5), (41, 0.3)]),
        logits(&[(50, 0.8)]),
        logits(&[(END_TOKEN, 0.2)]),
    ];
    let mut received = Vec::new();
    let reading = decode(|token| {
        received.push(token);
        Ok(steps[received.len() - 1].clone())
    })
    .unwrap();
    assert_eq!(received, [START_TOKEN, START_TOKEN, 40, 50]);
    assert_eq!(reading.tokens, [40, 50]);
    // Media geométrica de 0,5, 0,8 y 0,2: el de inicio no cuenta.
    let expected = 0.08_f32.cbrt();
    assert!((reading.confidence.value() - expected).abs() < 1e-5);
}

#[test]
fn an_empty_reading_keeps_its_confidence() {
    let reading = decode(|_| Ok(logits(&[(END_TOKEN, 0.75)]))).unwrap();
    assert!(reading.tokens.is_empty());
    assert!((reading.confidence.value() - 0.75).abs() < 1e-5);
}

/// Solo se descarta al principio: después, una duda es del texto.
#[test]
fn only_the_first_start_token_is_left_out() {
    let steps = [
        logits(&[(40, 0.5)]),
        logits(&[(START_TOKEN, 0.8)]),
        logits(&[(END_TOKEN, 0.2)]),
    ];
    let mut steps = steps.into_iter();
    let reading = decode(|_| Ok(steps.next().unwrap())).unwrap();
    let expected = 0.08_f32.cbrt();
    assert!((reading.confidence.value() - expected).abs() < 1e-5);
}

/// Repite un token con toda seguridad y nunca termina.
#[test]
fn a_reading_that_never_ends_has_no_confidence() {
    let mut steps = 0;
    let reading = decode(|_| {
        steps += 1;
        Ok(logits(&[(40, 0.999)]))
    })
    .unwrap();
    assert_eq!((steps, reading.tokens.len()), (MAX_TOKENS, MAX_TOKENS));
    assert_eq!(reading.confidence.value(), 0.0);
}

#[test]
fn values_that_are_not_finite_are_an_error() {
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        // Uno solo, y no el más probable.
        let mut data = vec![0.0; VOCABULARY_SIZE];
        data[END_TOKEN as usize] = 9.0;
        data[40] = value;
        let result = decode(|_| {
            Ok(Tensor {
                shape: vec![1, VOCABULARY_SIZE],
                data: TensorData::F32(data.clone()),
            })
        });
        assert!(matches!(
            result.err(),
            Some(VisionError::Inference(AdapterFailure::InvalidData))
        ));
    }
}
