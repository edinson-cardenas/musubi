use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use thiserror::Error;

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
}

/// Enumera archivos PNG regulares del nivel superior en orden natural por nombre.
/// La decodificación de cada página se realiza después de enumerar las rutas.
pub fn read_png_folder(input: &Path) -> Result<Vec<PathBuf>, IngestError> {
    let entries = fs::read_dir(input).map_err(|source| IngestError::ReadFolder {
        path: input.to_path_buf(),
        source,
    })?;

    let mut pages = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| IngestError::ReadEntry {
            path: input.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if !path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
        {
            continue;
        }

        let kind = entry
            .file_type()
            .map_err(|source| IngestError::ReadFileType {
                path: path.clone(),
                source,
            })?;
        if kind.is_file() {
            pages.push((entry.file_name(), path));
        }
    }

    if pages.is_empty() {
        return Err(IngestError::NoPngPages {
            path: input.to_path_buf(),
        });
    }

    pages.sort_unstable_by(|(left, _), (right, _)| {
        natord::compare(&left.to_string_lossy(), &right.to_string_lossy())
            .then_with(|| left.cmp(right))
    });
    Ok(pages.into_iter().map(|(_, path)| path).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let paths = read_png_folder(input.path()).unwrap();
        assert_eq!(
            paths,
            ["page1.png", "page 2.png", "page2.png", "page10.PNG"]
                .map(|name| input.path().join(name))
        );
    }

    #[test]
    fn distinguishes_missing_folders_from_folders_without_png_pages() {
        let input = tempfile::tempdir().unwrap();
        assert!(matches!(
            read_png_folder(input.path()),
            Err(IngestError::NoPngPages { .. })
        ));
        assert!(matches!(
            read_png_folder(&input.path().join("missing")),
            Err(IngestError::ReadFolder { .. })
        ));
    }
}
