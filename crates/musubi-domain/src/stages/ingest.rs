//! Contrato de ingesta (§5 `ingest`, §6.3).
//!
//! La ingesta se divide en enumerar las páginas del origen y cargar cada una,
//! para que el pipeline lea y confirme por página con concurrencia acotada
//! (§3.2) y pueda reanudar tras un archivo dañado.
//!
//! [`IngestError::Page`] reúne los fallos que afectan a una sola página y no
//! impiden importar las demás (§6.3). El resto de variantes son del origen
//! completo.
//!
//! Los errores identifican la página por su índice de enumeración, nunca por
//! su ruta o nombre de archivo. `Debug` de [`SourcePage`] tampoco muestra la
//! ruta.

use std::fmt;
use std::num::NonZeroU32;
use std::path::PathBuf;

use super::AdapterFailure;
use crate::fingerprint::Fingerprint;
use crate::geometry::{PhysicalSize, PixelSize};
use crate::image::{BufferError, OwnedImage, PixelFormat};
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

/// Imagen de trabajo normalizada: 8 bits por canal, en gris o RGB (§6.3).
///
/// Solo se construye como `Gray8` o `Rgb8`, así que quien la codifica o la
/// publica no tiene que tratar la transparencia. El tipo no puede comprobar
/// el resto de la normalización (sRGB, orientación aplicada y transparencia
/// compuesta sobre blanco), que corresponde al adaptador.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedImage(OwnedImage);

impl NormalizedImage {
    /// Imagen en escala de grises, con un byte por píxel.
    pub fn gray8(size: PixelSize, data: Vec<u8>) -> Result<Self, BufferError> {
        OwnedImage::new(size, PixelFormat::Gray8, data).map(Self)
    }

    /// Imagen sRGB, con tres bytes por píxel.
    pub fn rgb8(size: PixelSize, data: Vec<u8>) -> Result<Self, BufferError> {
        OwnedImage::new(size, PixelFormat::Rgb8, data).map(Self)
    }

    pub const fn as_image(&self) -> &OwnedImage {
        &self.0
    }

    pub fn into_image(self) -> OwnedImage {
        self.0
    }
}

/// Qué se hizo con el perfil de color de la página (§6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProfileOutcome {
    /// El archivo no trae perfil ICC; se trató como sRGB.
    None,
    /// Se convirtió a sRGB, o a gris si la página es gris, con su perfil.
    Converted,
    /// Trae un perfil que no se puede usar. Se trató como sRGB y la
    /// importación debe avisar.
    Damaged,
}

/// Página normalizada: imagen de trabajo y tamaño físico (§4.2, §6.3).
#[derive(Debug, Clone, PartialEq)]
pub struct IngestedPage {
    pub image: NormalizedImage,
    pub physical: PhysicalSize,
    pub resolution: ResolutionOrigin,
    /// SHA-256 de los bytes exactos del archivo original, los mismos que se
    /// decodificaron: el adaptador no lo abre dos veces. Es distinta de la
    /// huella del recurso normalizado y sirve para comparar al reanudar.
    pub source_fingerprint: Fingerprint,
    pub profile: ProfileOutcome,
    /// `None` para imágenes de carpeta.
    pub pdf_extraction: Option<PdfExtraction>,
}

/// Motivo por el que no se admite una imagen que se reconoce.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum UnsupportedVariant {
    /// WEBP o PNG con animación.
    #[error("la imagen es animada")]
    Animated,
    /// JPEG en CMYK o YCCK.
    #[error("la imagen usa color CMYK")]
    Cmyk,
    /// El contenido es de otro formato de imagen conocido, sea cual sea la
    /// extensión del archivo, o de una variante de un formato admitido que no
    /// se decodifica: JPEG aritmético, sin pérdida o de 12 bits.
    #[error("el formato de la imagen, o su variante, no está admitido")]
    Format,
}

/// Por qué no se pudo importar una página. No afecta a las demás (§6.3).
///
/// No lleva rutas ni contenido, así que se puede conservar y mostrar como
/// categoría del fallo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum PageFailure {
    /// El archivo no se pudo leer (E/S); no dice nada de su contenido.
    #[error("no se pudo leer el archivo")]
    Unreadable(#[source] AdapterFailure),
    #[error("la imagen está dañada o no se puede decodificar")]
    Damaged(#[source] AdapterFailure),
    /// Supera el límite de tamaño del archivo o de la imagen decodificada.
    #[error("la imagen supera el tamaño admitido")]
    TooLarge,
    #[error(transparent)]
    Unsupported(UnsupportedVariant),
}

/// Error de ingesta. Ni `Display`, ni `Debug`, ni la cadena de causas
/// incluyen rutas, nombres de archivo o contenido: las causas externas se
/// reducen a [`AdapterFailure`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum IngestError {
    /// No hay páginas ni imágenes que se hayan rechazado.
    #[error("el origen no contiene páginas admitidas")]
    NoPages,
    #[error("no se pudo leer el origen")]
    UnreadableSource(#[source] AdapterFailure),
    /// La carpeta contiene imágenes que no se pueden importar, haya o no
    /// páginas admitidas. Se devuelve al enumerar, antes de crear o cambiar
    /// nada.
    #[error(
        "la carpeta contiene imágenes que no se pueden importar: \
         {formats} de formatos no admitidos y {links} enlaces"
    )]
    UnsupportedImages {
        /// Archivos de formatos de imagen conocidos que no se admiten.
        formats: usize,
        /// Enlaces con nombre de imagen, sin comprobar su destino.
        links: usize,
    },
    /// Fallo de una sola página. El motivo está en `failure`, que es también
    /// su causa; `Display` no lo repite.
    #[error("no se pudo importar la página de índice {index}")]
    Page {
        /// [`SourcePage::index`], que empieza en 0; no es el número de página.
        index: u32,
        #[source]
        failure: PageFailure,
    },
}

/// Adaptador de ingesta.
pub trait Ingestor: Send + Sync {
    /// Enumera las páginas sin decodificarlas. Sus errores son del origen
    /// completo, nunca [`IngestError::Page`].
    fn enumerate(&self, request: &IngestRequest) -> Result<Vec<SourcePage>, IngestError>;

    /// Carga y normaliza una página enumerada. Un [`IngestError::Page`] lleva
    /// el índice de `page`; cualquier otro error impide seguir con el origen.
    fn load(&self, request: &IngestRequest, page: &SourcePage)
    -> Result<IngestedPage, IngestError>;
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::*;

    const SECRET: &str = "centinela/capítulo 3/página 7.png";

    fn external() -> AdapterFailure {
        std::io::Error::other(SECRET).into()
    }

    fn page_failures() -> [PageFailure; 6] {
        [
            PageFailure::Unreadable(external()),
            PageFailure::Damaged(external()),
            PageFailure::TooLarge,
            PageFailure::Unsupported(UnsupportedVariant::Animated),
            PageFailure::Unsupported(UnsupportedVariant::Cmyk),
            PageFailure::Unsupported(UnsupportedVariant::Format),
        ]
    }

    fn source_errors() -> [IngestError; 3] {
        [
            IngestError::NoPages,
            IngestError::UnreadableSource(external()),
            IngestError::UnsupportedImages {
                formats: 3,
                links: 2,
            },
        ]
    }

    #[test]
    fn page_errors_name_the_index_and_carry_a_distinct_reason_as_cause() {
        let messages = page_failures().map(|failure| {
            let error = IngestError::Page { index: 41, failure };
            assert_eq!(
                error.to_string(),
                "no se pudo importar la página de índice 41"
            );
            error.source().unwrap().to_string()
        });
        for (position, message) in messages.iter().enumerate() {
            assert!(!messages[..position].contains(message), "{message}");
        }
    }

    #[test]
    fn unsupported_images_report_both_counts() {
        assert_eq!(
            IngestError::UnsupportedImages {
                formats: 3,
                links: 2
            }
            .to_string(),
            "la carpeta contiene imágenes que no se pueden importar: \
             3 de formatos no admitidos y 2 enlaces"
        );
    }

    #[test]
    fn errors_and_their_causes_never_show_paths() {
        let pages = page_failures().map(|failure| IngestError::Page { index: 0, failure });
        for error in source_errors().iter().chain(&pages) {
            let mut cause: Option<&dyn Error> = Some(error);
            while let Some(shown) = cause {
                let text = format!("{shown} {shown:?} {shown:#?}");
                assert!(!text.contains("centinela"), "{text}");
                assert!(!text.contains("página 7"), "{text}");
                cause = shown.source();
            }
        }
    }

    #[test]
    fn normalized_images_are_gray_or_rgb_with_matching_length() {
        let size = PixelSize::new(2, 1).unwrap();
        let gray = NormalizedImage::gray8(size, vec![7; 2]).unwrap();
        let rgb = NormalizedImage::rgb8(size, vec![7; 6]).unwrap();
        assert_eq!(gray.as_image().format(), PixelFormat::Gray8);
        assert_eq!(rgb.as_image().format(), PixelFormat::Rgb8);
        assert_eq!(rgb.into_image().into_data(), [7; 6]);

        // Una imagen con alfa no entra por ninguno de los dos caminos.
        let rgba = vec![7; 8];
        assert!(NormalizedImage::gray8(size, rgba.clone()).is_err());
        assert!(NormalizedImage::rgb8(size, rgba).is_err());
    }

    #[test]
    fn page_debug_does_not_print_pixels() {
        let page = IngestedPage {
            image: NormalizedImage::rgb8(PixelSize::new(1, 1).unwrap(), vec![171, 205, 239])
                .unwrap(),
            physical: PhysicalSize::new(1.0, 1.0).unwrap(),
            resolution: ResolutionOrigin::Declared,
            source_fingerprint: Fingerprint::from_bytes([0; 32]),
            profile: ProfileOutcome::Damaged,
            pdf_extraction: None,
        };
        let debug = format!("{page:?}");
        assert!(debug.contains("Rgb8") && debug.contains("Damaged"));
        for value in ["171", "205", "239"] {
            assert!(!debug.contains(value), "{debug}");
        }
    }
}
