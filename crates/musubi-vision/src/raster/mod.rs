//! Operaciones sobre píxeles que comparten las etapas clásicas de visión, con
//! enteros para dar lo mismo en todas las plataformas.

pub(crate) mod area;
pub(crate) mod components;
pub(crate) mod flood;
pub(crate) mod hull;
pub(crate) mod window;

use musubi_domain::geometry::{PixelPoint, PixelRect, PixelSize, Rect};
use musubi_domain::image::ImageView;

/// Píxeles de la página que la caja cubre, aunque sea en parte.
pub(crate) fn crop(bbox: Rect, page: PixelSize) -> Option<PixelRect> {
    // Los bordes, en `f64`, son exactos para cualquier página.
    let side = |start: f32, length: f32, limit: u32| {
        let (start, limit) = (f64::from(start), f64::from(limit));
        let end = (start + f64::from(length)).ceil().min(limit);
        let start = start.floor().max(0.0);
        (start < end).then_some((start as u32, (end - start) as u32))
    };
    let (x, width) = side(bbox.x(), bbox.width(), page.width())?;
    let (y, height) = side(bbox.y(), bbox.height(), page.height())?;
    PixelRect::new(PixelPoint { x, y }, PixelSize::new(width, height).ok()?).ok()
}

/// Los que cubre la caja con un margen en cada lado, como fracción de su lado menor. `None`
/// si la caja no toca la página, aunque el margen sí.
pub(crate) fn crop_with_margin(bbox: Rect, page: PixelSize, margin: f32) -> Option<PixelRect> {
    crop(bbox, page)?;
    let margin = bbox.width().min(bbox.height()) * margin;
    let (x, y) = (bbox.x() - margin, bbox.y() - margin);
    let (width, height) = (bbox.width() + 2.0 * margin, bbox.height() + 2.0 * margin);
    crop(Rect::new(x, y, width, height).ok()?, page)
}

/// Luminancia de un píxel gris o RGB.
pub(crate) fn luma(pixel: &[u8]) -> u8 {
    match *pixel {
        [red, green, blue] => {
            let sum = 299 * u32::from(red) + 587 * u32::from(green) + 114 * u32::from(blue);
            ((sum + 500) / 1000) as u8
        }
        _ => pixel[0],
    }
}

/// Un valor por píxel del recorte.
pub(crate) fn plane(
    image: &ImageView<'_>,
    crop: PixelRect,
    level: impl Fn(&[u8]) -> u8,
) -> Vec<u8> {
    let channels = image.format().channels();
    let stride = image.size().width() as usize * channels;
    let left = crop.origin().x as usize * channels;
    let width = crop.size().width() as usize * channels;
    image
        .data()
        .chunks_exact(stride)
        .skip(crop.origin().y as usize)
        .take(crop.size().height() as usize)
        .flat_map(|row| row[left..left + width].chunks_exact(channels))
        .map(level)
        .collect()
}

/// Nivel más común.
pub(crate) fn background_level(levels: &[u8], (width, height): (usize, usize)) -> u8 {
    let margin = (width.min(height) / 16).max(1);
    let (mut all, mut border) = ([0_u64; 256], [0_u64; 256]);
    let mut border_total = 0_u64;
    for (y, row) in levels.chunks_exact(width).enumerate() {
        for (x, &level) in row.iter().enumerate() {
            all[usize::from(level)] += 1;
            if x < margin || y < margin || x + margin >= width || y + margin >= height {
                border[usize::from(level)] += 1;
                border_total += 1;
            }
        }
    }
    // El borde pesa lo mismo que toda la caja.
    let total = levels.len() as u64;
    let weight = |level: usize| all[level] * border_total + border[level] * total;
    let near = |level: usize| level.saturating_sub(12)..=(level + 12).min(255);
    let common = |level: usize| near(level).map(weight).sum::<u64>();
    let mut peak = 0;
    for level in 1..256 {
        if common(level) > common(peak) {
            peak = level;
        }
    }
    let moment: u128 = near(peak)
        .map(|level| u128::from(weight(level)) * level as u128)
        .sum();
    (moment / u128::from(common(peak))) as u8
}
