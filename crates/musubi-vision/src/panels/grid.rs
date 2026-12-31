//! Página reducida a celdas, con lo que es papel, negro o texto en cada una.

use musubi_domain::geometry::Rect;
use musubi_domain::image::ImageView;

use crate::raster::crop;
use crate::raster::window::closed;

/// Celdas del lado corto y del total que no se superan. Con ellas, un medianil de 6
/// píxeles en una página de 1764 × 2508 mide 3 celdas.
const MAX_SHORT_SIDE: usize = 1000;
const MAX_CELLS: usize = 2_000_000;
/// Nivel mínimo del papel. Por debajo, la página no tiene medianiles blancos.
const MIN_PAPER: usize = 150;
/// Mitad de la anchura de un pico del histograma, y hasta dónde se mira por debajo.
const PEAK: usize = 12;
const BELOW: usize = 30;
/// Parte de la página que ocupa como poco el papel, en milésimas.
const MIN_PAPER_SHARE: u64 = 5;
/// Diferencia con el papel desde la que un píxel es dibujo.
const CONTRAST: usize = 48;
/// Nivel máximo de un medianil negro.
const MAX_BLACK: u8 = 64;
/// Parte de la página de un solo nivel desde la que está en blanco, en milésimas.
const BLANK: u64 = 998;
/// Parte del lado corto que mide la mitad del medianil negro más estrecho: una de cada
/// tantas. Las líneas de dibujo y los marcos, más finos, no son medianil.
const BLACK_GUTTER: usize = 350;

pub(super) struct Grid {
    pub(super) size: (usize, usize),
    /// Lado de una celda en píxeles.
    pub(super) step: usize,
    /// Nivel medio de cada celda.
    pub(super) level: Vec<u8>,
    /// Celdas que no son papel.
    pub(super) ink: Vec<bool>,
    /// Celdas de una zona negra más ancha que una línea.
    pub(super) black: Vec<bool>,
    /// Celdas de las cajas de texto.
    pub(super) text: Vec<bool>,
    /// Lo mismo con un margen, donde suele estar el contorno del globo.
    pub(super) near_text: Vec<bool>,
}

impl Grid {
    /// `None` si la página está en blanco o es de un solo color.
    pub(super) fn new(image: &ImageView<'_>, texts: &[Rect]) -> Option<Self> {
        let (width, height) = (
            image.size().width() as usize,
            image.size().height() as usize,
        );
        let step = step(width, height);
        let size = (width.div_ceil(step), height.div_ceil(step));
        let limit = ink_limit(image)?;

        let channels = image.format().channels();
        let mut ink = Vec::with_capacity(size.0 * size.1);
        let mut level = Vec::with_capacity(size.0 * size.1);
        let mut dark = Vec::with_capacity(size.0 * size.1);
        // Una línea de un píxel ocupa `step` píxeles de la celda; una mota, menos.
        let enough = (step / 2).max(1) as u32;
        for rows in image.data().chunks(width * channels * step) {
            let mut counts = vec![(0_u32, 0_u32, 0_u32, 0_u32); size.0];
            for row in rows.chunks_exact(width * channels) {
                for (cell, pixels) in counts.iter_mut().zip(row.chunks(step * channels)) {
                    for pixel in pixels.chunks_exact(channels) {
                        let (low, high) = range(pixel);
                        cell.0 += u32::from(usize::from(low) < limit);
                        cell.1 += u32::from(high > MAX_BLACK);
                        cell.2 += u32::from(low);
                        cell.3 += 1;
                    }
                }
            }
            level.extend(counts.iter().map(|count| (count.2 / count.3) as u8));
            ink.extend(counts.iter().map(|count| count.0 >= enough));
            dark.extend(counts.iter().map(|count| count.1 < enough));
        }
        // Lo negro más estrecho que un medianil es dibujo.
        let radius = (size.0.min(size.1) / BLACK_GUTTER).max(1);
        for dark in &mut dark {
            *dark = !*dark;
        }
        let mut black = closed(&dark, size, radius);
        for black in &mut black {
            *black = !*black;
        }
        Some(Self {
            size,
            step,
            ink,
            level,
            black,
            text: cover(image, texts, size, step, false),
            near_text: cover(image, texts, size, step, true),
        })
    }

    pub(super) fn short_side(&self) -> usize {
        self.size.0.min(self.size.1)
    }

    /// Parte del lado corto, en milésimas, en celdas.
    pub(super) fn share(&self, thousandths: usize) -> usize {
        self.short_side() * thousandths / 1000
    }
}

fn step(width: usize, height: usize) -> usize {
    let mut step = width.min(height).div_ceil(MAX_SHORT_SIDE);
    while width.div_ceil(step) * height.div_ceil(step) > MAX_CELLS {
        step += 1;
    }
    step
}

/// El canal más oscuro y el más claro de un píxel gris o RGB.
fn range(pixel: &[u8]) -> (u8, u8) {
    match *pixel {
        [red, green, blue] => (red.min(green).min(blue), red.max(green).max(blue)),
        _ => (pixel[0], pixel[0]),
    }
}

/// Nivel por debajo del que un píxel es dibujo. El papel es el pico más claro del
/// histograma; sin él, todo es dibujo. `None` si casi todo es del mismo nivel.
fn ink_limit(image: &ImageView<'_>) -> Option<usize> {
    let mut counts = [0_u64; 256];
    for pixel in image.data().chunks_exact(image.format().channels()) {
        counts[usize::from(range(pixel).0)] += 1;
    }
    let total = image.size().pixel_count();
    let sum = |levels: std::ops::Range<usize>| counts[levels].iter().sum::<u64>();
    let near = |level: usize| sum(level.saturating_sub(PEAK)..(level + PEAK + 1).min(256));
    if (0..256).any(|level| 1000 * near(level) >= BLANK * total) {
        return None;
    }
    // Un degradado tiene casi lo mismo justo debajo. Un papel algo gris dentro de las
    // viñetas blancas es otro pico, que vale igual.
    let is_peak = |level: usize| {
        let count = near(level);
        1000 * count >= MIN_PAPER_SHARE * total && count >= 2 * sum(level - BELOW..level - PEAK)
    };
    let first = (MIN_PAPER..256).rev().find(|&level| is_peak(level));
    let Some(first) = first else {
        return Some(256);
    };
    // La primera ventana solo toca el pico: se sube hasta su centro.
    let lowest = first.saturating_sub(2 * PEAK).max(MIN_PAPER);
    let paper = (lowest..=first).rev().max_by_key(|&level| near(level))?;
    Some(paper - CONTRAST)
}

/// Celdas que tocan las cajas. El coste no depende de lo que se solapen.
fn cover(
    image: &ImageView<'_>,
    texts: &[Rect],
    (width, height): (usize, usize),
    step: usize,
    has_margin: bool,
) -> Vec<bool> {
    let mut edges = vec![0_i32; (width + 1) * (height + 1)];
    for &text in texts {
        let Some(rect) = crop(text, image.size()) else {
            continue;
        };
        let (origin, size) = (rect.origin(), rect.size());
        let (left, top) = (origin.x as usize / step, origin.y as usize / step);
        let right = ((origin.x + size.width()) as usize).div_ceil(step);
        let bottom = ((origin.y + size.height()) as usize).div_ceil(step);
        // El globo mide algo más que su texto por cada lado.
        let margin = if has_margin {
            (right - left).min(bottom - top) / 3 + 2
        } else {
            0
        };
        let (left, top) = (left.saturating_sub(margin), top.saturating_sub(margin));
        let (right, bottom) = ((right + margin).min(width), (bottom + margin).min(height));
        edges[top * (width + 1) + left] += 1;
        edges[top * (width + 1) + right] -= 1;
        edges[bottom * (width + 1) + left] -= 1;
        edges[bottom * (width + 1) + right] += 1;
    }
    let mut above = vec![0_i32; width];
    let mut covered = Vec::with_capacity(width * height);
    for row in edges.chunks_exact(width + 1).take(height) {
        let mut sum = 0;
        for (above, edge) in above.iter_mut().zip(row) {
            sum += edge;
            *above += sum;
            covered.push(*above > 0);
        }
    }
    covered
}
