//! Errores de los comandos y qué puede hacer el usuario con cada uno.

use std::io::ErrorKind;

use musubi_pipeline::{
    ExportFailure, IngestFailure, InputPage, OpenFailure, OptionsError, PdfFailure, PipelineError,
    ProjectMismatch, StoreError,
};

use crate::bench::BenchError;
use crate::corpus::CorpusError;

/// Código con el que termina un comando.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// Terminó, aunque queden etapas pendientes.
    Success,
    /// Hubo un error o falló alguna unidad.
    Failure,
    /// Las opciones no se pueden cumplir. No se escribió nada.
    Usage,
    /// Se canceló con Ctrl+C.
    Cancelled,
}

impl Exit {
    pub const fn code(self) -> u8 {
        match self {
            Self::Success => 0,
            Self::Failure => 1,
            Self::Usage => 2,
            Self::Cancelled => 130,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum CommandError {
    #[error(transparent)]
    Pipeline(#[from] PipelineError),
    #[error(transparent)]
    Corpus(CorpusError),
    #[error(transparent)]
    Bench(#[from] BenchError),
    #[error("--report está dentro de la carpeta de --dataset")]
    InsideDataset,
    #[error("{what} está en una ruta de red o de dispositivo")]
    NetworkLocation { what: &'static str },
    #[error("--{option} es una ruta de dispositivo")]
    DevicePath { option: &'static str },
    #[error("la ruta del informe no es válida")]
    ReportPath,
    #[error("la carpeta del informe no existe")]
    ReportFolder,
    #[error("--{option} sustituiría un archivo interno de Musubi")]
    InternalFile { option: &'static str },
    #[error("--{option} sustituiría una base de datos SQLite")]
    DatabaseFile { option: &'static str },
    #[error("--{option} sustituiría un PDF o una imagen que no guardó Musubi")]
    OriginalFile { option: &'static str },
    #[error("no se puede leer lo que ya existe en la ruta de --{option}")]
    UnreadableFile { option: &'static str },
    #[error("--{option} está dentro de la carpeta de --input")]
    InsideInput { option: &'static str },
    #[error("--{option} sustituiría la entrada de --input")]
    ReplacesInput { option: &'static str },
    #[error("--report y --out guardarían el mismo archivo")]
    SameFile,
    #[error("no se pudo guardar el informe ({kind:?})")]
    SaveReport { kind: ErrorKind },
    #[error("no se pudo escribir en la salida ({kind:?})")]
    Output { kind: ErrorKind },
}

impl From<std::io::Error> for CommandError {
    fn from(error: std::io::Error) -> Self {
        Self::Output { kind: error.kind() }
    }
}

impl From<CorpusError> for CommandError {
    fn from(error: CorpusError) -> Self {
        match error {
            CorpusError::Project(error) => error.into(),
            error => Self::Corpus(error),
        }
    }
}

impl From<StoreError> for CommandError {
    fn from(error: StoreError) -> Self {
        Self::Pipeline(error.into())
    }
}

impl CommandError {
    pub(crate) fn exit(&self) -> Exit {
        match self {
            Self::Pipeline(PipelineError::Cancelled) => Exit::Cancelled,
            Self::Bench(error) => error.exit(),
            Self::Pipeline(
                PipelineError::InvalidOptions(_)
                | PipelineError::Export(ExportFailure::InvalidOutput | ExportFailure::MissingFolder),
            )
            | Self::NetworkLocation { .. }
            | Self::DevicePath { .. }
            | Self::ReportPath
            | Self::ReportFolder
            | Self::InternalFile { .. }
            | Self::DatabaseFile { .. }
            | Self::OriginalFile { .. }
            | Self::UnreadableFile { .. }
            | Self::InsideInput { .. }
            | Self::ReplacesInput { .. }
            | Self::SameFile
            | Self::InsideDataset
            | Self::Corpus(
                CorpusError::InvalidAlias
                | CorpusError::OutputAlreadyExists
                | CorpusError::OutputNotFolder { .. }
                | CorpusError::Link { .. }
                | CorpusError::OutputInRepository
                | CorpusError::OutputInsideProject,
            ) => Exit::Usage,
            Self::Pipeline(_) | Self::Corpus(_) | Self::SaveReport { .. } | Self::Output { .. } => {
                Exit::Failure
            }
        }
    }

    /// Página de la entrada a la que se refiere. El mensaje solo lleva su
    /// número; quien importa necesita además saber qué archivo es.
    pub(crate) fn input_page(&self) -> Option<&InputPage> {
        match self {
            Self::Pipeline(
                PipelineError::Mismatch(ProjectMismatch::Page { page })
                | PipelineError::Ingest(IngestFailure::Page { page, .. }),
            ) => Some(page),
            _ => None,
        }
    }

    /// Acción que resuelve el problema, si se conoce.
    pub(crate) fn hint(&self) -> Option<&'static str> {
        match self {
            Self::Pipeline(error) => pipeline_hint(error),
            Self::Bench(error) => error.hint(),
            Self::InsideDataset => {
                Some("Elige otra carpeta: en la del corpus solo van sus archivos.")
            }
            Self::NetworkLocation { .. } => Some(
                "Usa una carpeta de un disco de este equipo, escrita con su letra: en una red la \
                 base puede dañarse.",
            ),
            Self::DevicePath { .. } => {
                Some(r"Escríbela con la letra de su disco o como \\servidor\carpeta.")
            }
            Self::ReportPath => Some("Indica en --report la ruta de un archivo, no una carpeta."),
            Self::ReportFolder => Some("Crea la carpeta o indica otra en --report."),
            Self::InternalFile { .. } => Some(
                "Elige una ruta que no sea la de la serie ni esté dentro del proyecto, salvo en \
                 su carpeta exports.",
            ),
            Self::DatabaseFile { .. } => {
                Some("Elige otro nombre: ese archivo puede ser la serie de un proyecto.")
            }
            Self::OriginalFile { .. } => {
                Some("Elige otro nombre: ese archivo puede ser el original de un capítulo.")
            }
            Self::UnreadableFile { .. } => Some(
                "Elige otro nombre o cierra el programa que lo usa: sin leerlo no se sabe si es \
                 una serie o un original que se perdería.",
            ),
            Self::InsideInput { .. } => {
                Some("Elige otra carpeta: la de --input solo se lee y podría perder una página.")
            }
            Self::ReplacesInput { .. } => {
                Some("Elige otra ruta: lo que hay en la de --input solo se lee.")
            }
            Self::SameFile => {
                Some("Usa otro nombre en --report. El borrador se guarda con -BORRADOR en el suyo.")
            }
            Self::SaveReport { .. } => {
                Some("Comprueba el espacio y los permisos; lo procesado sí quedó guardado.")
            }
            Self::Corpus(CorpusError::InvalidAlias) => Some(
                "Usa de 1 a 64 caracteres: letras sin tilde, cifras, ., _ o -. No puede empezar por . ni -, acabar en ., llevar dos puntos seguidos ni ser un nombre reservado de Windows, como CON.",
            ),
            Self::Corpus(CorpusError::OutputInRepository) => Some(
                "El guion del capítulo podría acabar en un commit. Elige una carpeta fuera del repositorio, por ejemplo en MUSUBI_GOLDEN_DIR.",
            ),
            Self::Corpus(CorpusError::OutputNotFolder { .. } | CorpusError::Link { .. }) => {
                Some("Indica en --out una carpeta normal, nueva o vacía.")
            }
            Self::Corpus(CorpusError::Write { .. }) => Some(
                "Comprueba el espacio y los permisos. Antes de repetir la orden, borra lo que haya quedado a medias en la carpeta de --out: sin manifest.json no sirve.",
            ),
            Self::Corpus(CorpusError::SourceUnavailable { .. }) => Some(
                "Recupera una copia de la carpeta del proyecto. Comprueba el resto con inspect.",
            ),
            Self::Corpus(CorpusError::TooManyPoints { .. }) => {
                Some("Quita puntos del contorno en el editor, o quita el contorno.")
            }
            Self::Corpus(CorpusError::OutputInsideProject) => {
                Some("Elige una carpeta fuera del proyecto, por ejemplo en MUSUBI_GOLDEN_DIR.")
            }
            Self::Corpus(CorpusError::OutputAlreadyExists) => {
                Some("Elige una carpeta nueva o vacía para no sobrescribir anotaciones anteriores.")
            }
            Self::Corpus(CorpusError::IncompleteImport) => {
                Some("Repite run con --input, --lang y --target hasta importar todas las páginas.")
            }
            Self::Corpus(_) => None,
            Self::Output { .. } => None,
        }
    }
}

fn pipeline_hint(error: &PipelineError) -> Option<&'static str> {
    Some(match error {
        PipelineError::Ingest(failure) => match failure {
            IngestFailure::NoPages => {
                "Comprueba que --input sea la carpeta de las páginas, en PNG, JPG o WEBP, o un PDF \
                 que las tenga."
            }
            IngestFailure::Pdf(failure) => pdf_hint(*failure),
            IngestFailure::UnsupportedImages { .. } => {
                "Convierte esas imágenes a PNG, JPG o WEBP, sustituye los enlaces por copias o \
                 saca de la carpeta lo que no sea una página."
            }
            IngestFailure::ReadInput => {
                "Comprueba que la carpeta o el PDF de --input exista y que puedas leerlo."
            }
            IngestFailure::Page { page, .. } if page.in_pdf => {
                "No se cambió nada. Esa página ya está importada, pero hay que leerla para saber \
                 si es la misma en este PDF. Usa otra copia en la que se lea. Si el proyecto ya \
                 tiene todas sus páginas, repite la orden sin --input para seguir con él."
            }
            IngestFailure::Page { .. } => {
                "No se cambió nada. Comprueba que ningún programa tenga abierto ese archivo y que \
                 puedas leerlo, y repite la orden."
            }
        },
        PipelineError::OpenProject(failure) => match failure {
            OpenFailure::Missing => {
                "Comprueba la ruta. Para crearlo usa run con --input, --lang y --target."
            }
            OpenFailure::NotMusubi => "Indica la carpeta de un proyecto de Musubi, o una nueva.",
            other => open_hint(*other),
        },
        PipelineError::OpenSeries(failure) => match failure {
            OpenFailure::Missing => "Comprueba la ruta de --series.",
            OpenFailure::NotMusubi => "Indica en --series el archivo de una serie de Musubi.",
            OpenFailure::OrphanedFiles => {
                "Recupera el archivo de la serie si lo moviste. Si no, aparta los que terminan en \
                 -wal, -shm o -journal, o usa otro nombre en --series."
            }
            other => open_hint(*other),
        },
        PipelineError::Mismatch(mismatch) => match mismatch {
            ProjectMismatch::PageCount { .. } | ProjectMismatch::Page { .. } => {
                "No se cambió nada. Si el proyecto ya tiene todas sus páginas, repite la orden sin \
                 --input para seguir con él. Si le falta alguna, corrige solo esa y deja las demás \
                 como estaban. Para importar otras páginas, usa otro --project."
            }
            _ => {
                "No se cambió nada. Para seguir con el proyecto, repite la orden sin --input, \
                 --lang, --target ni --series."
            }
        },
        PipelineError::NoPages | PipelineError::IncompleteImport { .. } => {
            "Repite la orden con la que lo creaste, con --input, --lang y --target."
        }
        PipelineError::MissingInputs(inputs) => {
            // Una etapa remota exige una autorización que `run` aún no da.
            if inputs
                .missing
                .iter()
                .any(|missing| missing.stage.is_remote())
            {
                "Procesa antes esas etapas."
            } else {
                "Repite la orden sin --from para procesar también esas etapas."
            }
        }
        PipelineError::InvalidOptions(options) => match options {
            OptionsError::ExportStage => "Para obtener un PDF usa --draft y --out.",
            OptionsError::InvertedInterval { .. } => "Intercambia --from y --until.",
            OptionsError::UnavailableStage { .. } => "Quita esa etapa de --from o --until.",
            OptionsError::RemoteStageInLocalRun { .. } => {
                "Quita --local-only o elige una etapa local."
            }
            OptionsError::UnauthorizedStage { .. } => "Elige una etapa local.",
            OptionsError::ProjectName => "Indica una carpeta con nombre, como cap01.musubi.",
            OptionsError::SeriesInsideProject => {
                "Guarda la serie fuera de la carpeta del proyecto."
            }
            OptionsError::DetectionRequired { .. } => {
                "No se creó ni se cambió nada. Repite la orden sin --from para importar las \
                 páginas."
            }
            OptionsError::AuthorizedLocalRun => return None,
        },
        PipelineError::Export(failure) => match failure {
            ExportFailure::InvalidOutput => "Indica en --out un nombre de archivo .pdf.",
            ExportFailure::MissingFolder => "Crea la carpeta o indica otra en --out.",
            ExportFailure::SourceUnavailable { .. } => {
                "Recupera el proyecto de una copia; inspect muestra los recursos afectados."
            }
            ExportFailure::SavePdf => "Comprueba que el PDF no esté abierto y que haya espacio.",
            _ => return None,
        },
        PipelineError::Store(StoreError::PageAlreadyImported { .. }) => {
            "Otra importación guardó antes esa página y no coincide con la de esta entrada. Se \
             conserva la guardada: repite la orden para comparar la entrada con el proyecto."
        }
        PipelineError::Store(StoreError::ProjectInUse | StoreError::RemoteRunInProgress) => {
            open_hint(OpenFailure::InUse)
        }
        _ => return None,
    })
}

const fn pdf_hint(failure: PdfFailure) -> &'static str {
    match failure {
        PdfFailure::LibraryMissing => {
            "Ejecuta musubi init-models en la carpeta de Musubi, no en la del capítulo, para \
             instalarla y repite la orden desde ahí."
        }
        PdfFailure::LibraryInvalid => {
            "Ejecuta musubi init-models en la carpeta de Musubi, no en la del capítulo, para \
             reponerla y repite la orden desde ahí. Si la carpeta está en una unidad de red, copia \
             antes Musubi y su carpeta models a un disco de este equipo."
        }
        PdfFailure::UnsupportedPlatform => {
            "En este sistema Musubi no puede leer PDF. Exporta sus páginas a PNG, JPG o WEBP e \
             indica su carpeta en --input."
        }
        PdfFailure::NotPdf => {
            "Indica en --input un PDF o la carpeta de las páginas PNG, JPG o WEBP."
        }
        PdfFailure::Encrypted => "Guarda una copia sin contraseña e indícala en --input.",
        PdfFailure::Damaged => "Vuelve a exportarlo o consigue otra copia.",
        PdfFailure::TooLarge => "Divídelo en varios PDF y crea un proyecto con cada uno.",
    }
}

fn open_hint(failure: OpenFailure) -> &'static str {
    match failure {
        OpenFailure::NewerVersion => "Actualiza Musubi para abrirlo.",
        OpenFailure::Damaged => "Recupéralo de una copia de seguridad.",
        OpenFailure::InUse => "Cierra el otro proceso de Musubi y repite la orden.",
        _ => "Comprueba la ruta y los permisos.",
    }
}
