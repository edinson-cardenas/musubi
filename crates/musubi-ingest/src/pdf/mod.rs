//! Documentos PDF, con PDFium (§6.3).
//!
//! El documento se abre una vez por importación. PDFium lee del mismo archivo
//! abierto del que se calculó la huella, que en Windows no se puede modificar
//! mientras tanto.
//!
//! PDFium no admite hilos. `pdfium-render` protege cada llamada, pero no lo que
//! hace falta que ocurra seguido: el motivo de que un documento no se abra se
//! consulta después de intentarlo y es de todo el proceso. Tampoco limita
//! cuántas páginas hay a medias, y cada una puede retener varias veces su
//! imagen. Por eso las aperturas y las páginas pasan de una en una ([`turn`]):
//! PDFium no trabajaría en paralelo de todos modos. La normalización posterior
//! queda fuera del turno.

mod embedded;
mod filters;
mod library;
mod page;
mod samples;

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use musubi_domain::Fingerprint;
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::{
    IngestError, IngestOptions, IngestedPage, OpenedSource, PdfFailure, SourceLocator, SourcePage,
};
use pdfium_render::prelude::{PdfDocument, Pdfium, PdfiumError, PdfiumInternalError, PdfiumReader};
use sha2::{Digest, Sha256};

pub use library::PDFIUM_SHA256;

use crate::page::{LIMITS, Limits};

/// Tamaño máximo de un PDF. Uno mayor es [`PdfFailure::TooLarge`] y no se lee.
pub const MAX_PDF_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Páginas máximas de un PDF. PDFium se fía de la cantidad declarada: un
/// archivo de pocos bytes puede anunciar un millón.
const MAX_PAGES: i32 = 10_000;

/// La cabecera puede ir precedida de otros datos, hasta este límite.
const HEADER_BYTES: u64 = 1024;

const HASH_BLOCK_BYTES: usize = 1024 * 1024;

/// Turno para usar PDFium: una sola página, o apertura, en todo el proceso.
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    // No protege datos: un pánico anterior no deja nada a medias aquí.
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn open(
    path: &Path,
    options: IngestOptions,
    library: Option<&Path>,
    cancelled: &dyn Fn() -> bool,
) -> Result<PdfSource, IngestError> {
    let unreadable = |error: io::Error| IngestError::UnreadableSource(error.into());

    // Antes de abrirlo: abrir otra cosa que un archivo podría no terminar.
    if !fs::metadata(path).map_err(unreadable)?.is_file() {
        return Err(unreadable(io::ErrorKind::InvalidInput.into()));
    }
    let mut file = library::open_locked(path).map_err(unreadable)?;
    let length = file.metadata().map_err(unreadable)?.len();
    check_header(&mut file, length)?;

    let pdfium = {
        let _turn = turn();
        library::load(library).map_err(IngestError::Pdf)?
    };
    let fingerprint = fingerprint(&mut file, length, cancelled)?;
    PdfSource::new(pdfium, file, fingerprint, options.dpi, LIMITS)
}

fn check_header(file: &mut File, length: u64) -> Result<(), IngestError> {
    if length > MAX_PDF_BYTES {
        return Err(IngestError::Pdf(PdfFailure::TooLarge));
    }
    let mut header = Vec::new();
    file.take(HEADER_BYTES)
        .read_to_end(&mut header)
        .map_err(|error| IngestError::UnreadableSource(error.into()))?;
    if header.windows(5).any(|window| window == b"%PDF-") {
        Ok(())
    } else {
        Err(IngestError::Pdf(PdfFailure::NotPdf))
    }
}

/// Huella del archivo entero, que se puede cancelar.
fn fingerprint(
    file: &mut File,
    length: u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<Fingerprint, IngestError> {
    let unreadable = |error: io::Error| IngestError::UnreadableSource(error.into());

    file.seek(SeekFrom::Start(0)).map_err(unreadable)?;
    let mut hasher = Sha256::new();
    let mut block = vec![0; HASH_BLOCK_BYTES];
    let mut total = 0;
    loop {
        if cancelled() {
            return Err(IngestError::Cancelled);
        }
        let count = file.read(&mut block).map_err(unreadable)?;
        if count == 0 {
            break;
        }
        total += count as u64;
        hasher.update(&block[..count]);
    }
    if total != length {
        return Err(unreadable(io::ErrorKind::InvalidData.into()));
    }
    Ok(Fingerprint::from_bytes(hasher.finalize().into()))
}

/// Lector que entrega a PDFium bloques completos y recuerda el primer fallo.
///
/// PDFium trata un bloque que no se pudo leer como si faltara en el documento:
/// seguiría y daría por buena una página en blanco.
struct Reader<R> {
    inner: R,
    failure: Arc<OnceLock<AdapterFailure>>,
}

impl<R> Reader<R> {
    fn remember<T>(&self, result: io::Result<T>) -> io::Result<T> {
        result.map_err(|error| {
            let kind = error.kind();
            let _ = self.failure.set(error.into());
            kind.into()
        })
    }
}

impl<R: Read> Read for Reader<R> {
    fn read(&mut self, block: &mut [u8]) -> io::Result<usize> {
        let result = self.inner.read_exact(block);
        self.remember(result).map(|()| block.len())
    }
}

impl<R: Seek> Seek for Reader<R> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let result = self.inner.seek(position);
        self.remember(result)
    }
}

/// Documento abierto.
pub(crate) struct PdfSource {
    document: PdfDocument<'static>,
    pages: Vec<SourcePage>,
    fingerprint: Fingerprint,
    dpi: NonZeroU32,
    limits: Limits,
    /// Primer fallo de lectura. Es de todo el origen: PDFium conserva lo que
    /// interpretó sin esos datos y las páginas siguientes no serían fiables.
    failure: Arc<OnceLock<AdapterFailure>>,
}

impl PdfSource {
    pub(crate) fn new(
        pdfium: &'static Pdfium,
        reader: impl PdfiumReader + 'static,
        fingerprint: Fingerprint,
        dpi: NonZeroU32,
        limits: Limits,
    ) -> Result<Self, IngestError> {
        let failure = Arc::new(OnceLock::new());
        let reader = Reader {
            inner: reader,
            failure: Arc::clone(&failure),
        };
        let _turn = turn();
        let opened = pdfium.load_pdf_from_reader(reader, None);
        if let Some(&failure) = failure.get() {
            return Err(IngestError::UnreadableSource(failure));
        }
        let document = opened.map_err(|error| IngestError::Pdf(open_failure(&error)))?;
        let count = document.pages().len();
        if count > MAX_PAGES {
            return Err(IngestError::Pdf(PdfFailure::TooLarge));
        }
        let pages: Vec<_> = (0..count.max(0).unsigned_abs())
            .map(|index| SourcePage {
                index,
                locator: SourceLocator::PdfPage(index),
            })
            .collect();
        if pages.is_empty() {
            return Err(IngestError::NoPages);
        }
        Ok(Self {
            document,
            pages,
            fingerprint,
            dpi,
            limits,
            failure,
        })
    }
}

fn open_failure(error: &PdfiumError) -> PdfFailure {
    match error {
        // Con un método de protección que PDFium no conoce tampoco se puede
        // abrir, y la solución es la misma.
        PdfiumError::PdfiumLibraryInternalError(
            PdfiumInternalError::PasswordError | PdfiumInternalError::SecurityError,
        ) => PdfFailure::Encrypted,
        _ => PdfFailure::Damaged,
    }
}

impl OpenedSource for PdfSource {
    fn pages(&self) -> &[SourcePage] {
        &self.pages
    }

    fn document_fingerprint(&self) -> Option<Fingerprint> {
        Some(self.fingerprint)
    }

    fn load(&self, page: &SourcePage) -> Result<IngestedPage, IngestError> {
        let position = match page.locator {
            SourceLocator::PdfPage(position) => i32::try_from(position).ok(),
            SourceLocator::File(_) => None,
        }
        .ok_or(IngestError::UnreadableSource(AdapterFailure::Unavailable))?;

        let read = {
            let _turn = turn();
            let read = page::read(&self.document, position, self.dpi, &self.limits);
            // Antes que el resultado, que puede parecer correcto.
            if let Some(&failure) = self.failure.get() {
                return Err(IngestError::UnreadableSource(failure));
            }
            read
        };
        read.and_then(|read| read.normalize(self.fingerprint))
            .map_err(|failure| IngestError::Page {
                index: page.index,
                failure,
            })
    }
}

#[cfg(test)]
pub(crate) mod testing;
// La única biblioteca fijada es la de esta plataforma.
#[cfg(all(test, windows, target_arch = "x86_64"))]
mod tests;

/// Las pruebas con PDFium no pueden desaparecer sin avisar.
#[test]
fn pdfium_is_tested_where_there_is_a_library() {
    #[cfg(all(windows, target_arch = "x86_64"))]
    use tests::ARE_COMPILED;
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    const ARE_COMPILED: bool = false;

    let has_library = std::env::consts::OS == "windows" && std::env::consts::ARCH == "x86_64";
    assert_eq!(ARE_COMPILED, has_library);
    assert_eq!(PDFIUM_SHA256.is_some(), has_library);
}
