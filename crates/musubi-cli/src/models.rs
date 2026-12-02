mod manifest;
mod transfer;

pub(crate) use transfer::https_source;

#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};
use manifest::Artifact;
use std::fs::{self, Metadata};
use std::io::{self, Read, Write};
use std::path::Path;

pub(crate) fn run<R: Read, S: FnMut(&str) -> Result<R>>(
    models: &Path,
    verify_only: bool,
    output: &mut impl Write,
    create_source: impl FnOnce() -> S,
) -> Result<()> {
    let metadata = fs::symlink_metadata(models).context("No se pudo abrir el directorio models")?;
    ensure!(
        metadata.is_dir() && !is_redirected(&metadata),
        "models debe ser un directorio local, sin enlaces ni puntos de reanálisis"
    );

    let artifacts = manifest::load(&models.join("manifest.toml"))?;
    let downloads = models.join("downloads");
    download_directory_exists(&downloads)?;

    if verify_only {
        verify(&artifacts, &downloads, output)
    } else {
        install(&artifacts, &downloads, output, create_source())
    }
}

fn verify(artifacts: &[Artifact], downloads: &Path, output: &mut impl Write) -> Result<()> {
    let mut has_failures = false;
    for artifact in artifacts {
        let state = transfer::inspect(&downloads.join(&artifact.id), &artifact.sha256);
        let (message, failed) = match state {
            Ok(transfer::LocalState::Verified) => ("verificado", false),
            Ok(transfer::LocalState::Missing) if artifact.optional => ("ausente (opcional)", false),
            Ok(transfer::LocalState::Missing) => ("ausente (requerido)", true),
            Ok(transfer::LocalState::Altered) => ("alterado (SHA-256 distinto)", true),
            Err(error) => {
                writeln!(output, "{}: no se pudo verificar ({error:#})", artifact.id)?;
                has_failures = true;
                continue;
            }
        };
        writeln!(output, "{}: {message}", artifact.id)?;
        has_failures |= failed;
    }

    ensure!(
        !has_failures,
        "Hay recursos locales ausentes o no verificados"
    );
    Ok(())
}

fn install<R: Read>(
    artifacts: &[Artifact],
    downloads: &Path,
    output: &mut impl Write,
    mut open: impl FnMut(&str) -> Result<R>,
) -> Result<()> {
    for artifact in artifacts {
        let destination = downloads.join(&artifact.id);
        let state = transfer::inspect(&destination, &artifact.sha256)
            .with_context(|| format!("No se pudo comprobar {}", artifact.id))?;
        if state == transfer::LocalState::Verified {
            writeln!(output, "{}: ya verificado", artifact.id)?;
            continue;
        }

        ensure_download_directory(downloads)?;
        writeln!(
            output,
            "{}: descargando (licencia: {})",
            artifact.id, artifact.license
        )?;
        output.flush()?;
        let source =
            open(&artifact.url).with_context(|| format!("No se pudo descargar {}", artifact.id))?;
        transfer::activate(source, downloads, &destination, &artifact.sha256)
            .with_context(|| format!("No se pudo instalar {}", artifact.id))?;
        writeln!(output, "{}: instalado y verificado", artifact.id)?;
    }
    Ok(())
}

fn ensure_download_directory(downloads: &Path) -> Result<()> {
    if !download_directory_exists(downloads)? {
        match fs::create_dir(downloads) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error).context("No se pudo crear models/downloads"),
        }
        ensure!(
            download_directory_exists(downloads)?,
            "El directorio models/downloads no está disponible"
        );
    }
    Ok(())
}

fn download_directory_exists(downloads: &Path) -> Result<bool> {
    let Some(metadata) =
        metadata_if_present(downloads).context("No se pudo comprobar models/downloads")?
    else {
        return Ok(false);
    };
    ensure!(
        metadata.is_dir() && !is_redirected(&metadata),
        "models/downloads debe ser un directorio local, sin enlaces ni puntos de reanálisis"
    );
    Ok(true)
}

fn metadata_if_present(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_redirected(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;

        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.is_symlink()
    }
}
