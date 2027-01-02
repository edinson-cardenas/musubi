//! Área que se puede limpiar y composición del arte limpio (§6.4).
//!
//! No decide qué se limpia ni qué se protege: calcula los píxeles con las máscaras y
//! las cajas que recibe, sin modelo ni estado.
//!
//! - [`authorized_area`] da el área de una región: su texto dilatado, dentro del globo
//!   y fuera de las zonas protegidas. La protección siempre gana.
//! - [`patch_area`] da la de un parche del editor: lo que marcó, sin dilatar ni buscar
//!   un globo, y fuera de las zonas que se le indiquen.
//! - [`compose`] copia en el arte los píxeles del área, y ninguno más. [`restore`] hace lo
//!   mismo con los de la imagen de origen.
//!
//! El tiempo y la memoria son proporcionales al recorte en el que el texto dilatado
//! puede tocar el globo, con cualquier resolución: dos bytes por píxel, además del
//! resultado. A eso se suman el recorrido de la máscara de texto entera, para encontrar lo
//! que ocupa, y el de la parte del recorte que cubre cada máscara protectora. Las cajas
//! protegidas solo suman su número: ningún píxel se escribe más de una vez por ellas.

mod boxes;
mod dilate;

use musubi_domain::asset::MaskExtent;
use musubi_domain::geometry::{PageDimensions, PixelPoint, PixelRect, PixelSize, Rect};
use musubi_domain::image::{ImageView, MaskBitmap, OwnedImage};
use musubi_domain::stages::vision::{InpaintOutput, InvalidVisionInput, VisionError};

use crate::detector::{check_format, check_mask};
use crate::raster::area::{Area, bounds};
pub(crate) use boxes::cover_boxes;
pub(crate) use dilate::Reach;

/// Versión del algoritmo, con todas sus constantes. Sube si cambia el área de alguna
/// región o lo que se copia en ella.
pub const CLEAN_VERSION: &str = "1";

/// Parte de la página que la limpieza no puede tocar.
#[derive(Debug, Clone, Copy)]
pub enum ProtectedZone<'a> {
    /// Lo que marca la máscara, dilatado como el texto: incluye el borde suavizado de
    /// las letras. Una máscara vacía no protege nada.
    Mask(&'a MaskBitmap),
    /// Todos los píxeles que la caja cubre, aunque sea en parte, y al menos el de su
    /// esquina superior izquierda. Lo que queda fuera de la página no protege nada.
    Box(Rect),
}

/// Lo que se puede limpiar de una región. Las áreas están recortadas a lo que ocupan y
/// nunca vacías.
#[derive(Debug, Clone, PartialEq)]
pub enum AuthorizedArea {
    /// Cubre todo el texto que hay en el globo.
    Whole(MaskBitmap),
    /// Una zona protegida tapa texto del globo, sin contar el margen de la dilatación.
    /// El área es lo que queda, si queda algo.
    Overlap(Option<MaskBitmap>),
    /// La máscara de texto está vacía.
    NoText,
    /// Ningún píxel del texto, sin dilatar, está en el globo. También si la máscara del
    /// globo está vacía.
    TextOutsideBubble,
}

/// Dónde está el texto de una región respecto a su globo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextInBubble {
    /// La máscara de texto está vacía.
    NoText,
    /// Ningún píxel del texto, sin dilatar, está en el globo. También si la máscara del
    /// globo está vacía.
    Outside,
    /// Hay texto en el globo: [`authorized_area`] da [`AuthorizedArea::Whole`] o
    /// [`AuthorizedArea::Overlap`].
    Inside,
}

/// Dice si una región tiene texto que limpiar en su globo, con el criterio de
/// [`authorized_area`] y sin calcular su área. No reserva memoria.
pub fn text_in_bubble(
    page: PixelSize,
    text_mask: &MaskBitmap,
    bubble_mask: &MaskBitmap,
) -> Result<TextInBubble, VisionError> {
    let text = Plane::new(text_mask, page)?;
    let bubble = Plane::new(bubble_mask, page)?;
    Ok(match find_text(text, bubble) {
        Ok(_) => TextInBubble::Inside,
        Err(reason) => reason,
    })
}

/// Área de una región, a partir de sus máscaras y de las zonas protegidas de la página.
///
/// Es un error que una máscara no corresponda a la página, aunque no afecte a la región.
pub fn authorized_area(
    page: PageDimensions,
    text_mask: &MaskBitmap,
    bubble_mask: &MaskBitmap,
    protected: &[ProtectedZone<'_>],
) -> Result<AuthorizedArea, VisionError> {
    let size = page.work();
    let text = Plane::new(text_mask, size)?;
    let bubble = Plane::new(bubble_mask, size)?;
    let zones = zones_of(protected, size)?;

    let (ink, inside) = match find_text(text, bubble) {
        Ok(found) => found,
        Err(TextInBubble::NoText) => return Ok(AuthorizedArea::NoText),
        Err(_) => return Ok(AuthorizedArea::TextOutsideBubble),
    };

    let reach = Reach::of(page);
    let limit = whole(size);
    let Some(window) = reach.grow(ink, limit).intersection(bubble.area) else {
        return Ok(AuthorizedArea::TextOutsideBubble);
    };
    // Lo que puede llegar a la ventana al dilatarse.
    let source = reach.grow(window, limit);
    let mut cover = vec![0; source.area()];
    text.add_to(&mut cover, source);
    reach.dilate(&mut cover, source.width());

    let mut has_overlap = false;
    if let Some(protection) = protection(&zones, source, reach) {
        has_overlap = (inside.top..inside.bottom).any(|y| {
            let protection = &protection[row(source, y, inside)];
            bubble_text(text, bubble, y, inside)
                .zip(protection)
                .any(|(text, &protected)| text && protected != 0)
        });
        for (cover, protected) in cover.iter_mut().zip(protection) {
            *cover &= 1 - protected;
        }
    }

    // La ventana cabe en `source` y se escribe siempre detrás de lo que se lee.
    let mut next = 0;
    for y in window.top..window.bottom {
        for (index, &bubble) in row(source, y, window).zip(bubble.row(y, window)) {
            cover[next] = cover[index] & u8::from(bubble);
            next += 1;
        }
    }
    cover.truncate(next);
    let bits = cover.into_iter().map(|set| set != 0).collect();
    let area = trimmed(bits, window, size);
    Ok(match area {
        Some(area) if !has_overlap => AuthorizedArea::Whole(area),
        area => AuthorizedArea::Overlap(area),
    })
}

/// Lo que puede cambiar un parche.
#[derive(Debug, Clone, PartialEq)]
pub struct PatchArea {
    /// Recortada a lo que ocupa. `None` si no queda ningún píxel.
    pub area: Option<MaskBitmap>,
    /// Una zona protegida tapa algún píxel que marcó el editor.
    pub is_clipped: bool,
}

/// Área de un parche del editor: los píxeles que marcó menos los protegidos. Las máscaras
/// protectoras se dilatan como en [`authorized_area`]; la del parche, no.
///
/// Es un error que una máscara no corresponda a la página.
pub fn patch_area(
    page: PageDimensions,
    marked: &MaskBitmap,
    protected: &[ProtectedZone<'_>],
) -> Result<PatchArea, VisionError> {
    let size = page.work();
    let marked = Plane::new(marked, size)?;
    let zones = zones_of(protected, size)?;
    let Some(window) = marked.occupied() else {
        return Ok(PatchArea {
            area: None,
            is_clipped: false,
        });
    };
    let mut bits = marked.within(window);
    let mut is_clipped = false;
    let reach = Reach::of(page);
    let source = reach.grow(window, whole(size));
    if let Some(protection) = protection(&zones, source, reach) {
        for y in window.top..window.bottom {
            let protection = &protection[row(source, y, window)];
            for (set, &protected) in bits[row(window, y, window)].iter_mut().zip(protection) {
                if *set && protected != 0 {
                    *set = false;
                    is_clipped = true;
                }
            }
        }
    }
    Ok(PatchArea {
        area: trimmed(bits, window, size),
        is_clipped,
    })
}

fn zones_of<'a>(
    protected: &[ProtectedZone<'a>],
    page: PixelSize,
) -> Result<Vec<Zone<'a>>, VisionError> {
    protected
        .iter()
        .filter_map(|zone| Zone::new(zone, page).transpose())
        .collect()
}

/// Lo que ocupa el texto y lo que comparte con el recorte del globo, o por qué no hay
/// nada que limpiar.
fn find_text(text: Plane<'_>, bubble: Plane<'_>) -> Result<(Area, Area), TextInBubble> {
    let ink = text.occupied().ok_or(TextInBubble::NoText)?;
    let inside = ink.intersection(bubble.area).ok_or(TextInBubble::Outside)?;
    let has_text = |y: usize| bubble_text(text, bubble, y, inside).any(|set| set);
    if (inside.top..inside.bottom).any(has_text) {
        Ok((ink, inside))
    } else {
        Err(TextInBubble::Outside)
    }
}

/// Qué píxeles de la fila `y` de `inside` son texto del globo.
fn bubble_text(
    text: Plane<'_>,
    bubble: Plane<'_>,
    y: usize,
    inside: Area,
) -> impl Iterator<Item = bool> {
    let pixels = text.row(y, inside).iter().zip(bubble.row(y, inside));
    pixels.map(|(&text, &bubble)| text && bubble)
}

/// Copia en el arte los píxeles de `area`, sea lo que sea lo demás que traiga `output`.
///
/// Si `output` tiene otro formato, sale de la página o no cubre toda el área, es un error
/// y el arte no cambia.
pub fn compose(
    art: &mut OwnedImage,
    area: &MaskBitmap,
    output: &InpaintOutput,
) -> Result<(), VisionError> {
    copy(art, area, output.origin, output.pixels.view())
}

/// Devuelve al arte los píxeles de `area` de la imagen de origen, que es de la página
/// entera. Da los errores de [`compose`].
pub fn restore(
    art: &mut OwnedImage,
    area: &MaskBitmap,
    original: &OwnedImage,
) -> Result<(), VisionError> {
    copy(art, area, PixelPoint { x: 0, y: 0 }, original.view())
}

/// Recorte de una imagen. `None` si `rect` se sale de ella.
pub fn crop(image: &OwnedImage, rect: PixelRect) -> Option<OwnedImage> {
    if !rect.fits_within(image.size()) {
        return None;
    }
    let (format, view) = (image.format(), image.view());
    let channels = format.channels();
    let rows = area_of(rect).rows(image.size().width() as usize);
    let rows = rows.flat_map(|row| &view.data()[row.start * channels..row.end * channels]);
    let data = rows.copied().collect();
    OwnedImage::new(rect.size(), format, data).ok()
}

/// Copia en el arte los píxeles de `area` de `pixels`, cuya esquina está en `origin`.
fn copy(
    art: &mut OwnedImage,
    area: &MaskBitmap,
    origin: PixelPoint,
    pixels: ImageView<'_>,
) -> Result<(), VisionError> {
    let (size, format) = (art.size(), art.format());
    check_format(&art.view())?;
    if pixels.format() != format {
        return Err(invalid(InvalidVisionInput::UnsupportedPixelFormat));
    }
    let patch = PixelRect::new(origin, pixels.size())
        .ok()
        .filter(|patch| patch.fits_within(size))
        .ok_or(invalid(InvalidVisionInput::BoxOutsideImage))?;
    let patch = area_of(patch);
    let area = Plane::new(area, size)?;
    let Some(occupied) = area.occupied() else {
        return Ok(());
    };
    if occupied.intersection(patch) != Some(occupied) {
        return Err(invalid(InvalidVisionInput::MaskSizeMismatch));
    }

    // Nada falla desde aquí. El dominio no presta los píxeles para escribir, así que se
    // sacan de la imagen y se devuelven sin copiarlos.
    let pixel = PixelSize::new(1, 1).expect("un píxel tiene área");
    let empty = OwnedImage::new(pixel, format, vec![0; format.channels()])
        .expect("el búfer es de un píxel");
    let mut data = std::mem::replace(art, empty).into_data();
    let channels = format.channels();
    let new = pixels.data();
    for y in occupied.top..occupied.bottom {
        let from = row(patch, y, occupied);
        let to = row(whole(size), y, occupied);
        for ((to, from), &set) in to.zip(from).zip(area.row(y, occupied)) {
            if set {
                let (to, from) = (to * channels, from * channels);
                data[to..to + channels].copy_from_slice(&new[from..from + channels]);
            }
        }
    }
    *art = OwnedImage::new(size, format, data).expect("el búfer conserva su tamaño");
    Ok(())
}

fn invalid(reason: InvalidVisionInput) -> VisionError {
    VisionError::InvalidInput(reason)
}

fn area_of(rect: PixelRect) -> Area {
    let (origin, size) = (rect.origin(), rect.size());
    Area {
        left: origin.x as usize,
        top: origin.y as usize,
        right: (origin.x + size.width()) as usize,
        bottom: (origin.y + size.height()) as usize,
    }
}

pub(crate) fn whole(page: PixelSize) -> Area {
    Area {
        left: 0,
        top: 0,
        right: page.width() as usize,
        bottom: page.height() as usize,
    }
}

/// Índices, en un búfer que ocupa `outer`, de la fila `y` de `inner`, que cabe en él.
pub(crate) fn row(outer: Area, y: usize, inner: Area) -> std::ops::Range<usize> {
    let start = (y - outer.top) * outer.width();
    start + inner.left - outer.left..start + inner.right - outer.left
}

/// Máscara con su sitio en la página.
#[derive(Clone, Copy)]
pub(crate) struct Plane<'a> {
    area: Area,
    bits: &'a [bool],
}

impl<'a> Plane<'a> {
    pub(crate) fn new(mask: &'a MaskBitmap, page: PixelSize) -> Result<Self, VisionError> {
        check_mask(mask, page)?;
        let area = match mask.extent() {
            MaskExtent::FullPage => whole(page),
            MaskExtent::Crop(rect) => area_of(rect),
        };
        let bits = mask.bits();
        Ok(Self { area, bits })
    }

    /// Lo que ocupan sus píxeles en la página.
    pub(crate) fn occupied(self) -> Option<Area> {
        let found = bounds(self.bits, (self.area.width(), self.area.height()))?;
        Some(Area {
            left: self.area.left + found.left,
            top: self.area.top + found.top,
            right: self.area.left + found.right,
            bottom: self.area.top + found.bottom,
        })
    }

    /// La fila `y` de `area`, que cabe en la máscara.
    fn row(self, y: usize, area: Area) -> &'a [bool] {
        &self.bits[row(self.area, y, area)]
    }

    /// Los píxeles marcados de `area`, que cabe en la máscara, por filas.
    pub(crate) fn points(self, area: Area) -> impl Iterator<Item = (usize, usize)> + 'a {
        (area.top..area.bottom).flat_map(move |y| {
            let pixels = (area.left..area.right).zip(self.row(y, area));
            pixels.filter_map(move |(x, &set)| set.then_some((x, y)))
        })
    }

    /// Sus píxeles en un búfer que ocupa `target`.
    pub(crate) fn within(self, target: Area) -> Vec<bool> {
        let mut bits = vec![false; target.area()];
        if let Some(shared) = self.area.intersection(target) {
            for y in shared.top..shared.bottom {
                bits[row(target, y, shared)].copy_from_slice(self.row(y, shared));
            }
        }
        bits
    }

    /// Añade sus píxeles a un búfer que ocupa `target`.
    fn add_to(self, buffer: &mut [u8], target: Area) {
        let Some(shared) = self.area.intersection(target) else {
            return;
        };
        for y in shared.top..shared.bottom {
            let cells = &mut buffer[row(target, y, shared)];
            for (cell, &set) in cells.iter_mut().zip(self.row(y, shared)) {
                *cell |= u8::from(set);
            }
        }
    }
}

enum Zone<'a> {
    Mask(Plane<'a>),
    Box(Area),
}

impl<'a> Zone<'a> {
    /// `None` si no tiene ningún píxel en la página.
    fn new(zone: &ProtectedZone<'a>, page: PixelSize) -> Result<Option<Self>, VisionError> {
        match *zone {
            ProtectedZone::Mask(mask) => Plane::new(mask, page).map(|mask| Some(Self::Mask(mask))),
            ProtectedZone::Box(bbox) => Ok(box_area(bbox, page).map(Self::Box)),
        }
    }

    fn area(&self) -> Area {
        match self {
            Self::Mask(mask) => mask.area,
            Self::Box(area) => *area,
        }
    }
}

/// Píxeles de la página que protege una caja. Una tan estrecha que no llega a cubrir
/// ninguno protege el de su esquina.
fn box_area(bbox: Rect, page: PixelSize) -> Option<Area> {
    // Los bordes, en `f64`, son exactos para cualquier página.
    let side = |start: f32, length: f32, limit: u32| {
        let (start, limit) = (f64::from(start), f64::from(limit));
        let end = (start + f64::from(length)).ceil().max(start.floor() + 1.0);
        let (start, end) = (start.floor().max(0.0), end.min(limit));
        (start < end).then_some((start as usize, end as usize))
    };
    let (left, right) = side(bbox.x(), bbox.width(), page.width())?;
    let (top, bottom) = side(bbox.y(), bbox.height(), page.height())?;
    Some(Area {
        left,
        top,
        right,
        bottom,
    })
}

/// Píxeles protegidos de `source`. `None` si ninguna zona llega a él.
fn protection(zones: &[Zone<'_>], source: Area, reach: Reach) -> Option<Vec<u8>> {
    let touches = |zone: &&Zone<'_>| zone.area().intersection(source).is_some();
    let near: Vec<_> = zones.iter().filter(touches).collect();
    if near.is_empty() {
        return None;
    }
    let mut buffer = vec![0; source.area()];
    // Dilatar todas juntas da lo mismo que dilatar cada una.
    for zone in &near {
        if let Zone::Mask(mask) = zone {
            mask.add_to(&mut buffer, source);
        }
    }
    reach.dilate(&mut buffer, source.width());
    let boxes = near.iter().filter_map(|zone| match zone {
        Zone::Box(area) => area.intersection(source),
        Zone::Mask(_) => None,
    });
    cover_boxes(boxes, |y, columns| {
        let left = (y - source.top) * source.width();
        buffer[left + columns.start - source.left..left + columns.end - source.left].fill(1);
    });
    Some(buffer)
}

/// Máscara con los píxeles de `bits`, que ocupan `window`, recortada. `None` si no hay
/// ninguno.
fn trimmed(bits: Vec<bool>, window: Area, page: PixelSize) -> Option<MaskBitmap> {
    let size = (window.width(), window.height());
    let found = bounds(&bits, size)?;
    let bits = if (found.width(), found.height()) == size {
        bits
    } else {
        let rows = found.rows(size.0);
        rows.flat_map(|row| &bits[row]).copied().collect()
    };
    let origin = PixelPoint {
        x: (window.left + found.left) as u32,
        y: (window.top + found.top) as u32,
    };
    let size = PixelSize::new(found.width() as u32, found.height() as u32)
        .expect("lo que ocupa la máscara tiene área");
    let rect = PixelRect::new(origin, size).expect("el recorte cabe en la página");
    let mask = MaskBitmap::new(MaskExtent::Crop(rect), page, bits)
        .expect("la máscara tiene el tamaño del recorte y este cabe en la página");
    Some(mask)
}
