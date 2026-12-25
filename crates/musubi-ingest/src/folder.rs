//! Enumeración de la carpeta de entrada.

use std::cmp::Ordering;
use std::fs;
use std::path::Path;

use musubi_domain::stages::ingest::{IngestError, SourceLocator, SourcePage};

const PAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "jfif", "jpe", "webp"];
/// Imágenes conocidas que no se admiten: se rechazan para que no falte una
/// página sin aviso. No incluye los archivos de trabajo, como PSD.
const REJECTED_EXTENSIONS: [&str; 17] = [
    "tif", "tiff", "gif", "bmp", "dib", "avif", "heic", "heif", "jxl", "jp2", "j2k", "jpf", "jpx",
    "j2c", "jpc", "jpm", "apng",
];

/// Archivos regulares del nivel superior con extensión de página, en orden
/// natural por nombre. El desempate es el nombre completo.
///
/// Una carpeta con enlaces a imágenes o formatos conocidos no admitidos se
/// rechaza entera, con sus recuentos. Las subcarpetas y los demás archivos se
/// ignoran. Aquí solo cuenta la extensión: el contenido se comprueba al cargar.
pub(crate) fn enumerate(folder: &Path) -> Result<Vec<SourcePage>, IngestError> {
    let unreadable = |error: std::io::Error| IngestError::UnreadableSource(error.into());

    let mut pages = Vec::new();
    let (mut formats, mut links) = (0, 0);
    for entry in fs::read_dir(folder).map_err(unreadable)? {
        let entry = entry.map_err(unreadable)?;
        let path = entry.path();
        let has_extension = |expected: &[&str]| {
            path.extension().is_some_and(|extension| {
                expected
                    .iter()
                    .any(|expected| extension.eq_ignore_ascii_case(expected))
            })
        };
        let is_page = has_extension(&PAGE_EXTENSIONS);
        if !is_page && !has_extension(&REJECTED_EXTENSIONS) {
            continue;
        }

        // El tipo es el de la propia entrada: no sigue enlaces.
        let kind = entry.file_type().map_err(unreadable)?;
        if kind.is_symlink() {
            links += 1;
        } else if kind.is_file() {
            if is_page {
                pages.push((entry.file_name(), path));
            } else {
                formats += 1;
            }
        }
    }

    if formats > 0 || links > 0 {
        return Err(IngestError::UnsupportedImages { formats, links });
    }
    if pages.is_empty() {
        return Err(IngestError::NoPages);
    }

    pages.sort_unstable_by(|(left, _), (right, _)| {
        natural_order(&left.to_string_lossy(), &right.to_string_lossy())
            .then_with(|| left.cmp(right))
    });
    Ok((0..)
        .zip(pages)
        .map(|(index, (_, path))| SourcePage {
            index,
            locator: SourceLocator::File(path),
        })
        .collect())
}

/// Parte de un nombre. El orden de las variantes es el de sus caracteres.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Token<'a> {
    BeforeDigits(char),
    /// Cantidad de cifras y cifras, sin los ceros de delante: se comparan por
    /// su valor aunque no quepan en un entero.
    Number(usize, &'a str),
    AfterDigits(char),
}

/// Compara dos nombres con los números por su valor. Los espacios solo separan
/// números, y las mayúsculas van antes que las minúsculas.
///
/// Dos nombres pueden ser equivalentes sin ser iguales, como «07» y «7».
pub(crate) fn natural_order(left: &str, right: &str) -> Ordering {
    tokens(left).cmp(tokens(right))
}

fn tokens(name: &str) -> impl Iterator<Item = Token<'_>> {
    let mut rest = name;
    std::iter::from_fn(move || {
        rest = rest.trim_start();
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits > 0 {
            let number;
            (number, rest) = rest.split_at(digits);
            let number = number.trim_start_matches('0');
            return Some(Token::Number(number.len(), number));
        }
        let mut characters = rest.chars();
        let character = characters.next()?;
        rest = characters.as_str();
        Some(if character < '0' {
            Token::BeforeDigits(character)
        } else {
            Token::AfterDigits(character)
        })
    })
}
