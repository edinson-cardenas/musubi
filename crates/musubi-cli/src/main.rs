mod models;

use anyhow::{Context, Result};
use clap::{ArgMatches, Command};
use musubi_cli::{Exit, Locations, Session, command, execute, hide_panic_messages};
use musubi_pipeline::{CancellationToken, Orchestrator, PipelineConfig};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use tracing_subscriber::EnvFilter;

fn main() -> Result<ExitCode> {
    hide_panic_messages();
    let mut cli = command();
    let matches = cli.get_matches_mut();
    init_tracing()?;
    tracing::debug!("CLI iniciada");

    if let Some(exit) = run_project_command(&matches) {
        return Ok(exit.code().into());
    }
    dispatch(
        &mut cli,
        &matches,
        Path::new("models"),
        &mut io::stdout().lock(),
        models::https_source,
    )?;
    Ok(ExitCode::SUCCESS)
}

fn run_project_command(matches: &ArgMatches) -> Option<Exit> {
    let cancel = CancellationToken::new();
    if matches.subcommand_name() == Some("run")
        && let Err(error) = musubi_cli::watch_interrupts(cancel.clone())
    {
        // Ctrl+C terminará el proceso, y eso tampoco pierde lo confirmado.
        tracing::warn!(kind = ?error.kind(), "no se pudo preparar la cancelación con Ctrl+C");
    }
    execute(
        matches,
        &mut Session {
            // Las etapas de visión se registran a partir de S3.
            orchestrator: Orchestrator::new(PipelineConfig::default()),
            labels: &|_| Vec::new(),
            cancel,
            locations: Locations::system(),
            out: &mut io::stdout().lock(),
            err: &mut io::stderr(),
        },
    )
}

fn dispatch<R: Read, S: FnMut(&str) -> Result<R>>(
    cli: &mut Command,
    matches: &ArgMatches,
    models: &Path,
    output: &mut impl Write,
    create_source: impl FnOnce() -> S,
) -> Result<()> {
    if let Some(("init-models", options)) = matches.subcommand() {
        return models::run(models, options.get_flag("verify"), output, create_source);
    }

    cli.write_help(output)
        .context("No se pudo mostrar la ayuda")?;
    writeln!(output)?;
    Ok(())
}

fn init_tracing() -> Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));

    // Keep our traces without forwarding HTTP dependency logs, which may contain URLs.
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        // Si no, un evento que no se puede escribir termina en un pánico:
        // `tracing-subscriber` avisa con `eprintln!`.
        .log_internal_errors(false)
        .finish();
    tracing::subscriber::set_global_default(subscriber).context("No se pudo iniciar el registro")
}
