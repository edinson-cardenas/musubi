use std::fs;
use std::path::{Path, PathBuf};

use musubi_domain::Fingerprint;
use musubi_domain::stages::ingest::{
    IngestError, IngestOptions, IngestRequest, IngestSource, Ingestor, OpenedSource, PdfFailure,
    ProfileOutcome, SourceLocator, SourcePage, UnsupportedVariant,
};
use sha2::{Digest, Sha256};

use super::*;
use crate::LocalIngestor;
use crate::folder::natural_order;

/// Enlace a una carpeta, que puede no existir: unión en Windows, porque no
/// requiere privilegios, y enlace simbólico en Unix.
fn link(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let created = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([link, target])
            .output()
            .unwrap();
        assert!(created.status.success(), "{created:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

fn request(folder: &Path) -> IngestRequest {
    IngestRequest {
        source: IngestSource::ImageFolder(folder.to_path_buf()),
        options: IngestOptions::default(),
    }
}

fn open(folder: &Path) -> Result<Box<dyn OpenedSource>, IngestError> {
    LocalIngestor::default().open(&request(folder), &|| false)
}

fn enumerate(folder: &Path) -> Result<Vec<SourcePage>, IngestError> {
    open(folder).map(|source| source.pages().to_vec())
}

/// Abre una carpeta, a la que añade una página si no tiene ninguna.
fn opened(folder: &Path) -> Box<dyn OpenedSource> {
    if let Err(IngestError::NoPages) = enumerate(folder) {
        fs::write(folder.join("0.png"), []).unwrap();
    }
    open(folder).unwrap()
}

fn page(index: u32, path: PathBuf) -> SourcePage {
    SourcePage {
        index,
        locator: SourceLocator::File(path),
    }
}

#[test]
fn pages_of_every_format_follow_natural_order_with_a_stable_tie_break() {
    let input = tempfile::tempdir().unwrap();
    for name in [
        "page10.PNG",
        "page2.png",
        "page 2.png",
        "page1.webp",
        "page3.jpg",
        "page4.JPEG",
        "page07.jfif",
        "page008.JPE",
        "notes.txt",
        "Thumbs.db",
        "jpg",
    ] {
        fs::write(input.path().join(name), []).unwrap();
    }
    fs::create_dir(input.path().join("page5.png")).unwrap();
    fs::write(input.path().join("page5.png/nested.png"), []).unwrap();

    let expected: Vec<_> = (0..)
        .zip([
            "page1.webp",
            "page 2.png",
            "page2.png",
            "page3.jpg",
            "page4.JPEG",
            "page07.jfif",
            "page008.JPE",
            "page10.PNG",
        ])
        .map(|(index, name)| page(index, input.path().join(name)))
        .collect();
    assert_eq!(enumerate(input.path()), Ok(expected));
}

/// El orden natural no distingue los espacios: con muchos nombres equivalentes
/// el resultado dependería del sistema de archivos y del algoritmo.
#[test]
fn equivalent_names_are_ordered_by_their_exact_name() {
    let input = tempfile::tempdir().unwrap();
    let names = |number: &str| -> Vec<String> {
        (0..40)
            .rev()
            .map(|spaces| format!("p{}{number}.png", " ".repeat(spaces)))
            .collect()
    };
    let expected = [names("2"), names("10")].concat();
    for name in &expected {
        fs::write(input.path().join(name), []).unwrap();
    }
    let actual: Vec<_> = enumerate(input.path())
        .unwrap()
        .into_iter()
        .map(|page| page.locator)
        .collect();
    let expected: Vec<_> = expected
        .iter()
        .map(|name| SourceLocator::File(input.path().join(name)))
        .collect();
    assert_eq!(actual, expected);
}

/// Listas ya ordenadas, con las que se comparan todas las parejas.
#[test]
fn numbers_are_ordered_by_their_value() {
    let huge = |last: &str| format!("p{}{last}", "9".repeat(400));
    for names in [
        &["1", "2", "07", "10"].map(String::from)[..],
        &["pag 1", "pag 07", "pag 10", "pag 011", "pag 100"].map(String::from),
        &["1.9", "1.10", "2.0001", "2.2"].map(String::from),
        &["c0", "c00a", "c1", "c01a", "c2"].map(String::from),
        &["-1", "1", "A1", "a", "a1", "a1b", "b", "é1"].map(String::from),
        // Los espacios separan números, pero no cuentan.
        &["1 2", "1 10", "12"].map(String::from),
        // Más cifras que cualquier entero.
        &[huge("1"), huge("2"), huge("10")],
        &["18446744073709551615", "018446744073709551616"].map(String::from),
    ] {
        for (index, left) in names.iter().enumerate() {
            assert!(natural_order(left, left).is_eq(), "{left}");
            for right in &names[index + 1..] {
                assert!(natural_order(left, right).is_lt(), "{left} {right}");
                assert!(natural_order(right, left).is_gt(), "{left} {right}");
            }
        }
    }
    for (left, right) in [("7", "007"), ("a 7", "a7"), ("0", "000")] {
        assert!(natural_order(left, right).is_eq(), "{left} {right}");
    }
}

/// Todas las cadenas de hasta tres de estos caracteres. Si comparar cualquier
/// pareja equivale a comparar sus puestos en la lista ordenada, el orden es
/// total: antisimétrico y transitivo, también entre nombres equivalentes.
#[test]
fn the_natural_order_is_total() {
    let mut names = vec![String::new()];
    for length in 1..=3 {
        let shorter: Vec<_> = names
            .iter()
            .filter(|name| name.chars().count() == length - 1)
            .cloned()
            .collect();
        for name in shorter {
            names.extend(['0', '1', '9', 'a', ' ', '.', 'é'].map(|last| format!("{name}{last}")));
        }
    }
    assert_eq!(names.len(), 1 + 7 + 49 + 343);
    names.sort_by(|left, right| natural_order(left, right));

    let mut rank = 0;
    let mut ranked = vec![(0, names[0].as_str())];
    for pair in names.windows(2) {
        rank += usize::from(natural_order(&pair[0], &pair[1]).is_ne());
        ranked.push((rank, &pair[1]));
    }
    for (left_rank, left) in &ranked {
        for (right_rank, right) in &ranked {
            assert_eq!(
                natural_order(left, right),
                left_rank.cmp(right_rank),
                "{left:?} {right:?}"
            );
        }
    }
}

#[test]
fn unsupported_images_and_links_reject_the_folder_with_their_counts() {
    let input = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    for name in ["1.png", "2.tiff", "3.TIF", "4.gif", "5.bmp", "6.avif"] {
        fs::write(input.path().join(name), []).unwrap();
    }
    fs::create_dir(input.path().join("7.gif")).unwrap();
    link(&input.path().join("8.png"), outside.path());
    link(&input.path().join("9.JPG"), &outside.path().join("missing"));
    link(&input.path().join("chapter"), outside.path());

    assert_eq!(
        enumerate(input.path()),
        Err(IngestError::UnsupportedImages {
            formats: 5,
            links: 2
        })
    );
}

/// Cada extensión por separado, porque un olvido dejaría una página fuera sin
/// aviso. Los archivos de trabajo no son páginas.
#[test]
fn every_known_image_extension_is_counted() {
    for extension in [
        "tif", "tiff", "gif", "bmp", "dib", "avif", "heic", "heif", "jxl", "jp2", "j2k", "jpf",
        "jpx", "j2c", "jpc", "jpm", "apng", "TIF", "Heic",
    ] {
        let input = tempfile::tempdir().unwrap();
        fs::write(input.path().join("1.png"), []).unwrap();
        fs::write(input.path().join(format!("2.{extension}")), []).unwrap();
        assert_eq!(
            enumerate(input.path()),
            Err(IngestError::UnsupportedImages {
                formats: 1,
                links: 0
            }),
            "{extension}"
        );
    }
    let input = tempfile::tempdir().unwrap();
    fs::write(input.path().join("1.png"), []).unwrap();
    fs::write(input.path().join("1.psd"), []).unwrap();
    assert_eq!(enumerate(input.path()).map(|pages| pages.len()), Ok(1));
}

/// Sin páginas admitidas, un rechazo no se confunde con una carpeta vacía.
#[test]
fn folders_with_only_rejected_images_are_not_reported_as_empty() {
    let formats = tempfile::tempdir().unwrap();
    fs::write(formats.path().join("1.bmp"), []).unwrap();
    let links = tempfile::tempdir().unwrap();
    link(&links.path().join("1.webp"), formats.path());
    for (input, formats, links) in [(&formats, 1, 0), (&links, 0, 1)] {
        assert_eq!(
            enumerate(input.path()),
            Err(IngestError::UnsupportedImages { formats, links })
        );
    }
}

#[test]
fn missing_folders_are_distinguished_from_folders_without_images() {
    let input = tempfile::tempdir().unwrap();
    fs::write(input.path().join("notes.txt"), []).unwrap();
    fs::create_dir(input.path().join("1.jpg")).unwrap();
    assert_eq!(enumerate(input.path()), Err(IngestError::NoPages));
    assert_eq!(
        enumerate(&input.path().join("missing")),
        Err(IngestError::UnreadableSource(AdapterFailure::Unavailable))
    );
}

#[test]
fn a_folder_has_no_document_and_does_not_load_pdf_pages() {
    let input = tempfile::tempdir().unwrap();
    let source = opened(input.path());
    assert_eq!(source.document_fingerprint(), None);
    let page = SourcePage {
        index: 0,
        locator: SourceLocator::PdfPage(0),
    };
    assert_eq!(
        source.load(&page),
        Err(IngestError::UnreadableSource(AdapterFailure::Unavailable))
    );
}

#[test]
fn a_pdf_needs_the_library() {
    let input = tempfile::tempdir().unwrap();
    let path = input.path().join("chapter.pdf");
    fs::write(&path, b"%PDF-1.7").unwrap();
    let request = IngestRequest {
        source: IngestSource::Pdf(path),
        options: IngestOptions::default(),
    };
    let error = LocalIngestor::default().open(&request, &|| false).err();
    assert_eq!(error, Some(IngestError::Pdf(PdfFailure::LibraryMissing)));
}

/// El criterio de cierre del plan: nombres no consecutivos, formatos
/// mezclados, color y gris. La extensión no decide el formato.
#[test]
fn a_mixed_folder_is_enumerated_and_loaded() {
    let input = tempfile::tempdir().unwrap();
    let color = [200, 100, 50];
    let files = [
        (
            "3.png",
            Png::new(1, 1, RGB, 8, color.to_vec()).bytes(),
            PixelFormat::Rgb8,
        ),
        (
            "7.jpeg",
            Jpeg::flat(1, 1, 1, |_, _, _| 77).sequential(),
            PixelFormat::Gray8,
        ),
        ("20.jpg", webp_lossless(1, 1, &color), PixelFormat::Rgb8),
        (
            "100.webp",
            Png::new(1, 1, GRAY, 8, vec![9]).bytes(),
            PixelFormat::Gray8,
        ),
    ];
    for (name, bytes, _) in &files {
        fs::write(input.path().join(name), bytes).unwrap();
    }

    let source = open(input.path()).unwrap();
    let pages = source.pages();
    assert_eq!(pages.len(), files.len());
    for (page, (name, bytes, format)) in pages.iter().zip(&files) {
        assert_eq!(
            page.locator,
            SourceLocator::File(input.path().join(name)),
            "{name}"
        );
        let loaded = source.load(page).unwrap();
        assert_eq!(loaded.image.as_image().format(), *format, "{name}");
        assert_eq!(
            loaded.source_fingerprint,
            Fingerprint::from_bytes(Sha256::digest(bytes).into()),
            "{name}"
        );
        assert_eq!(loaded.profile, ProfileOutcome::None);
        assert_eq!(loaded.pdf, None);
    }
}

/// La huella es la del archivo, también de los bytes que no son imagen.
#[test]
fn the_fingerprint_covers_every_byte_of_the_file() {
    let mut bytes = Png::new(1, 1, GRAY, 8, vec![0]).bytes();
    let plain = load(&bytes).unwrap();
    bytes.extend_from_slice(b"abc");
    let extended = load(&bytes).unwrap();
    assert_eq!(plain.image, extended.image);
    assert_ne!(plain.source_fingerprint, extended.source_fingerprint);
    // SHA-256 de «abc» (FIPS 180-2).
    assert_eq!(
        Fingerprint::from_bytes(Sha256::digest(b"abc").into()).to_hex(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn load_errors_carry_the_page_index_and_never_the_path() {
    let input = tempfile::tempdir().unwrap();
    let source = opened(input.path());
    let damaged = input.path().join("centinela.png");
    fs::write(&damaged, b"texto").unwrap();
    let gif = input.path().join("centinela-2.png");
    fs::write(&gif, b"GIF89a").unwrap();
    for (path, failure) in [
        (damaged, DAMAGED),
        (gif, PageFailure::Unsupported(UnsupportedVariant::Format)),
        (
            input.path().join("centinela-3.png"),
            PageFailure::Unreadable(AdapterFailure::Unavailable),
        ),
    ] {
        let error = source.load(&page(41, path)).unwrap_err();
        assert_eq!(error, IngestError::Page { index: 41, failure });
        assert!(!format!("{error} {error:?}").contains("centinela"));
    }
    // Una carpeta no es una página, aunque el sistema permita abrirla.
    assert!(matches!(
        source.load(&page(0, input.path().to_path_buf())),
        Err(IngestError::Page {
            failure: PageFailure::Unreadable(_),
            ..
        })
    ));
}

/// El archivo grande está vacío: si se leyera, el error sería otro.
#[test]
fn files_over_the_limit_are_rejected_without_reading_them() {
    let input = tempfile::tempdir().unwrap();
    let path = input.path().join("1.png");
    let file = fs::File::create(&path).unwrap();
    file.set_len(128 * 1024 * 1024 + 1).unwrap();
    assert_eq!(
        opened(input.path()).load(&page(0, path)),
        Err(IngestError::Page {
            index: 0,
            failure: PageFailure::TooLarge
        })
    );
}

#[test]
fn the_file_limit_is_inclusive() {
    let input = tempfile::tempdir().unwrap();
    let path = input.path().join("1.png");
    let bytes = Png::new(1, 1, GRAY, 8, vec![0]).bytes();
    fs::write(&path, &bytes).unwrap();
    for (file, expected) in [
        (bytes.len(), None),
        (bytes.len() - 1, Some(PageFailure::TooLarge)),
    ] {
        let limits = Limits { file, ..LIMITS };
        assert_eq!(
            page::load(&path, DEFAULT_INGEST_DPI, &limits).err(),
            expected
        );
    }
}
