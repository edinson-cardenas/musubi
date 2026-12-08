//! Contrato de ingesta (§5 `ingest`, §6.3).
//!
//! La ingesta se divide en enumerar las páginas del origen y cargar cada una,
//! para que el pipeline lea y confirme por página con concurrencia acotada
//! (§3.2) y pueda reanudar tras un archivo dañado.
//!
//! Los errores identifican la página por su índice de enumeración, nunca por
//! su ruta o nombre de archivo. `Debug` de [`SourcePage`] tampoco muestra la
//! ruta.

use std::fmt;
use std::num::NonZeroU32;
use std::path::PathBuf;

use super::AdapterFailure;
use crate::geometry::PhysicalSize;
use crate::image::OwnedImage;
use crate::page::ResolutionOrigin;

/// DPI de renderizado por defecto (§6.3).
pub const DEFAULT_INGEST_DPI: NonZeroU32 = match NonZeroU32::new(300) {
    Some(value) => value,
    None => unreachable!(),
};

/// Origen de un capítulo.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum IngestSource {
    /// Carpeta de `PNG`/`JPG`/`JPEG`/`WEBP`.
    ImageFolder(PathBuf),
    Pdf(PathBuf),
}

impl fmt::Debug for IngestSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ImageFolder(_) => f.write_str("ImageFolder(..)"),
            Self::Pdf(_) => f.write_str("Pdf(..)"),
        }
    }
}

/// Opciones de ingesta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IngestOptions {
    /// DPI de renderizado PDF y DPI asumido para imágenes sin resolución.
    pub dpi: NonZeroU32,
}

impl Default for IngestOptions {
    fn default() -> Self {
        Self {
            dpi: DEFAULT_INGEST_DPI,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IngestRequest {
    pub source: IngestSource,
    pub options: IngestOptions,
}

/// Ubicación de una página dentro del origen.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum SourceLocator {
    File(PathBuf),
    /// Índice de página del PDF, empezando en 0.
    PdfPage(u32),
}

impl fmt::Debug for SourceLocator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(_) => f.write_str("File(..)"),
            Self::PdfPage(index) => write!(f, "PdfPage({index})"),
        }
    }
}

/// Página enumerada, en el orden del origen (orden natural con desempate
/// estable para carpetas).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SourcePage {
    /// Posición en la enumeración, empezando en 0. Identifica la página en
    /// errores y diagnósticos.
    pub index: u32,
    pub locator: SourceLocator,
}

/// Cómo se obtuvo la imagen de una página PDF (§6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PdfExtraction {
    /// Imagen nativa extraída con su encuadre y orientación.
    NativeImage,
    /// Página visible renderizada.
    Rendered,
}

/// Página normalizada: imagen de trabajo sRGB o en escala de grises
/// (`Gray8`) y tamaño físico (§4.2, §6.3).
#[derive(Debug, Clone, PartialEq)]
pub struct IngestedPage {
    pub image: OwnedImage,
    pub physical: PhysicalSize,
    pub resolution: ResolutionOrigin,
    /// `None` para imágenes de carpeta.
    pub pdf_extraction: Option<PdfExtraction>,
}

/// Error de ingesta. `source` describe la causa técnica y nunca incluye rutas
/// ni contenido de la página. Aun así, `Debug` omite `source`, porque la
/// causa de una biblioteca de E/S o de decodificación puede llevar la ruta;
/// solo muestra la variante y el índice.
#[derive(thiserror::Error)]
pub enum IngestError {
    #[error("el origen no contiene páginas admitidas")]
    NoPages,
    #[error("no se pudo leer el origen")]
    UnreadableSource(#[source] AdapterFailure),
    #[error("la página {index} está dañada o no se puede decodificar")]
    DamagedPage {
        index: u32,
        #[source]
        source: AdapterFailure,
    },
    #[error("la página {index} usa un formato o transformación no admitidos")]
    UnsupportedPage { index: u32 },
}

impl fmt::Debug for IngestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPages => f.write_str("NoPages"),
            Self::UnreadableSource(_) => f.write_str("UnreadableSource(..)"),
            Self::DamagedPage { index, .. } => f
                .debug_struct("DamagedPage")
                .field("index", index)
                .finish_non_exhaustive(),
            Self::UnsupportedPage { index } => f
                .debug_struct("UnsupportedPage")
                .field("index", index)
                .finish(),
        }
    }
}

/// Adaptador de ingesta.
pub trait Ingestor: Send + Sync {
    /// Enumera las páginas sin decodificarlas.
    fn enumerate(&self, request: &IngestRequest) -> Result<Vec<SourcePage>, IngestError>;

    /// Carga y normaliza una página enumerada.
    fn load(&self, request: &IngestRequest, page: &SourcePage)
    -> Result<IngestedPage, IngestError>;
}
