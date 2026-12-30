//! Interior de los globos con visión clásica (§6.4).
//!
//! Trabaja con enteros y solo en una ventana: la caja del globo con un margen o,
//! sin ella, la del texto ampliada según su tamaño. El tiempo y la memoria son
//! proporcionales a la ventana, que no pasa de [`MAX_BUBBLE_AREA`].
//!
//! 1. **Fondo.** El color más común en la caja del texto. Lo que se aparta de él
//!    es pared, así que da igual que el globo sea claro u oscuro.
//! 2. **Región.** Los píxeles de fondo unidos que más ocupan en la caja del texto,
//!    con los huecos del texto y de la trama rellenos.
//! 3. **Cuellos.** La región se parte por los estrechamientos que la unen a otro
//!    globo o al exterior (véase [`necks`]).
//! 4. **Aptitud.** Es `Usable` si contiene el texto y no queda ninguna duda. Un
//!    hueco del contorno se cierra como cualquier cuello, pero es una duda si por él
//!    puede entrar lo que hay detrás: se ve en el extremo de la línea, con fondo a los
//!    dos lados. Solo se admite de unos pocos píxeles. Con uno ancho el globo está
//!    abierto y da una elipse `Provisional`. Un fondo con textura es una duda; si el
//!    globo está abierto o hay otra en los cuellos, no hay máscara.
//!
//! **Sin caja de globo** solo vale un contenedor cerrado: el texto ocupa al menos
//! una cuarta parte, su forma no tiene entrantes y no toca el borde de la página.
//! Una viñeta es mucho mayor que su texto o contiene dibujo.
//!
//! La máscara de texto no da forma al globo. Solo añade las letras pegadas a su
//! borde y sirve para comprobar que el texto queda dentro.

mod necks;
mod region;
mod shape;

use musubi_domain::asset::{MaskExtent, MaskQuality};
use musubi_domain::geometry::{PixelPoint, PixelRect, PixelSize, Rect};
use musubi_domain::image::{ImageView, MaskBitmap};
use musubi_domain::stages::vision::{
    BubbleSegmentInput, BubbleSegmenter, InvalidVisionInput, MaskProposal, VisionError,
};

use crate::detector::{MAX_PAGE_SIDE, check_format};
use crate::raster::crop;
use necks::{Part, own_part};
use region::Region;

/// Versión del algoritmo, con todas sus constantes. Sube si cambia la máscara o la
/// aptitud de algún globo.
pub const BUBBLE_SEG_VERSION: &str = "1";

/// Área máxima en la que se busca un globo, en píxeles. Por encima no hay máscara.
/// Una página B5 a 300 ppp tiene unos 6,5 millones.
///
/// Acota la memoria: el peor caso medido, líneas finas por toda la ventana, necesita
/// 19 bytes por píxel, unos 285 MiB con el área máxima. Un globo normal necesita 12.
pub(crate) const MAX_BUBBLE_AREA: u64 = 16_000_000;

/// Parte de la caja del texto que tiene que caer en la región, en porcentaje. Por
/// debajo de la primera no hay máscara y por debajo de la segunda es provisional:
/// las esquinas de una caja holgada salen del globo.
const MIN_TEXT_BOX: usize = 50;
const CLEAR_TEXT_BOX: usize = 70;
/// Parte de la máscara de texto que tiene que caer en un globo apto, en porcentaje.
const MIN_TEXT_INK: usize = 90;
/// Parte de la caja del globo que tiene que abarcar la región de uno apto, en
/// porcentaje.
const MIN_CONTAINER: usize = 33;
/// Parte de un globo apto que pueden ocupar los dibujos sueltos, en porcentaje.
const MAX_DRAWING: usize = 5;
/// Parte de un globo apto que puede quedar fuera de su caja, en porcentaje.
const MAX_SPILL: usize = 8;
/// El cuadrado de los píxeles de contorno que puede haber entre dos partes de un
/// globo apto no pasa de su área entre este número: es la mitad de su lado.
const MIN_SEAM: usize = 4;
/// Veces que un contenedor sin caja puede superar el área de su texto.
const MAX_TEXT_RATIO: usize = 4;
/// Parte de su envolvente convexa que ocupa un contenedor sin caja, en porcentaje.
const MIN_CONVEXITY: usize = 95;

/// Segmentador de globos sin modelo ni estado.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClassicBubbleSegmenter;

impl BubbleSegmenter for ClassicBubbleSegmenter {
    fn segment(&self, input: &BubbleSegmentInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        check_format(&input.image)?;
        let page = input.image.size();
        let outside = VisionError::InvalidInput(InvalidVisionInput::BoxOutsideImage);
        let Some(region) = crop(input.region_bbox, page) else {
            return Err(outside);
        };
        let container = match input.container {
            Some(container) => Some(crop(container, page).ok_or(outside)?),
            None => None,
        };
        if let Some(mask) = input.text_mask {
            let fits = mask.extent().fits_within(page);
            if !fits || mask.extent().pixel_size(page) != mask.size() {
                return Err(VisionError::InvalidInput(
                    InvalidVisionInput::MaskSizeMismatch,
                ));
            }
        }
        let window = Window::new(region, container, page);
        let size = window.rect.size();
        let is_too_long = size.width().max(size.height()) > MAX_PAGE_SIDE;
        if is_too_long || size.pixel_count() > MAX_BUBBLE_AREA {
            tracing::warn!("globo demasiado grande para buscar su contorno");
            return Ok(None);
        }
        let Some((mask, quality)) = find(input, &window, container.is_some()) else {
            return Ok(None);
        };
        Ok(proposal(&window, page, &mask, quality))
    }
}

/// Rectángulo en píxeles de la ventana, con el final excluido.
#[derive(Clone, Copy)]
struct Area {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

impl Area {
    fn width(self) -> usize {
        self.right - self.left
    }

    fn height(self) -> usize {
        self.bottom - self.top
    }

    fn area(self) -> usize {
        self.width() * self.height()
    }

    /// Índices de los píxeles de cada fila.
    fn rows(self, width: usize) -> impl Iterator<Item = std::ops::Range<usize>> {
        (self.top..self.bottom).map(move |y| y * width + self.left..y * width + self.right)
    }

    fn count(self, mask: &[bool], width: usize) -> usize {
        let rows = self.rows(width).map(|row| &mask[row]);
        rows.flatten().filter(|&&set| set).count()
    }
}

/// Parte de la página en la que se busca.
struct Window {
    rect: PixelRect,
    /// Qué lados son también de la página: izquierda, arriba, derecha y abajo.
    page_sides: [bool; 4],
    /// Caja del texto.
    text: Area,
    /// Hasta dónde puede llegar la máscara.
    limit: Area,
}

impl Window {
    fn new(region: PixelRect, container: Option<PixelRect>, page: PixelSize) -> Self {
        let base = container.unwrap_or(region);
        let (width, height) = (base.size().width(), base.size().height());
        let margins = if container.is_some() {
            // La caja del detector puede cortar un poco el borde del globo, y un
            // hueco en él solo se distingue si se ve lo que hay detrás.
            let margin = (width.min(height) / 6).clamp(8, 256);
            (margin, margin)
        } else {
            // Un contenedor que pase de aquí es demasiado grande para su texto.
            let longest = width.max(height);
            let margin = |side: u32| longest.min(side.saturating_mul(3)).saturating_add(16);
            (margin(width), margin(height))
        };
        let grow = |start: u32, length: u32, margin: u32, limit: u32| {
            let end = (start + length).saturating_add(margin).min(limit);
            (start.saturating_sub(margin), end)
        };
        let origin = base.origin();
        let (left, right) = grow(origin.x, width, margins.0, page.width());
        let (top, bottom) = grow(origin.y, height, margins.1, page.height());
        let rect = pixel_rect(left, top, right - left, bottom - top);
        let mut window = Self {
            rect,
            page_sides: [
                left == 0,
                top == 0,
                right == page.width(),
                bottom == page.height(),
            ],
            text: Area {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            limit: Area {
                left: 0,
                top: 0,
                right: (right - left) as usize,
                bottom: (bottom - top) as usize,
            },
        };
        window.text = window.area(region);
        if let Some(container) = container {
            window.limit = window.area(container);
        }
        window
    }

    fn size(&self) -> (usize, usize) {
        let size = self.rect.size();
        (size.width() as usize, size.height() as usize)
    }

    /// Lo que cae de `rect` en la ventana. Puede quedar vacío.
    fn area(&self, rect: PixelRect) -> Area {
        let (width, height) = self.size();
        let clip = |start: u32, length: u32, origin: u32, limit: usize| {
            let end = (start + length).saturating_sub(origin) as usize;
            let start = start.saturating_sub(origin) as usize;
            (start.min(limit), end.min(limit))
        };
        let (origin, size, corner) = (rect.origin(), rect.size(), self.rect.origin());
        let (left, right) = clip(origin.x, size.width(), corner.x, width);
        let (top, bottom) = clip(origin.y, size.height(), corner.y, height);
        Area {
            left,
            top,
            right,
            bottom,
        }
    }

    /// Píxeles de `mask` dentro de la ventana.
    fn project(&self, mask: &MaskBitmap) -> Vec<bool> {
        let (origin, size) = (self.rect.origin(), self.rect.size());
        let rows = origin.y..origin.y + size.height();
        rows.flat_map(|y| (origin.x..origin.x + size.width()).map(move |x| PixelPoint { x, y }))
            .map(|point| mask.is_set_at_page(point))
            .collect()
    }
}

fn pixel_rect(x: u32, y: u32, width: u32, height: u32) -> PixelRect {
    let size = PixelSize::new(width, height).expect("el rectángulo tiene área");
    PixelRect::new(PixelPoint { x, y }, size).expect("el rectángulo cabe en la página")
}

/// Máscara de la ventana y su aptitud.
fn find(
    input: &BubbleSegmentInput<'_>,
    window: &Window,
    has_container: bool,
) -> Option<(Vec<bool>, MaskQuality)> {
    if window.text.area() == 0 {
        return None;
    }
    let size = window.size();
    let (others, is_crowded) = other_texts(input.other_text_boxes, window, input.image);
    let ink = input.text_mask.map(|mask| window.project(mask));
    let region = Region::find(&input.image, window, &others, ink.as_deref())?;
    let Part {
        mask,
        is_open,
        is_shared,
        is_doubtful,
        has_gap,
    } = own_part(&region, window, &others, !has_container);
    if is_open {
        let is_plain = has_container && !region.is_rough;
        let ellipse = || shape::preview(window, !others.is_empty());
        return is_plain.then(|| (ellipse(), MaskQuality::Provisional));
    }
    if region.is_rough && is_doubtful {
        return None;
    }
    let whole = mask.iter().filter(|&&set| set).count();
    let spill = whole - window.limit.count(&mask, size.0);
    // Antes de recortarla: lo de fuera de la caja también delata un contorno roto.
    let is_broken = !is_doubtful && shape::is_broken(&mask, &region, has_gap, window);
    // Y sin el acabado, que quita lo que queda entre los puntos de trama y el borde.
    let bounds = shape::bounds(&mask, size)?;
    let (mask, drawing) = shape::finish(mask, window)?;
    let area = mask.iter().filter(|&&set| set).count();
    let region_bounds = shape::bounds(&region.mask, size)?;
    let text_box = 100 * window.text.count(&mask, size.0) / window.text.area();
    if text_box < MIN_TEXT_BOX {
        return None;
    }
    if !has_container {
        let is_container = area <= MAX_TEXT_RATIO * window.text.area()
            && 100 * area >= MIN_CONVEXITY * shape::hull_area(&mask, size)
            && 100 * drawing <= MAX_DRAWING * area;
        if !is_container {
            return None;
        }
    }
    let misses_ink = input.text_mask.zip(ink).is_some_and(|(text, ink)| {
        let covered = ink.iter().zip(&mask).filter(|&(&ink, &set)| ink && set);
        100 * covered.count() < MIN_TEXT_INK * text.count_set()
    });
    // Entre dos lados opuestos de la página no hay un globo cortado.
    let crosses_page = [
        (bounds.left, bounds.right, 0),
        (bounds.top, bounds.bottom, 1),
    ]
    .into_iter()
    .any(|(start, end, axis)| {
        let limit = if axis == 0 { size.0 } else { size.1 };
        start == 0 && end == limit && window.page_sides[axis] && window.page_sides[axis + 2]
    });
    // El contorno roto de un globo queda entre la máscara y lo que hay detrás.
    let is_seamed = MIN_SEAM * shape::seam(&mask, window).pow(2) > area;
    let doubtful = is_doubtful
        || is_broken
        || is_crowded
        || region.is_rough
        || crosses_page
        || 100 * spill > MAX_SPILL * whole
        || is_seamed
        || misses_ink
        || text_box < CLEAR_TEXT_BOX
        || 100 * drawing > MAX_DRAWING * area
        || (has_container && 100 * region_bounds.area() < MIN_CONTAINER * window.limit.area())
        || (!has_container && is_shared);
    let quality = if doubtful {
        MaskQuality::Provisional
    } else {
        MaskQuality::Usable
    };
    Some((mask, quality))
}

/// Las cajas de otros textos en la ventana, y si hay demasiadas para mirarlas
/// todas: juntas no pasan de cuatro veces su área.
fn other_texts(boxes: &[Rect], window: &Window, image: ImageView<'_>) -> (Vec<Area>, bool) {
    let mut budget = 4 * window.size().0 * window.size().1;
    let mut found = Vec::new();
    for &bbox in boxes {
        let Some(rect) = crop(bbox, image.size()) else {
            continue;
        };
        let area = window.area(rect);
        if area.area() == 0 {
            continue;
        }
        let Some(rest) = budget.checked_sub(area.area()) else {
            return (found, true);
        };
        budget = rest;
        found.push(area);
    }
    (found, false)
}

/// Recorta la máscara a su rectángulo. `None` si está vacía.
fn proposal(
    window: &Window,
    page: PixelSize,
    mask: &[bool],
    quality: MaskQuality,
) -> Option<MaskProposal> {
    let width = window.size().0;
    let bounds = shape::bounds(mask, window.size())?;
    let bits = bounds.rows(width).flat_map(|row| &mask[row]).copied();
    let origin = window.rect.origin();
    let extent = MaskExtent::Crop(pixel_rect(
        origin.x + bounds.left as u32,
        origin.y + bounds.top as u32,
        bounds.width() as u32,
        bounds.height() as u32,
    ));
    let mask = MaskBitmap::new(extent, page, bits.collect())
        .expect("la máscara tiene el tamaño del recorte y este cabe en la página");
    Some(MaskProposal {
        mask,
        quality,
        confidence: None,
    })
}
