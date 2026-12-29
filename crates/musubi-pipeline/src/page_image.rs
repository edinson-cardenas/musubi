//! Imagen original de una página, para mostrarla (§6.3).

use std::io::Cursor;

use musubi_domain::{PageId, PixelSize};
use musubi_store::{Project, StoreError};
use png::{BitDepth, ColorType, Decoder};

use crate::error::{PageImageFailure, PipelineError};

/// Lo que puede ocupar una página decodificada.
const MAX_IMAGE_BYTES: u64 = 128 * 1024 * 1024;
/// Lo que puede ocupar su PNG. Si no comprime, ocupa más que la imagen: en el
/// peor caso, una columna en gris, un byte de filtro por cada píxel.
const MAX_PNG_BYTES: u64 = 2 * MAX_IMAGE_BYTES + 1024 * 1024;

/// PNG original de una página, tal como está guardado.
///
/// El proyecto puede venir de otra persona. Antes de devolverlo comprueba, por
/// su cabecera, que tiene las dimensiones de la página y que decodificado cabe
/// en el límite de una página. No decodifica los píxeles: pueden estar dañados.
///
/// Una imagen que no se puede mostrar es [`PipelineError::PageImage`]. Los
/// fallos del almacén, como un proyecto ocupado o un recurso que falta, son
/// [`PipelineError::Store`].
///
/// Bloquea mientras lee. Desde código asíncrono debe llamarse en
/// `spawn_blocking`.
pub fn read_page_image(project: &Project, page: PageId) -> Result<Vec<u8>, PipelineError> {
    let page = project.page(page)?.0.page;
    let png = project
        .read_asset_within(page.source(), MAX_PNG_BYTES)
        .map_err(|error| match error {
            StoreError::AssetTooLarge { .. } => PageImageFailure::TooLarge.into(),
            other => PipelineError::from(other),
        })?;
    check_header(&png, page.dimensions().work())?;
    Ok(png)
}

fn check_header(png: &[u8], expected: PixelSize) -> Result<(), PageImageFailure> {
    let mut decoder = Decoder::new(Cursor::new(png));
    // Solo lee el primer bloque: los demás pueden venir comprimidos.
    let header = decoder
        .read_header_info()
        .map_err(|_| PageImageFailure::NotPng)?;
    if (header.width, header.height) != (expected.width(), expected.height()) {
        return Err(PageImageFailure::WrongSize);
    }
    let channels = match header.color_type {
        ColorType::Grayscale => 1,
        ColorType::GrayscaleAlpha => 2,
        // Una imagen con paleta se convierte en color al decodificarla.
        ColorType::Rgb | ColorType::Indexed => 3,
        ColorType::Rgba => 4,
    };
    let sample_bytes = if header.bit_depth == BitDepth::Sixteen {
        2
    } else {
        1
    };
    let pixels = u64::from(header.width) * u64::from(header.height);
    if pixels.saturating_mul(channels * sample_bytes) > MAX_IMAGE_BYTES {
        return Err(PageImageFailure::TooLarge);
    }
    Ok(())
}
