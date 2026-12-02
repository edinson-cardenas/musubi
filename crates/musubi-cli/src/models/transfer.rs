use super::{download_directory_exists, is_redirected, metadata_if_present};
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;
use tempfile::Builder;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

#[derive(PartialEq, Eq)]
pub(super) enum LocalState {
    Verified,
    Missing,
    Altered,
}

pub(super) fn inspect(path: &Path, expected: &str) -> Result<LocalState> {
    let Some(metadata) = metadata_if_present(path).context("No se pudo leer el tipo de recurso")?
    else {
        return Ok(LocalState::Missing);
    };
    ensure!(
        metadata.is_file() && !is_redirected(&metadata),
        "El recurso debe ser un archivo regular local, sin enlaces ni puntos de reanálisis"
    );
    let file = File::open(path).context("No se pudo abrir el recurso local")?;
    let digest = copy_digest(file, io::sink()).context("No se pudo leer el recurso local")?;
    if digest.eq_ignore_ascii_case(expected) {
        Ok(LocalState::Verified)
    } else {
        Ok(LocalState::Altered)
    }
}

pub(super) fn activate(
    body: impl Read,
    downloads: &Path,
    destination: &Path,
    expected: &str,
) -> Result<()> {
    let mut temporary = Builder::new()
        .prefix(".musubi-model-")
        .tempfile_in(downloads)
        .context("No se pudo crear el archivo temporal en models/downloads")?;
    let digest = copy_digest(body, temporary.as_file_mut())
        .map_err(|error| io::Error::from(error.kind()))
        .context("La transferencia del recurso no se completó")?;
    ensure!(
        digest.eq_ignore_ascii_case(expected),
        "SHA-256 distinto al manifiesto"
    );
    temporary
        .as_file()
        .sync_all()
        .context("No se pudo sincronizar el recurso temporal")?;
    ensure!(
        download_directory_exists(downloads)?,
        "El directorio models/downloads no está disponible"
    );
    temporary
        .persist(destination)
        .map_err(|error| error.error)
        .context("No se pudo activar el recurso verificado")?;
    Ok(())
}

fn copy_digest(mut source: impl Read, mut destination: impl Write) -> io::Result<String> {
    let mut sha256 = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let size = match source.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            other => other?,
        };
        if size == 0 {
            break;
        }
        destination.write_all(&buffer[..size])?;
        sha256.update(&buffer[..size]);
    }
    Ok(format!("{:x}", sha256.finalize()))
}

pub(crate) fn https_source() -> impl FnMut(&str) -> Result<ureq::BodyReader<'static>> {
    let agent = Agent::config_builder()
        .https_only(true)
        .accept_encoding("identity")
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .new_agent();
    move |url| open(&agent, url)
}

fn open(agent: &Agent, url: &str) -> Result<ureq::BodyReader<'static>> {
    // Report only the status code, never the request, redirect URL, or response body.
    let response = match agent.get(url).call() {
        Ok(response) => response,
        Err(ureq::Error::StatusCode(status)) => bail!("El servidor devolvió HTTP {status}"),
        Err(_) => bail!("No se pudo obtener el recurso por HTTPS"),
    };
    ensure!(
        response.status().is_success(),
        "El servidor devolvió HTTP {}",
        response.status().as_u16()
    );
    Ok(response.into_body().into_reader())
}
