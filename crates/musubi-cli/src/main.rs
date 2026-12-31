mod models;

use anyhow::{Context, Result};
use clap::{ArgMatches, Command};
use musubi_cli::{
    Exit, Locations, Session, command, execute, hide_panic_messages, interrupt_notice,
    watch_interrupts,
};
use musubi_pipeline::{
    CancellationToken, Download, InstallError, LocalIngestor, ModelFolder, Orchestrator,
    PipelineConfig, https_source,
};
use std::env;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

/// Carpeta de los recursos que instala `init-models`.
const MODELS: &str = "models";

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
        Path::new(MODELS),
        &mut io::stdout().lock(),
        https_source,
    )?;
    Ok(ExitCode::SUCCESS)
}

fn run_project_command(matches: &ArgMatches) -> Option<Exit> {
    let cancel = CancellationToken::new();
    if let Some(notice) = matches.subcommand_name().and_then(interrupt_notice)
        && let Err(error) = watch_interrupts(cancel.clone(), notice)
    {
        // Ctrl+C terminará el proceso. No pierde lo confirmado, pero `bench` deja su copia
        // temporal de las páginas.
        tracing::warn!(kind = ?error.kind(), "no se pudo preparar la cancelación con Ctrl+C");
    }
    let mut orchestrator = Orchestrator::new(PipelineConfig::default());
    // Solo falla sin carpeta de trabajo, y entonces tampoco se resuelve la del proyecto.
    if let Ok(models) = ModelFolder::new(Path::new(MODELS)) {
        // No comprueba si PDFium está: solo hace falta al abrir un PDF.
        let ingestor = LocalIngestor::with_pdfium(models.pdfium());
        orchestrator
            .register_ingestor(Arc::new(ingestor))
            .register_local_stages(&models);
    }
    execute(
        matches,
        &mut Session {
            orchestrator,
            labels: &|_| Vec::new(),
            cancel,
            locations: Locations::system(),
            temporary: env::temp_dir(),
            out: &mut io::stdout().lock(),
            err: &mut io::stderr(),
        },
    )
}

fn dispatch<R: Read, S: FnMut(Download<'_>) -> Result<R, InstallError>>(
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
