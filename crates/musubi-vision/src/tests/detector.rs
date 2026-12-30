//! Preproceso y detección con el modelo real sobre una página en color y no
//! cuadrada, comparados con Pillow y con PyTorch.

use std::io::Cursor;

use musubi_domain::geometry::{PixelSize, Rect};
use musubi_domain::image::{ImageView, OwnedImage, PixelFormat};
use musubi_domain::stages::vision::{
    DetectInput, Detection, DetectionClass, Detector, InvalidVisionInput, TextMaskInput,
    VisionError,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::lazy::ids;
use super::{THREADS, installed};
use crate::comic_detector::INPUT_SIZE;
use crate::detector::{DetectionSettings, prepare};
use crate::known::DetectionReference;
use crate::resize::resize;
use crate::{ComicTextDetector, InferenceConfig, Provider};

/// Las diferencias medidas en CPU son menores que 0,02 píxeles y 2e-4.
const BOX_TOLERANCE: f32 = 0.25;
const SCORE_TOLERANCE: f32 = 0.005;

#[derive(Deserialize)]
struct ColorReference {
    size: [u32; 2],
    planes_sha256: String,
    detections: Vec<DetectionReference>,
}

fn reference() -> ColorReference {
    let json = include_str!("../known/reference.json");
    let mut json: serde_json::Value = serde_json::from_str(json).unwrap();
    serde_json::from_value(json["detector"]["color"].take()).unwrap()
}

pub(super) fn color_page() -> OwnedImage {
    page(include_bytes!("../known/color.png"), PixelFormat::Rgb8)
}

pub(super) fn gray_page() -> OwnedImage {
    page(include_bytes!("../known/page.png"), PixelFormat::Gray8)
}

fn page(png: &[u8], format: PixelFormat) -> OwnedImage {
    let mut reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
    let info = reader.info();
    let size = PixelSize::new(info.width, info.height).unwrap();
    let mut data = vec![0; size.pixel_count() as usize * format.channels()];
    assert_eq!(reader.output_buffer_size(), Some(data.len()));
    reader.next_frame(&mut data).unwrap();
    OwnedImage::new(size, format, data).unwrap()
}

fn swap_channels(image: OwnedImage) -> OwnedImage {
    let size = image.size();
    let mut data = image.into_data();
    let (pixels, _) = data.as_chunks_mut::<3>();
    pixels.iter_mut().for_each(|pixel| pixel.reverse());
    OwnedImage::new(size, PixelFormat::Rgb8, data).unwrap()
}

pub(super) fn detect(image: &OwnedImage) -> Vec<Detection> {
    let config = InferenceConfig {
        library: installed("onnxruntime.dll"),
        threads: THREADS,
        provider: Provider::Cpu,
    };
    let model = installed("comic-detector");
    let detector = ComicTextDetector::new(config, model, DetectionSettings::default());
    let page_id = ids().0;
    let image = image.view();
    let output = detector.detect(&DetectInput { page_id, image }).unwrap();
    output.detections
}

/// La referencia y las cajas coinciden una a una.
fn matches(found: &[Detection], expected: &[DetectionReference]) -> bool {
    let close = |(found, expected): (&Detection, &DetectionReference)| {
        let class = match expected.class {
            0 => DetectionClass::Bubble,
            1 => DetectionClass::TextBubble,
            _ => DetectionClass::TextFree,
        };
        let bbox = found.bbox;
        let sides = [bbox.x(), bbox.y(), bbox.right(), bbox.bottom()];
        found.class == class
            && (found.confidence.value() - expected.score).abs() <= SCORE_TOLERANCE
            && sides
                .iter()
                .zip(expected.bbox)
                .all(|(side, expected)| (side - expected).abs() <= BOX_TOLERANCE)
    };
    found.len() == expected.len() && found.iter().zip(expected).all(close)
}

#[test]
fn the_planes_are_those_of_pillow() {
    let bytes: Vec<u8> = prepare(&color_page().view())
        .iter()
        .map(|value| {
            let byte = (value * 255.0).round() as u8;
            assert_eq!(f32::from(byte) / 255.0, *value);
            byte
        })
        .collect();
    let hash = format!("{:x}", Sha256::digest(&bytes));
    assert_eq!(hash, reference().planes_sha256);
}

#[test]
fn a_color_page_is_detected_as_in_pytorch() {
    let reference = reference();
    let page = color_page();
    let (width, height) = (page.size().width(), page.size().height());
    assert_eq!([width, height], reference.size);
    assert_ne!(width, height);
    assert!(reference.detections.len() >= 4);

    let found = detect(&page);
    assert!(matches(&found, &reference.detections), "{found:?}");
    // Con los canales al revés, el modelo ve otra página.
    let swapped = detect(&swap_channels(page));
    assert!(!matches(&swapped, &reference.detections), "{swapped:?}");
}

/// Un solo píxel naranja, sin redimensionar: cada canal va a su plano.
#[test]
fn the_planes_go_in_rgb_order() {
    let side = INPUT_SIZE as u32;
    let size = PixelSize::new(side, side).unwrap();
    let (x, y) = (17, 401);
    let index = y * INPUT_SIZE + x;
    let mut data = vec![0; INPUT_SIZE * INPUT_SIZE * 3];
    data[index * 3..][..3].copy_from_slice(&[255, 128, 0]);
    let planes = prepare(&ImageView::new(size, PixelFormat::Rgb8, &data).unwrap());
    let plane = INPUT_SIZE * INPUT_SIZE;
    assert_eq!(planes.len(), 3 * plane);
    let set: Vec<_> = (0..planes.len()).filter(|&i| planes[i] != 0.0).collect();
    assert_eq!(set, [index, plane + index]);
    assert_eq!(planes[index], 1.0);
    assert_eq!(planes[plane + index], 128.0 / 255.0);
}

#[test]
fn a_gray_page_repeats_its_channel() {
    let size = PixelSize::new(5, 9).unwrap();
    let gray: Vec<u8> = (0..45).map(|i| i * 5).collect();
    let color: Vec<u8> = gray.iter().flat_map(|&level| [level; 3]).collect();
    let gray = prepare(&ImageView::new(size, PixelFormat::Gray8, &gray).unwrap());
    let color = prepare(&ImageView::new(size, PixelFormat::Rgb8, &color).unwrap());
    assert_eq!(gray, color);
}

/// Valores de `Image.resize` con `BILINEAR` en Pillow 13.0.0, que en estos dos
/// tamaños empieza en horizontal.
#[test]
fn resizing_matches_pillow() {
    let ramp: Vec<u8> = (0..35).map(|i| (i * 37 % 256) as u8).collect();
    let shrunk = resize(&ramp, (7, 5), 1, (3, 2));
    let grown = resize(&ramp[..4], (2, 2), 1, (3, 5));
    assert_eq!(shrunk, PILLOW_SHRUNK);
    assert_eq!(grown, PILLOW_GROWN);
}

const PILLOW_SHRUNK: [u8; 6] = [35, 114, 193, 41, 120, 199];
const PILLOW_GROWN: [u8; 15] = [0, 19, 37, 7, 26, 44, 37, 56, 74, 67, 86, 104, 74, 93, 111];

/// La ingesta compone la transparencia: una imagen de trabajo no la tiene.
#[test]
fn transparency_is_rejected() {
    let nowhere = "no existe";
    let config = InferenceConfig::new(nowhere.into());
    let detector = ComicTextDetector::new(config, nowhere.into(), Default::default());
    let size = PixelSize::new(1, 1).unwrap();
    let image = ImageView::new(size, PixelFormat::Rgba8, &[0; 4]).unwrap();
    let (page_id, region_id) = ids();
    let bbox = Rect::new(0.0, 0.0, 1.0, 1.0).unwrap();
    let results = [
        detector.detect(&DetectInput { page_id, image }).err(),
        detector
            .text_mask(&TextMaskInput {
                page_id,
                region_id,
                image,
                bbox,
            })
            .err(),
    ];
    for error in results {
        assert!(matches!(
            error,
            Some(VisionError::InvalidInput(
                InvalidVisionInput::UnsupportedPixelFormat
            ))
        ));
    }
    assert!(detector.load_error().is_none());
}
