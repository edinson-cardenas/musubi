//! Comparación de las páginas confirmadas con la entrada (§6.3).
//!
//! Se hace entera antes de escribir nada. Una página suelta es la misma si su
//! archivo no cambió. En un PDF basta con que el documento sea el que se
//! importó; si es otra copia, se vuelve a leer la página y se compara con la
//! guardada.

use std::fs::{self, File};
use std::io::{self, Cursor, ErrorKind, Read};
use std::path::Path;

use musubi_domain::stages::ingest::{IngestedPage, OpenedSource, PageFailure, SourceLocator};
use musubi_domain::{Fingerprint, OwnedImage, PageId, PhysicalSize, PixelFormat};
use musubi_ingest::MAX_FILE_BYTES;
use musubi_store::{ImportState, Project, sha256_reader};
use png::{BitDepth, ColorType, Decoder, Limits};

use super::pages::{Entry, load};
use super::{InputPage, check_cancelled};
use crate::cancel::CancellationToken;
use crate::error::{IngestFailure, PipelineError, ProjectMismatch};

/// Lo que puede variar cada lado de una página entre dos copias de un PDF:
/// algunos programas redondean las medidas al guardar. Es menos que un píxel a
/// 300 DPI.
const SIDE_TOLERANCE_MM: f64 = 0.05;
const MM_PER_POINT: f64 = 25.4 / 72.0;

/// Comprueba que las páginas confirmadas siguen siendo las que se importaron.
///
/// Las plazas se miran una a una porque pueden venir de copias distintas del
/// mismo PDF: las que se completaron después guardan la huella de la suya. Solo
/// hay una página en memoria a la vez.
pub(super) fn check(
    project: &Project,
    origin: &dyn OpenedSource,
    entries: &[Entry],
    input: &Path,
    cancel: &CancellationToken,
) -> Result<(), PipelineError> {
    let document = origin.document_fingerprint();
    for (slot, source) in entries {
        let ImportState::Confirmed { original, .. } = slot.state else {
            continue;
        };
        check_cancelled(cancel)?;
        let same = match (document, &source.locator) {
            (Some(document), _) if document == original => Ok(true),
            (None, SourceLocator::File(path)) => fingerprint(path, MAX_FILE_BYTES, cancel)
                .map(|found| found == Some(original))
                .map_err(|error| PageFailure::Unreadable(error.into())),
            _ => match load(origin, source)? {
                Ok(found) => Ok(is_stored(project, slot.page_id, &found)?),
                Err(failure) => Err(failure),
            },
        };
        // Cancelar corta la lectura: su error no dice nada del archivo.
        check_cancelled(cancel)?;
        let page = || InputPage::new(slot, source, input);
        match same {
            Ok(true) => {}
            Ok(false) => return Err(ProjectMismatch::Page { page: page() }.into()),
            // No se sabe si es la misma: no se la llama distinta.
            Err(failure) => {
                return Err(IngestFailure::Page {
                    page: page(),
                    failure,
                }
                .into());
            }
        }
    }
    Ok(())
}

/// La página leída es la que se guardó: los mismos píxeles, color y dimensiones,
/// y el mismo tamaño físico salvo redondeos. Los avisos no cuentan.
fn is_stored(
    project: &Project,
    page_id: PageId,
    found: &IngestedPage,
) -> Result<bool, PipelineError> {
    let stored = project.page(page_id)?.0.page;
    let image = found.image.as_image();
    let dimensions = stored.dimensions();
    if dimensions.work() != image.size() || !is_same_size(dimensions.physical(), found.physical) {
        return Ok(false);
    }
    let encoded = project.read_asset(stored.source())?;
    Ok(has_pixels(&encoded, image))
}

fn is_same_size(stored: PhysicalSize, found: PhysicalSize) -> bool {
    let is_close = |stored: f32, found: f32| {
        (f64::from(stored) - f64::from(found)).abs() * MM_PER_POINT <= SIDE_TOLERANCE_MM
    };
    is_close(stored.width_pt(), found.width_pt()) && is_close(stored.height_pt(), found.height_pt())
}

/// El PNG guardado contiene exactamente esa imagen. Lo decodifica fila a fila,
/// sin una segunda imagen en memoria. No basta con volver a codificarla: otra
/// versión puede comprimir de otra manera.
fn has_pixels(encoded: &[u8], image: &OwnedImage) -> bool {
    let color = match image.format() {
        PixelFormat::Gray8 => ColorType::Grayscale,
        PixelFormat::Rgb8 => ColorType::Rgb,
        PixelFormat::Rgba8 => return false,
    };
    // El almacén ya comprobó la huella del recurso, que escribió Musubi.
    let limits = Limits { bytes: usize::MAX };
    let Ok(mut reader) = Decoder::new_with_limits(Cursor::new(encoded), limits).read_info() else {
        return false;
    };
    let size = image.size();
    let info = reader.info();
    if (info.width, info.height) != (size.width(), size.height())
        || (info.color_type, info.bit_depth) != (color, BitDepth::Eight)
    {
        return false;
    }
    let row_bytes = size.width() as usize * image.format().channels();
    image
        .view()
        .data()
        .chunks_exact(row_bytes)
        .all(|expected| matches!(reader.next_row(), Ok(Some(row)) if row.data() == expected))
}

/// Huella de un archivo, o `None` si ocupa más de `limit` bytes: no puede ser
/// el de una página importada. Cancelar interrumpe la lectura con un error.
fn fingerprint(
    path: &Path,
    limit: u64,
    cancel: &CancellationToken,
) -> io::Result<Option<Fingerprint>> {
    // Antes de abrirlo: abrir otra cosa que un archivo podría no terminar.
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(ErrorKind::InvalidInput.into());
    }
    if metadata.len() > limit {
        return Ok(None);
    }
    // El archivo puede crecer después de consultar su tamaño.
    let reader = File::open(path)?.take(limit + 1);
    let (fingerprint, read) = sha256_reader(Cancellable { reader, cancel })?;
    Ok((read <= limit).then_some(fingerprint))
}

/// Lector que falla en cuanto se cancela.
struct Cancellable<'a, R> {
    reader: R,
    cancel: &'a CancellationToken,
}

impl<R: Read> Read for Cancellable<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(ErrorKind::Other.into());
        }
        self.reader.read(buffer)
    }
}

#[cfg(test)]
mod tests {
    use musubi_domain::PixelSize;
    use musubi_domain::stages::ingest::NormalizedImage;
    use musubi_ingest::encode_png;
    use musubi_store::sha256;

    use super::*;

    #[test]
    fn a_file_that_cannot_be_a_confirmed_page_is_not_read() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("1.png");
        std::fs::write(&path, b"cinco").unwrap();
        let cancel = CancellationToken::new();
        let found = |limit| fingerprint(&path, limit, &cancel).unwrap();
        assert_eq!(found(5), Some(sha256(b"cinco")));
        assert_eq!(found(4), None);
        let error = fingerprint(folder.path(), 5, &cancel).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }

    #[test]
    fn cancelling_stops_in_the_middle_of_a_file() {
        /// Flujo sin fin que se cancela tras el primer bloque.
        struct Endless<'a>(&'a CancellationToken, usize);
        impl Read for Endless<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                self.1 += 1;
                assert_eq!(self.1, 1, "se siguió leyendo");
                self.0.cancel();
                Ok(buffer.len())
            }
        }
        let cancel = CancellationToken::new();
        let reader = Endless(&cancel, 0);
        let cancel = &cancel;
        assert!(sha256_reader(Cancellable { reader, cancel }).is_err());
    }

    #[test]
    fn any_difference_in_the_image_is_found() {
        let size = PixelSize::new(3, 2).unwrap();
        let gray = |data: [u8; 6]| NormalizedImage::gray8(size, data.to_vec()).unwrap();
        let stored = gray([1, 2, 3, 4, 5, 6]);
        let encoded = encode_png(&stored).unwrap();
        assert!(has_pixels(&encoded, stored.as_image()));
        for position in 0..6 {
            let mut other = [1, 2, 3, 4, 5, 6];
            other[position] += 1;
            assert!(!has_pixels(&encoded, gray(other).as_image()), "{position}");
        }

        // Los mismos bytes, repartidos de otra manera.
        let turned = PixelSize::new(2, 3).unwrap();
        let turned = NormalizedImage::gray8(turned, vec![1, 2, 3, 4, 5, 6]).unwrap();
        assert!(!has_pixels(&encoded, turned.as_image()));

        // La misma imagen gris, guardada en color.
        let color = [1, 2, 3, 4, 5, 6].iter().flat_map(|value| [*value; 3]);
        let color = NormalizedImage::rgb8(size, color.collect()).unwrap();
        assert!(!has_pixels(&encoded, color.as_image()));
        let encoded = encode_png(&color).unwrap();
        assert!(has_pixels(&encoded, color.as_image()));
        assert!(!has_pixels(&encoded, stored.as_image()));
    }

    #[test]
    fn the_same_image_compressed_in_another_way_is_the_same() {
        let size = PixelSize::new(64, 64).unwrap();
        let data: Vec<u8> = (0..64 * 64).map(|value| (value / 7) as u8).collect();
        let image = NormalizedImage::gray8(size, data.clone()).unwrap();
        let mut other = Vec::new();
        let mut encoder = png::Encoder::new(&mut other, 64, 64);
        encoder.set_color(ColorType::Grayscale);
        encoder.set_depth(BitDepth::Eight);
        encoder.set_compression(png::Compression::NoCompression);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&data).unwrap();
        writer.finish().unwrap();
        assert_ne!(other, encode_png(&image).unwrap());
        assert!(has_pixels(&other, image.as_image()));
        other.truncate(other.len() / 2);
        assert!(!has_pixels(&other, image.as_image()));
    }
}
