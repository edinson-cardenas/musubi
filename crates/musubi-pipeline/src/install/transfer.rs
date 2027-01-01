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
const WRONG_SIZE: &str = "El recurso no tiene el tamaño que dice el manifiesto";
const BUFFER: usize = 64 * 1024;
const TEMPORARY: &str = ".musubi-model-";
/// Un temporal que lleva más sin cambiar no es de una instalación en marcha.
const ABANDONED: Duration = Duration::from_secs(60 * 60);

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
        // La fecha del listado puede estar atrasada en Windows.
        let metadata = fs::symlink_metadata(entry.path());
        let is_abandoned = metadata.is_ok_and(|metadata| {
            let age = metadata.modified().ok().and_then(|at| at.elapsed().ok());
            metadata.is_file() && age.is_some_and(|age| age >= ABANDONED)
        });
        if is_ours && is_abandoned {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Escribe el recurso, que tiene `bytes`, en un temporal de `downloads` y verifica su
/// huella. Se borra solo si no llega a [`activate`]. `watch` es de quien lo descarga.
pub(super) fn stage(
    body: impl Read,
    downloads: &Path,
    expected: &str,
    bytes: u64,
    watch: Option<&mut Watch<'_>>,
) -> Result<NamedTempFile, InstallError> {
    let mut temporary = Builder::new()
        .prefix(TEMPORARY)
        .tempfile_in(downloads)
        .context("No se pudo crear el archivo temporal en models/downloads")?;
    copy(body, &mut temporary, expected, bytes, watch)?;
    temporary
        .as_file()
        .sync_all()
        .context("No se pudo sincronizar el recurso temporal")?;
    Ok(temporary)
}

fn copy(
    body: impl Read,
    destination: &mut impl Write,
    expected: &str,
    bytes: u64,
    mut watch: Option<&mut Watch<'_>>,
) -> Result<(), InstallError> {
    // Un byte más, para saber si se pasa.
    let mut body = body.take(bytes + 1);
    let mut sha256 = Sha256::new();
    let mut buffer = vec![0; BUFFER];
    loop {
        let size = read(&mut body, &mut buffer)
            .context("La transferencia del recurso no se completó")
            .map_err(|error| error.with(InstallFailure::Connection))?;
        if size == 0 {
            break;
        }
        destination
            .write_all(&buffer[..size])
            .context("No se pudo guardar el recurso en models/downloads")?;
        sha256.update(&buffer[..size]);
        if let Some(watch) = &mut watch {
            watch.receive(size)?;
        }
    }
    ensure!(
        is_digest(sha256, expected),
        Mismatch,
        "SHA-256 distinto al manifiesto"
    );
    // Con la huella buena, el que está mal es el tamaño del manifiesto.
    ensure!(body.limit() == 1, Mismatch, "{WRONG_SIZE}");
    Ok(())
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
    move |Download { url, bytes, .. }| open(&agent, url, bytes)
}

fn open(agent: &Agent, url: &str, bytes: u64) -> Result<ureq::BodyReader<'static>, InstallError> {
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
        body.content_length().is_none_or(|length| length == bytes),
        Mismatch,
        "{WRONG_SIZE}"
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
        let opened = open(&agent, &url, 3);
        answer.join().unwrap();
        opened
    }

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    /// Se deja de leer nada más pasar del tamaño del manifiesto.
    #[test]
    fn a_resource_has_the_size_of_the_manifest() {
        let copy = |body: &mut dyn Read, bytes| {
            let mut written = Vec::new();
            let copied = copy(body, &mut written, ABC, bytes, None);
            copied.map_err(|error| (error.failure(), error.to_string(), written.len()))
        };
        copy(&mut b"abc".as_slice(), 3).unwrap();
        let endless = copy(&mut io::repeat(0), 2).unwrap_err();
        assert_eq!((endless.0, endless.2), (InstallFailure::Mismatch, 3));
        for bytes in [2, 4] {
            let (failure, message, _) = copy(&mut b"abc".as_slice(), bytes).unwrap_err();
            assert_eq!(failure, InstallFailure::Mismatch);
            assert_eq!(message, WRONG_SIZE);
        }
    }

    #[test]
    fn a_full_disk_is_not_a_connection_problem() {
        struct Full;
        impl Write for Full {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let error = copy(b"abc".as_slice(), &mut Full, ABC, 3, None).unwrap_err();
        assert_eq!(error.failure(), InstallFailure::Space);
    }

    /// Los errores de `tempfile` llevan la ruta, y estos acaban en los registros.
    #[test]
    fn a_disk_failure_does_not_tell_the_path() {
        let folder = tempfile::tempdir().unwrap();
        let absent = folder.path().join("carpeta-privada");
        let error = stage(b"abc".as_slice(), &absent, ABC, 3, None).unwrap_err();
        assert_eq!(error.failure(), InstallFailure::Folder);
        let text = format!("{error:#} {error:?}");
        assert!(!text.contains("privada"), "{text}");
        assert!(text.contains("archivo temporal en models/downloads: "));
    }

    #[test]
    fn a_resource_that_declares_another_size_is_not_read() {
        assert!(declaring(3).is_ok());
        for length in [2, 4] {
            let error = declaring(length).err().expect("se acepta");
            assert_eq!(error.failure(), InstallFailure::Mismatch);
            assert_eq!(error.to_string(), WRONG_SIZE);
        }
    }

    /// Se nota sin acabar de leer cientos de megabytes.
    #[test]
    fn checking_a_digest_can_be_cancelled() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("recurso");
        fs::write(&path, b"abc").unwrap();
        let cancel = CancellationToken::new();
        assert!(inspect(&path, ABC, &cancel).unwrap() == LocalState::Verified);
        cancel.cancel();
        let error = inspect(&path, ABC, &cancel).err().expect("no se cancela");
        assert_eq!(error.failure(), InstallFailure::Cancelled);
    }
}
