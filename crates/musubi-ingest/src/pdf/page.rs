//! Lectura de una página de un PDF.
//!
//! La imagen se toma a su resolución nativa si es lo único visible. La API de
//! PDFium no permite saber si una imagen lleva máscara, si pertenece a una capa
//! oculta o si un recorte la altera, así que se comprueba el resultado: la
//! página se renderiza a un píxel por píxel de la imagen y tiene que coincidir
//! exactamente con la imagen decodificada. Ese render, ya recortado y
//! orientado, es la página.
//!
//! Si algo difiere o no cabe para compararla, la página se renderiza: a la
//! resolución de su imagen si es única y pasa de la pedida, o a la mayor que
//! quepa, y en los demás casos a la pedida. Con margen o inclinada, la imagen
//! tiene que ocupar al menos la mitad de la página.

use std::num::NonZeroU32;

use image::metadata::Orientation;
use musubi_domain::stages::ingest::{
    IngestedPage, MIN_RENDER_DPI, PageFailure, PdfExtraction, PdfPageInfo, ProfileOutcome,
};
use musubi_domain::{Fingerprint, PhysicalSize, PixelSize, ResolutionOrigin};
use pdfium_render::prelude::{
    PdfBitmap, PdfBitmapFormat, PdfDocument, PdfPage, PdfPageAnnotationCommon,
    PdfPageAnnotationType, PdfPageImageObject, PdfPageObject, PdfPageObjectCommon,
    PdfPageObjectsCommon, PdfPageRenderRotation, PdfRenderConfig,
};

use crate::color::Channels;
use crate::page::{Decoded, Limits, POINTS_PER_INCH, damaged, oriented};
use crate::pdf::embedded;

/// Lados admitidos de una página. El formato limita los suyos a 14 400 puntos,
/// pero hay tiras verticales que lo superan.
const SIDE_PT: std::ops::RangeInclusive<f32> = 0.1..=1_000_000.0;

/// Formularios anidados en los que se buscan imágenes. Una página con más se
/// considera dañada: no se podrían comprobar todas.
const MAX_FORM_DEPTH: usize = 16;

/// Lo que se encoge la imagen por cada lado, en píxeles. PDFium amplía el
/// destino al píxel entero siguiente: sin este margen, el redondeo de las
/// coordenadas añadiría un píxel y la imagen se remuestrearía.
const INSET: f64 = 0.1;

/// Página leída, con los datos todavía como los entrega PDFium.
pub(super) struct Page {
    bitmap: Bitmap,
    physical: PhysicalSize,
    info: PdfPageInfo,
    /// Alguna imagen lleva un perfil de color.
    has_profile: bool,
}

/// Píxeles en gris o BGR, con cada fila completada a un múltiplo de 4 bytes.
struct Bitmap {
    size: PixelSize,
    channels: Channels,
    data: Vec<u8>,
}

impl Bitmap {
    /// Está en color, pero ningún píxel se separa más de un nivel del gris.
    fn is_nearly_gray(&self) -> bool {
        let row = self.size.width() as usize * self.channels.count();
        self.channels == Channels::Rgb
            && self
                .data
                .chunks_exact(row.next_multiple_of(4))
                .flat_map(|padded| padded[..row].as_chunks::<3>().0)
                .all(|&[blue, green, red]| red.max(green).max(blue) - red.min(green).min(blue) <= 1)
    }
}

pub(super) fn read(
    document: &PdfDocument<'_>,
    position: i32,
    dpi: NonZeroU32,
    limits: &Limits,
) -> Result<Page, PageFailure> {
    let page = document.pages().get(position).map_err(|_| damaged())?;
    let sides = [page.width().value, page.height().value];
    if sides.iter().any(|side| side > SIDE_PT.end()) {
        return Err(PageFailure::TooLarge);
    }
    if !sides.iter().all(|side| SIDE_PT.contains(side)) {
        return Err(damaged());
    }
    let physical = PhysicalSize::new(sides[0], sides[1]).map_err(|_| damaged())?;
    let mut size = None;
    visit_images(&page, &mut |image| {
        size = Some(embedded::check(image, limits)?);
        Ok(())
    })?;

    // Con un solo objeto visible, `size` es el de su imagen.
    let object = only_visible_object(&page).zip(size);
    let single = object.as_ref().and_then(|(single, size)| {
        let image = single.object.as_image_object()?;
        let placement = Placement::new(&page, single.matrix, *size)?;
        Some((image, placement, *size, single.has_transparency))
    });
    // Con margen o inclinada, no se puede extraer.
    let loose = object.as_ref().filter(|_| single.is_none());
    let loose = loose.and_then(|(single, size)| {
        let image = single.object.as_image_object()?;
        Some((image, main_image_dpi(&page, single.matrix, *size)?))
    });
    let native = match &single {
        // PDFium la entrega en gris o en color, y no se sabe antes de pedirla.
        Some((image, placement, size, false))
            if limits.check_image(*size, Channels::Rgb.count()).is_ok() =>
        {
            extract(&page, image, placement, *size)?
        }
        _ => None,
    };
    // Preguntarlo decodifica otra vez un JPEG 2000, y solo importa para saber si
    // una imagen es gris.
    let asks_profile = native.as_ref().is_none_or(Bitmap::is_nearly_gray);
    let mut has_profile = false;
    visit_images(&page, &mut |image| {
        has_profile |= asks_profile && embedded::has_profile(image);
        match native {
            Some(_) => Ok(()),
            None => embedded::check_decodes(image),
        }
    })?;
    let (bitmap, extraction, reduced_dpi) = match native {
        Some(bitmap) => (bitmap, PdfExtraction::NativeImage, None),
        None => {
            let (bitmap, reduced_dpi) = match &single {
                // Conserva su resolución si es mayor que la pedida, o si no
                // cabe, para avisar de que se reduce.
                Some((image, placement, size, _))
                    if placement.dpi > f64::from(dpi.get())
                        || limits.check_image(*size, Channels::Rgb.count()).is_err() =>
                {
                    render_image(&page, image, placement, sides, limits)?
                }
                _ => match loose {
                    Some((image, native)) if native > dpi => {
                        render_page(&page, sides, native, channels_of(image), limits)?
                    }
                    _ => render_page(&page, sides, dpi, Channels::Rgb, limits)?,
                },
            };
            (bitmap, PdfExtraction::Rendered, reduced_dpi)
        }
    };
    Ok(Page {
        bitmap,
        physical,
        info: PdfPageInfo {
            extraction,
            reduced_dpi,
            annotations: has_annotations(&page),
        },
        has_profile,
    })
}

impl Page {
    /// Pasa los píxeles a gris o RGB sin relleno, como en una carpeta.
    pub(super) fn normalize(
        self,
        source_fingerprint: Fingerprint,
    ) -> Result<IngestedPage, PageFailure> {
        let Bitmap {
            size,
            channels,
            mut data,
        } = self.bitmap;
        let row = size.width() as usize * channels.count();
        let stride = row.next_multiple_of(4);
        for y in 0..size.height() as usize {
            let start = y * row;
            data.copy_within(y * stride..y * stride + row, start);
            if channels == Channels::Rgb {
                for pixel in data[start..start + row].as_chunks_mut::<3>().0 {
                    pixel.swap(0, 2);
                }
            }
        }
        data.truncate(row * size.height() as usize);

        let mut decoded = Decoded {
            size,
            channels,
            data,
            // PDFium ya convirtió el color y no dice si pudo usar el perfil.
            profile: ProfileOutcome::None,
            // El redondeo de PDFium puede separar un nivel los canales de un
            // gris con perfil.
            gray_tolerance: u8::from(self.has_profile),
            dpi: [None; 2],
            orientation: Orientation::NoTransforms,
        };
        decoded.reduce_to_gray();
        Ok(IngestedPage {
            image: oriented(decoded)?,
            physical: self.physical,
            resolution: ResolutionOrigin::Declared,
            source_fingerprint,
            profile: ProfileOutcome::None,
            pdf: Some(self.info),
        })
    }
}

/// Anotaciones y campos que un lector mostraría sobre la página.
fn has_annotations(page: &PdfPage<'_>) -> bool {
    let annotations = page.annotations();
    annotations
        .as_range()
        .filter_map(|index| annotations.get(index).ok())
        .any(|annotation| {
            !matches!(
                annotation.annotation_type(),
                PdfPageAnnotationType::Link | PdfPageAnnotationType::Popup
            ) && !annotation.is_hidden()
                && !annotation.is_printable_but_not_viewable()
        })
}

/// Visita las imágenes de la página, también las que están en formularios.
fn visit_images(
    page: &PdfPage<'_>,
    visit: &mut dyn FnMut(&PdfPageImageObject<'_>) -> Result<(), PageFailure>,
) -> Result<(), PageFailure> {
    fn visit_object(
        object: &PdfPageObject<'_>,
        depth: usize,
        visit: &mut dyn FnMut(&PdfPageImageObject<'_>) -> Result<(), PageFailure>,
    ) -> Result<(), PageFailure> {
        if let Some(image) = object.as_image_object() {
            return visit(image);
        }
        let Some(form) = object.as_x_object_form_object() else {
            return Ok(());
        };
        if depth == MAX_FORM_DEPTH {
            return Err(damaged());
        }
        form.iter()
            .try_for_each(|child| visit_object(&child, depth + 1, visit))
    }

    page.objects()
        .iter()
        .try_for_each(|object| visit_object(&object, 0, visit))
}

/// El único objeto visible de la página, aunque esté dentro de formularios.
struct SingleObject<'a> {
    object: PdfPageObject<'a>,
    /// En el espacio de la página.
    matrix: [f64; 6],
    /// El objeto, o un formulario que lo contiene, es transparente.
    has_transparency: bool,
}

/// No cuenta el texto invisible que añade un OCR.
fn only_visible_object<'a>(page: &'a PdfPage<'a>) -> Option<SingleObject<'a>> {
    fn only<'a>(objects: impl Iterator<Item = PdfPageObject<'a>>) -> Option<PdfPageObject<'a>> {
        let mut visible =
            objects.filter(|object| object.as_text_object().is_none_or(|text| text.is_visible()));
        let object = visible.next()?;
        visible.next().is_none().then_some(object)
    }
    let matrix = |object: &PdfPageObject<'_>| {
        let matrix = object.matrix().ok()?;
        Some(
            [
                matrix.a(),
                matrix.b(),
                matrix.c(),
                matrix.d(),
                matrix.e(),
                matrix.f(),
            ]
            .map(f64::from),
        )
    };

    let object = only(page.objects().iter())?;
    let mut single = SingleObject {
        matrix: matrix(&object)?,
        has_transparency: object.has_transparency(),
        object,
    };
    while let PdfPageObject::XObjectForm(form) = &single.object {
        let child = only(form.as_range().map_while(|index| form.get(index).ok()))?;
        single = SingleObject {
            // La del hijo ya incluye la entrada `Matrix` del formulario.
            matrix: multiply(matrix(&child)?, single.matrix),
            has_transparency: single.has_transparency || child.has_transparency(),
            object: child,
        };
    }
    Some(single)
}

/// La página a la resolución de su única imagen, o `None` si hay que
/// renderizarla a la pedida.
fn extract(
    page: &PdfPage<'_>,
    image: &PdfPageImageObject<'_>,
    placement: &Placement,
    size: PixelSize,
) -> Result<Option<Bitmap>, PageFailure> {
    let source = image.get_raw_bitmap().map_err(|_| damaged())?;
    if !embedded::has_size(&source, size) {
        return Ok(None);
    }
    let (channels, samples) = match source.format() {
        Ok(PdfBitmapFormat::Gray) => (Channels::Gray, 1),
        Ok(PdfBitmapFormat::BGR) => (Channels::Rgb, 3),
        Ok(PdfBitmapFormat::BGRx) => (Channels::Rgb, 4),
        // Con transparencia.
        Ok(PdfBitmapFormat::BGRA) | Err(_) => return Ok(None),
    };
    let pixels = source.as_raw_bytes();
    drop(source);

    let bitmap = render(
        page,
        placement.visible,
        channels,
        placement.scale,
        placement.offset,
    )?;
    let stride = pixels.len() / size.height() as usize;
    let matches = placement.matches(&bitmap, &pixels, stride, samples);
    Ok(matches.then_some(bitmap))
}

/// Canales con los que se renderiza una página que solo tiene esa imagen.
fn channels_of(image: &PdfPageImageObject<'_>) -> Channels {
    if embedded::is_gray(image) {
        Channels::Gray
    } else {
        Channels::Rgb
    }
}

/// Renderiza una imagen única que no se puede extraer: a su resolución si la
/// página cabe, y si no, a la mayor que quepa.
fn render_image(
    page: &PdfPage<'_>,
    image: &PdfPageImageObject<'_>,
    placement: &Placement,
    sides: [f32; 2],
    limits: &Limits,
) -> Result<(Bitmap, Option<NonZeroU32>), PageFailure> {
    let channels = channels_of(image);
    if limits
        .check_image(placement.visible, channels.count())
        .is_ok()
    {
        let bitmap = render(
            page,
            placement.visible,
            channels,
            placement.scale,
            placement.offset,
        )?;
        return Ok((bitmap, None));
    }
    // Si no cabe a su resolución, tampoco a una mayor que se haya pedido. Hacia
    // arriba, para que cualquier reducción se avise.
    let native = NonZeroU32::new(placement.dpi.ceil() as u32).ok_or_else(damaged)?;
    render_page(page, sides, native, channels, limits)
}

/// Renderiza la página a la resolución pedida o, si no cabe, a la mayor que
/// quepa, que devuelve.
fn render_page(
    page: &PdfPage<'_>,
    sides: [f32; 2],
    dpi: NonZeroU32,
    channels: Channels,
    limits: &Limits,
) -> Result<(Bitmap, Option<NonZeroU32>), PageFailure> {
    let fitted = fitted_dpi(sides, dpi, channels, limits).ok_or(PageFailure::TooLarge)?;
    let size = size_at(sides, fitted).ok_or_else(damaged)?;
    let scale = [
        f64::from(size.width()) / f64::from(sides[0]),
        f64::from(size.height()) / f64::from(sides[1]),
    ];
    let bitmap = render(page, size, channels, scale, [0.0; 2])?;
    Ok((bitmap, (fitted != dpi).then_some(fitted)))
}

/// Situación de la imagen en el área visible, con `y` hacia abajo.
struct Placement {
    /// Píxeles por punto, con el margen [`INSET`].
    scale: [f64; 2],
    /// Desplazamiento en píxeles de la página renderizada.
    offset: [f64; 2],
    /// Parte visible de la imagen, ya orientada.
    visible: PixelSize,
    /// Columna y fila de la imagen que corresponden al primer píxel visible.
    first: [i64; 2],
    /// Cuánto avanzan esa columna y esa fila con cada píxel en horizontal y en
    /// vertical.
    steps: [[i64; 2]; 2],
    /// Resolución de la imagen, la mayor de los dos ejes.
    dpi: f64,
}

impl Placement {
    /// `None` si la imagen está inclinada o no llega a cubrir el área visible,
    /// redondeada al píxel más cercano.
    fn new(page: &PdfPage<'_>, matrix: [f64; 6], size: PixelSize) -> Option<Self> {
        // La imagen ocupa el cuadrado unidad, con la primera fila arriba.
        let [a, b, c, d, e, f] = multiply(matrix, to_visible(page)?);
        let swaps = a.abs() < b.abs();
        let (width, height) = (i64::from(size.width()), i64::from(size.height()));
        let sides = if swaps {
            [height, width]
        } else {
            [width, height]
        };
        let extent = [a.abs() + c.abs(), b.abs() + d.abs()];
        let start = [e + a.min(0.0) + c.min(0.0), f + b.min(0.0) + d.min(0.0)];
        let page_size = [page.width().value, page.height().value].map(f64::from);

        let skew = if swaps { [a, d] } else { [c, b] };
        let mut scale = [0.0; 2];
        let mut offset = [0.0; 2];
        let mut cropped = [0; 2];
        let mut visible = [0; 2];
        let mut dpi = 0.0_f64;
        for axis in 0..2 {
            let side = sides[axis] as f64;
            let density = side / extent[axis];
            let from = (-start[axis] * density).round();
            let to = ((page_size[axis] - start[axis]) * density).round();
            // También descarta los valores no finitos.
            if !(from >= 0.0 && from < to && to <= side && skew[axis].abs() * density < 0.5) {
                return None;
            }
            scale[axis] = (side - 2.0 * INSET) / extent[axis];
            offset[axis] = INSET - start[axis] * scale[axis] - from;
            cropped[axis] = from as i64;
            visible[axis] = (to - from) as u32;
            dpi = dpi.max(density * POINTS_PER_INCH);
        }

        // Columna y fila de la imagen en función de las de la imagen orientada.
        let axis =
            |is_forward: bool, length: i64| if is_forward { (0, 1) } else { (length - 1, -1) };
        let (column, row) = if swaps {
            (axis(b > 0.0, width), axis(c < 0.0, height))
        } else {
            (axis(a > 0.0, width), axis(d < 0.0, height))
        };
        let steps = if swaps {
            [[0, row.1], [column.1, 0]]
        } else {
            [[column.1, 0], [0, row.1]]
        };
        let first = [0, 1]
            .map(|i| [column.0, row.0][i] + cropped[0] * steps[0][i] + cropped[1] * steps[1][i]);
        Some(Self {
            scale,
            offset,
            visible: PixelSize::new(visible[0], visible[1]).ok()?,
            first,
            steps,
            dpi,
        })
    }

    /// Compara cada píxel del render con el de la imagen que le corresponde.
    fn matches(&self, bitmap: &Bitmap, pixels: &[u8], stride: usize, samples: usize) -> bool {
        let channels = bitmap.channels.count();
        let columns = bitmap.size.width() as usize;
        let row_bytes = (columns * channels).next_multiple_of(4);
        let at = |[column, row]: [i64; 2]| row * stride as i64 + column * samples as i64;
        let (across, down) = (at(self.steps[0]), at(self.steps[1]));
        let mut row_start = at(self.first);
        bitmap.data.chunks_exact(row_bytes).all(|row| {
            let mut position = row_start;
            row_start += down;
            let row = &row[..columns * channels];
            // Sin giro ni volteo, la fila entera es la misma.
            if across == channels as i64 {
                return usize::try_from(position)
                    .ok()
                    .and_then(|position| pixels.get(position..position + row.len()))
                    == Some(row);
            }
            row.chunks_exact(channels).all(|pixel| {
                let source = usize::try_from(position)
                    .ok()
                    .and_then(|position| pixels.get(position..position + channels));
                position += across;
                source == Some(pixel)
            })
        })
    }
}

/// Del espacio de la página al área visible ya girada, con `y` hacia abajo.
fn to_visible(page: &PdfPage<'_>) -> Option<[f64; 6]> {
    let area = page.boundaries().bounding().ok()?.bounds;
    let [left, bottom, right, top] =
        [area.left(), area.bottom(), area.right(), area.top()].map(|side| f64::from(side.value));
    Some(match page.rotation().ok()? {
        PdfPageRenderRotation::None => [1.0, 0.0, 0.0, -1.0, -left, top],
        PdfPageRenderRotation::Degrees90 => [0.0, 1.0, 1.0, 0.0, -bottom, -left],
        PdfPageRenderRotation::Degrees180 => [-1.0, 0.0, 0.0, 1.0, right, -bottom],
        PdfPageRenderRotation::Degrees270 => [0.0, -1.0, -1.0, 0.0, top, right],
    })
}

/// Resolución de una imagen en cualquier posición, la mayor de sus dos ejes.
/// `None` si ocupa menos de la mitad del área visible: un logotipo suelto no
/// decide la resolución de la página.
fn main_image_dpi(page: &PdfPage<'_>, matrix: [f64; 6], size: PixelSize) -> Option<NonZeroU32> {
    let [a, b, c, d, e, f] = multiply(matrix, to_visible(page)?);
    let sides = [page.width().value, page.height().value].map(f64::from);
    let corners = [
        [e, f],
        [e + a, f + b],
        [e + a + c, f + b + d],
        [e + c, f + d],
    ];
    let density = (f64::from(size.width()) / a.hypot(b)).max(f64::from(size.height()) / c.hypot(d));
    let dpi = density * POINTS_PER_INCH;
    // También descarta los valores no finitos, con los que el área no lo es.
    let is_main = visible_area(corners, sides) >= sides[0] * sides[1] / 2.0;
    is_main.then(|| NonZeroU32::new(dpi.round() as u32))?
}

/// Área de un cuadrilátero convexo dentro del rectángulo que va de 0 a `sides`.
pub(super) fn visible_area(corners: [[f64; 2]; 4], sides: [f64; 2]) -> f64 {
    let mut polygon = corners.to_vec();
    for (axis, side) in sides.into_iter().enumerate() {
        for (limit, sign) in [(0.0, 1.0), (side, -1.0)] {
            // Positivo dentro del rectángulo.
            let distance = |point: [f64; 2]| (point[axis] - limit) * sign;
            let mut clipped = Vec::with_capacity(polygon.len() + 1);
            for (index, &from) in polygon.iter().enumerate() {
                let to = polygon[(index + 1) % polygon.len()];
                let (start, end) = (distance(from), distance(to));
                if start >= 0.0 {
                    clipped.push(from);
                }
                if (start >= 0.0) != (end >= 0.0) {
                    let part = start / (start - end);
                    clipped.push([0, 1].map(|i| from[i] + (to[i] - from[i]) * part));
                }
            }
            polygon = clipped;
        }
    }
    let doubled: f64 = (0..polygon.len())
        .map(|index| {
            let ([x, y], [next_x, next_y]) = (polygon[index], polygon[(index + 1) % polygon.len()]);
            x * next_y - next_x * y
        })
        .sum();
    doubled.abs() / 2.0
}

/// Aplica primero `first` y después `second`, con las matrices de PDF.
fn multiply(first: [f64; 6], second: [f64; 6]) -> [f64; 6] {
    let [a, b, c, d, e, f] = second;
    let apply = |x: f64, y: f64| [x * a + y * c, x * b + y * d];
    let [xx, xy] = apply(first[0], first[1]);
    let [yx, yy] = apply(first[2], first[3]);
    let [x, y] = apply(first[4], first[5]);
    [xx, xy, yx, yy, x + e, y + f]
}

/// Renderiza el área visible sobre blanco, sin anotaciones ni formularios.
fn render(
    page: &PdfPage<'_>,
    size: PixelSize,
    channels: Channels,
    scale: [f64; 2],
    offset: [f64; 2],
) -> Result<Bitmap, PageFailure> {
    let (width, height) = (size.width() as i32, size.height() as i32);
    let format = match channels {
        Channels::Gray => PdfBitmapFormat::Gray,
        Channels::Rgb => PdfBitmapFormat::BGR,
    };
    let row_bytes = (size.width() as usize * channels.count()).next_multiple_of(4);
    let mut data = vec![0; row_bytes * size.height() as usize];
    let config = PdfRenderConfig::new()
        .set_fixed_size(width, height)
        .render_annotations(false)
        .render_form_data(false)
        .use_lcd_text_rendering(false)
        .set_reverse_byte_order(false)
        .transform(
            scale[0] as f32,
            0.0,
            0.0,
            scale[1] as f32,
            offset[0] as f32,
            offset[1] as f32,
        )
        .map_err(|_| damaged())?;
    // El búfer es nuestro para no copiar el de PDFium.
    let mut bitmap =
        PdfBitmap::from_bytes(width, height, format, &mut data).map_err(|_| damaged())?;
    page.render_into_bitmap_with_config(&mut bitmap, &config)
        .map_err(|_| damaged())?;
    drop(bitmap);
    Ok(Bitmap {
        size,
        channels,
        data,
    })
}

/// Tamaño en píxeles de la página a una resolución.
fn size_at(sides: [f32; 2], dpi: NonZeroU32) -> Option<PixelSize> {
    let [width, height] = sides.map(|side| {
        let pixels = f64::from(side) * f64::from(dpi.get()) / POINTS_PER_INCH;
        // Un valor fuera del intervalo se queda en el máximo, que no cabe.
        pixels.round().max(1.0) as u32
    });
    PixelSize::new(width, height).ok()
}

/// La mayor resolución entera que cabe en el límite de imagen, hasta la pedida
/// y sin bajar de [`MIN_RENDER_DPI`].
fn fitted_dpi(
    sides: [f32; 2],
    requested: NonZeroU32,
    channels: Channels,
    limits: &Limits,
) -> Option<NonZeroU32> {
    let fits = |dpi: NonZeroU32| {
        size_at(sides, dpi).is_some_and(|size| limits.check_image(size, channels.count()).is_ok())
    };
    if fits(requested) {
        return Some(requested);
    }
    let mut fitting = requested.min(MIN_RENDER_DPI);
    if !fits(fitting) {
        return None;
    }
    let mut excessive = requested;
    while excessive.get() - fitting.get() > 1 {
        let middle = NonZeroU32::new(fitting.get().midpoint(excessive.get()))?;
        if fits(middle) {
            fitting = middle;
        } else {
            excessive = middle;
        }
    }
    Some(fitting)
}
