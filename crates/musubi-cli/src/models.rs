//! `init-models`: cuenta en la salida lo que hace el instalador del pipeline.

use anyhow::{Context, Result, ensure};
use musubi_pipeline::{CancellationToken, Download, InstallError, InstallEvent, ModelFolder};
use std::io::{self, Read, Write};
use std::path::Path;

pub(crate) fn run<R: Read, S: FnMut(Download<'_>) -> Result<R, InstallError>>(
    models: &Path,
    verify_only: bool,
    output: &mut impl Write,
    create_source: impl FnOnce() -> S,
) -> Result<()> {
    let folder = ModelFolder::new(models).context("No se pudo abrir el directorio models")?;
    // Ctrl+C termina el proceso. Esto para la descarga si nadie lee la salida.
    let cancel = CancellationToken::new();
    let mut written = Ok(());
    let tell = |event: InstallEvent<'_>| {
        if written.is_ok() && !matches!(event, InstallEvent::Received { .. }) {
            written = write_line(output, &event);
            if written.is_err() {
                cancel.cancel();
            }
        }
    };
    if verify_only {
        let complete = folder.verify_models(&cancel, tell)?;
        written?;
        ensure!(complete, "Hay recursos locales ausentes o no verificados");
        return Ok(());
    }
    let installed = folder.install_models(create_source(), &cancel, tell);
    written?;
    Ok(installed?)
}

fn write_line(output: &mut impl Write, event: &InstallEvent<'_>) -> io::Result<()> {
    writeln!(output, "{event}")?;
    output.flush()
}

#[cfg(test)]
mod tests;
