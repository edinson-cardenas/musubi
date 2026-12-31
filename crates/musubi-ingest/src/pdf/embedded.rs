//! Comprobación de las imágenes incrustadas, antes de que PDFium las
//! decodifique.

use musubi_domain::PixelSize;
use musubi_domain::stages::ingest::{PageFailure, UnsupportedVariant};
use pdfium_render::prelude::{PdfBitmap, PdfColorSpace, PdfPageImageObject};

use crate::jpeg;
use crate::page::{Limits, damaged};
use crate::pdf::{filters, samples};

/// Lo que puede ocupar decodificada una imagen incrustada, en veces el límite
/// de la imagen de trabajo. PDFium la decodifica entera aunque después la
/// reduzca.
const EMBEDDED_IMAGES: usize = 2;

/// Rechaza una imagen demasiado grande, cortada o que PDFium mostraría mal sin
/// avisar. Devuelve su tamaño.
///
/// El de un JPEG o un JPEG 2000 es el de su cabecera, que puede no ser el que
/// declara el PDF. PDFium los abre con cualquier consulta, así que se
/// comprueban antes. El archivo incrustado solo se puede medir después de
/// copiarlo: hasta entonces lo acota el tamaño del PDF.
pub(super) fn check(
    image: &PdfPageImageObject<'_>,
    limits: &Limits,
) -> Result<PixelSize, PageFailure> {
    let limits = Limits {
        image: limits.image.saturating_mul(EMBEDDED_IMAGES),
        side: limits.side.saturating_mul(EMBEDDED_IMAGES as u32),
        coefficients: limits.coefficients.saturating_mul(EMBEDDED_IMAGES),
        ..*limits
    };
    let filters = image.filters();
    let filters: Vec<_> = filters.iter().collect();
    let filters: Vec<_> = filters.iter().map(|filter| filter.name()).collect();
    // PDFium no admite otro filtro detrás de los de imagen.
    if let Some((&last, previous)) = filters.split_last()
        && matches!(last, "DCTDecode" | "DCT" | "JPXDecode")
    {
        return check_file(image, last == "JPXDecode", previous, &limits);
    }

    let side = |side: Result<i32, _>| side.ok().and_then(|side| u32::try_from(side).ok());
    let size = side(image.width())
        .zip(side(image.height()))
        .and_then(|(width, height)| PixelSize::new(width, height).ok())
        .ok_or_else(damaged)?;
    let bits = image.bits_per_pixel().map_err(|_| damaged())?;
    limits.check_image(size, usize::from(bits).div_ceil(8).max(1))?;
    samples::check_complete(image, &filters, size, &limits)?;
    Ok(size)
}

/// Comprueba un JPEG o un JPEG 2000 entero.
fn check_file(
    image: &PdfPageImageObject<'_>,
    is_jpeg2000: bool,
    filters: &[&str],
    limits: &Limits,
) -> Result<PixelSize, PageFailure> {
    let unsupported = PageFailure::Unsupported(UnsupportedVariant::Format);
    let mut file = image.get_raw_image_data().map_err(|_| damaged())?;
    if file.len() > limits.file {
        return Err(PageFailure::TooLarge);
    }
    // Flate puede llevar además un predictor, que la API no dice: lo que se
    // comprueba aquí podría no ser lo que lee PDFium.
    let mut has_flate = false;
    for &filter in filters {
        match filter {
            "FlateDecode" | "Fl" if !is_jpeg2000 => has_flate = true,
            "ASCIIHexDecode" | "AHx" | "ASCII85Decode" | "A85" => {}
            _ => return Err(unsupported),
        }
        file = filters::expand(filter, &file, limits.file + 1).ok_or(unsupported)?;
        if file.len() > limits.file {
            return Err(PageFailure::TooLarge);
        }
    }
    if is_jpeg2000 {
        let (size, components) = jpeg2000_size(&file).ok_or_else(damaged)?;
        limits.check_image(size, components)?;
        return Ok(size);
    }
    let size = jpeg::check_embedded(file, limits)?;
    // Evita importar otra imagen de distinto tamaño, oculta por un predictor. No
    // acota la memoria, porque PDFium ya la ha decodificado, ni comprueba el
    // contenido de una oculta del mismo tamaño. `width` y `height` no sirven:
    // son los que declara el PDF, no los del archivo.
    if has_flate {
        let decoded = image.get_raw_bitmap().map_err(|_| damaged())?;
        if !has_size(&decoded, size) {
            return Err(damaged());
        }
    }
    Ok(size)
}

/// PDFium ha decodificado una imagen de ese tamaño. Es 0×0 si no pudo.
pub(super) fn has_size(bitmap: &PdfBitmap<'_>, size: PixelSize) -> bool {
    [bitmap.width(), bitmap.height()].map(i64::from) == [size.width(), size.height()].map(i64::from)
}

/// PDFium omite sin avisar una imagen que no puede decodificar, y la página
/// saldría incompleta o en blanco.
pub(super) fn check_decodes(image: &PdfPageImageObject<'_>) -> Result<(), PageFailure> {
    match image.bits_per_pixel() {
        Ok(bits) if bits > 0 => Ok(()),
        _ => Err(damaged()),
    }
}

/// La imagen no puede tener color. En la duda, `false`.
pub(super) fn is_gray(image: &PdfPageImageObject<'_>) -> bool {
    match image.color_space() {
        Ok(PdfColorSpace::DeviceGray | PdfColorSpace::CalibratedCIEGray) => true,
        // Con varias componentes, PDFium entrega 24 bits.
        Ok(PdfColorSpace::CalibratedICCProfile) => {
            image.bits_per_pixel().is_ok_and(|bits| bits <= 8)
        }
        _ => false,
    }
}

/// Su color no es el del dispositivo: PDFium lo convierte, y el redondeo puede
/// separar un nivel los canales de un gris.
pub(super) fn has_profile(image: &PdfPageImageObject<'_>) -> bool {
    matches!(
        image.color_space(),
        Ok(PdfColorSpace::CalibratedCIERGB
            | PdfColorSpace::CalibratedCIELab
            | PdfColorSpace::CalibratedICCProfile)
    )
}

/// Tamaño y componentes de un JPEG 2000, según el segmento `SIZ` de los datos
/// que lee PDFium. `None` si no se encuentran donde deben.
fn jpeg2000_size(file: &[u8]) -> Option<(PixelSize, usize)> {
    const SIGNATURE: &[u8] = b"\0\0\0\x0CjP  \r\n\x87\n";
    // `SOC` y `SIZ`. Detrás, longitud y capacidades de dos bytes cada una.
    const START: &[u8] = b"\xFF\x4F\xFF\x51";
    let stream = if file.starts_with(SIGNATURE) {
        contiguous_stream(file)?
    } else {
        file
    };
    let fields = stream.strip_prefix(START)?.get(4..)?;
    let field = |index: usize| Some(u32::from_be_bytes(*fields.get(index * 4..)?.first_chunk()?));
    let width = field(0)?.checked_sub(field(2)?)?;
    let height = field(1)?.checked_sub(field(3)?)?;
    // Detrás del tamaño, su origen y los de las teselas: ocho campos.
    let components = u16::from_be_bytes(*fields.get(8 * 4..)?.first_chunk()?);
    Some((PixelSize::new(width, height).ok()?, components.into()))
}

/// Contenido de la primera caja `jp2c`. Otra anterior podría traer una cabecera
/// falsa.
fn contiguous_stream(mut boxes: &[u8]) -> Option<&[u8]> {
    loop {
        let length = u32::from_be_bytes(*boxes.first_chunk()?);
        let kind = boxes.get(4..8)?;
        let (header, length) = match length {
            // Hasta el final del archivo.
            0 => (8, boxes.len()),
            1 => {
                let length = u64::from_be_bytes(*boxes.get(8..)?.first_chunk()?);
                (16, usize::try_from(length).ok()?)
            }
            length => (8, length as usize),
        };
        if kind == b"jp2c" {
            // Aunque declare más de lo que hay: PDFium lee lo que quede.
            return boxes.get(header..);
        }
        boxes = boxes.get(length.max(header)..)?;
    }
}
