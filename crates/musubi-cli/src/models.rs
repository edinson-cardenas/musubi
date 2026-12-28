mod archive;
mod manifest;
mod transfer;

pub(crate) use transfer::https_source;

#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};
use manifest::{Library, Manifest};
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::path::Path;
use tempfile::NamedTempFile;
use transfer::{LocalState, MAX_RESOURCE_BYTES};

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

    let manifest = manifest::load(&models.join("manifest.toml"))?;
    let downloads = models.join("downloads");
    download_directory_exists(&downloads)?;

    if verify_only {
        verify(&manifest, &downloads, output)
    } else {
        install(&manifest, &downloads, output, create_source())
    }
}

fn verify(manifest: &Manifest, downloads: &Path, output: &mut impl Write) -> Result<()> {
    let mut complete = true;
    for model in &manifest.models {
        let path = downloads.join(&model.id);
        complete &= report_state(output, &model.id, &path, &model.sha256, model.optional)?;
    }
    for library in &manifest.libraries {
        if !library.is_for_this_platform() {
            report_other_platform(output, library)?;
            continue;
        }
        let Library { id, file, .. } = library;
        for (what, path, sha256) in [
            ("archivo comprimido", downloads.join(id), &library.sha256),
            (file.as_str(), downloads.join(file), &library.entry_sha256),
        ] {
            complete &= report_state(output, &format!("{id} ({what})"), &path, sha256, false)?;
        }
    }

    ensure!(complete, "Hay recursos locales ausentes o no verificados");
    Ok(())
}

/// Muestra el estado de un recurso y devuelve si es válido.
fn report_state(
    output: &mut impl Write,
    name: &str,
    path: &Path,
    sha256: &str,
    optional: bool,
) -> Result<bool> {
    let (message, valid) = match transfer::inspect(path, sha256) {
        Ok(LocalState::Verified) => ("verificado", true),
        Ok(LocalState::Missing) if optional => ("ausente (opcional)", true),
        Ok(LocalState::Missing) => ("ausente (requerido)", false),
        Ok(LocalState::Altered) => ("alterado (SHA-256 distinto)", false),
        Err(error) => {
            writeln!(output, "{name}: no se pudo verificar ({error:#})")?;
            return Ok(false);
        }
    };
    writeln!(output, "{name}: {message}")?;
    Ok(valid)
}

fn report_other_platform(output: &mut impl Write, library: &Library) -> io::Result<()> {
    writeln!(
        output,
        "{}: omitido, es para otra plataforma ({})",
        library.id, library.platform
    )
}

fn install<R: Read>(
    manifest: &Manifest,
    downloads: &Path,
    output: &mut impl Write,
    mut open: impl FnMut(&str) -> Result<R>,
) -> Result<()> {
    for model in &manifest.models {
        let destination = downloads.join(&model.id);
        if is_verified(&destination, &model.id, &model.sha256)? {
            writeln!(output, "{}: ya verificado", model.id)?;
            continue;
        }

        ensure_download_directory(downloads)?;
        report_download(output, &model.id, &model.license)?;
        download(&mut open, &model.url, downloads, &model.sha256)
            .and_then(|verified| transfer::activate(verified, downloads, &destination))
            .with_context(|| format!("No se pudo instalar {}", model.id))?;
        writeln!(output, "{}: instalado y verificado", model.id)?;
    }
    for library in &manifest.libraries {
        if library.is_for_this_platform() {
            install_library(library, downloads, output, &mut open)?;
        } else {
            report_other_platform(output, library)?;
        }
    }
    Ok(())
}

/// Repone lo que falte del archivo comprimido y de su biblioteca. No sustituye
/// ninguno de los dos hasta haber verificado todo lo que va a cambiar.
fn install_library<R: Read>(
    library: &Library,
    downloads: &Path,
    output: &mut impl Write,
    open: impl FnMut(&str) -> Result<R>,
) -> Result<()> {
    let Library { id, file, .. } = library;
    let archive_path = downloads.join(id);
    let library_path = downloads.join(file);
    let has_archive = is_verified(&archive_path, id, &library.sha256)?;
    let has_library = is_verified(&library_path, file, &library.entry_sha256)?;
    if has_archive && has_library {
        writeln!(output, "{id}: ya verificado")?;
        return Ok(());
    }

    ensure_download_directory(downloads)?;
    let new_archive = if has_archive {
        None
    } else {
        report_download(output, id, &library.license)?;
        let verified = download(open, &library.url, downloads, &library.sha256)
            .with_context(|| format!("No se pudo instalar {id}"))?;
        Some(verified)
    };
    let new_library = if has_library {
        None
    } else {
        let verified = match &new_archive {
            Some(verified) => verified.reopen(),
            None => File::open(&archive_path),
        }
        .context("No se pudo abrir el archivo comprimido")
        .and_then(|compressed| archive::extract(compressed, &library.entry))
        .and_then(|contents| {
            transfer::stage(
                contents.as_slice(),
                MAX_RESOURCE_BYTES,
                downloads,
                &library.entry_sha256,
            )
        })
        .with_context(|| format!("No se pudo extraer {file} de {id}"))?;
        Some(verified)
    };

    // Primero la biblioteca: si está en uso y no se puede sustituir, se
    // conservan los dos archivos anteriores.
    if let Some(verified) = new_library {
        transfer::activate(verified, downloads, &library_path).with_context(|| {
            format!(
                "No se pudo instalar {file}. Si Musubi está abierto, ciérralo y repite la orden"
            )
        })?;
    }
    if let Some(verified) = new_archive {
        transfer::activate(verified, downloads, &archive_path)
            .with_context(|| format!("No se pudo instalar {id}"))?;
        writeln!(output, "{id}: instalado y verificado")?;
    } else {
        writeln!(
            output,
            "{id}: {file} extraído del archivo ya descargado y verificado"
        )?;
    }
    Ok(())
}

fn is_verified(path: &Path, name: &str, sha256: &str) -> Result<bool> {
    let state =
        transfer::inspect(path, sha256).with_context(|| format!("No se pudo comprobar {name}"))?;
    Ok(state == LocalState::Verified)
}

fn report_download(output: &mut impl Write, id: &str, license: &str) -> io::Result<()> {
    writeln!(output, "{id}: descargando (licencia: {license})")?;
    output.flush()
}

fn download<R: Read>(
    mut open: impl FnMut(&str) -> Result<R>,
    url: &str,
    downloads: &Path,
    sha256: &str,
) -> Result<NamedTempFile> {
    let source = open(url).context("No se pudo descargar")?;
    transfer::stage(source, MAX_RESOURCE_BYTES, downloads, sha256)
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
