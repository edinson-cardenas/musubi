use super::error::{Context, InstallError, InstallFailure, ensure};
use super::{
    Download, InstallEvent, download_directory_exists, is_redirected, metadata_if_present,
};
use crate::cancel::CancellationToken;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;
use tempfile::{Builder, NamedTempFile};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// Lo que puede ocupar un recurso, para que un servidor no llene el disco.
pub(super) const MAX_RESOURCE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const TOO_LARGE: &str = "El recurso supera el máximo de 4 GiB";
const BUFFER: usize = 64 * 1024;
const TEMPORARY: &str = ".musubi-model-";
/// Un temporal más antiguo no es de una instalación en marcha.
const ABANDONED: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(PartialEq, Eq)]
pub(super) enum LocalState {
    Verified,
    Missing,
    Altered,
}

/// Por dónde va la instalación y si hay que parar.
pub(super) struct Watch<'a> {
    cancel: &'a CancellationToken,
    events: &'a mut dyn FnMut(InstallEvent<'_>),
    received: u64,
    total: u64,
}

impl<'a> Watch<'a> {
    pub(super) fn new(
        cancel: &'a CancellationToken,
        events: &'a mut dyn FnMut(InstallEvent<'_>),
        total: u64,
    ) -> Self {
        Self {
            cancel,
            events,
            received: 0,
            total,
        }
    }

    pub(super) fn tell(&mut self, event: InstallEvent<'_>) {
        (self.events)(event);
    }

    pub(super) fn check(&self) -> Result<(), InstallError> {
        check(self.cancel)
    }

    fn receive(&mut self, bytes: usize) -> Result<(), InstallError> {
        self.check()?;
        self.received += bytes as u64;
        let (bytes, total) = (self.received, self.total);
        self.tell(InstallEvent::Received { bytes, total });
        Ok(())
    }
}

fn check(cancel: &CancellationToken) -> Result<(), InstallError> {
    ensure!(!cancel.is_cancelled(), Cancelled, "Se canceló");
    Ok(())
}

pub(super) fn inspect(
    path: &Path,
    expected: &str,
    cancel: &CancellationToken,
) -> Result<LocalState, InstallError> {
    let Some(metadata) = metadata_if_present(path).context("No se pudo leer el tipo de recurso")?
    else {
        return Ok(LocalState::Missing);
    };
    ensure!(
        metadata.is_file() && !is_redirected(&metadata),
        Folder,
        "El recurso debe ser un archivo regular local, sin enlaces ni puntos de reanálisis"
    );
    let mut file = File::open(path).context("No se pudo abrir el recurso local")?;
    let mut sha256 = Sha256::new();
    let mut buffer = vec![0; BUFFER];
    loop {
        check(cancel)?;
        let size = read(&mut file, &mut buffer).context("No se pudo leer el recurso local")?;
        if size == 0 {
            break;
        }
        sha256.update(&buffer[..size]);
    }
    if is_digest(sha256, expected) {
        Ok(LocalState::Verified)
    } else {
        Ok(LocalState::Altered)
    }
}

/// Borra los temporales que dejó una instalación interrumpida al cerrarse el
/// programa. Si no puede, no pasa nada.
pub(super) fn remove_leftovers(downloads: &Path) {
    let Ok(entries) = fs::read_dir(downloads) else {
        return;
    };
    for entry in entries.flatten() {
        let is_ours = entry.file_name().to_string_lossy().starts_with(TEMPORARY);
        let is_abandoned = entry.metadata().is_ok_and(|metadata| {
            let age = metadata.modified().ok().and_then(|at| at.elapsed().ok());
            metadata.is_file() && age.is_some_and(|age| age >= ABANDONED)
        });
        if is_ours && is_abandoned {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Escribe el recurso, de 4 GiB como máximo, en un temporal de `downloads` y
/// verifica su huella. Se borra solo si no llega a [`activate`]. `watch` es de
/// quien lo descarga.
pub(super) fn stage(
    body: impl Read,
    downloads: &Path,
    expected: &str,
    watch: Option<&mut Watch<'_>>,
) -> Result<NamedTempFile, InstallError> {
    stage_up_to(MAX_RESOURCE_BYTES, body, downloads, expected, watch)
}

fn stage_up_to(
    limit: u64,
    body: impl Read,
    downloads: &Path,
    expected: &str,
    mut watch: Option<&mut Watch<'_>>,
) -> Result<NamedTempFile, InstallError> {
    let mut temporary = Builder::new()
        .prefix(TEMPORARY)
        .tempfile_in(downloads)
        .context("No se pudo crear el archivo temporal en models/downloads")?;
    // Un byte más, para saber si se pasa.
    let mut body = body.take(limit + 1);
    let mut sha256 = Sha256::new();
    let mut buffer = vec![0; BUFFER];
    loop {
        // El error original puede llevar la dirección.
        let size = read(&mut body, &mut buffer)
            .map_err(|error| io::Error::from(error.kind()))
            .context("La transferencia del recurso no se completó")
            .map_err(|error| error.with(InstallFailure::Connection))?;
        if size == 0 {
            break;
        }
        temporary
            .write_all(&buffer[..size])
            .context("No se pudo guardar el recurso en models/downloads")?;
        sha256.update(&buffer[..size]);
        if let Some(watch) = &mut watch {
            watch.receive(size)?;
        }
    }
    ensure!(body.limit() > 0, Mismatch, "{TOO_LARGE}");
    ensure!(
        is_digest(sha256, expected),
        Mismatch,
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
) -> Result<(), InstallError> {
    ensure!(
        download_directory_exists(downloads)?,
        Folder,
        "El directorio models/downloads no está disponible"
    );
    verified
        .persist(destination)
        .map_err(|error| error.error)
        .context("No se pudo activar el recurso verificado")?;
    Ok(())
}

fn read(source: &mut impl Read, buffer: &mut [u8]) -> io::Result<usize> {
    loop {
        match source.read(buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

fn is_digest(sha256: Sha256, expected: &str) -> bool {
    format!("{:x}", sha256.finalize()).eq_ignore_ascii_case(expected)
}

/// Descarga por HTTPS con los certificados del sistema.
pub fn https_source() -> impl FnMut(Download<'_>) -> Result<ureq::BodyReader<'static>, InstallError>
{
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
    move |Download { url, .. }| open(&agent, url)
}

fn open(agent: &Agent, url: &str) -> Result<ureq::BodyReader<'static>, InstallError> {
    // Solo el código de estado: ni la petición, ni la dirección a la que redirige, ni la
    // respuesta.
    let rejected = |status: u16| {
        let message = format!("El servidor devolvió HTTP {status}");
        InstallError::new(InstallFailure::Connection, message)
    };
    let response = agent.get(url).call().map_err(|error| match error {
        ureq::Error::StatusCode(status) => rejected(status),
        _ => InstallError::new(
            InstallFailure::Connection,
            "No se pudo obtener el recurso por HTTPS",
        ),
    })?;
    if !response.status().is_success() {
        return Err(rejected(response.status().as_u16()));
    }
    let body = response.into_body();
    ensure!(
        body.content_length()
            .is_none_or(|length| length <= MAX_RESOURCE_BYTES),
        Mismatch,
        "{TOO_LARGE}"
    );
    Ok(body.into_reader())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    /// Pide un recurso a un servidor de este equipo que declara ese tamaño.
    fn declaring(length: u64) -> Result<ureq::BodyReader<'static>, InstallError> {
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
            let staged = stage_up_to(limit, body, downloads.path(), sha256, None);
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
