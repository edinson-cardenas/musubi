//! Ingesta de carpetas de imágenes y documentos PDF (§5 `ingest`, §6.3).
//!
//! [`LocalIngestor`] implementa el contrato [`Ingestor`] del dominio: `open`
//! enumera las páginas del origen sin decodificarlas y `load` lee una sola y la
//! normaliza a 8 bits en gris o sRGB, con la orientación aplicada y la
//! transparencia compuesta sobre blanco. Una página sin ningún píxel de color
//! queda en gris, sea cual sea su formato.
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
mod pdf;
mod png_page;
#[cfg(test)]
mod testing;
mod vp8l;
mod webp;

use std::fmt;
use std::num::NonZeroU32;
use std::path::PathBuf;

use musubi_domain::Fingerprint;
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::{
    IngestError, IngestRequest, IngestSource, IngestedPage, Ingestor, OpenedSource, SourceLocator,
    SourcePage,
};

pub use encode::encode_png;
pub use page::MAX_FILE_BYTES;
pub use pdf::{MAX_PDF_BYTES, PDFIUM_SHA256};

/// Adaptador de carpetas de `PNG`, `JPG`, `JPEG` y `WEBP`, y de documentos PDF.
#[derive(Default, Clone)]
pub struct LocalIngestor {
    pdfium: Option<PathBuf>,
}

impl LocalIngestor {
    /// Adaptador que lee PDF con la biblioteca de esa ruta, que debe ser
    /// absoluta. Se carga al abrir el primer documento, y solo si su huella es
    /// [`PDFIUM_SHA256`].
    ///
    /// Sin biblioteca ([`LocalIngestor::default`]), un PDF es
    /// [`PdfFailure::LibraryMissing`](musubi_domain::stages::ingest::PdfFailure::LibraryMissing).
    pub fn with_pdfium(path: impl Into<PathBuf>) -> Self {
        Self {
            pdfium: Some(path.into()),
        }
    }
}

/// No muestra la ruta.
impl fmt::Debug for LocalIngestor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalIngestor")
            .field("pdfium", &self.pdfium.is_some())
            .finish()
    }
}

impl Ingestor for LocalIngestor {
    fn open(
        &self,
        request: &IngestRequest,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn OpenedSource>, IngestError> {
        Ok(match &request.source {
            IngestSource::ImageFolder(folder) => Box::new(FolderSource {
                pages: folder::enumerate(folder)?,
                dpi: request.options.dpi,
            }),
            IngestSource::Pdf(path) => Box::new(pdf::open(
                path,
                request.options,
                self.pdfium.as_deref(),
                cancelled,
            )?),
        })
    }
}

/// Carpeta enumerada. Cada página se abre al cargarla.
struct FolderSource {
    pages: Vec<SourcePage>,
    dpi: NonZeroU32,
}

impl OpenedSource for FolderSource {
    fn pages(&self) -> &[SourcePage] {
        &self.pages
    }

    fn document_fingerprint(&self) -> Option<Fingerprint> {
        None
    }

    fn load(&self, page: &SourcePage) -> Result<IngestedPage, IngestError> {
        let SourceLocator::File(path) = &page.locator else {
            return Err(IngestError::UnreadableSource(AdapterFailure::Unavailable));
        };
        page::load(path, self.dpi, &page::LIMITS).map_err(|failure| IngestError::Page {
            index: page.index,
            failure,
        })
    }
}

#[cfg(test)]
mod tests;
