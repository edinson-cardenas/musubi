mod models;

use anyhow::{Context, Result};
use clap::{ArgMatches, Command};
use musubi_cli::{command, run_local_draft};
use std::io::{self, Read, Write};
use std::path::Path;
use tracing_subscriber::EnvFilter;

fn main() -> Result<()> {
    let mut cli = command();
    let matches = cli.get_matches_mut();
    init_tracing()?;
    tracing::debug!("CLI iniciada");

    dispatch(
        &mut cli,
        &matches,
        Path::new("models"),
        &mut io::stdout().lock(),
        models::https_source,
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
    if let Some(path) = run_local_draft(matches, |_| Vec::new())? {
        writeln!(output, "Borrador exportado a {}", path.display())?;
        return Ok(());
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
        .finish();
    tracing::subscriber::set_global_default(subscriber).context("No se pudo iniciar el registro")
}
