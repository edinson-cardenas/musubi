use std::io::ErrorKind;

use musubi_pipeline::StageKind;
use musubi_pipeline::stage_name;

use crate::corpus::CorpusError;
use crate::error::Exit;

/// Por qué no se puede medir. No cita el contenido del corpus.
#[derive(Debug, thiserror::Error)]
pub(crate) enum BenchError {
    #[error("la carpeta de --dataset no tiene ningún capítulo")]
    NoChapters,
    #[error("no se pudo leer la carpeta de --dataset ({kind:?})")]
    ReadDataset { kind: ErrorKind },
    #[error("{chapter}: {error}")]
    Chapter { chapter: String, error: CorpusError },
    #[error("hay más de {limit} capítulos")]
    TooManyChapters { limit: usize },
    #[error("las anotaciones de todos los capítulos superan {limit} bytes")]
    TooManyAnnotations { limit: u64 },
    #[error("el manifiesto de «{alias}» dice que es de otra partición")]
    WrongSplit { alias: String },
    #[error("dos capítulos tienen el alias «{alias}»")]
    RepeatedAlias { alias: String },
    #[error("la página {page} de «{alias}» es la misma imagen que la {other_page} de «{other}»")]
    RepeatedImage {
        alias: String,
        page: u32,
        other: String,
        other_page: u32,
    },
    #[error("ninguna página está terminada")]
    NoCompletePages,
    #[error("«{alias}»: ningún proyecto tiene la imagen de {}", page_list(pages))]
    MissingImages { alias: String, pages: Vec<u32> },
    #[error("«{alias}»: la imagen de la página {page} no se puede medir")]
    UnusableImage { alias: String, page: u32 },
    #[error("esta versión de Musubi no puede ejecutar la etapa {}", stage_name(*stage))]
    MissingStage { stage: StageKind },
    #[error("la etapa {} no está disponible: {cause}", stage_name(*stage))]
    Model { stage: StageKind, cause: String },
    #[error("la medición se interrumpió antes de terminar")]
    Interrupted,
    #[error("no se pudo preparar la carpeta temporal ({kind:?})")]
    Temporary { kind: ErrorKind },
    #[error("la carpeta temporal está en una carpeta de OneDrive")]
    SyncedTemporary,
    #[error("lo que ya hay en la ruta de --report no es un informe de bench")]
    NotAReport,
    #[error("no se pudo guardar el informe ({kind:?})")]
    SaveReport { kind: ErrorKind },
    #[error("medición cancelada: no se guardó ningún resultado")]
    Cancelled,
}

impl BenchError {
    pub(crate) const fn exit(&self) -> Exit {
        match self {
            Self::NoChapters
            | Self::TooManyChapters { .. }
            | Self::TooManyAnnotations { .. }
            | Self::NotAReport
            | Self::WrongSplit { .. }
            | Self::RepeatedAlias { .. }
            | Self::RepeatedImage { .. }
            | Self::NoCompletePages
            | Self::MissingImages { .. } => Exit::Usage,
            Self::Cancelled => Exit::Cancelled,
            _ => Exit::Failure,
        }
    }

    pub(crate) const fn hint(&self) -> Option<&'static str> {
        Some(match self {
            Self::NoChapters => {
                "Indica la carpeta que contiene calibration y evaluation, o la de un capítulo, con \
                 su manifest.json."
            }
            Self::WrongSplit { .. } => {
                "Mueve el capítulo a la carpeta de su partición o corrige split en su manifiesto. \
                 Un capítulo entero va a una sola."
            }
            Self::RepeatedAlias { .. } => "Da a cada capítulo un alias distinto.",
            Self::RepeatedImage { .. } => {
                "Deja cada página una sola vez: repetida cuenta dos veces, y en las dos particiones \
                 la evaluación deja de ser independiente."
            }
            Self::TooManyChapters { .. } | Self::TooManyAnnotations { .. } => {
                "Mide los capítulos en varias veces."
            }
            Self::SyncedTemporary => {
                "Las páginas se copiarían a la nube. Indica en la variable TEMP una carpeta de este \
                 equipo que no se sincronice."
            }
            Self::NotAReport => "Elige otro nombre: el archivo que hay se perdería.",
            Self::SaveReport { .. } => {
                "Comprueba el espacio y los permisos. Los resultados están en pantalla, pero los \
                 recuentos de cada página se han perdido."
            }
            Self::NoCompletePages => {
                "Declara complete: true en el manifiesto de las páginas con todo anotado."
            }
            Self::MissingImages { .. } => {
                "Añade con --project el proyecto del que se exportaron. La opción se puede repetir."
            }
            Self::Model { .. } => {
                "Si falta por instalar, ejecuta musubi init-models en la carpeta de Musubi y \
                 repite la orden desde ahí."
            }
            _ => return None,
        })
    }
}

/// Las primeras, para que quepan en una línea.
fn page_list(pages: &[u32]) -> String {
    const SHOWN: usize = 10;
    let names: Vec<String> = pages.iter().take(SHOWN).map(u32::to_string).collect();
    let (one, names) = (pages.len() == 1, names.join(", "));
    match pages.len().saturating_sub(SHOWN) {
        0 if one => format!("la página {names}"),
        0 => format!("las páginas {names}"),
        rest => format!("las páginas {names} y {rest} más"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_list_of_pages_is_cut() {
        assert_eq!(page_list(&[4]), "la página 4");
        assert_eq!(page_list(&[4, 7]), "las páginas 4, 7");
        let many: Vec<u32> = (1..=12).collect();
        assert_eq!(
            page_list(&many),
            "las páginas 1, 2, 3, 4, 5, 6, 7, 8, 9, 10 y 2 más"
        );
    }
}
