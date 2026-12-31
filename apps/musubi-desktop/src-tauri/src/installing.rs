//! Instalación de los modelos desde Desktop, con el mismo instalador que
//! `musubi init-models` (Apéndice B).
//!
//! Es lo único que Desktop descarga, y solo si el usuario lo acepta después de ver
//! cuánto ocupa y con qué licencias. Todo aquí bloquea.

use std::io::Read;

use musubi_pipeline::{
    CancellationToken, Download, InstallError, InstallEvent, InstallFailure, ModelFolder,
    https_source,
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

/// Qué falta por instalar. No comprueba las huellas.
pub fn read() -> Result<ModelsView, CommandError> {
    missing(&folder()?)
}

/// Instala lo que falte o esté dañado y devuelve lo que siga faltando, que es
/// algo si se canceló.
pub fn install(
    cancel: &CancellationToken,
    on_progress: impl FnMut(InstallStep),
) -> Result<ModelsView, CommandError> {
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
) -> Result<ModelsView, CommandError> {
    let mut last = None;
    let installed = folder.install_models(source, cancel, |event| {
        let InstallEvent::Received { bytes, total } = event else {
            return;
        };
        let step = InstallStep {
            settled: megabytes(bytes.min(total)),
            total: megabytes(total),
        };
        if last != Some(step) {
            last = Some(step);
            on_progress(step);
        }
    });
    match installed {
        Err(error) if error.failure() != InstallFailure::Cancelled => {
            // Su texto no lleva rutas ni direcciones.
            tracing::warn!("no se instalaron los modelos: {error:#}");
            Err(CommandError::install(error.failure()))
        }
        _ => missing(folder),
    }
}

fn folder() -> Result<ModelFolder, CommandError> {
    model_folder().map_err(|_| CommandError::internal())
}

fn missing(folder: &ModelFolder) -> Result<ModelsView, CommandError> {
    let missing = folder.missing_models().map_err(|error| {
        tracing::warn!("no se pudo ver qué modelos faltan: {error:#}");
        CommandError::install(error.failure())
    })?;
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

/// Redondea hacia arriba: un archivo pequeño no ocupa cero.
fn megabytes(bytes: u64) -> u32 {
    u32::try_from(bytes.div_ceil(MEGABYTE)).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests;
