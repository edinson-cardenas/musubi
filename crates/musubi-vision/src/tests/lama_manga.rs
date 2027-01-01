//! El modelo de relleno real sobre tramas y dibujos.
//!
//! Son muestras sintéticas: los límites dejan un margen sobre lo medido y fallan si se
//! rompe la escala, la ampliación, el ocultado de las letras o la corrección del nivel. No
//! dicen qué calidad tiene el relleno en páginas reales.

use std::sync::LazyLock;

use musubi_domain::image::PixelFormat::{self, Gray8, Rgb8};
use musubi_domain::stages::vision::Inpainter;

use super::inpaint::{Scene, dots, inpainter};
use super::{RUNTIME, installed, ready};
use crate::lama_manga::{self, LAMA_MANGA};
use crate::{HybridInpainter, Provider};

static INPAINTER: LazyLock<HybridInpainter> =
    LazyLock::new(|| inpainter(&installed(LAMA_MANGA.id)));

const PAGE: (usize, usize) = (700, 700);

/// Cuánto se aparta el relleno de lo que había debajo de las letras: la media sin signo y
/// la mediana con él.
fn errors(
    format: PixelFormat,
    background: impl Fn(usize, usize) -> [u8; 3],
    texts: [&[[usize; 4]]; 2],
) -> (f64, i32) {
    let scene = Scene::new(PAGE, format, &background, 0, texts);
    let output = INPAINTER.inpaint(&scene.input()).unwrap();
    let mut errors = scene.errors(&output, background);
    errors.sort_unstable();
    let sum: i32 = errors.iter().map(|error| error.abs()).sum();
    (
        f64::from(sum) / errors.len() as f64,
        errors[errors.len() / 2],
    )
}

/// Letras con huecos en `[x, y, ancho, alto]`.
fn letters([x, y, width, height]: [usize; 4]) -> Vec<[usize; 4]> {
    let rows = (0..height / 36).flat_map(|row| (0..width / 26).map(move |i| (i, row)));
    rows.map(|(i, row)| [x + i * 26, y + row * 36, 14, 24])
        .collect()
}

fn screentone(x: usize, y: usize) -> [u8; 3] {
    [dots(x, y, 11.0, 0.5); 3]
}

#[test]
fn the_model_reproduces_its_known_case() {
    let model = lama_manga::open(&RUNTIME, &installed(LAMA_MANGA.id), Provider::Cpu);
    lama_manga::check(&ready(model)).unwrap();
}

/// Se ejecuta a mano al cambiar el relleno, el modelo u ONNX Runtime (véase
/// `docs/desarrollo.md`). Entre paréntesis, lo medido y lo que da con el fallo que detecta cada caso.
#[test]
#[ignore = "seis ventanas de varios segundos"]
fn screentones_and_drawings_continue_under_the_letters() {
    let small = letters([310, 320, 78, 72]);

    // Sin ampliar el recorte (6,9 y 16,9).
    let (error, level) = errors(Gray8, screentone, [&small, &[]]);
    assert!(error < 9.0 && level.abs() <= 1, "trama: {error} {level}");
    assert!(INPAINTER.is_loaded());
    assert_eq!(errors(Gray8, screentone, [&small, &[]]), (error, level));

    // Sin corregir el nivel (3,2 con 0 y 4,1 con -2).
    let lines = |x: usize, y: usize| {
        let (x, y) = (x as f64, y as f64);
        let distance = ((x - y + 10.0) / 1.5)
            .abs()
            .min((y - 352.0 - x / 20.0).abs());
        [(210.0 * (distance - 2.0).clamp(0.0, 1.0)) as u8; 3]
    };
    let (error, level) = errors(Gray8, lines, [&small, &[]]);
    assert!(error < 3.7 && level.abs() <= 1, "dibujo: {error} {level}");

    // Con las letras de otro texto a la vista (7,1 y 9,2).
    let others = [300, 326, 352, 378].map(|x| [[x, 270, 14, 46], [x, 384, 14, 46]]);
    let (error, _) = errors(Gray8, screentone, [&small, others.as_flattened()]);
    assert!(error < 8.0, "otras letras: {error}");

    // Con los canales en otro orden. También sin ampliar (8,6 y 13,5).
    let colour = |x, y| {
        let level = f64::from(screentone(x, y)[0]) / 255.0;
        [250.0, 200.0, 120.0].map(|paper| (paper * (0.4 + 0.6 * level)) as u8)
    };
    let (error, _) = errors(Rgb8, colour, [&letters([260, 290, 190, 110]), &[]]);
    assert!(error < 11.0, "color: {error}");

    // Si se reduce en vez de usar dos ventanas (21,3 y 30,1).
    let (error, _) = errors(Gray8, screentone, [&letters([60, 260, 560, 110]), &[]]);
    assert!(error < 25.0, "dos ventanas: {error}");
}
