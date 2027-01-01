//! Dilatación con un radio que depende de la resolución de la página.

use musubi_domain::geometry::PageDimensions;

use crate::raster::area::Area;

/// Radio en la resolución de referencia, en píxeles (§6.4: de 2 a 4).
///
/// Sobre textos dibujados a 300 ppp, 3 es el menor que no deja, junto a las letras que la
/// máscara encuentra, píxeles que se aparten más de 8 niveles del fondo, también con
/// letras claras y con un desenfoque de sigma 1,2.
const REFERENCE_REACH: f64 = 3.0;
const REFERENCE_DPI: f64 = 300.0;
const POINTS_PER_INCH: f64 = 72.0;
/// Radio máximo: con él, las distancias caben en un byte. Se alcanza a 25 400 ppp y la
/// ingesta no admite más de 10 000.
const MAX_REACH: u8 = 254;
/// Sin píxeles marcados al alcance.
const FAR: u8 = u8::MAX;

/// Píxeles que crece una máscara en cada eje. Los de una página pueden no ser cuadrados.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Reach {
    pub(crate) across: u8,
    pub(crate) down: u8,
}

impl Reach {
    pub(crate) fn of(page: PageDimensions) -> Self {
        let scaled = |points_per_pixel: f64| {
            let dpi = POINTS_PER_INCH / points_per_pixel;
            // Se redondea a partir de un cuarto: el borde suavizado no mengua con la
            // resolución, y así 150 ppp no queda justo en un cambio de radio. `as` lleva
            // al límite lo que no cabe.
            let reach = (REFERENCE_REACH * dpi / REFERENCE_DPI + 0.75) as u8;
            reach.clamp(1, MAX_REACH)
        };
        let (across, down) = page.points_per_pixel();
        Self {
            across: scaled(across),
            down: scaled(down),
        }
    }

    /// Lo que puede ocupar `area` dilatada, sin salir de `limit`.
    pub(crate) fn grow(self, area: Area, limit: Area) -> Area {
        let (across, down) = (usize::from(self.across), usize::from(self.down));
        Area {
            left: area.left.saturating_sub(across).max(limit.left),
            top: area.top.saturating_sub(down).max(limit.top),
            right: area.right.saturating_add(across).min(limit.right),
            bottom: area.bottom.saturating_add(down).min(limit.bottom),
        }
    }

    /// Dilata un búfer de ceros y unos por filas de `width` píxeles.
    ///
    /// Un píxel llega a los que caen en la elipse que tiene de semiejes los dos radios
    /// más medio píxel: con radio 1 son sus ocho vecinos. Mide primero la distancia al
    /// más cercano de su columna y después recorre cada fila en los dos sentidos, así que
    /// el coste es el del área con cualquier radio.
    pub(crate) fn dilate(self, cells: &mut [u8], width: usize) {
        // Hasta qué distancia por encima hay un píxel marcado.
        let mut above = vec![FAR; width];
        for row in cells.chunks_exact_mut(width) {
            for (cell, above) in row.iter_mut().zip(&mut above) {
                *above = if *cell == 0 {
                    above.saturating_add(1)
                } else {
                    0
                };
                *cell = *above;
            }
        }
        let spans = self.spans();
        let mut below = vec![FAR; width];
        // Píxeles que cubre hacia cada lado el más cercano de la columna, con él incluido.
        let mut lengths = vec![0_u8; width];
        for row in cells.chunks_exact_mut(width).rev() {
            for ((cell, below), length) in row.iter().zip(&mut below).zip(&mut lengths) {
                *below = if *cell == 0 {
                    0
                } else {
                    below.saturating_add(1)
                };
                *length = spans[usize::from((*cell).min(*below))];
            }
            let mut left = 0_u8;
            for (cell, &length) in row.iter_mut().zip(&lengths) {
                left = left.saturating_sub(1).max(length);
                *cell = u8::from(left > 0);
            }
            let mut left = 0_u8;
            for (cell, &length) in row.iter_mut().zip(&lengths).rev() {
                left = left.saturating_sub(1).max(length);
                *cell |= u8::from(left > 0);
            }
        }
    }

    /// Para cada distancia en vertical, píxeles que cubre hacia un lado, con el propio
    /// incluido. Cero si no llega.
    fn spans(self) -> [u8; 256] {
        let axis = |reach: u8| 2 * u64::from(reach) + 1;
        let (across, down) = (axis(self.across), axis(self.down));
        let mut spans = [0; 256];
        for (distance, span) in (0..=u64::from(self.down)).zip(&mut spans) {
            let rest = down * down - 4 * distance * distance;
            let half = (across * across * rest / (4 * down * down)).isqrt();
            *span = half as u8 + 1;
        }
        spans
    }
}
