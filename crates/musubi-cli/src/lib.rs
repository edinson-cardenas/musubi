use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use musubi_pipeline::PipelineError;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub use musubi_pipeline::DraftLabel;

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
        .subcommand(
            Command::new("run")
                .about("Genera un PDF borrador local desde una carpeta de páginas PNG")
                .arg(
                    Arg::new("project")
                        .long("project")
                        .value_parser(value_parser!(PathBuf))
                        .required(true)
                        .help("Directorio del proyecto"),
                )
                .arg(
                    Arg::new("input")
                        .long("input")
                        .value_parser(value_parser!(PathBuf))
                        .required(true)
                        .help("Carpeta de páginas PNG"),
                )
                .arg(
                    Arg::new("lang")
                        .long("lang")
                        .value_parser(["ja", "en"])
                        .required(true)
                        .help("Idioma de origen"),
                )
                .arg(
                    Arg::new("target")
                        .long("target")
                        .value_parser(["es-419", "es-ES"])
                        .required(true)
                        .help("Variante editorial de destino"),
                )
                .arg(
                    Arg::new("local-only")
                        .long("local-only")
                        .action(ArgAction::SetTrue)
                        .required(true)
                        .help("Procesa solo el arte local"),
                )
                .arg(
                    Arg::new("draft")
                        .long("draft")
                        .action(ArgAction::SetTrue)
                        .required(true)
                        .help("Incluye una marca visible de borrador"),
                )
                .arg(
                    Arg::new("out")
                        .long("out")
                        .value_parser(value_parser!(PathBuf))
                        .required(true)
                        .help("Ruta solicitada para el PDF"),
                ),
        )
}

#[derive(Debug, Error)]
pub enum RunCommandError {
    #[error("No se pudo leer la opción --{0}")]
    Option(&'static str),
    #[error(transparent)]
    Pipeline(#[from] PipelineError),
}

/// Ejecuta "run" con los argumentos obtenidos de "command".
/// Las etiquetas se suministran localmente. El binario no genera propuestas.
pub fn run_local_draft(
    matches: &ArgMatches,
    labels_for_page: impl FnMut(&Path) -> Vec<DraftLabel>,
) -> Result<Option<PathBuf>, RunCommandError> {
    let Some(("run", options)) = matches.subcommand() else {
        return Ok(None);
    };
    let local_only = options
        .try_get_one::<bool>("local-only")
        .map_err(|_| RunCommandError::Option("local-only"))?;
    if local_only != Some(&true) {
        return Err(RunCommandError::Option("local-only"));
    }
    let draft = options
        .try_get_one::<bool>("draft")
        .map_err(|_| RunCommandError::Option("draft"))?;
    if draft != Some(&true) {
        return Err(RunCommandError::Option("draft"));
    }

    let required_path = |name| {
        options
            .try_get_one::<PathBuf>(name)
            .ok()
            .flatten()
            .map(PathBuf::as_path)
            .ok_or(RunCommandError::Option(name))
    };
    let saved = musubi_pipeline::run_draft(
        required_path("project")?,
        required_path("input")?,
        required_path("out")?,
        labels_for_page,
    )?;
    Ok(Some(saved))
}
