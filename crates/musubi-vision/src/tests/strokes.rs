//! Letras de trazos para dibujar textos ingleses en las pruebas, sin usar ninguna fuente.

use musubi_domain::geometry::PixelSize;
use musubi_domain::image::{OwnedImage, PixelFormat};

type Point = (f64, f64);

/// Trazos de una letra en una cuadrícula de 4 × 6, con «y» hacia abajo. Cada pareja de
/// cifras es un punto.
fn strokes(letter: char) -> &'static [&'static str] {
    match letter {
        'A' => &["062046", "1434"],
        'B' => &["060030414233", "0333444536 06"],
        'D' => &["06002042442606"],
        'E' => &["40000646", "0333"],
        'F' => &["400006", "0333"],
        'G' => &["41301001051636454323"],
        'H' => &["0006", "4046", "0343"],
        'I' => &["2026"],
        'K' => &["0006", "4003", "0346"],
        'L' => &["000646"],
        'M' => &["0600234046"],
        'N' => &["06004640"],
        'O' => &["1001051636454130 10"],
        'P' => &["060030414233 03"],
        'R' => &["060030414233 03", "2346"],
        'S' => &["413010010213334445361605"],
        'T' => &["0040", "2026"],
        'U' => &["000516364540"],
        'V' => &["002640"],
        'W' => &["0016223640"],
        'Y' => &["002340", "2326"],
        '?' => &["01103041422324", "2626"],
        '!' => &["2024", "2626"],
        '.' => &["2626"],
        ',' => &["2617"],
        '\'' => &["2021"],
        '-' => &["1333"],
        _ => &[],
    }
}

/// Lienzo gris.
pub(super) struct Page {
    width: usize,
    height: usize,
    levels: Vec<u8>,
}

impl Page {
    pub(super) fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            levels: vec![255; width * height],
        }
    }

    /// Escribe `text` con letras de `size` píxeles de alto. `origin` es la esquina superior
    /// izquierda, y `sine` el seno de la inclinación, positiva si baja hacia la derecha.
    pub(super) fn write(mut self, text: &str, origin: Point, size: f64, sine: f64) -> Self {
        let cosine = (1.0 - sine * sine).sqrt();
        let unit = size / 6.0;
        let place = |x: f64, y: f64| {
            let (x, y) = (x * unit, y * unit);
            (
                origin.0 + x * cosine - y * sine,
                origin.1 + x * sine + y * cosine,
            )
        };
        for (index, letter) in text.chars().enumerate() {
            let left = 6.0 * index as f64;
            for stroke in strokes(letter) {
                let digits: Vec<f64> = stroke
                    .chars()
                    .filter_map(|digit| digit.to_digit(10))
                    .map(f64::from)
                    .collect();
                let points = digits.as_chunks::<2>().0.iter();
                let points: Vec<_> = points.map(|at| place(left + at[0], at[1])).collect();
                for pair in points.windows(2) {
                    self.segment(pair[0], pair[1], size * 0.13);
                }
            }
        }
        self
    }

    /// Trazo de extremos redondos, con el borde suavizado.
    pub(super) fn segment(&mut self, from: Point, to: Point, thickness: f64) {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let length = dx * dx + dy * dy;
        let reach = thickness / 2.0 + 1.0;
        let range = |a: f64, b: f64, limit: usize| {
            let start = (a.min(b) - reach).max(0.0) as usize;
            start..((a.max(b) + reach).max(0.0) as usize + 1).min(limit)
        };
        for y in range(from.1, to.1, self.height) {
            for x in range(from.0, to.0, self.width) {
                let (px, py) = (x as f64 + 0.5 - from.0, y as f64 + 0.5 - from.1);
                let along = if length > 0.0 {
                    ((px * dx + py * dy) / length).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (px, py) = (px - along * dx, py - along * dy);
                let distance = (px * px + py * py).sqrt();
                let ink = (thickness / 2.0 + 0.5 - distance).clamp(0.0, 1.0);
                let level = &mut self.levels[y * self.width + x];
                *level = (*level).min((255.0 * (1.0 - ink)).round() as u8);
            }
        }
    }

    pub(super) fn levels(&self) -> &[u8] {
        &self.levels
    }

    pub(super) fn gray(self) -> OwnedImage {
        self.image(PixelFormat::Gray8, |level| vec![level])
    }

    /// La misma página en RGB, con tinta azul oscura.
    pub(super) fn color(self) -> OwnedImage {
        self.image(PixelFormat::Rgb8, |level| vec![level, level, level.max(90)])
    }

    /// La misma página con letras blancas sobre negro.
    pub(super) fn negative(self) -> OwnedImage {
        self.image(PixelFormat::Gray8, |level| vec![255 - level])
    }

    fn image(self, format: PixelFormat, pixel: impl Fn(u8) -> Vec<u8>) -> OwnedImage {
        let size = PixelSize::new(self.width as u32, self.height as u32).unwrap();
        let data = self.levels.into_iter().flat_map(pixel).collect();
        OwnedImage::new(size, format, data).unwrap()
    }
}

/// `known/lines.png`: dos líneas de 48 píxeles de alto.
pub(super) fn known_lines() -> Page {
    Page::new(320, 96)
        .write("WAIT, HE IS", (12.0, 10.0), 26.0, 0.0)
        .write("A GHOST!", (50.0, 58.0), 26.0, 0.0)
}
