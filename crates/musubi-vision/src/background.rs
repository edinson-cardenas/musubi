//! Uniformidad del fondo que rodea un texto (§6.4, relleno plano).

use musubi_domain::geometry::{PixelPoint, PixelRect, PixelSize, Rect};
use musubi_domain::image::ImageView;

use crate::inpaint::{HALO, RING, TOLERANCE};
use crate::raster::window::window_sums;
use crate::raster::{crop, luma, plane};
use crate::text_mask::UNIFORM_BACKGROUND;

const RING_START: usize = HALO as usize;
/// Distancia a los trazos donde acaba el anillo, incluida.
const RING_END: usize = RING as usize;

/// Si es uniforme el fondo del texto de una caja: más del 92 % de los píxeles del
/// anillo tienen el color dominante, con la tolerancia del relleno plano. En una página en
/// color se mira la luminancia, y el relleno exige lo mismo de cada canal. El anillo va de
/// 3 a 8 píxeles de los trazos, y el del relleno rodea el área ya dilatada. `is_text` da
/// los trazos de toda la página, y el anillo no incluye los de otros textos ni lo que
/// excluye `is_background`, como el exterior del globo. `None` si no queda ningún píxel.
pub fn is_background_flat(
    image: &ImageView<'_>,
    bbox: Rect,
    is_text: impl Fn(PixelPoint) -> bool,
    is_background: impl Fn(PixelPoint) -> bool,
) -> Option<bool> {
    let inside = crop(bbox, image.size())?;
    // Con el margen en el que se buscan otros textos.
    let around = expanded(inside, RING_START + RING_END, image.size())?;
    let size = (
        around.size().width() as usize,
        around.size().height() as usize,
    );
    let point = |index: usize| PixelPoint {
        x: around.origin().x + (index % size.0) as u32,
        y: around.origin().y + (index / size.0) as u32,
    };
    let is_own = |index: usize| {
        let (point, origin) = (point(index), inside.origin());
        (origin.x..origin.x + inside.size().width()).contains(&point.x)
            && (origin.y..origin.y + inside.size().height()).contains(&point.y)
            && is_text(point)
    };
    let mut is_near = vec![false; size.0 * size.1];
    let own = |index: usize| is_own(index).then_some(1);
    window_sums(size, RING_END, own, |index, _, count| {
        is_near[index] = count > 0;
    });

    let levels = plane(image, around, luma);
    let mut ring = [0_usize; 256];
    let any = |index: usize| is_text(point(index)).then_some(1);
    window_sums(size, RING_START, any, |index, _, count| {
        if is_near[index] && count == 0 && is_background(point(index)) {
            ring[usize::from(levels[index])] += 1;
        }
    });
    let total: usize = ring.iter().sum();
    let dominant = (0..=u8::MAX).max_by_key(|level| ring[usize::from(*level)])?;
    let uniform: usize = (0..=u8::MAX)
        .filter(|level| level.abs_diff(dominant) <= TOLERANCE)
        .map(|level| ring[usize::from(level)])
        .sum();
    (total > 0).then_some(uniform * 100 > total * UNIFORM_BACKGROUND)
}

/// El recorte con un margen, sin salir de la página.
fn expanded(crop: PixelRect, margin: usize, page: PixelSize) -> Option<PixelRect> {
    let margin = margin as u32;
    let side = |start: u32, length: u32, limit: u32| {
        let end = (start + length + margin).min(limit);
        let start = start.saturating_sub(margin);
        (start, end - start)
    };
    let (x, width) = side(crop.origin().x, crop.size().width(), page.width());
    let (y, height) = side(crop.origin().y, crop.size().height(), page.height());
    PixelRect::new(PixelPoint { x, y }, PixelSize::new(width, height).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use musubi_domain::image::PixelFormat;

    use super::*;

    const SIDE: u32 = 60;

    /// Un trazo de 10×10 en el centro de la página.
    fn is_stroke(point: PixelPoint) -> bool {
        (25..35).contains(&point.x) && (25..35).contains(&point.y)
    }

    /// Distancia al trazo, en horizontal o en vertical.
    fn distance(point: PixelPoint) -> u32 {
        let away = |value: u32| 25_u32.saturating_sub(value).max(value.saturating_sub(34));
        away(point.x).max(away(point.y))
    }

    fn points() -> impl Iterator<Item = PixelPoint> {
        (0..SIDE).flat_map(|y| (0..SIDE).map(move |x| PixelPoint { x, y }))
    }

    fn bbox() -> Rect {
        Rect::new(24.0, 24.0, 12.0, 12.0).unwrap()
    }

    fn measure(
        level: impl Fn(PixelPoint) -> u8,
        is_text: impl Fn(PixelPoint) -> bool,
        is_background: impl Fn(PixelPoint) -> bool,
    ) -> Option<bool> {
        let data: Vec<u8> = points()
            .map(|point| if is_stroke(point) { 0 } else { level(point) })
            .collect();
        let size = PixelSize::new(SIDE, SIDE).unwrap();
        let image = ImageView::new(size, PixelFormat::Gray8, &data).unwrap();
        is_background_flat(&image, bbox(), is_text, is_background)
    }

    fn flat(level: impl Fn(PixelPoint) -> u8) -> Option<bool> {
        measure(level, is_stroke, |_| true)
    }

    #[test]
    fn more_than_92_percent_of_the_ring_has_to_be_uniform() {
        assert_eq!(flat(|_| 255), Some(true));
        assert_eq!(flat(|_| 40), Some(true));
        let screentone = |point: PixelPoint| u8::from(!(point.x + point.y).is_multiple_of(4)) * 255;
        assert_eq!(flat(screentone), Some(false));
        // Lo que hay fuera del anillo no cuenta: pegado al texto y a más de 8 píxeles.
        let ring = |point| (3..=8).contains(&distance(point));
        assert_eq!(flat(|point| u8::from(ring(point)) * 255), Some(true));
        // El anillo tiene 26² − 14² = 480 píxeles: el 8 % son 38,4.
        let dirty = |amount: usize| {
            let dark: Vec<_> = points().filter(|point| ring(*point)).take(amount).collect();
            flat(|point| u8::from(!dark.contains(&point)) * 255)
        };
        assert_eq!(dirty(38), Some(true));
        assert_eq!(dirty(39), Some(false));
        // El 92 % justo no basta.
        let some: Vec<_> = points().filter(|point| ring(*point)).take(100).collect();
        for (amount, expected) in [(7, true), (8, false)] {
            let level = |point| u8::from(!some[..amount].contains(&point)) * 255;
            let found = measure(level, is_stroke, |point| some.contains(&point));
            assert_eq!(found, Some(expected));
        }
    }

    #[test]
    fn the_tolerance_is_measured_from_the_dominant_colour() {
        // Dos de cada tres píxeles tienen el color dominante.
        let mixed = |difference: u8| {
            flat(move |point| 200 + u8::from((point.x + point.y).is_multiple_of(3)) * difference)
        };
        assert_eq!(mixed(12), Some(true));
        assert_eq!(mixed(13), Some(false));
        // Los dos están a 12 de un gris que no aparece.
        assert_eq!(mixed(24), Some(false));
    }

    #[test]
    fn other_texts_and_the_outside_of_the_balloon_are_not_background() {
        let dark_right = |point: PixelPoint| if point.x < 40 { 255 } else { 0 };
        let is_left = |point: PixelPoint| point.x < 40;
        assert_eq!(flat(dark_right), Some(false));
        assert_eq!(measure(dark_right, is_stroke, is_left), Some(true));
        assert_eq!(measure(dark_right, is_stroke, |_| false), None);
        // Otro texto ocupa esa zona.
        let is_text = |point| is_stroke(point) || !is_left(point);
        assert_eq!(measure(dark_right, is_text, |_| true), Some(true));
        // Sin trazos en la caja no hay anillo.
        assert_eq!(measure(dark_right, |_| false, |_| true), None);
    }
}
