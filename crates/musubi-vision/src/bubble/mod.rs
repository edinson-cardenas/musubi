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
//!    globo o al exterior (véase [`necks`]). Un corte ancho entre dos textos es una
//!    duda, salvo en un grupo.
//! 4. **Aptitud.** Es `Usable` si contiene el texto y no queda ninguna duda. Un
//!    hueco del contorno se cierra como cualquier cuello, pero es una duda si por él
//!    puede entrar lo que hay detrás: se ve en el extremo de la línea, con fondo a los
//!    dos lados. Solo se admite de unos pocos píxeles. Con uno ancho el globo está
//!    abierto y da una elipse `Provisional`. Un fondo con textura es una duda; si el
//!    globo está abierto o hay otra en los cuellos, no hay máscara.
//!
//! **Grupo de globos unidos.** La región está cerrada, contiene otro texto, dieciséis
//! como mucho, y casi no tiene dibujo. Solo vale con caja de globo. Decisión del usuario
//! del 2027-01-01:
//!
//! - Un corte entre dos de sus textos cae sobre fondo liso, así que es apto aunque el
//!   paso sea ancho.
//! - No cuentan la parte que se sale de la caja del globo, que no abarca el paso, ni las
//!   puntas de la línea, que entre dos globos parecen un contorno roto. Es así haya corte
//!   o no: también si el paso es casi tan ancho como el globo y los textos comparten la
//!   máscara. Por un contorno roto de verdad puede entrar entonces fondo liso de una
//!   casilla cerrada, sin pasar de la caja.
//! - Las demás dudas siguen.
//!
//! Si el globo no es apto y la región llega al borde de la ventana, el globo vecino parece
//! el exterior: se busca hasta dónde llega el fondo (véase [`group`]) y se repite en una
//! ventana con todo el grupo. Entre las dos ventanas no pasan de [`MAX_BUBBLE_AREA`].
//!
//! **Sin caja de globo** solo vale un contenedor cerrado: el texto ocupa al menos
//! una cuarta parte, su forma no tiene entrantes y no toca el borde de la página.
//! Una viñeta es mucho mayor que su texto o contiene dibujo.
//!
//! La máscara de texto no da forma al globo. Solo añade las letras pegadas a su
//! borde y sirve para comprobar que el texto queda dentro.

pub(crate) mod group;
pub(crate) mod necks;
pub(crate) mod region;
mod shape;

use musubi_domain::asset::{MaskExtent, MaskQuality};
use musubi_domain::geometry::{PixelPoint, PixelRect, PixelSize};
use musubi_domain::image::MaskBitmap;
use musubi_domain::stages::vision::{
    BubbleSegmentInput, BubbleSegmenter, InvalidVisionInput, MaskProposal, VisionError,
};

use crate::detector::{MAX_PAGE_SIDE, check_format, check_mask};
use crate::raster::area::{self, Area};
use crate::raster::crop;
use crate::raster::hull::hull_area;
use necks::{Part, own_part};
use region::{Background, Region};

/// Versión del algoritmo, con todas sus constantes. Sube si cambia la máscara o la
/// aptitud de algún globo.
pub const BUBBLE_SEG_VERSION: &str = "2";

/// Área máxima en la que se busca un globo, en píxeles. Por encima no hay máscara.
/// Una página B5 a 300 ppp tiene unos 6,5 millones.
///
/// Acota la memoria: el peor caso medido, líneas finas por toda la ventana, necesita
/// unos 17 bytes por píxel, 265 MiB con el área máxima. Un globo normal necesita 12. Un
/// grupo no pasa de ahí, porque el área es la de sus dos ventanas juntas.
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
            check_mask(mask, page)?;
        }
        let window = Window::new(region, container, page);
        let size = window.rect.size();
        let is_too_long = size.width().max(size.height()) > MAX_PAGE_SIDE;
        if is_too_long || size.pixel_count() > MAX_BUBBLE_AREA {
            tracing::warn!("globo demasiado grande para buscar su contorno");
            return Ok(None);
        }
        if window.text.area() == 0 {
            return Ok(None);
        }
        let others = input.other_text_boxes.iter();
        let search = Search {
            input,
            background: Background::new(&input.image, window.text_rect()),
            others: others.filter_map(|&other| crop(other, page)).collect(),
            text: region,
            container,
            window,
        };
        Ok(search.run())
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
    /// La de un globo con su margen.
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
        Self::over(rect, region, container, page)
    }

    fn over(
        rect: PixelRect,
        region: PixelRect,
        container: Option<PixelRect>,
        page: PixelSize,
    ) -> Self {
        let (origin, size) = (rect.origin(), rect.size());
        let whole = Area {
            left: 0,
            top: 0,
            right: size.width() as usize,
            bottom: size.height() as usize,
        };
        let mut window = Self {
            rect,
            page_sides: [
                origin.x == 0,
                origin.y == 0,
                origin.x + size.width() == page.width(),
                origin.y + size.height() == page.height(),
            ],
            text: whole,
            limit: whole,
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
        shared_area(rect, self.rect)
    }

    /// Lo que cae en la ventana de la caja del texto.
    fn text_rect(&self) -> PixelRect {
        let (origin, text) = (self.rect.origin(), self.text);
        pixel_rect(
            origin.x + text.left as u32,
            origin.y + text.top as u32,
            text.width() as u32,
            text.height() as u32,
        )
    }

    /// Lo que cae en la ventana de una máscara que ocupa `from`. En lo demás no hay nada.
    fn crop(&self, from: PixelRect, mask: &[bool]) -> Vec<bool> {
        let (width, height) = self.size();
        let (here, there) = (self.area(from), shared_area(self.rect, from));
        let mut cropped = vec![false; width * height];
        let from_rows = there.rows(from.size().width() as usize);
        for (row, from_row) in here.rows(width).zip(from_rows) {
            cropped[row].copy_from_slice(&mask[from_row]);
        }
        cropped
    }
}

/// Lo que cae de `rect` en `within`, desde su esquina. Puede quedar vacío.
fn shared_area(rect: PixelRect, within: PixelRect) -> Area {
    let clip = |start: u32, length: u32, origin: u32, limit: u32| {
        let end = (start + length).saturating_sub(origin);
        let start = start.saturating_sub(origin);
        (start.min(limit) as usize, end.min(limit) as usize)
    };
    let (origin, size) = (rect.origin(), rect.size());
    let (corner, limit) = (within.origin(), within.size());
    let (left, right) = clip(origin.x, size.width(), corner.x, limit.width());
    let (top, bottom) = clip(origin.y, size.height(), corner.y, limit.height());
    Area {
        left,
        top,
        right,
        bottom,
    }
}

fn pixel_rect(x: u32, y: u32, width: u32, height: u32) -> PixelRect {
    let size = PixelSize::new(width, height).expect("el rectángulo tiene área");
    PixelRect::new(PixelPoint { x, y }, size).expect("el rectángulo cabe en la página")
}

/// Búsqueda del globo de un texto.
struct Search<'a> {
    input: &'a BubbleSegmentInput<'a>,
    /// Cajas del texto, de su globo y de los demás textos de la página.
    text: PixelRect,
    container: Option<PixelRect>,
    others: Vec<PixelRect>,
    window: Window,
    background: Background,
}

/// Los otros textos de una ventana.
struct Others {
    areas: Vec<Area>,
    /// Hay demasiados para mirarlos todos.
    is_crowded: bool,
}

impl Search<'_> {
    fn run(&self) -> Option<MaskProposal> {
        let window = &self.window;
        let has_container = self.container.is_some();
        let others = self.other_texts(window);
        let ink = self.ink(window);
        let (region, start) = Region::find(
            &self.input.image,
            &self.background,
            window,
            &others.areas,
            ink.as_deref(),
        )?;
        // Lo que llega al borde de la ventana puede seguir fuera de ella.
        let can_be_group = has_container && !others.is_crowded;
        let is_cut_off = can_be_group && !region.is_rough && !is_closed(&region, window);
        let is_group = can_be_group && self.is_group(&region, window);
        let found = match own_part(&region, window, &others.areas, !has_container) {
            Some(part) => self.judge(region, part, &others, ink.as_deref(), is_group),
            None if has_container && !region.is_rough => {
                let ellipse = shape::preview(window, !others.areas.is_empty());
                Some((ellipse, MaskQuality::Provisional))
            }
            None => None,
        };
        let is_usable = matches!(found, Some((_, MaskQuality::Usable)));
        let in_group = if is_cut_off && !is_usable {
            self.find_in_group(start, ink.as_deref())
        } else {
            None
        };
        let (mask, quality) = in_group.or(found)?;
        proposal(window, self.input.image.size(), &mask, quality)
    }

    /// Busca otra vez en una ventana con todos los globos unidos a este. `start` es un
    /// píxel de su fondo en la primera. `None` si no son un grupo o si queda alguna duda.
    fn find_in_group(
        &self,
        start: usize,
        ink: Option<&[bool]>,
    ) -> Option<(Vec<bool>, MaskQuality)> {
        let (image, own) = (&self.input.image, &self.window);
        let (origin, width) = (own.rect.origin(), own.size().0);
        let start = PixelPoint {
            x: origin.x + (start % width) as u32,
            y: origin.y + (start / width) as u32,
        };
        let others = self.others.iter().copied();
        let others: Vec<_> = others.filter(|other| self.is_another_text(other)).collect();
        let (rect, mask) = group::find(image, &self.background, start, &others)?;
        // Mientras se busca se conserva lo que se encontró en la primera.
        if rect.size().pixel_count() + own.rect.size().pixel_count() > MAX_BUBBLE_AREA {
            return None;
        }
        let window = Window::over(rect, self.text, self.container, image.size());
        let others = self.other_texts(&window);
        let mut region = {
            let ink = self.ink(&window);
            Region::fill(mask, &window, &others.areas, ink.as_deref())
        };
        if others.is_crowded || !self.is_group(&region, &window) {
            return None;
        }
        let mut part = own_part(&region, &window, &others.areas, false)?;
        region.mask = own.crop(window.rect, &region.mask);
        part.mask = own.crop(window.rect, &part.mask);
        let found = self.judge(region, part, &others, ink, true)?;
        (found.1 == MaskQuality::Usable).then_some(found)
    }

    /// Aptitud de la parte del texto y su máscara en [`Self::window`]. `is_group` es lo
    /// que da [`Self::is_group`], aunque sea en una ventana mayor.
    fn judge(
        &self,
        region: Region,
        part: Part,
        others: &Others,
        ink: Option<&[bool]>,
        is_group: bool,
    ) -> Option<(Vec<bool>, MaskQuality)> {
        let (window, size) = (&self.window, self.window.size());
        let has_container = self.container.is_some();
        let Part {
            mask,
            is_shared,
            is_doubtful,
            has_wide_cut,
            has_gap,
        } = part;
        if region.is_rough && (is_doubtful || has_wide_cut) {
            return None;
        }
        let whole = mask.iter().filter(|&&set| set).count();
        let spill = whole - window.limit.count(&mask, size.0);
        // En un grupo, el corte cae sobre fondo liso, la caja de un globo no abarca su
        // parte del paso y las puntas de la línea entre dos globos parecen un contorno
        // roto.
        let is_misshapen = !is_group
            && (has_wide_cut
                || 100 * spill > MAX_SPILL * whole
                // Antes de recortarla: lo de fuera de la caja también lo delata.
                || (!is_doubtful && shape::is_broken(&mask, &region, has_gap, window)));
        // Antes del acabado, que quita lo que queda entre los puntos de trama y el borde.
        let bounds = area::bounds(&mask, size)?;
        let (mask, drawing) = shape::finish(mask, window)?;
        let area = mask.iter().filter(|&&set| set).count();
        let region_bounds = area::bounds(&region.mask, size)?;
        let text_box = 100 * window.text.count(&mask, size.0) / window.text.area();
        if text_box < MIN_TEXT_BOX {
            return None;
        }
        if !has_container {
            let is_container = area <= MAX_TEXT_RATIO * window.text.area()
                && 100 * area >= MIN_CONVEXITY * hull_area(&mask, size)
                && 100 * drawing <= MAX_DRAWING * area;
            if !is_container {
                return None;
            }
        }
        let misses_ink = self.input.text_mask.zip(ink).is_some_and(|(text, ink)| {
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
            || is_misshapen
            || others.is_crowded
            || region.is_rough
            || crosses_page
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

    /// La región es un grupo de globos unidos: está cerrada, contiene otro texto, no más
    /// de [`group::MAX_TEXTS`], y casi no tiene dibujo. Un corte entre dos textos cae
    /// entonces sobre fondo liso.
    fn is_group(&self, region: &Region, window: &Window) -> bool {
        let (mask, width) = (&region.mask, window.size().0);
        let is_plain = || {
            let area = mask.iter().filter(|&&set| set).count();
            100 * region.drawing <= MAX_DRAWING * area
        };
        let has_some_others = || {
            let is_held = |other: &PixelRect| {
                let pixels = other.size().pixel_count() as usize;
                holds(mask, width, window.area(*other), pixels)
            };
            let held = self
                .others
                .iter()
                .filter(|other| self.is_another_text(other));
            let count = held
                .filter(|&other| is_held(other))
                .take(group::MAX_TEXTS + 1);
            (1..=group::MAX_TEXTS).contains(&count.count())
        };
        is_closed(region, window) && is_plain() && has_some_others()
    }

    /// Dos cajas que comparten al menos la mitad de la menor son del mismo texto.
    fn is_another_text(&self, other: &PixelRect) -> bool {
        let pixels = |rect: PixelRect| rect.size().pixel_count() as usize;
        let smallest = pixels(*other).min(pixels(self.text));
        2 * shared_area(*other, self.text).area() < smallest
    }

    /// Las cajas de otros textos en la ventana. Solo las que se pueden mirar: juntas no
    /// pasan de cuatro veces su área.
    fn other_texts(&self, window: &Window) -> Others {
        let mut budget = 4 * window.size().0 * window.size().1;
        let mut areas = Vec::new();
        for &other in &self.others {
            let area = window.area(other);
            if area.area() == 0 {
                continue;
            }
            let Some(rest) = budget.checked_sub(area.area()) else {
                return Others {
                    areas,
                    is_crowded: true,
                };
            };
            budget = rest;
            areas.push(area);
        }
        Others {
            areas,
            is_crowded: false,
        }
    }

    /// Píxeles del texto en la ventana, si hay máscara.
    fn ink(&self, window: &Window) -> Option<Vec<bool>> {
        self.input.text_mask.map(|mask| {
            let from = match mask.extent() {
                MaskExtent::Crop(rect) => rect,
                MaskExtent::FullPage => {
                    let size = self.input.image.size();
                    pixel_rect(0, 0, size.width(), size.height())
                }
            };
            window.crop(from, mask.bits())
        })
    }
}

/// La máscara contiene un texto: al menos [`MIN_TEXT_BOX`] de los `pixels` de su caja.
/// `area` es la parte que cae en la imagen de la máscara.
fn holds(mask: &[bool], width: usize, area: Area, pixels: usize) -> bool {
    100 * area.count(mask, width) >= MIN_TEXT_BOX * pixels
}

/// La región no llega al borde de la ventana, así que se ve entera.
fn is_closed(region: &Region, window: &Window) -> bool {
    let (width, height) = window.size();
    let is_inside =
        |area: Area| area.left > 0 && area.top > 0 && area.right < width && area.bottom < height;
    area::bounds(&region.mask, (width, height)).is_some_and(is_inside)
}

/// Recorta la máscara a su rectángulo. `None` si está vacía.
fn proposal(
    window: &Window,
    page: PixelSize,
    mask: &[bool],
    quality: MaskQuality,
) -> Option<MaskProposal> {
    let width = window.size().0;
    let bounds = area::bounds(mask, window.size())?;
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
