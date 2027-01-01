//! Instala los modelos y las bibliotecas de `models/manifest.toml` (Apéndice B). Lo
//! usan `musubi init-models` y Desktop.
//!
//! Es lo único de Musubi que descarga algo por su cuenta, y solo cuando el usuario lo
//! pide. Cada recurso se descarga en un archivo temporal y sustituye al anterior después
//! de comprobar su SHA-256. Todo bloquea.

mod archive;
mod error;
mod manifest;
mod transfer;

pub use error::{InstallError, InstallFailure};
pub use transfer::https_source;

#[cfg(test)]
mod tests;

use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

use crate::cancel::CancellationToken;
use crate::models::ModelFolder;
use error::{Context, ensure};
use manifest::{Library, Manifest, Model};
use transfer::{LocalState, Watch};

/// Recurso que hay que descargar.
#[derive(Debug, Clone, Copy)]
pub struct Download<'a> {
    pub id: &'a str,
    pub url: &'a str,
    /// Tamaño que tiene que tener.
    pub bytes: u64,
}

/// Recurso que falta por instalar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingModel {
    pub id: String,
    pub license: String,
    pub license_url: String,
    /// Lo que hay que descargar. Cero si basta con extraerlo de lo ya descargado.
    pub bytes: u64,
}

/// Estado de un recurso instalado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelState {
    Verified,
    MissingOptional,
    Missing,
    Altered,
}

/// Lo que va pasando. Se escribe como en la CLI.
#[derive(Debug)]
pub enum InstallEvent<'a> {
    /// Resultado de comprobar un recurso sin instalarlo.
    Checked {
        name: &'a str,
        state: ModelState,
    },
    Unreadable {
        name: &'a str,
        error: &'a InstallError,
    },
    OtherPlatform {
        id: &'a str,
        platform: &'a str,
    },
    /// Ninguna biblioteca es de esta plataforma: los modelos tampoco se tratan.
    NothingForThisPlatform {
        platform: &'a str,
    },
    AlreadyVerified {
        id: &'a str,
    },
    Downloading {
        id: &'a str,
        license: &'a str,
    },
    /// Bytes descargados de todos los que faltaban. No se escribe.
    Received {
        bytes: u64,
        total: u64,
    },
    Installed {
        id: &'a str,
    },
    Extracted {
        id: &'a str,
        file: &'a str,
    },
}

impl fmt::Display for InstallEvent<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Checked { name, state } => {
                let state = match state {
                    ModelState::Verified => "verificado",
                    ModelState::MissingOptional => "ausente (opcional)",
                    ModelState::Missing => "ausente (requerido)",
                    ModelState::Altered => "alterado (SHA-256 distinto)",
                };
                write!(f, "{name}: {state}")
            }
            Self::Unreadable { name, error } => {
                write!(f, "{name}: no se pudo verificar ({error:#})")
            }
            Self::OtherPlatform { id, platform } => {
                write!(f, "{id}: omitido, es para otra plataforma ({platform})")
            }
            Self::NothingForThisPlatform { platform } => write!(
                f,
                "Ninguna biblioteca del manifiesto es para esta plataforma ({platform}): \
                 no se instala ni se comprueba ningún modelo"
            ),
            Self::AlreadyVerified { id } => write!(f, "{id}: ya verificado"),
            Self::Downloading { id, license } => {
                write!(f, "{id}: descargando (licencia: {license})")
            }
            Self::Received { bytes, total } => write!(f, "{bytes} de {total} bytes"),
            Self::Installed { id } => write!(f, "{id}: instalado y verificado"),
            Self::Extracted { id, file } => write!(
                f,
                "{id}: {file} extraído del archivo ya descargado y verificado"
            ),
        }
    }
}

impl ModelFolder {
    /// Recursos necesarios que no están o no tienen su tamaño. No lee los archivos, así
    /// que uno dañado puede no notarse. Vacío si Musubi no tiene bibliotecas para esta
    /// plataforma: los modelos no servirían de nada. También borra los temporales que
    /// dejó una instalación interrumpida.
    pub fn missing_models(&self) -> Result<Vec<MissingModel>, InstallError> {
        let (manifest, downloads) = self.open()?;
        transfer::remove_leftovers(&downloads);
        if !usable_here(&manifest) {
            return Ok(Vec::new());
        }
        let has_size = |file: &str, _: &str, bytes: Option<u64>| {
            let metadata = metadata_if_present(&downloads.join(file))
                .context(format!("No se pudo comprobar {file}"))?;
            Ok(metadata.is_some_and(|metadata| {
                metadata.is_file() && bytes.is_none_or(|bytes| metadata.len() == bytes)
            }))
        };
        let mut plan = Plan::new(&manifest, has_size)?;
        plan.models.retain(|model| !model.optional);
        Ok(plan.missing())
    }

    /// Lo que haría [`install_models`](Self::install_models): comprueba las huellas, así
    /// que encuentra también lo dañado. Tarda lo que se tarda en leerlo todo.
    pub fn models_to_install(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<MissingModel>, InstallError> {
        let (manifest, downloads) = self.open()?;
        if !usable_here(&manifest) {
            return Ok(Vec::new());
        }
        Ok(Plan::verified(&manifest, &downloads, cancel)?.missing())
    }

    /// Comprueba la huella de todos los recursos sin descargar ni cambiar nada. `true`
    /// si están los necesarios y ninguno está alterado, o si Musubi no tiene
    /// bibliotecas para esta plataforma: entonces no hay nada que verificar.
    pub fn verify_models(
        &self,
        cancel: &CancellationToken,
        mut events: impl FnMut(InstallEvent<'_>),
    ) -> Result<bool, InstallError> {
        let (manifest, downloads) = self.open()?;
        Ok(verify(&manifest, &downloads, cancel, &mut events))
    }

    /// Descarga lo que falte o esté alterado. Lo que ya esté bien no se toca. Si falla o
    /// se cancela, lo instalado hasta entonces se conserva.
    pub fn install_models<R: Read>(
        &self,
        source: impl FnMut(Download<'_>) -> Result<R, InstallError>,
        cancel: &CancellationToken,
        mut events: impl FnMut(InstallEvent<'_>),
    ) -> Result<(), InstallError> {
        let (manifest, downloads) = self.open()?;
        install(&manifest, &downloads, source, cancel, &mut events)
    }

    fn open(&self) -> Result<(Manifest, PathBuf), InstallError> {
        let models = self.path();
        let metadata =
            fs::symlink_metadata(models).context("No se pudo abrir el directorio models")?;
        ensure!(
            metadata.is_dir() && !is_redirected(&metadata),
            Folder,
            "models debe ser un directorio local, sin enlaces ni puntos de reanálisis"
        );
        let manifest = manifest::load(&models.join("manifest.toml"))?;
        let downloads = models.join("downloads");
        download_directory_exists(&downloads)?;
        Ok((manifest, downloads))
    }
}

type Events<'a> = &'a mut dyn FnMut(InstallEvent<'_>);

fn verify(
    manifest: &Manifest,
    downloads: &Path,
    cancel: &CancellationToken,
    events: Events<'_>,
) -> bool {
    if !usable_here(manifest) {
        // Lo mismo que instalar: aquí no hay nada que verificar.
        tell_other_platform(manifest, events);
        return true;
    }
    let mut complete = true;
    for model in &manifest.models {
        let path = downloads.join(&model.id);
        complete &= check(
            events,
            cancel,
            &model.id,
            &path,
            &model.sha256,
            model.optional,
        );
    }
    for library in &manifest.libraries {
        let Library { id, file, .. } = library;
        if !library.is_for_this_platform() {
            let platform = &library.platform;
            events(InstallEvent::OtherPlatform { id, platform });
            continue;
        }
        for (what, path, sha256) in [
            ("archivo comprimido", downloads.join(id), &library.sha256),
            (file.as_str(), downloads.join(file), &library.entry_sha256),
        ] {
            complete &= check(
                events,
                cancel,
                &format!("{id} ({what})"),
                &path,
                sha256,
                false,
            );
        }
    }
    complete
}

/// Cuenta el estado de un recurso y devuelve si es válido.
fn check(
    events: Events<'_>,
    cancel: &CancellationToken,
    name: &str,
    path: &Path,
    sha256: &str,
    optional: bool,
) -> bool {
    let state = match transfer::inspect(path, sha256, cancel) {
        Ok(LocalState::Verified) => ModelState::Verified,
        Ok(LocalState::Missing) if optional => ModelState::MissingOptional,
        Ok(LocalState::Missing) => ModelState::Missing,
        Ok(LocalState::Altered) => ModelState::Altered,
        Err(error) => {
            let error = &error;
            events(InstallEvent::Unreadable { name, error });
            return false;
        }
    };
    events(InstallEvent::Checked { name, state });
    matches!(state, ModelState::Verified | ModelState::MissingOptional)
}

/// Lo que hay que instalar. Se sabe todo antes de descargar.
struct Plan<'a> {
    models: Vec<&'a Model>,
    /// Con lo que ya está bien: el archivo comprimido y la biblioteca.
    libraries: Vec<(&'a Library, (bool, bool))>,
}

impl<'a> Plan<'a> {
    /// `is_good` recibe el archivo, su huella y, si se conoce, su tamaño.
    fn new(
        manifest: &'a Manifest,
        is_good: impl Fn(&str, &str, Option<u64>) -> Result<bool, InstallError>,
    ) -> Result<Self, InstallError> {
        let mut plan = Self {
            models: Vec::new(),
            libraries: Vec::new(),
        };
        for model in &manifest.models {
            if !is_good(&model.id, &model.sha256, Some(model.bytes))? {
                plan.models.push(model);
            }
        }
        for library in &manifest.libraries {
            if !library.is_for_this_platform() {
                continue;
            }
            let has_archive = is_good(&library.id, &library.sha256, Some(library.bytes))?;
            let has_library = is_good(&library.file, &library.entry_sha256, None)?;
            if !(has_archive && has_library) {
                plan.libraries.push((library, (has_archive, has_library)));
            }
        }
        Ok(plan)
    }

    fn verified(
        manifest: &'a Manifest,
        downloads: &Path,
        cancel: &CancellationToken,
    ) -> Result<Self, InstallError> {
        Self::new(manifest, |file, sha256, _| {
            let state = transfer::inspect(&downloads.join(file), sha256, cancel)
                .context(format!("No se pudo comprobar {file}"))?;
            Ok(state == LocalState::Verified)
        })
    }

    fn missing(&self) -> Vec<MissingModel> {
        let models = self.models.iter().map(|model| MissingModel {
            id: model.id.clone(),
            license: model.license.clone(),
            license_url: model.license_url.clone(),
            bytes: model.bytes,
        });
        let libraries = self.libraries.iter();
        let libraries = libraries.map(|(library, (has_archive, _))| MissingModel {
            id: library.id.clone(),
            license: library.license.clone(),
            license_url: library.license_url.clone(),
            bytes: if *has_archive { 0 } else { library.bytes },
        });
        models.chain(libraries).collect()
    }
}

fn install<R: Read>(
    manifest: &Manifest,
    downloads: &Path,
    mut open: impl FnMut(Download<'_>) -> Result<R, InstallError>,
    cancel: &CancellationToken,
    events: Events<'_>,
) -> Result<(), InstallError> {
    transfer::remove_leftovers(downloads);
    if !usable_here(manifest) {
        // Nada que instalar aquí, pero se dice qué se omite y por qué.
        tell_other_platform(manifest, events);
        return Ok(());
    }
    let plan = Plan::verified(manifest, downloads, cancel)?;
    let total = plan.missing().iter().map(|missing| missing.bytes).sum();
    let mut watch = Watch::new(cancel, events, total);
    // Se cuenta en el orden del manifiesto, como hacía la consola.
    for model in &manifest.models {
        let id = &model.id;
        if !plan.models.iter().any(|planned| planned.id == *id) {
            watch.tell(InstallEvent::AlreadyVerified { id });
            continue;
        }
        ensure_download_directory(downloads)?;
        let license = &model.license;
        watch.tell(InstallEvent::Downloading { id, license });
        let source = Download {
            id,
            url: &model.url,
            bytes: model.bytes,
        };
        download(&mut open, source, downloads, &model.sha256, &mut watch)
            .and_then(|verified| transfer::activate(verified, downloads, &downloads.join(id)))
            .context(format!("No se pudo instalar {id}"))?;
        watch.tell(InstallEvent::Installed { id });
    }
    for library in &manifest.libraries {
        let Library { id, platform, .. } = library;
        if !library.is_for_this_platform() {
            watch.tell(InstallEvent::OtherPlatform { id, platform });
            continue;
        }
        let planned = plan.libraries.iter().find(|(planned, _)| planned.id == *id);
        if let Some((_, has)) = planned {
            install_library(library, *has, downloads, &mut open, &mut watch)?;
        } else {
            watch.tell(InstallEvent::AlreadyVerified { id });
        }
    }
    Ok(())
}

/// Si el manifiesto trae bibliotecas y ninguna es de esta plataforma, los modelos
/// no se podrían usar aquí: no hay nada que instalar.
fn usable_here(manifest: &Manifest) -> bool {
    let libraries = &manifest.libraries;
    libraries.is_empty() || libraries.iter().any(Library::is_for_this_platform)
}

/// Cuenta que todas las bibliotecas son de otra plataforma y qué supone.
fn tell_other_platform(manifest: &Manifest, mut tell: impl FnMut(InstallEvent<'_>)) {
    for library in &manifest.libraries {
        let Library { id, platform, .. } = library;
        tell(InstallEvent::OtherPlatform { id, platform });
    }
    let platform = &manifest::this_platform();
    tell(InstallEvent::NothingForThisPlatform { platform });
}

/// Repone lo que falte del archivo comprimido y de su biblioteca. No sustituye
/// ninguno de los dos hasta haber verificado todo lo que va a cambiar.
fn install_library<R: Read>(
    library: &Library,
    (has_archive, has_library): (bool, bool),
    downloads: &Path,
    open: impl FnMut(Download<'_>) -> Result<R, InstallError>,
    watch: &mut Watch<'_>,
) -> Result<(), InstallError> {
    let Library { id, file, .. } = library;
    let archive_path = downloads.join(id);
    let library_path = downloads.join(file);
    ensure_download_directory(downloads)?;
    let new_archive = if has_archive {
        None
    } else {
        let license = &library.license;
        watch.tell(InstallEvent::Downloading { id, license });
        let source = Download {
            id,
            url: &library.url,
            bytes: library.bytes,
        };
        let verified = download(open, source, downloads, &library.sha256, watch)
            .context(format!("No se pudo instalar {id}"))?;
        Some(verified)
    };
    let new_library = if has_library {
        None
    } else {
        let verified = match &new_archive {
            Some(verified) => verified.reopen(),
            None => File::open(&archive_path),
        }
        .context("No se pudo abrir el archivo comprimido")
        .and_then(|compressed| archive::extract(compressed, &library.entry))
        .and_then(|contents| {
            let size = contents.len() as u64;
            transfer::stage(
                contents.as_slice(),
                downloads,
                &library.entry_sha256,
                size,
                None,
            )
        })
        .context(format!("No se pudo extraer {file} de {id}"))?;
        Some(verified)
    };

    // Primero la biblioteca: si está en uso y no se puede sustituir, se
    // conservan los dos archivos anteriores.
    if let Some(verified) = new_library {
        let replaces = library_path.exists();
        transfer::activate(verified, downloads, &library_path)
            .context(format!(
                "No se pudo instalar {file}. Si Musubi está abierto, ciérralo y repite la orden"
            ))
            .map_err(|error| match error.failure() {
                InstallFailure::Folder if replaces => error.with(InstallFailure::InUse),
                _ => error,
            })?;
    }
    if let Some(verified) = new_archive {
        transfer::activate(verified, downloads, &archive_path)
            .context(format!("No se pudo instalar {id}"))?;
        watch.tell(InstallEvent::Installed { id });
    } else {
        watch.tell(InstallEvent::Extracted { id, file });
    }
    Ok(())
}

fn download<R: Read>(
    mut open: impl FnMut(Download<'_>) -> Result<R, InstallError>,
    source: Download<'_>,
    downloads: &Path,
    sha256: &str,
    watch: &mut Watch<'_>,
) -> Result<NamedTempFile, InstallError> {
    watch.check()?;
    let body = open(source).context("No se pudo descargar")?;
    transfer::stage(body, downloads, sha256, source.bytes, Some(watch))
}

fn ensure_download_directory(downloads: &Path) -> Result<(), InstallError> {
    if !download_directory_exists(downloads)? {
        match fs::create_dir(downloads) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                return Err(error).context("No se pudo crear models/downloads");
            }
            _ => {}
        }
        ensure!(
            download_directory_exists(downloads)?,
            Folder,
            "El directorio models/downloads no está disponible"
        );
    }
    Ok(())
}

fn download_directory_exists(downloads: &Path) -> Result<bool, InstallError> {
    let Some(metadata) =
        metadata_if_present(downloads).context("No se pudo comprobar models/downloads")?
    else {
        return Ok(false);
    };
    ensure!(
        metadata.is_dir() && !is_redirected(&metadata),
        Folder,
        "models/downloads debe ser un directorio local, sin enlaces ni puntos de reanálisis"
    );
    Ok(true)
}

fn metadata_if_present(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_redirected(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;

        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.is_symlink()
    }
}
