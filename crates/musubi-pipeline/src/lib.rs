use musubi_ingest::{IngestError, read_png_folder};
use musubi_typeset::{DraftError, DraftPage, write_draft};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub use musubi_typeset::DraftLabel;

#[derive(Debug, Error)]
pub enum PipelineError {
    #[error("No se pudieron reunir las páginas PNG")]
    Ingest(#[from] IngestError),
    #[error("No se pudo preparar el directorio del proyecto")]
    Project(#[source] std::io::Error),
    #[error("No se pudo exportar el borrador")]
    Export(#[from] DraftError),
}

/// Organiza el recorrido local de S0.3. El proyecto todavía solo contiene un
/// directorio. La persistencia y reanudación comienzan en S1.
pub fn run_draft(
    project: &Path,
    input: &Path,
    output: &Path,
    mut labels_for_page: impl FnMut(&Path) -> Vec<DraftLabel>,
) -> Result<PathBuf, PipelineError> {
    let images = read_png_folder(input)?;
    fs::create_dir_all(project).map_err(PipelineError::Project)?;

    let pages: Vec<_> = images
        .into_iter()
        .map(|image_path| DraftPage {
            labels: labels_for_page(&image_path),
            image_path,
        })
        .collect();

    Ok(write_draft(&pages, output)?)
}
