use super::{download_directory_exists, is_redirected, metadata_if_present};
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;
use tempfile::{Builder, NamedTempFile};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// Lo que puede ocupar un recurso, para que un servidor no llene el disco.
pub(super) const MAX_RESOURCE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const TOO_LARGE: &str = "El recurso supera el máximo de 4 GiB";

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

/// Escribe el recurso, de `limit` bytes como máximo, en un temporal de
/// `downloads` y verifica su huella. Se borra solo si no llega a [`activate`].
pub(super) fn stage(
    body: impl Read,
    limit: u64,
    downloads: &Path,
    expected: &str,
) -> Result<NamedTempFile> {
    let mut temporary = Builder::new()
        .prefix(".musubi-model-")
        .tempfile_in(downloads)
        .context("No se pudo crear el archivo temporal en models/downloads")?;
    // Un byte más, para saber si se pasa.
    let mut body = body.take(limit + 1);
    let digest = copy_digest(&mut body, temporary.as_file_mut())
        .map_err(|error| io::Error::from(error.kind()))
        .context("La transferencia del recurso no se completó")?;
    ensure!(body.limit() > 0, TOO_LARGE);
    ensure!(
        digest.eq_ignore_ascii_case(expected),
        "SHA-256 distinto al manifiesto"
    );
    temporary
        .as_file()
        .sync_all()
        .context("No se pudo sincronizar el recurso temporal")?;
    Ok(temporary)
}

/// Sustituye `destination` por un recurso ya verificado, de forma atómica.
pub(super) fn activate(
    verified: NamedTempFile,
    downloads: &Path,
    destination: &Path,
) -> Result<()> {
    ensure!(
        download_directory_exists(downloads)?,
        "El directorio models/downloads no está disponible"
    );
    verified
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
    let body = response.into_body();
    ensure!(
        body.content_length()
            .is_none_or(|length| length <= MAX_RESOURCE_BYTES),
        TOO_LARGE
    );
    Ok(body.into_reader())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    /// Pide un recurso a un servidor de este equipo que declara ese tamaño.
    fn declaring(length: u64) -> Result<ureq::BodyReader<'static>> {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/recurso", server.local_addr().unwrap());
        let answer = thread::spawn(move || {
            let (mut client, _) = server.accept().unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                client.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            write!(
                client,
                "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\nabc"
            )
            .unwrap();
        });
        let agent = Agent::config_builder().proxy(None).build().new_agent();
        let opened = open(&agent, &url);
        answer.join().unwrap();
        opened
    }

    /// Sin declararlo: se deja de leer nada más pasar del límite.
    #[test]
    fn a_resource_that_never_ends_is_cut_at_the_limit() {
        let downloads = tempfile::tempdir().unwrap();
        let sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let stage = |body: &mut dyn Read, limit| {
            let staged = stage(body, limit, downloads.path(), sha256);
            staged.map(|file| file.as_file().metadata().unwrap().len())
        };
        assert_eq!(stage(&mut b"abc".as_slice(), 3).unwrap(), 3);
        for body in [&mut b"abc".as_slice() as &mut dyn Read, &mut io::repeat(0)] {
            let error = stage(body, 2).unwrap_err().to_string();
            assert!(error.contains("supera el máximo"), "{error}");
        }
        assert_eq!(downloads.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn a_resource_that_declares_too_many_bytes_is_not_read() {
        let limit = 4 * 1024 * 1024 * 1024;
        assert!(declaring(3).is_ok());
        assert!(declaring(limit).is_ok());
        let error = declaring(limit + 1).err().expect("se acepta").to_string();
        assert!(
            error.contains("4 GiB") && !error.contains("127.0.0.1"),
            "{error}"
        );
    }
}
