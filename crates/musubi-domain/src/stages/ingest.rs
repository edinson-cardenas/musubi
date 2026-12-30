//! Contrato de ingesta (§5 `ingest`, §6.3).
//!
//! La ingesta se divide en abrir el origen, que enumera sus páginas, y cargar
//! cada una, para que el pipeline lea y confirme por página con concurrencia
//! acotada (§3.2) y pueda reanudar tras un archivo dañado.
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

/// Menor resolución a la que se renderiza una página de PDF que no cabe a la
/// pedida (§6.3). Por debajo, la página es [`PageFailure::TooLarge`].
pub const MIN_RENDER_DPI: NonZeroU32 = match NonZeroU32::new(150) {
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

/// Lo que se sabe de una página por salir de un PDF (§6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PdfPageInfo {
    pub extraction: PdfExtraction,
    /// Resolución a la que se renderizó, si la que le correspondía superaba el
    /// límite de imagen: la pedida o, si la página es una única imagen, la
    /// nativa de esa imagen. En ese caso puede ser mayor que la pedida. `None`
    /// si no hubo que reducirla.
    pub reduced_dpi: Option<NonZeroU32>,
    /// La página tenía anotaciones o campos de formulario visibles, que no se
    /// importan.
    pub annotations: bool,
}

/// Avisos de una página importada: lo que cambió respecto del original y la
/// persona debe saber, también al reanudar (§6.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PageNotices {
    /// Traía un perfil de color que no se pudo usar y se trató como sRGB.
    pub damaged_profile: bool,
    /// Véase [`PdfPageInfo::reduced_dpi`].
    pub reduced_dpi: Option<NonZeroU32>,
    /// Véase [`PdfPageInfo::annotations`].
    pub annotations: bool,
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
    /// El archivo no trae perfil ICC; se trató como sRGB. En un PDF significa
    /// que no se sabe: PDFium convierte el color sin decir si un perfil estaba
    /// dañado, así que no hay aviso.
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
    /// Siempre [`ResolutionOrigin::Declared`] en una página de PDF, que tiene
    /// su tamaño físico.
    pub resolution: ResolutionOrigin,
    /// SHA-256 de los bytes exactos del archivo original, los mismos que se
    /// decodificaron: el adaptador no lo abre dos veces. Es distinta de la
    /// huella del recurso normalizado y sirve para comparar al reanudar. En un
    /// PDF es la del documento, igual en todas sus páginas.
    pub source_fingerprint: Fingerprint,
    pub profile: ProfileOutcome,
    /// `None` para imágenes de carpeta.
    pub pdf: Option<PdfPageInfo>,
}

impl IngestedPage {
    pub fn notices(&self) -> PageNotices {
        PageNotices {
            damaged_profile: self.profile == ProfileOutcome::Damaged,
            reduced_dpi: self.pdf.and_then(|pdf| pdf.reduced_dpi),
            annotations: self.pdf.is_some_and(|pdf| pdf.annotations),
        }
    }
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
    /// Supera el límite de tamaño del archivo, de la imagen decodificada o de uno de sus lados
    /// ([`crate::geometry::MAX_PAGE_SIDE`]).
    #[error("la imagen supera el tamaño admitido")]
    TooLarge,
    #[error(transparent)]
    Unsupported(UnsupportedVariant),
}

/// Por qué no se puede importar ninguna página de un PDF. Se diagnostica al
/// abrirlo, antes de crear o cambiar nada (§6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum PdfFailure {
    #[error("falta la biblioteca PDFium")]
    LibraryMissing,
    /// Su huella no es la que lleva fijada el programa o no se puede cargar.
    #[error("la biblioteca PDFium no es la esperada o no se puede cargar")]
    LibraryInvalid,
    /// No hay una versión de PDFium fijada para esta plataforma, así que
    /// instalarla no lo resuelve.
    #[error("no hay una biblioteca PDFium para esta plataforma")]
    UnsupportedPlatform,
    #[error("el archivo no es un PDF")]
    NotPdf,
    /// Pide una contraseña para abrirse.
    #[error("el PDF está protegido con contraseña")]
    Encrypted,
    #[error("el PDF está dañado o no se puede interpretar")]
    Damaged,
    /// Supera el límite de tamaño del archivo o el de páginas.
    #[error("el PDF supera el tamaño admitido")]
    TooLarge,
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
    /// páginas admitidas. Se devuelve al abrir el origen, antes de crear o
    /// cambiar nada.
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
    #[error("no se pudo abrir el PDF")]
    Pdf(#[source] PdfFailure),
    /// Se canceló mientras se abría el origen. No es un fallo.
    #[error("se canceló la apertura del origen")]
    Cancelled,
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
    /// Abre el origen y enumera sus páginas sin decodificarlas. Sus errores
    /// son del origen completo, nunca [`IngestError::Page`].
    ///
    /// Consulta `cancelled` durante el trabajo largo, como calcular la huella
    /// de un PDF, y si devuelve `true` termina con [`IngestError::Cancelled`].
    fn open(
        &self,
        request: &IngestRequest,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn OpenedSource>, IngestError>;
}

/// Origen abierto. Se mantiene durante toda la importación, de modo que todas
/// las páginas de un PDF salen de los mismos bytes.
pub trait OpenedSource: Send + Sync {
    /// Páginas en el orden del origen. No está vacío: un origen sin páginas es
    /// [`IngestError::NoPages`] al abrirlo.
    fn pages(&self) -> &[SourcePage];

    /// Huella del archivo que contiene todas las páginas (PDF), igual a
    /// [`IngestedPage::source_fingerprint`] de cada una, o `None` si cada
    /// página tiene el suyo.
    fn document_fingerprint(&self) -> Option<Fingerprint>;

    /// Carga y normaliza una de sus [`pages`](Self::pages). Un
    /// [`IngestError::Page`] lleva el índice de `page`; cualquier otro error
    /// impide seguir con el origen.
    fn load(&self, page: &SourcePage) -> Result<IngestedPage, IngestError>;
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

    const PDF_FAILURES: [PdfFailure; 7] = [
        PdfFailure::LibraryMissing,
        PdfFailure::LibraryInvalid,
        PdfFailure::UnsupportedPlatform,
        PdfFailure::NotPdf,
        PdfFailure::Encrypted,
        PdfFailure::Damaged,
        PdfFailure::TooLarge,
    ];

    fn source_errors() -> [IngestError; 4] {
        [
            IngestError::Cancelled,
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
    fn each_pdf_failure_is_a_distinct_cause() {
        let messages = PDF_FAILURES.map(|failure| {
            let error = IngestError::Pdf(failure);
            assert_eq!(error.to_string(), "no se pudo abrir el PDF");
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
        let pdfs = PDF_FAILURES.map(IngestError::Pdf);
        for error in source_errors().iter().chain(&pages).chain(&pdfs) {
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

    fn ingested(profile: ProfileOutcome, pdf: Option<PdfPageInfo>) -> IngestedPage {
        IngestedPage {
            image: NormalizedImage::rgb8(PixelSize::new(1, 1).unwrap(), vec![171, 205, 239])
                .unwrap(),
            physical: PhysicalSize::new(1.0, 1.0).unwrap(),
            resolution: ResolutionOrigin::Declared,
            source_fingerprint: Fingerprint::from_bytes([0; 32]),
            profile,
            pdf,
        }
    }

    #[test]
    fn each_notice_comes_from_its_own_field() {
        let pdf = PdfPageInfo {
            extraction: PdfExtraction::Rendered,
            reduced_dpi: None,
            annotations: false,
        };
        let reduced_dpi = NonZeroU32::new(212);
        let none = PageNotices::default();
        for (profile, pdf, expected) in [
            (ProfileOutcome::None, None, none),
            (ProfileOutcome::Converted, Some(pdf), none),
            (
                ProfileOutcome::Damaged,
                None,
                PageNotices {
                    damaged_profile: true,
                    ..none
                },
            ),
            (
                ProfileOutcome::None,
                Some(PdfPageInfo { reduced_dpi, ..pdf }),
                PageNotices {
                    reduced_dpi,
                    ..none
                },
            ),
            (
                ProfileOutcome::None,
                Some(PdfPageInfo {
                    annotations: true,
                    ..pdf
                }),
                PageNotices {
                    annotations: true,
                    ..none
                },
            ),
        ] {
            assert_eq!(ingested(profile, pdf).notices(), expected);
        }
    }

    #[test]
    fn page_debug_does_not_print_pixels() {
        let debug = format!("{:?}", ingested(ProfileOutcome::Damaged, None));
        assert!(debug.contains("Rgb8") && debug.contains("Damaged"));
        for value in ["171", "205", "239"] {
            assert!(!debug.contains(value), "{debug}");
        }
    }
}
