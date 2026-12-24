mod image_page;
mod png_page;

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub use image_page::read_image_page;
pub use png_page::{PngPage, read_png_page};

/// Lee una página admitida y devuelve su representación normalizada.
pub fn read_page(path: &std::path::Path) -> Result<PngPage, IngestError> {
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
    {
        read_png_page(path)
    } else {
        read_image_page(path)
    }
}

#[derive(Debug, Error)]
pub enum IngestError {
    #[error("No se pudo listar la carpeta {path}")]
    ReadFolder {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("No se pudo leer una entrada de la carpeta {path}")]
    ReadEntry {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("No se pudo comprobar el tipo de archivo de {path}")]
    ReadFileType {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("La carpeta {path} no contiene páginas PNG")]
    NoPngPages { path: PathBuf },
    #[error("No se pudo leer la página {path}")]
    ReadPage {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("La página {path} está dañada o no es un PNG válido")]
    DecodePage {
        path: PathBuf,
        #[source]
        source: png::DecodingError,
    },
    #[error("La página {path} no se pudo decodificar")]
    ImageDecode {
        path: PathBuf,
        #[source]
        source: image::ImageError,
    },
    #[error("La página {path} no se pudo normalizar")]
    ImageEncode {
        path: PathBuf,
        #[source]
        source: image::ImageError,
    },
    #[error("La página {path} usa una variante de imagen no admitida")]
    UnsupportedImage { path: PathBuf },
    #[error("La página {path} supera el tamaño admitido")]
    PageTooLarge { path: PathBuf },
}

/// Contenido de una carpeta de entrada: páginas utilizables y recuento de lo
/// que parecía una página y se omitió.
#[derive(Clone, PartialEq, Eq)]
pub struct PngFolder {
    /// Rutas de las páginas, en orden de lectura. Vacío si solo hay
    /// imágenes omitidas.
    pub pages: Vec<PathBuf>,
    /// Archivos de formatos conocidos que no se admiten.
    pub skipped_formats: usize,
    /// Enlaces con nombre de imagen omitidos, sin comprobar su destino.
    pub skipped_links: usize,
}

/// Solo muestra recuentos: las rutas y los nombres de archivo son privados.
impl fmt::Debug for PngFolder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PngFolder")
            .field("pages", &self.pages.len())
            .field("skipped_formats", &self.skipped_formats)
            .field("skipped_links", &self.skipped_links)
            .finish()
    }
}

/// Enumera archivos PNG/JPG/JPEG/WEBP regulares del nivel superior en orden
/// natural por nombre y cuenta formatos conocidos no admitidos y enlaces.
/// No decodifica las páginas.
///
/// Los formatos se reconocen por la extensión. Las carpetas y los archivos que
/// no son imágenes no se cuentan.
pub fn scan_png_folder(input: &Path) -> Result<PngFolder, IngestError> {
    let entries = fs::read_dir(input).map_err(|source| IngestError::ReadFolder {
        path: input.to_path_buf(),
        source,
    })?;

    let mut pages = Vec::new();
    let mut skipped_formats = 0;
    let mut skipped_links = 0;
    for entry in entries {
        let entry = entry.map_err(|source| IngestError::ReadEntry {
            path: input.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let has_extension = |expected: &str| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case(expected))
        };
        let is_page = ["png", "jpg", "jpeg", "webp"]
            .into_iter()
            .any(has_extension);
        let is_rejected = ["tif", "tiff", "gif", "bmp", "avif"]
            .into_iter()
            .any(has_extension);
        if !is_page && !is_rejected {
            continue;
        }

        // El tipo es el de la propia entrada: no sigue enlaces.
        let kind = entry
            .file_type()
            .map_err(|source| IngestError::ReadFileType {
                path: path.clone(),
                source,
            })?;
        if kind.is_symlink() {
            skipped_links += 1;
        } else if kind.is_file() {
            if is_page {
                pages.push((entry.file_name(), path));
            } else if is_rejected {
                skipped_formats += 1;
            }
        }
    }

    if pages.is_empty() && skipped_formats == 0 && skipped_links == 0 {
        return Err(IngestError::NoPngPages {
            path: input.to_path_buf(),
        });
    }

    pages.sort_unstable_by(|(left, _), (right, _)| {
        natord::compare(&left.to_string_lossy(), &right.to_string_lossy())
            .then_with(|| left.cmp(right))
    });
    Ok(PngFolder {
        pages: pages.into_iter().map(|(_, path)| path).collect(),
        skipped_formats,
        skipped_links,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn lists_png_pages_in_natural_order_with_a_stable_tie_break() {
        let input = tempfile::tempdir().unwrap();
        for name in [
            "page10.PNG",
            "page2.png",
            "page 2.png",
            "page1.png",
            "notes.txt",
        ] {
            fs::write(input.path().join(name), []).unwrap();
        }
        fs::create_dir(input.path().join("page3.png")).unwrap();
        fs::write(input.path().join("page3.png/nested.png"), []).unwrap();

        assert_eq!(
            scan_png_folder(input.path()).unwrap(),
            PngFolder {
                pages: ["page1.png", "page 2.png", "page2.png", "page10.PNG"]
                    .map(|name| input.path().join(name))
                    .to_vec(),
                skipped_formats: 0,
                skipped_links: 0,
            }
        );
    }

    #[test]
    fn counts_images_in_other_formats_and_links_that_are_skipped() {
        let input = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("page9.png"), []).unwrap();
        for name in [
            "page10.png",
            "page2.png",
            "page3.jpg",
            "page4.JPEG",
            "page5.webp",
            "page11.tiff",
            "page12.gif",
            "page13.bmp",
            "page14.avif",
            "Thumbs.db",
            "notes.txt",
            "jpg",
        ] {
            fs::write(input.path().join(name), []).unwrap();
        }
        for name in ["page6.jpg", "extras"] {
            fs::create_dir(input.path().join(name)).unwrap();
            fs::write(input.path().join(name).join("nested.webp"), []).unwrap();
        }
        link(&input.path().join("page7.png"), outside.path());
        link(
            &input.path().join("page8.JPG"),
            &outside.path().join("missing"),
        );
        link(&input.path().join("chapter"), outside.path());

        assert_eq!(
            scan_png_folder(input.path()).unwrap(),
            PngFolder {
                pages: [
                    "page2.png",
                    "page3.jpg",
                    "page4.JPEG",
                    "page5.webp",
                    "page10.png"
                ]
                .map(|name| input.path().join(name))
                .to_vec(),
                skipped_formats: 4,
                skipped_links: 2,
            }
        );
    }

    #[test]
    fn folders_with_only_skipped_images_report_how_many_there_are() {
        let formats = tempfile::tempdir().unwrap();
        for name in ["page1.tiff", "page2.bmp"] {
            fs::write(formats.path().join(name), []).unwrap();
        }
        let links = tempfile::tempdir().unwrap();
        link(&links.path().join("page1.png"), formats.path());

        for (input, skipped_formats, skipped_links) in [(&formats, 2, 0), (&links, 0, 1)] {
            assert_eq!(
                scan_png_folder(input.path()).unwrap(),
                PngFolder {
                    pages: Vec::new(),
                    skipped_formats,
                    skipped_links,
                }
            );
        }
    }

    #[test]
    fn debug_shows_counts_without_paths_or_file_names() {
        let folder = PngFolder {
            pages: ["pagina-centinela-1.png", "pagina-centinela-2.png"]
                .map(|name| Path::new("carpeta-centinela").join(name))
                .to_vec(),
            skipped_formats: 3,
            skipped_links: 4,
        };
        for shown in [format!("{folder:?}"), format!("{folder:#?}")] {
            assert!(!shown.contains("centinela"), "{shown}");
        }
        assert_eq!(
            format!("{folder:?}"),
            "PngFolder { pages: 2, skipped_formats: 3, skipped_links: 4 }"
        );
    }

    #[test]
    fn distinguishes_missing_folders_from_folders_without_images() {
        let input = tempfile::tempdir().unwrap();
        fs::write(input.path().join("notes.txt"), []).unwrap();
        fs::create_dir(input.path().join("page1.jpg")).unwrap();
        let missing = input.path().join("missing");
        assert!(matches!(
            scan_png_folder(input.path()),
            Err(IngestError::NoPngPages { .. })
        ));
        assert!(matches!(
            scan_png_folder(&missing),
            Err(IngestError::ReadFolder { .. })
        ));
    }
}
