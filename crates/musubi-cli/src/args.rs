//! Definición de los comandos y sus opciones (§6.8).

use std::path::PathBuf;

use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{Arg, ArgAction, Command, value_parser};
use musubi_pipeline::{stage_from_name, stage_names};

use crate::corpus::CorpusSplit;

pub fn command() -> Command {
    Command::new("musubi")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Herramienta editorial para la traducción y rotulación de manga")
        .subcommand(
            Command::new("init-models")
                .about("Instala los recursos del manifiesto y comprueba su SHA-256")
                .arg(
                    Arg::new("verify")
                        .long("verify")
                        .action(ArgAction::SetTrue)
                        .help("Comprueba solo los archivos locales, sin escribir ni descargar"),
                ),
        )
        .subcommand(run())
        .subcommand(
            Command::new("inspect")
                .about("Muestra el estado de un proyecto sin procesar nada")
                .arg(
                    Arg::new("project")
                        .value_name("PROYECTO")
                        .value_parser(value_parser!(PathBuf))
                        .required(true)
                        .help("Carpeta del proyecto"),
                )
                .arg(
                    Arg::new("page")
                        .long("page")
                        .value_name("N")
                        .value_parser(value_parser!(u32).range(1..))
                        .help("Muestra solo esa página, con su identificador, imagen y cola de revisión completa"),
                ),
        )
        .subcommand(export_annotations())
        .subcommand(bench())
}

fn bench() -> Command {
    Command::new("bench")
        .about("Mide la detección, las máscaras, el orden y la lectura con un corpus anotado")
        .after_help(
            "Solo mide las páginas que el corpus declara terminadas. Las procesa en una carpeta \
             temporal que borra al acabar. No cambia el corpus, y de los proyectos solo \
             actualiza el formato si son de una versión anterior. Si se pulsa \
             Ctrl+C dos veces, la carpeta queda sin borrar; su nombre empieza por musubi-bench-.",
        )
        .arg(
            path("dataset", "CARPETA")
                .required(true)
                .help("Carpeta del corpus, con calibration y evaluation, o la de un solo capítulo"),
        )
        .arg(
            path("project", "PROYECTO")
                .required(true)
                .action(ArgAction::Append)
                .help(
                    "Proyecto del que se toman las imágenes de las páginas, que el corpus no \
                     incluye. Se puede repetir",
                ),
        )
        .arg(path("report", "ARCHIVO").help(
            "Guarda un informe JSON con los recuentos de cada página, la configuración y la \
             huella de la muestra, sin textos ni rutas. Solo sustituye otro informe de bench. No \
             puede quedar dentro del corpus ni de un proyecto, salvo en su carpeta exports",
        ))
}

fn export_annotations() -> Command {
    Command::new("export-annotations")
        .about("Exporta las anotaciones de un proyecto al formato del corpus")
        .arg(
            Arg::new("project")
                .value_name("PROYECTO")
                .value_parser(value_parser!(PathBuf))
                .required(true)
                .help("Carpeta del proyecto"),
        )
        .arg(
            path("out", "CARPETA")
                .required(true)
                .help("Carpeta de destino donde se escribirán manifest.json y pages/"),
        )
        .arg(
            Arg::new("alias")
                .long("alias")
                .value_name("ALIAS")
                .required(true)
                .help("Identificador ASCII del capítulo, sin usar su título ni su ruta"),
        )
        .arg(
            Arg::new("split")
                .long("split")
                .value_name("PARTICION")
                .value_parser(
                    PossibleValuesParser::new(["calibration", "evaluation"]).try_map(|name| {
                        CorpusSplit::from_name(&name).ok_or("partición desconocida")
                    }),
                )
                .required(true)
                .help("Partición del corpus: calibration o evaluation"),
        )
}

fn run() -> Command {
    Command::new("run")
        .about(
            "Crea un proyecto desde una carpeta de imágenes o un PDF, o reanuda uno que ya existe",
        )
        .after_help(
            "Repetir la orden continúa donde se quedó: lo que sigue vigente no se vuelve a hacer. \
             Si una página no se pudo importar, corrige o sustituye su archivo y repite la misma \
             orden. Ctrl+C guarda lo confirmado y termina; otro Ctrl+C termina de inmediato.",
        )
        .arg(
            path("project", "CARPETA")
                .required(true)
                .help("Carpeta del proyecto, por ejemplo cap01.musubi"),
        )
        .arg(
            path("input", "ENTRADA")
                .requires("lang")
                .requires("target")
                .help(
                    "Páginas con las que se crea el proyecto: un archivo PDF o una carpeta de PNG, \
                     JPG (también .jpeg, .jfif y .jpe) o WEBP, que se rechaza si tiene imágenes de \
                     otros formatos",
                ),
        )
        .arg(
            Arg::new("lang")
                .long("lang")
                .value_name("IDIOMA")
                .value_parser(["ja", "en"])
                .requires("input")
                .help("Idioma de origen"),
        )
        .arg(
            Arg::new("target")
                .long("target")
                .value_name("VARIANTE")
                .value_parser(["es-419", "es-ES"])
                .requires("input")
                .help("Variante editorial de destino"),
        )
        .arg(path("series", "ARCHIVO").requires("input").help(
            "Serie del capítulo; se crea si no existe [por defecto: \
                 <proyecto>.series.sqlite junto al proyecto, que se reutiliza si ya existe]",
        ))
        .arg(stage("from").help(
            "Primera etapa que se puede ejecutar. Los resultados anteriores que necesitan todas \
             sus unidades deben estar vigentes",
        ))
        .arg(
            stage("until")
                .help("Última etapa que se puede ejecutar. Con ingest solo importa las páginas"),
        )
        .arg(
            Arg::new("local-only")
                .long("local-only")
                .action(ArgAction::SetTrue)
                .help("Limita la ejecución al trabajo local"),
        )
        .arg(path("report", "ARCHIVO").help(
            "Guarda un informe JSON con los contadores de la ejecución. Un contador sin \
             datos es null. Sustituye el archivo si ya existe, salvo que sea una base SQLite, \
             como la de una serie, o un PDF o una imagen que no guardó Musubi. Un borrador \
             anterior sí se sustituye",
        ))
        .arg(
            Arg::new("draft")
                .long("draft")
                .action(ArgAction::SetTrue)
                .requires("out")
                .help("Al terminar, exporta un PDF con una marca visible de borrador"),
        )
        .arg(path("out", "ARCHIVO").requires("draft").help(
            "Ruta solicitada para el PDF, que se guarda con -BORRADOR en su nombre. \
                     Sustituye ese archivo si ya existe, como un borrador anterior, salvo que sea una \
                     base SQLite, o un PDF o una imagen que no guardó Musubi",
        ))
}

fn path(name: &'static str, value: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .value_name(value)
        .value_parser(value_parser!(PathBuf))
}

fn stage(name: &'static str) -> Arg {
    Arg::new(name).long(name).value_name("ETAPA").value_parser(
        PossibleValuesParser::new(stage_names())
            .try_map(|name| stage_from_name(&name).ok_or("etapa desconocida")),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_command_definition_is_consistent() {
        super::command().debug_assert();
    }
}
