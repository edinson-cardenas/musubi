//! Grupo de globos unidos que no cabe en la ventana de uno de ellos.
//!
//! El globo vecino llega al borde de la ventana y parece el exterior. Aquí se sigue
//! el fondo del texto por la página, por tramos de fila y sin medir nada más, para
//! saber hasta dónde llega. Solo interesa si está cerrado: se deja en cuanto toca el
//! borde de la página o el de la zona en la que se busca.

use std::ops::Range;

use musubi_domain::geometry::{PixelPoint, PixelRect, PixelSize};
use musubi_domain::image::ImageView;

use super::region::{Background, MAX_SPECK, OpenPixels};
use super::{Area, MAX_BUBBLE_AREA, holds, pixel_rect, shared_area};
use crate::raster::flood::flood_while;

/// Lado de la zona en la que se busca, en píxeles. Si la página es más estrecha, la
/// zona es más alta. Su área no pasa de [`MAX_BUBBLE_AREA`].
const MAX_SIDE: u32 = 4000;
/// Otros textos que puede tener un grupo. Cada uno mira el grupo entero: sin este límite,
/// el trabajo de una página crecería con el cuadrado de sus textos.
pub(super) const MAX_TEXTS: usize = 16;
/// Píxeles que se siguen antes de contar los textos por primera vez.
const FIRST_COUNT: usize = 1 << 15;
/// Margen alrededor del grupo, para que lo de fuera no sea un hueco.
const MARGIN: usize = MAX_SPECK / 2;

/// Rectángulo que rodea el fondo unido a `start` y los píxeles que ocupa en él. `None`
/// si no está cerrado, es demasiado grande o no hay ninguno de los otros textos de
/// `others` en la zona.
///
/// También se deja en cuanto contiene más de [`MAX_TEXTS`]. Es solo un atajo: los que
/// cuenta aquí los contaría `Search::is_group`, que tiene la última palabra.
pub(super) fn find(
    image: &ImageView<'_>,
    background: &Background,
    start: PixelPoint,
    others: &[PixelRect],
) -> Option<(PixelRect, Vec<bool>)> {
    let zone = zone(start, image.size());
    let (origin, size) = (zone.origin(), zone.size());
    let (width, height) = (size.width() as usize, size.height() as usize);
    let (x, y) = (origin.x as usize, origin.y as usize);
    let mut pixels = OpenPixels::new(image, background, zone);
    let is_open = |x: usize, y: usize| pixels.is_open(x, y);

    let texts: Vec<Text> = others
        .iter()
        .map(|&other| Text::new(other, zone))
        .filter(|text| text.area.area() > 0)
        .collect();
    if texts.is_empty() {
        return None;
    }

    let mut bounds = Area {
        left: width,
        top: height,
        right: 0,
        bottom: 0,
    };
    let (mut area, mut next_count) = (0, FIRST_COUNT);
    let visit = |reached: &[bool], row: usize, columns: Range<usize>| {
        bounds = Area {
            left: bounds.left.min(columns.start),
            top: bounds.top.min(row),
            right: bounds.right.max(columns.end),
            bottom: bounds.bottom.max(row + 1),
        };
        area += columns.len();
        let is_closed = columns.start > 0 && row > 0 && columns.end < width && row + 1 < height;
        // Se cuentan cada vez que se dobla lo recorrido.
        is_closed
            && (area < next_count || {
                next_count = 2 * area;
                !has_many(&texts, reached, width, area)
            })
    };
    let start = (start.y as usize - y) * width + start.x as usize - x;
    let reached = flood_while((width, height), [start].into_iter(), is_open, visit)?;
    if has_many(&texts, &reached, width, area) {
        return None;
    }

    let bounds = Area {
        left: bounds.left.saturating_sub(MARGIN),
        top: bounds.top.saturating_sub(MARGIN),
        right: (bounds.right + MARGIN).min(width),
        bottom: (bounds.bottom + MARGIN).min(height),
    };
    let mask = bounds.rows(width).flat_map(|row| &reached[row]).copied();
    let rect = pixel_rect(
        origin.x + bounds.left as u32,
        origin.y + bounds.top as u32,
        bounds.width() as u32,
        bounds.height() as u32,
    );
    Some((rect, mask.collect()))
}

/// Otro texto, en la zona en la que se busca.
struct Text {
    area: Area,
    /// Píxeles de toda la caja, también los de fuera de la zona.
    pixels: usize,
    /// Las esquinas y el centro: casi siempre alguna es fondo.
    marks: [usize; 5],
}

impl Text {
    fn new(rect: PixelRect, zone: PixelRect) -> Self {
        let (area, width) = (shared_area(rect, zone), zone.size().width() as usize);
        let (right, bottom) = (area.right.max(1) - 1, area.bottom.max(1) - 1);
        let center = ((area.left + right) / 2, (area.top + bottom) / 2);
        let marks = [
            (area.left, area.top),
            (right, area.top),
            (area.left, bottom),
            (right, bottom),
            center,
        ];
        Self {
            area,
            pixels: rect.size().pixel_count() as usize,
            marks: marks.map(|(x, y)| y * width + x),
        }
    }
}

/// Lo alcanzado, de `area` píxeles, ya contiene más de [`MAX_TEXTS`] textos. Solo mira las
/// cajas con alguna marca alcanzada, y entre todas no más de cuatro veces `area`.
fn has_many(texts: &[Text], reached: &[bool], width: usize, area: usize) -> bool {
    let mut budget = 4 * area;
    let mut count = 0;
    for text in texts {
        if !text.marks.iter().any(|&mark| reached[mark]) {
            continue;
        }
        let Some(rest) = budget.checked_sub(text.area.area()) else {
            return false;
        };
        budget = rest;
        count += usize::from(holds(reached, width, text.area, text.pixels));
        if count > MAX_TEXTS {
            return true;
        }
    }
    false
}

/// Parte de la página alrededor de `center` en la que se busca.
pub(crate) fn zone(center: PixelPoint, page: PixelSize) -> PixelRect {
    let area = MAX_BUBBLE_AREA as u32;
    let width = page.width().min(MAX_SIDE.max(area / page.height()));
    let height = page.height().min(area / width);
    let start =
        |center: u32, side: u32, limit: u32| center.saturating_sub(side / 2).min(limit - side);
    pixel_rect(
        start(center.x, width, page.width()),
        start(center.y, height, page.height()),
        width,
        height,
    )
}
