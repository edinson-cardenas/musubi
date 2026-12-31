//! Instalación de los modelos desde Desktop, con el mismo instalador que
//! `musubi init-models` (Apéndice B).
//!
//! Es lo único que Desktop descarga, y solo si el usuario lo acepta después de ver
//! cuánto ocupa y con qué licencias. Todo aquí bloquea.

use std::io::Read;

use musubi_pipeline::{
    CancellationToken, Download, InstallError, InstallEvent, InstallFailure, MissingModel,
    ModelFolder, https_source,
};

use crate::detecting::model_folder;
use crate::dto::{InstallStep, ModelItem, ModelsView};
use crate::error::CommandError;

/// En una compilación de depuración, carpeta de la que se copian los modelos en
/// vez de descargarlos. La usan las pruebas de extremo a extremo.
#[cfg(debug_assertions)]
const DEBUG_SOURCE: &str = "MUSUBI_DESKTOP_MODEL_SOURCE";

const MEGABYTE: u64 = 1_000_000;

type Body = Box<dyn Read>;

/// Qué falta por instalar. Es rápido, pero no nota un archivo dañado.
pub fn read() -> Result<ModelsView, CommandError> {
    view(folder()?.missing_models())
}

/// Lo que se descargará si el usuario acepta, también lo dañado. `None` si se canceló.
pub fn plan(cancel: &CancellationToken) -> Result<Option<ModelsView>, CommandError> {
    unless_cancelled(view(folder()?.models_to_install(cancel)), cancel)
}

/// Instala lo que falte o esté dañado. `None` si se canceló.
pub fn install(
    cancel: &CancellationToken,
    on_progress: impl FnMut(InstallStep),
) -> Result<Option<()>, CommandError> {
    let mut download = https_source();
    let source = |wanted: Download<'_>| -> Result<Body, InstallError> {
        #[cfg(debug_assertions)]
        if let Some(folder) = std::env::var_os(DEBUG_SOURCE) {
            let file = std::fs::File::open(std::path::Path::new(&folder).join(wanted.id));
            let failure = InstallFailure::Connection;
            return file
                .map(|file| Box::new(file) as Body)
                .map_err(|_| InstallError::new(failure, "falta el archivo de la prueba"));
        }
        Ok(Box::new(download(wanted)?))
    };
    install_from(&folder()?, source, cancel, on_progress)
}

fn install_from(
    folder: &ModelFolder,
    source: impl FnMut(Download<'_>) -> Result<Body, InstallError>,
    cancel: &CancellationToken,
    mut on_progress: impl FnMut(InstallStep),
) -> Result<Option<()>, CommandError> {
    let mut last = None;
    let installed = folder.install_models(source, cancel, |event| {
        let InstallEvent::Received { bytes, total } = event else {
            return;
        };
        let step = InstallStep {
            settled: megabytes(bytes),
            total: megabytes(total),
        };
        if last != Some(step) {
            last = Some(step);
            on_progress(step);
        }
    });
    unless_cancelled(installed.map_err(explain), cancel)
}

fn unless_cancelled<T>(
    result: Result<T, CommandError>,
    cancel: &CancellationToken,
) -> Result<Option<T>, CommandError> {
    match result {
        Err(_) if cancel.is_cancelled() => Ok(None),
        other => other.map(Some),
    }
}

fn explain(error: InstallError) -> CommandError {
    if error.failure() != InstallFailure::Cancelled {
        // Su texto no lleva rutas ni direcciones.
        tracing::warn!("no se pudieron instalar los modelos: {error:#}");
    }
    CommandError::install(error.failure())
}

fn view(missing: Result<Vec<MissingModel>, InstallError>) -> Result<ModelsView, CommandError> {
    let missing = missing.map_err(explain)?;
    let bytes = missing.iter().map(|model| model.bytes).sum();
    let items = missing.into_iter().map(|model| ModelItem {
        name: model.id,
        license: model.license,
        license_url: model.license_url,
    });
    Ok(ModelsView {
        megabytes: megabytes(bytes),
        missing: items.collect(),
    })
}

fn folder() -> Result<ModelFolder, CommandError> {
    model_folder().map_err(|_| CommandError::internal())
}

/// Redondea hacia arriba: un archivo pequeño no ocupa cero.
fn megabytes(bytes: u64) -> u32 {
    u32::try_from(bytes.div_ceil(MEGABYTE)).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests;
