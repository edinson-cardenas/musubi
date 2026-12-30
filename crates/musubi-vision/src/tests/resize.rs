//! Redimensionado: valores, memoria y páginas muy alargadas.

use musubi_domain::geometry::PixelSize;
use musubi_domain::image::{ImageView, PixelFormat};
use musubi_domain::stages::vision::{DetectInput, Detector, InvalidVisionInput, VisionError};

use super::lazy::ids;
use crate::detector::{MAX_PAGE_SIDE, prepare};
use crate::resize::{Resizer, resize};
use crate::{ComicTextDetector, InferenceConfig};

type Size = (usize, usize);

fn noise((width, height): Size, channels: usize) -> Vec<u8> {
    let mut state = 7_u32;
    let mut next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
    };
    (0..width * height * channels).map(|_| next()).collect()
}

/// Peso de cada píxel de un lado de `input` en el píxel `index` de `output`.
fn weights(input: usize, output: usize, index: usize) -> Vec<i64> {
    let scale = input as f64 / output as f64;
    let support = scale.max(1.0);
    let center = (index as f64 + 0.5) * scale;
    let window = (center - support + 0.5).max(0.0) as usize..(center + support + 0.5) as usize;
    let weights: Vec<f64> = (0..input)
        .map(|x| {
            let distance = ((x as f64 - center + 0.5) / support).abs();
            let is_used = window.contains(&x) && distance < 1.0;
            if is_used { 1.0 - distance } else { 0.0 }
        })
        .collect();
    let total: f64 = weights.iter().sum();
    let fixed = |weight: &f64| (weight / total * f64::from(1 << 22) + 0.5) as i64;
    weights.iter().map(fixed).collect()
}

/// Las dos pasadas de Pillow, con la página entera en memoria entre ellas.
fn in_two_passes(data: &[u8], size: Size, channels: usize, output: Size) -> Vec<u8> {
    let round = |sum: i64| ((sum + (1 << 21)) >> 22).clamp(0, 255) as u8;
    let columns: Vec<_> = (0..output.0)
        .map(|x| weights(size.0, output.0, x))
        .collect();
    let mut rows = Vec::new();
    for row in data.chunks_exact(size.0 * channels) {
        for weights in &columns {
            for channel in 0..channels {
                let samples = row.iter().skip(channel).step_by(channels);
                let weighted = samples
                    .zip(weights)
                    .map(|(&s, weight)| i64::from(s) * weight);
                rows.push(round(weighted.sum()));
            }
        }
    }
    let stride = output.0 * channels;
    let mut result = Vec::new();
    for y in 0..output.1 {
        let weights = weights(size.1, output.1, y);
        for column in 0..stride {
            let samples = rows.iter().skip(column).step_by(stride);
            let weighted = samples
                .zip(&weights)
                .map(|(&s, weight)| i64::from(s) * weight);
            result.push(round(weighted.sum()));
        }
    }
    result
}

#[test]
fn going_row_by_row_gives_the_values_of_two_passes() {
    for size in [
        (1, 1),
        (1, 300),
        (300, 1),
        (2, 7),
        (39, 41),
        (40, 40),
        (97, 230),
    ] {
        for channels in [1, 3] {
            let data = noise(size, channels);
            for output in [(40, 40), (13, 50), (1, 1)] {
                let expected = in_two_passes(&data, size, channels, output);
                let found = resize(&data, size, channels, output);
                assert!(found == expected, "{size:?} {channels} {output:?}");
            }
        }
    }
}

/// La memoria la fijan la salida y los lados de la página, no su área: una fila de
/// salida se reserva cuando llega la primera que la usa y se cierra con la última.
#[test]
fn the_memory_does_not_grow_with_the_area() {
    const OUTPUT: Size = (64, 64);
    let largest = |size: Size, channels: usize| {
        let row = vec![255; size.0 * channels];
        let mut resizer = Resizer::new(size, channels, OUTPUT);
        let mut largest = resizer.working_values();
        for _ in 0..size.1 {
            resizer.push(&row);
            largest = largest.max(resizer.working_values());
        }
        assert_eq!(resizer.finish(), vec![255; OUTPUT.0 * OUTPUT.1 * channels]);
        largest
    };
    let side = MAX_PAGE_SIDE as usize;
    for channels in [1, 3] {
        let row = OUTPUT.0 * channels;
        for size in [(1, side), (3, side), (100, 5000), (side, 1), (side, 3)] {
            // Al reducir solo hay a la vez dos o tres filas de salida; al ampliar,
            // como mucho todas.
            let lines = if size.1 > OUTPUT.1 { 4 } else { OUTPUT.1 + 1 };
            let weights = 2 * (size.0 + OUTPUT.0) + 2 * (size.1 + OUTPUT.1);
            let found = largest(size, channels);
            assert!(found <= lines * row + weights, "{size:?}: {found}");
        }
    }
}

#[test]
fn a_page_of_one_pixel_by_the_largest_side_is_prepared() {
    for (width, height) in [(1, MAX_PAGE_SIDE), (MAX_PAGE_SIDE, 1)] {
        let size = PixelSize::new(width, height).unwrap();
        // De negro a blanco a lo largo.
        let level = |i: u32| (i / (MAX_PAGE_SIDE / 256)) as u8;
        let data: Vec<u8> = (0..MAX_PAGE_SIDE).map(level).collect();
        let planes = prepare(&ImageView::new(size, PixelFormat::Gray8, &data).unwrap());
        let plane = &planes[..planes.len() / 3];
        let ends = (plane[0], plane[plane.len() - 1]);
        assert!(ends.0 < 0.01 && ends.1 > 0.99, "{ends:?}");
        assert!(plane.iter().all(|level| (0.0..=1.0).contains(level)));
    }
}

/// Se rechaza antes de cargar el modelo.
#[test]
fn a_page_with_a_longer_side_is_rejected() {
    let nowhere = || "no existe".into();
    let config = InferenceConfig::new(nowhere());
    let detector = ComicTextDetector::new(config, nowhere(), Default::default());
    let page_id = ids().0;
    let data = vec![255; MAX_PAGE_SIDE as usize + 1];
    let detect = |width: u32, height: u32| {
        let size = PixelSize::new(width, height).unwrap();
        let data = &data[..(width * height) as usize];
        let image = ImageView::new(size, PixelFormat::Gray8, data).unwrap();
        detector
            .detect(&DetectInput { page_id, image })
            .unwrap_err()
    };
    for (width, height) in [(1, MAX_PAGE_SIDE + 1), (MAX_PAGE_SIDE + 1, 1)] {
        assert!(matches!(
            detect(width, height),
            VisionError::InvalidInput(InvalidVisionInput::ImageTooLarge)
        ));
    }
    assert!(detector.load_error().is_none());
    // Con el lado máximo sí llega al modelo.
    assert!(matches!(
        detect(1, MAX_PAGE_SIDE),
        VisionError::ModelUnavailable
    ));
}
