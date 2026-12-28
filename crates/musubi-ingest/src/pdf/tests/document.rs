//! Apertura, documentos dañados, cambios del archivo e hilos.

use std::cell::Cell;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use lopdf::{EncryptionState, EncryptionVersion, Object, Permissions};
use musubi_domain::stages::ingest::{PdfFailure, SourceLocator, SourcePage};
use sha2::{Digest, Sha256};

use super::*;
use crate::pdf::check_header;
use crate::pdf::library::{PDFIUM_SHA256, is_on_disk, local_path, verify};
use crate::testing::{COLOR_PASSES, Jpeg, position};

fn gray_page(seed: u64) -> Page {
    let data = Random(seed).bytes(40 * 60);
    Page::covered(20.0, 30.0, image(40, 60, "DeviceGray", 8, data))
}

#[track_caller]
fn assert_rejected(bytes: &[u8], failure: PdfFailure) {
    assert_eq!(try_open(bytes, 300).err(), Some(IngestError::Pdf(failure)));
}

#[test]
fn a_document_lists_its_pages_and_has_one_fingerprint() {
    let bytes = Pdf::of([1, 2, 3].map(gray_page)).bytes();
    let source = try_open(&bytes, 300).unwrap();
    let pages: Vec<_> = (0..3)
        .map(|index| SourcePage {
            index,
            locator: SourceLocator::PdfPage(index),
        })
        .collect();
    assert_eq!(source.source.pages(), pages);
    let fingerprint = Fingerprint::from_bytes(Sha256::digest(&bytes).into());
    assert_eq!(source.source.document_fingerprint(), Some(fingerprint));
    for index in 0..3 {
        assert_eq!(source.load(index).unwrap().source_fingerprint, fingerprint);
    }
    let file = SourcePage {
        index: 0,
        locator: SourceLocator::File(source.path.clone()),
    };
    assert_eq!(
        source.source.load(&file),
        Err(IngestError::UnreadableSource(AdapterFailure::Unavailable))
    );
}

#[test]
fn files_that_are_not_readable_documents_are_told_apart() {
    let valid = Pdf::of([gray_page(1)]).bytes();
    assert_rejected(b"", PdfFailure::NotPdf);
    assert_rejected(b"\x89PNG\r\n\x1a\n", PdfFailure::NotPdf);
    assert_rejected(b"%PDF-1.7\nesto no es un documento", PdfFailure::Damaged);
    assert_rejected(&valid[..200], PdfFailure::Damaged);

    // Con otros datos delante, dentro del primer KiB y después de él.
    let shifted = |count| [vec![b' '; count], valid.clone()].concat();
    assert!(try_open(&shifted(1_000), 300).unwrap().load(0).is_ok());
    assert_rejected(&shifted(1_100), PdfFailure::NotPdf);

    let empty = Pdf::new().bytes();
    assert_eq!(try_open(&empty, 300).err(), Some(IngestError::NoPages));
}

#[test]
fn unreadable_paths_are_errors_of_the_source() {
    let folder = tempfile::tempdir().unwrap();
    let ingestor = LocalIngestor::with_pdfium(library());
    for (path, failure) in [
        (
            folder.path().join("centinela.pdf"),
            AdapterFailure::Unavailable,
        ),
        (folder.path().to_path_buf(), AdapterFailure::Io),
    ] {
        let error = ingestor.open(&request(&path, 300), &|| false).err();
        assert_eq!(error, Some(IngestError::UnreadableSource(failure)));
        assert!(!format!("{error:?}").contains("centinela"));
    }
    assert_eq!(format!("{ingestor:?}"), "LocalIngestor { pdfium: true }");
}

/// El archivo grande está vacío: si se leyera, el error sería otro.
#[test]
fn a_file_over_the_limit_is_not_read() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("1.pdf");
    let ingestor = LocalIngestor::with_pdfium(library());
    let file = fs::File::create(&path).unwrap();
    // Disperso, para no ocupar el disco.
    let sparse = std::process::Command::new("fsutil")
        .args(["sparse", "setflag"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(sparse.status.success(), "{sparse:?}");
    // En el límite se lee la cabecera, que no es la de un PDF.
    file.set_len(crate::MAX_PDF_BYTES).unwrap();
    let mut readable = fs::File::open(&path).unwrap();
    assert_eq!(
        check_header(&mut readable, crate::MAX_PDF_BYTES),
        Err(IngestError::Pdf(PdfFailure::NotPdf))
    );
    drop(readable);
    file.set_len(crate::MAX_PDF_BYTES + 1).unwrap();
    drop(file);
    assert_eq!(
        ingestor.open(&request(&path, 300), &|| false).err(),
        Some(IngestError::Pdf(PdfFailure::TooLarge))
    );
}

#[test]
fn a_password_is_only_needed_if_opening_asks_for_it() {
    let encrypted = |user_password| {
        let mut document = Pdf::of([gray_page(5)]).finish();
        let id = Object::string_literal("0123456789abcdef");
        document.trailer.set("ID", vec![id.clone(), id]);
        let state = EncryptionState::try_from(EncryptionVersion::V2 {
            document: &document,
            owner_password: "propietario",
            user_password,
            key_length: 128,
            permissions: Permissions::PRINTABLE,
        })
        .unwrap();
        document.encrypt(&state).unwrap();
        save(document)
    };
    assert_rejected(&encrypted("secreta"), PdfFailure::Encrypted);
    // Solo tiene restricciones: se abre y se lee igual.
    let page = try_open(&encrypted(""), 300).unwrap().load(0).unwrap();
    assert_eq!(pixels(&page).3, Random(5).bytes(2_400));
}

/// PDFium se fía de `Count`, que puede no tener nada que ver con las páginas.
#[test]
fn the_declared_page_count_is_bounded() {
    let with_count = |count| save(Pdf::of([gray_page(1), gray_page(2)]).finish_with_count(count));
    assert_rejected(&with_count(1_000_000), PdfFailure::TooLarge);
    assert_rejected(&with_count(10_001), PdfFailure::TooLarge);
    let source = try_open(&with_count(10_000), 300).unwrap();
    assert_eq!(source.source.pages().len(), 10_000);
    assert!(source.load(1).is_ok());
    assert_eq!(source.load(2), Err(DAMAGED));
    assert_eq!(source.load(9_999), Err(DAMAGED));
}

/// Cada página falla sola. Un JPEG que PDFium no puede decodificar saldría en
/// blanco, y uno cortado, a medias: las dos cosas se detectan.
#[test]
fn a_damaged_page_does_not_affect_the_others() {
    let jpeg = Jpeg::noisy(40, 60, &[(1, 1); 3], &mut Random(3));
    let complete = jpeg.sequential();
    let cut = |file: &[u8], at: usize| file[..at].to_vec();
    let covered = |file: Vec<u8>| Page::covered(20.0, 30.0, jpeg_image(40, 60, "DeviceRGB", file));
    let mut pdf = Pdf::new();
    pdf.push(gray_page(1));
    pdf.push(covered(vec![0xFF, 0xD8, 1, 2, 3]));
    pdf.push(covered(cut(&complete, complete.len() / 2)));
    pdf.push(covered(cut(&complete, complete.len() / 2)).after("1 1 5 5 re f"));
    pdf.push(covered(complete.clone()));
    pdf.push(covered(jpeg.progressive(COLOR_PASSES)));
    pdf.pages.push(Object::Reference((9_999, 0)));
    pdf.push(gray_page(2));
    let source = open(pdf);
    assert_eq!(source.source.pages().len(), 8);
    for index in [1, 2, 3, 6] {
        assert_eq!(source.load(index), Err(DAMAGED), "{index}");
    }
    assert_eq!(pixels(&source.load(0).unwrap()).3, Random(1).bytes(2_400));
    for index in [4, 5] {
        assert_eq!(source.info(index).extraction, NATIVE, "{index}");
    }
    assert_eq!(pixels(&source.load(7).unwrap()).3, Random(2).bytes(2_400));
}

/// Cualquier byte cambiado y cualquier corte terminan en un resultado: un
/// pánico haría fallar la prueba y un fallo de PDFium cerraría el proceso.
#[test]
fn altered_documents_never_panic() {
    let mut random = Random(11);
    let valid = Pdf::of([
        gray_page(1),
        Page::new(20.0, 30.0, "BT /F 9 Tf 1 9 Td (texto) Tj ET 1 1 5 5 re f"),
    ])
    .bytes();
    let (mut opened, mut loaded, mut failed) = (0, 0, 0);
    let mut load_all = |bytes: Vec<u8>| {
        if let Ok(source) = open_reader(io::Cursor::new(bytes), 72, LIMITS) {
            opened += 1;
            for page in source.pages().iter().take(4) {
                match source.load(page) {
                    Ok(_) => loaded += 1,
                    Err(_) => failed += 1,
                }
            }
        }
    };
    for _ in 0..60 {
        load_all(valid[..random.below(valid.len())].to_vec());
    }
    for _ in 0..200 {
        let mut bytes = valid.clone();
        for _ in 0..4 {
            let at = random.below(bytes.len());
            bytes[at] = random.next() as u8;
        }
        load_all(bytes);
    }
    // Si casi nada se abriera, la prueba no comprobaría nada.
    assert!(opened >= 150 && loaded >= 300 && failed >= 10);
}

#[test]
fn opening_can_be_cancelled() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("1.pdf");
    // Más de dos bloques de la huella.
    let mut bytes = Pdf::of([gray_page(1)]).bytes();
    bytes.resize(3 << 20, b'\n');
    fs::write(&path, bytes).unwrap();
    let ingestor = LocalIngestor::with_pdfium(library());
    for allowed in [0, 2] {
        let calls = Cell::new(0);
        let cancelled = || calls.replace(calls.get() + 1) == allowed;
        assert_eq!(
            ingestor.open(&request(&path, 300), &cancelled).err(),
            Some(IngestError::Cancelled)
        );
        assert_eq!(calls.get(), allowed + 1);
    }
}

#[test]
fn the_file_cannot_change_while_it_is_open() {
    let source = open(Pdf::of([gray_page(1)]));
    assert!(fs::File::options().write(true).open(&source.path).is_err());
    assert!(fs::remove_file(&source.path).is_err());
    assert!(fs::rename(&source.path, source.path.with_extension("otro")).is_err());
    assert!(source.load(0).is_ok());

    // Al cerrarlo se puede sustituir, y es otro documento.
    let Opened {
        source: document,
        path,
        _folder,
    } = source;
    let before = document.document_fingerprint();
    drop(document);
    fs::File::options()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    let ingestor = LocalIngestor::with_pdfium(library());
    let reopened = ingestor.open(&request(&path, 300), &|| false).unwrap();
    assert_ne!(reopened.document_fingerprint(), before);
}

/// Archivo que deja de poder leerse, como en una unidad de red.
struct Unplugged {
    file: io::Cursor<Vec<u8>>,
    is_unplugged: Arc<AtomicBool>,
    fails_to_seek: bool,
}

impl Unplugged {
    fn check(&self, fails: bool) -> io::Result<()> {
        if fails && self.is_unplugged.load(Relaxed) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

impl Read for Unplugged {
    fn read(&mut self, block: &mut [u8]) -> io::Result<usize> {
        self.check(!self.fails_to_seek)?;
        self.file.read(block)
    }
}

impl Seek for Unplugged {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.check(self.fails_to_seek)?;
        self.file.seek(position)
    }
}

#[test]
fn a_read_failure_is_of_the_source_and_not_a_blank_page() {
    check_read_failure(false);
    check_read_failure(true);
}

fn check_read_failure(fails_to_seek: bool) {
    let open = |is_unplugged: &Arc<AtomicBool>| {
        let reader = Unplugged {
            file: io::Cursor::new(Pdf::of([1, 2, 3].map(gray_page)).bytes()),
            is_unplugged: Arc::clone(is_unplugged),
            fails_to_seek,
        };
        open_reader(reader, 300, LIMITS)
    };
    let failure = IngestError::UnreadableSource(AdapterFailure::Timeout);

    let is_unplugged = Arc::new(AtomicBool::new(true));
    assert_eq!(open(&is_unplugged).err(), Some(failure));

    is_unplugged.store(false, Relaxed);
    let source = open(&is_unplugged).unwrap();
    let page = |index: usize| source.load(&source.pages()[index]);
    assert!(page(0).is_ok());
    is_unplugged.store(true, Relaxed);
    assert_eq!(page(1), Err(failure));
    // Aunque vuelva: PDFium ya ha guardado que faltaban objetos.
    is_unplugged.store(false, Relaxed);
    assert_eq!(page(1), Err(failure));
    assert_eq!(page(2), Err(failure));
}

/// Varios hilos con dos documentos a la vez, y todos cargan todas las páginas.
#[test]
fn pages_can_be_loaded_from_several_threads() {
    let document = |seed: u64| {
        let mut pdf = Pdf::new();
        for index in 0..12 {
            let page = gray_page(seed + index);
            pdf.push(if index % 2 == 0 {
                page
            } else {
                page.after("BT /F 9 Tf 1 9 Td (texto) Tj ET")
            });
        }
        open(pdf)
    };
    let sources = [document(100), document(200)];
    let expected = sources
        .each_ref()
        .map(|source| (0..12).map(|index| source.load(index)).collect::<Vec<_>>());
    std::thread::scope(|scope| {
        for thread in 0..8 {
            let (sources, expected) = (&sources, &expected);
            scope.spawn(move || {
                for step in 0..24 {
                    let step = (step * 5 + thread) % 24;
                    let (document, index) = (step / 12, step % 12);
                    assert_eq!(sources[document].load(index), expected[document][index]);
                }
            });
        }
        // Mientras, otro documento se abre y se cierra.
        scope.spawn(|| {
            for _ in 0..10 {
                assert!(open(Pdf::of([gray_page(1)])).load(0).is_ok());
                assert_rejected(b"%PDF-1.7", PdfFailure::Damaged);
            }
        });
    });
}

#[test]
fn only_the_pinned_library_is_loaded() {
    let folder = tempfile::tempdir().unwrap();
    let missing = folder.path().join("pdfium.dll");
    let altered = folder.path().join("alterada.dll");
    let mut bytes = fs::read(library()).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    fs::write(&altered, bytes).unwrap();
    let pdf = folder.path().join("1.pdf");
    fs::write(&pdf, Pdf::of([gray_page(1)]).bytes()).unwrap();
    // Aunque la buena ya esté cargada en el proceso.
    drop(open(Pdf::of([gray_page(1)])));
    for (path, failure) in [
        (missing, PdfFailure::LibraryMissing),
        (altered, PdfFailure::LibraryInvalid),
        (folder.path().to_path_buf(), PdfFailure::LibraryInvalid),
        ("pdfium.dll".into(), PdfFailure::LibraryInvalid),
        // Se rechazan sin buscar el servidor, que no existe.
        (
            r"\\s.invalid\r\pdfium.dll".into(),
            PdfFailure::LibraryInvalid,
        ),
        (
            r"\\?\UNC\s.invalid\r\a.dll".into(),
            PdfFailure::LibraryInvalid,
        ),
    ] {
        let ingestor = LocalIngestor::with_pdfium(path);
        assert_eq!(
            ingestor.open(&request(&pdf, 300), &|| false).err(),
            Some(IngestError::Pdf(failure))
        );
    }
    // Una plataforma sin biblioteca fijada no carga ninguna.
    assert_eq!(
        verify(Some(&library()), None).err(),
        Some(PdfFailure::UnsupportedPlatform)
    );
    // Mientras se carga no se puede sustituir.
    let copy = folder.path().join("copia.dll");
    fs::copy(library(), &copy).unwrap();
    let verified = verify(Some(&copy), PDFIUM_SHA256).unwrap();
    assert!(fs::write(&copy, []).is_err());
    assert!(fs::remove_file(&copy).is_err());
    drop(verified);
}

/// El título del documento y el nombre del archivo no llegan a los errores.
#[test]
fn errors_do_not_show_the_document() {
    let mut pdf = Pdf::of([gray_page(1)]);
    let info = pdf.add(dictionary! { "Title" => Object::string_literal("centinela") });
    pdf.document.trailer.set("Info", info);
    pdf.pages.push(Object::Reference((9_999, 0)));
    let bytes = pdf.bytes();
    position(&bytes, b"centinela");
    let source = try_open(&bytes, 300).unwrap();
    let error = source.source.load(&source.source.pages()[1]).unwrap_err();
    assert!(!format!("{error} {error:?}").contains("centinela"));
}

/// Solo una ruta de una unidad: en una red, el bloqueo depende del servidor.
#[test]
fn network_and_device_paths_are_not_on_disk() {
    for (path, expected) in [
        (r"C:\a\pdfium.dll", true),
        (r"\\?\C:\a\pdfium.dll", true),
        (r"\\servidor\a\pdfium.dll", false),
        (r"\\?\UNC\servidor\a\pdfium.dll", false),
        (r"\\.\C:\a\pdfium.dll", false),
        (r"\\?\GLOBALROOT\Device\Mup\s\a.dll", false),
    ] {
        assert_eq!(is_on_disk(Path::new(path)), expected, "{path}");
        // Lo mismo si es a donde lleva la unidad asignada `Z:`.
        let real = local_path(Path::new(r"Z:\pdfium.dll"), |_| Ok(path.into()));
        assert_eq!(real.is_ok(), expected, "{path}");
    }
}

/// Un método de cifrado que PDFium no conoce tampoco se puede abrir.
#[test]
fn an_unknown_protection_is_told_as_encrypted() {
    let mut pdf = Pdf::of([gray_page(1)]);
    let entry = pdf.add(dictionary! { "Filter" => "Otro", "V" => 1, "R" => 2, "P" => -1 });
    pdf.document.trailer.set("Encrypt", entry);
    assert_rejected(&pdf.bytes(), PdfFailure::Encrypted);
}

/// El turno es lo que limita la memoria: sin él, el resultado sería el mismo.
#[test]
fn pages_and_openings_wait_for_their_turn() {
    let bytes = Pdf::of([gray_page(1)]).bytes();
    let open = || open_reader(io::Cursor::new(bytes.clone()), 72, LIMITS).unwrap();
    let source = open();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let held = turn();
        for is_page in [true, false] {
            let (sender, source, open) = (sender.clone(), &source, &open);
            scope.spawn(move || {
                if is_page {
                    source.load(&source.pages()[0]).unwrap();
                } else {
                    open();
                }
                sender.send(()).unwrap();
            });
        }
        let wait = std::time::Duration::from_millis(500);
        assert!(receiver.recv_timeout(wait).is_err());
        drop(held);
        receiver.recv().unwrap();
        receiver.recv().unwrap();
    });
}
