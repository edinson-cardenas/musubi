//! Ingesta de carpetas de imágenes (§5 `ingest`, §6.3).
//!
//! [`FolderIngestor`] implementa el contrato [`Ingestor`] del dominio:
//! `enumerate` ordena las páginas de la carpeta sin abrirlas y `load` lee una
//! sola, la decodifica y la normaliza a 8 bits en gris o sRGB, con la
//! orientación aplicada y la transparencia compuesta sobre blanco. Una página
//! sin ningún píxel de color queda en gris, sea cual sea su formato.
//! [`encode_png`] produce el recurso que se publica.
//!
//! Los archivos no son de confianza. Cada página tiene límites de tamaño que
//! se comprueban antes de reservar memoria, y las estructuras de cada
//! contenedor se validan aquí antes de pasar sus datos al decodificador,
//! porque los de JPEG y WEBP toleran archivos incompletos o reservan según
//! dimensiones que no han contrastado.

#![forbid(unsafe_code)]

mod color;
mod encode;
mod exif;
mod folder;
mod jpeg;
mod jpeg_scan;
mod page;
mod png_page;
#[cfg(test)]
mod testing;
mod vp8l;
mod webp;

use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::{
    IngestError, IngestRequest, IngestSource, IngestedPage, Ingestor, SourceLocator, SourcePage,
};

pub use encode::encode_png;
pub use page::MAX_FILE_BYTES;

/// Adaptador de carpetas de `PNG`, `JPG`, `JPEG` y `WEBP`.
///
/// No guarda estado: se puede compartir entre los hilos que cargan páginas.
/// Un origen o una página PDF se rechazan como [`AdapterFailure::Unavailable`]
/// hasta que exista su adaptador.
#[derive(Debug, Default, Clone, Copy)]
pub struct FolderIngestor;

const PDF_UNAVAILABLE: IngestError = IngestError::UnreadableSource(AdapterFailure::Unavailable);

impl Ingestor for FolderIngestor {
    fn enumerate(&self, request: &IngestRequest) -> Result<Vec<SourcePage>, IngestError> {
        match &request.source {
            IngestSource::ImageFolder(folder) => folder::enumerate(folder),
            IngestSource::Pdf(_) => Err(PDF_UNAVAILABLE),
        }
    }

    fn load(
        &self,
        request: &IngestRequest,
        page: &SourcePage,
    ) -> Result<IngestedPage, IngestError> {
        let SourceLocator::File(path) = &page.locator else {
            return Err(PDF_UNAVAILABLE);
        };
        page::load(path, request.options.dpi, &page::LIMITS).map_err(|failure| IngestError::Page {
            index: page.index,
            failure,
        })
    }
}

#[cfg(test)]
mod tests;
