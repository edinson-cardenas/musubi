use anyhow::Context;
use clap::Command;
use std::io::{self, Write};
use tracing_subscriber::EnvFilter;

fn main() -> anyhow::Result<()> {
    let mut cli = Command::new("musubi")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Herramienta editorial para la traducción y rotulación de manga");

    cli.get_matches_mut();
    init_tracing()?;
    tracing::debug!("CLI iniciada");

    let mut stdout = io::stdout().lock();
    cli.write_help(&mut stdout)
        .context("No se pudo mostrar la ayuda")?;
    writeln!(stdout)?;
    Ok(())
}

fn init_tracing() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .try_init()
        .map_err(anyhow::Error::from_boxed)
        .context("No se pudo iniciar el registro")
}
