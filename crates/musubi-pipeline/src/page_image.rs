//! Imagen original de una página, para mostrarla (§6.3).

use std::io::Cursor;
use std::path::{Component, PathBuf, Prefix};

use musubi_domain::{Fingerprint, PageId, PixelSize};
use musubi_store::{AssetKey, AssetStore, Project, StoreError};
use png::{BitDepth, ColorType, Decoder};

use crate::error::{PageImageFailure, PipelineError};

/// Lo que puede ocupar una página decodificada.
const MAX_IMAGE_BYTES: u64 = 128 * 1024 * 1024;
/// Lo que puede ocupar su PNG. Si no comprime, ocupa más que la imagen: en el
/// peor caso, una columna en gris, un byte de filtro por cada píxel.
pub(crate) const MAX_PNG_BYTES: u64 = 2 * MAX_IMAGE_BYTES + 1024 * 1024;

/// Ruta relativa dentro del proyecto de la imagen original de una página
/// (`pages/<PageId>/assets/<sha256>`).
pub(crate) fn page_image_relative_path(page: PageId, source: Fingerprint) -> String {
    AssetStore::relative_path(AssetKey {
        page_id: page,
        fingerprint: source,
    })
}

/// Ruta completa en disco de la imagen original de una página, comprobando que
/// es un archivo regular en su ubicación exacta sin enlaces (§4.5).
///
/// Bloquea mientras comprueba los directorios del proyecto. Desde código
/// asíncrono debe llamarse en `spawn_blocking`.
pub fn locate_page_image(project: &Project, page: PageId) -> Result<PathBuf, PipelineError> {
    let page = project.page(page)?.0.page;
    let path = project.assets().locate(AssetKey::from(*page.source()))?;
    Ok(without_verbatim(path))
}

/// `C:\…` en lugar de `\\?\C:\…`, que muchos programas no aceptan. Si la forma
/// corta no lleva al mismo archivo, deja la original.
fn without_verbatim(path: PathBuf) -> PathBuf {
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return path;
    };
    let Prefix::VerbatimDisk(letter) = prefix.kind() else {
        return path;
    };
    let mut plain = PathBuf::from(format!("{}:", char::from(letter)));
    plain.extend(components);
    match plain.canonicalize() {
        Ok(real) if real == path => plain,
        _ => path,
    }
}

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

pub(crate) fn check_header(png: &[u8], expected: PixelSize) -> Result<(), PageImageFailure> {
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
