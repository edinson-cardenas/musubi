use std::io::ErrorKind;

use musubi_pipeline::{MaskError, StoreError};

/// Error al exportar o leer un corpus.
///
/// Los mensajes dicen dónde está el problema, pero no citan lo que contiene el
/// archivo: puede ser el guion de un capítulo privado. Tampoco muestran rutas
/// completas.
#[derive(Debug, thiserror::Error)]
pub enum CorpusError {
    #[error("el alias no es válido")]
    InvalidAlias,
    #[error("{file}: la versión del formato ({found}) no es compatible; se esperaba {expected}")]
    UnsupportedSchemaVersion {
        file: String,
        found: u32,
        expected: u32,
    },
    #[error("el manifiesto no indica un idioma de origen conocido")]
    InvalidSourceLanguage,
    #[error("el manifiesto no indica una variante de destino conocida")]
    InvalidTargetLanguage,
    #[error("el manifiesto no contiene páginas")]
    EmptyChapter,
    #[error("el capítulo tiene más de {limit} páginas")]
    TooManyPages { limit: usize },
    #[error("las páginas del manifiesto no siguen la secuencia 1..N (entrada {position})")]
    InvalidPageSequence { position: usize },
    #[error("página {page}: {field} no es un identificador válido")]
    InvalidId { page: u32, field: &'static str },
    #[error("página {page}: {field} está repetido")]
    DuplicateId { page: u32, field: &'static str },
    #[error("página {page}: la huella no tiene 64 dígitos hexadecimales en minúsculas")]
    InvalidSha256 { page: u32 },
    #[error("página {page}: la imagen no coincide con la huella registrada")]
    ImageChanged { page: u32 },
    #[error("página {page}: {field} debe ser {folder}/<número de la página>.{extension}")]
    FileName {
        page: u32,
        field: &'static str,
        folder: &'static str,
        extension: &'static str,
    },
    #[error("{what} es un enlace o está detrás de uno")]
    Link { what: String },
    #[error("{file} no es un archivo de la carpeta del corpus")]
    NotAFile { file: String },
    #[error("{file} supera el límite de {limit} bytes")]
    FileTooLarge { file: String, limit: u64 },
    #[error("las anotaciones del capítulo superan el límite de {limit} bytes")]
    ChapterTooLarge { limit: u64 },
    #[error("no se pudo leer {file} ({kind:?})")]
    Read { file: String, kind: ErrorKind },
    #[error("no se pudo escribir {file} ({kind:?})")]
    Write { file: String, kind: ErrorKind },
    // Sin el mensaje de serde, que puede citar el texto del capítulo.
    #[error("{file} no tiene el formato del corpus (línea {line}, columna {column})")]
    InvalidJson {
        file: String,
        line: usize,
        column: usize,
    },
    #[error("página {page}: {field} no coincide entre el manifiesto y su archivo")]
    ManifestMismatch { page: u32, field: &'static str },
    #[error("página {page}: el tamaño no es válido")]
    InvalidDimensions { page: u32 },
    #[error("página {page}: hay más de {limit} {elements}")]
    TooManyElements {
        page: u32,
        elements: &'static str,
        limit: usize,
    },
    #[error("página {page}: la geometría de la {element} {position} no es válida")]
    InvalidGeometry {
        page: u32,
        element: &'static str,
        position: usize,
    },
    #[error("página {page}: el contorno de la {element} {position} tiene más de {limit} puntos")]
    TooManyPoints {
        page: u32,
        element: &'static str,
        position: usize,
        limit: usize,
    },
    #[error("página {page}: el orden de lectura de la {element} {position} no es correlativo")]
    InvalidReadingOrder {
        page: u32,
        element: &'static str,
        position: usize,
    },
    #[error("página {page}: el tipo de la región {position} no existe")]
    InvalidRegionKind { page: u32, position: usize },
    #[error("página {page}: el tratamiento de fondo de la región {position} no es válido")]
    InvalidBackground { page: u32, position: usize },
    #[error("página {page}: la viñeta de la región {position} no está en la página")]
    UnknownPanel { page: u32, position: usize },
    #[error("página {page}: el estado del texto de la región {position} no concuerda con su valor")]
    InvalidSourceText { page: u32, position: usize },
    #[error("página {page}: está declarada completa y falta el texto de la región {position}")]
    PendingText { page: u32, position: usize },
    #[error("página {page}: el estado de {field} no concuerda con su archivo")]
    InvalidMaskState { page: u32, field: &'static str },
    #[error("página {page}: {field}: {source}")]
    InvalidMask {
        page: u32,
        field: &'static str,
        #[source]
        source: MaskError,
    },
    #[error("página {page}: ningún globo ocupa la mayor parte de la caja de la región {position}")]
    MissingBalloon { page: u32, position: usize },
    #[error("página {page}: el gris {value} de los globos no corresponde a ninguna región")]
    StrayBalloon { page: u32, value: u8 },
    #[error("el proyecto tiene páginas sin importar")]
    IncompleteImport,
    #[error("la imagen de la página {page} falta o está dañada")]
    SourceUnavailable { page: u32 },
    #[error("la carpeta de --out ya contiene un corpus")]
    OutputAlreadyExists,
    #[error("{name} es un archivo, no una carpeta")]
    OutputNotFolder { name: String },
    #[error("--out está dentro de un proyecto de Musubi")]
    OutputInsideProject,
    #[error("--out está dentro de un repositorio de Git")]
    OutputInRepository,
    #[error("las máscaras de la página {page} cambiaron mientras se usaban")]
    MasksChanged { page: u32 },
    #[error("la lectura se canceló")]
    Cancelled,
    #[error(transparent)]
    Project(#[from] StoreError),
}

impl CorpusError {
    pub(super) fn json(file: &str, error: &serde_json::Error) -> Self {
        Self::InvalidJson {
            file: file.to_owned(),
            line: error.line(),
            column: error.column(),
        }
    }

    pub(super) fn read(file: &str) -> impl FnOnce(std::io::Error) -> Self + '_ {
        move |error| Self::Read {
            file: file.to_owned(),
            kind: error.kind(),
        }
    }

    pub(super) fn write(file: &str) -> impl FnOnce(std::io::Error) -> Self + '_ {
        move |error| Self::Write {
            file: file.to_owned(),
            kind: error.kind(),
        }
    }
}
