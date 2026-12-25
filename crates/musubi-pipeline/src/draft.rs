//! Borrador compuesto con las páginas guardadas en el proyecto (§6.6, §6.8).

use std::iter;
use std::path::{Path, PathBuf};

use musubi_domain::PageContent;
use musubi_store::{Project, StoreError};
use musubi_typeset::{DraftLabel, DraftPage, write_draft};

use crate::cancel::CancellationToken;
use crate::error::{ExportFailure, PipelineError};
use crate::import::check_no_missing_pages;

/// Ruta en la que se guarda el borrador que se pide como `output`. No consulta
/// el sistema de archivos.
pub fn draft_output_path(output: &Path) -> Result<PathBuf, PipelineError> {
    Ok(musubi_typeset::draft_output_path(output)?)
}

/// Comprueba la ruta de un borrador sin escribir nada.
pub fn check_draft_output(output: &Path) -> Result<(), PipelineError> {
    draft_output_path(output)?;
    match output.parent() {
        Some(folder) if !folder.as_os_str().is_empty() && !folder.is_dir() => {
            Err(PipelineError::Export(ExportFailure::MissingFolder))
        }
        _ => Ok(()),
    }
}

/// Compone un borrador con las imágenes de origen del proyecto, cada una con
/// su huella comprobada y leída cuando le toca, y las etiquetas que devuelva
/// `labels`. No cambia el proyecto. Si se cancela no deja ningún archivo.
///
/// Si quedan páginas por importar devuelve
/// [`PipelineError::IncompleteImport`]: el borrador no saldría completo (§6.3).
///
/// Bloquea mientras lee y compone. Desde código asíncrono debe llamarse en
/// `spawn_blocking`.
pub fn export_draft(
    project: &Project,
    output: &Path,
    cancel: &CancellationToken,
    mut labels: impl FnMut(&PageContent) -> Vec<DraftLabel>,
) -> Result<PathBuf, PipelineError> {
    check_no_missing_pages(project)?;
    let (mut content, _) = project.load()?;
    content.pages.sort_by_key(|page| page.page.number());
    let _span = tracing::debug_span!("pipeline.draft", chapter = %content.chapter.id).entered();
    let pages = (1..).zip(&content.pages).map(|(number, page)| {
        if cancel.is_cancelled() {
            return Err(PipelineError::Cancelled);
        }
        let _span = tracing::debug_span!("pipeline.draft.page", page = %page.page.id()).entered();
        let image = project
            .read_asset(page.page.source())
            .map_err(|error| match error {
                StoreError::MissingAsset | StoreError::CorruptAsset | StoreError::InvalidAsset => {
                    PipelineError::Export(ExportFailure::SourceUnavailable { page: number })
                }
                other => other.into(),
            })?;
        Ok(DraftPage {
            image,
            labels: labels(page),
        })
    });
    // Última comprobación, ya con todas las páginas y antes de guardar.
    let last = iter::once_with(|| cancel.is_cancelled())
        .filter(|cancelled| *cancelled)
        .map(|_| Err(PipelineError::Cancelled));
    write_draft(pages.chain(last), output)
}
