//! Rasgos del trazo de un texto.

use musubi_domain::geometry::{PixelPoint, PixelRect, PixelSize};
use musubi_domain::image::MaskBitmap;

use super::shape::Enclosing;
use crate::raster::components::Pieces;
use crate::raster::hull::hull;

/// Área máxima en la que se miden, en píxeles. Es la de la máscara de texto.
pub(super) const MAX_AREA: u64 = crate::text_mask::MAX_TEXT_MASK_AREA;

/// Las longitudes son partes del lado corto de la página, en diezmilésimas.
pub(super) struct Ink {
    /// Grosor medio del trazo.
    pub(super) stroke: usize,
    /// Lado de las piezas grandes: un cuarto de la tinta está en otras mayores.
    pub(super) glyph: usize,
    /// Parte de la caja con tinta, en porcentaje.
    pub(super) density: usize,
    /// Inclinación del conjunto, en milésimas. Cero si no es alargado: no se distingue.
    pub(super) tilt: usize,
}

/// Lado mayor entre el menor desde el que se mide la inclinación, en porcentaje.
const LONG: usize = 160;

impl Ink {
    /// `None` si no hay tinta en la caja o es demasiado grande.
    pub(super) fn new(mask: &MaskBitmap, region: PixelRect, page: PixelSize) -> Option<Self> {
        let size = region.size();
        if size.pixel_count() > MAX_AREA {
            return None;
        }
        let origin = region.origin();
        let points = (origin.y..origin.y + size.height())
            .flat_map(|y| (origin.x..origin.x + size.width()).map(move |x| PixelPoint { x, y }));
        let ink: Vec<bool> = points.map(|point| mask.is_set_at_page(point)).collect();
        let width = size.width() as usize;
        let pieces = Pieces::new(&ink, width);
        let area: usize = pieces.components.iter().map(|piece| piece.area()).sum();
        if area == 0 {
            return None;
        }

        // Un trazo largo tiene de contorno dos veces su longitud.
        let across: usize = 2 * pieces.runs.len();
        let changes = |index: usize| {
            let above = index.checked_sub(width).is_some_and(|above| ink[above]);
            let below = ink.get(index + width).is_some_and(|&below| below);
            usize::from(ink[index] && !above) + usize::from(ink[index] && !below)
        };
        let along: usize = (0..ink.len()).map(changes).sum();
        let short = page.width().min(page.height()) as usize;
        let share = |pixels: usize| 10_000 * pixels / short;

        let mut sizes: Vec<(usize, usize)> = pieces
            .components
            .iter()
            .map(|piece| (piece.extent(), piece.area()))
            .collect();
        sizes.sort_unstable_by(|a, b| b.cmp(a));
        let mut larger = 0;
        let glyph = sizes.iter().find(|(_, piece)| {
            larger += piece;
            4 * larger >= area
        });
        let rectangle = Enclosing::new(&hull(&ink, width));
        Some(Self {
            stroke: 10_000 * 2 * area / ((across + along) * short),
            glyph: share(glyph.map_or(0, |&(extent, _)| extent)),
            density: 100 * area / ink.len(),
            tilt: if rectangle.aspect >= LONG {
                rectangle.tilt
            } else {
                0
            },
        })
    }
}
