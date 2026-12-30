//! Recursos inmutables por huella bajo `pages/<PageId>/assets/` (§4.2, §4.5).
//!
//! Publicar un recurso escribe sus bytes en un temporal del mismo directorio
//! (mismo volumen) calculando su huella, lo sincroniza, lo renombra sin
//! sobrescribir a `<sha256>`, lo marca de solo lectura y sincroniza el
//! directorio. Si el destino ya existe y coincide con la huella, se conserva;
//! si está dañado, se aparta y se publica el temporal verificado. Solo
//! después de publicar se puede confirmar su referencia en SQLite con
//! [`crate::ChapterWriter::confirm_asset`], que exige el [`PublishedAsset`]
//! devuelto aquí.
//!
//! Las rutas se construyen solo a partir de un [`PageId`] y de una huella
//! hexadecimal, nunca de texto externo. Cada componente de
//! `pages/<PageId>/assets` debe ser un directorio real y su ruta canónica
//! debe ser exactamente la esperada; los directorios se crean componente a
//! componente, comprobando que ninguno es un enlace antes de crear el
//! siguiente. El recorrido de inspección no sigue enlaces simbólicos ni
//! uniones.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use musubi_domain::{AssetRef, Fingerprint, PageId};

use crate::error::StoreError;
use crate::fingerprint::{copy_hashing, sha256_reader};
use crate::paths::{self, DirectoryState};

/// Prefijo de los temporales de publicación y de los recursos apartados.
pub(crate) const TEMPORARY_PREFIX: &str = ".musubi-tmp-";
pub const PAGES_DIRECTORY: &str = "pages";
const ASSETS_DIRECTORY: &str = "assets";

/// Identidad de un archivo de recurso: página propietaria y huella.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetKey {
    pub page_id: PageId,
    pub fingerprint: Fingerprint,
}

impl From<AssetRef> for AssetKey {
    fn from(asset: AssetRef) -> Self {
        Self {
            page_id: asset.page_id,
            fingerprint: asset.fingerprint,
        }
    }
}

/// Recurso ya publicado en disco con su huella completa verificada. Solo lo
/// crea [`AssetStore`], de modo que tenerlo demuestra que la publicación
/// precedió a la confirmación.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PublishedAsset {
    key: AssetKey,
    byte_len: u64,
}

impl PublishedAsset {
    pub const fn key(&self) -> AssetKey {
        self.key
    }

    pub const fn page_id(&self) -> PageId {
        self.key.page_id
    }

    pub const fn fingerprint(&self) -> Fingerprint {
        self.key.fingerprint
    }

    pub const fn byte_len(&self) -> u64 {
        self.byte_len
    }
}

/// Profundidad de la comprobación de recursos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckDepth {
    /// Existencia, tipo de archivo y tamaño registrado.
    Quick,
    /// Además recalcula la huella SHA-256 de cada recurso.
    Full,
}

/// Contenido de los directorios de recursos.
#[derive(Debug, Default)]
pub(crate) struct DiskScan {
    pub files: Vec<(AssetKey, PathBuf)>,
    pub temporaries: Vec<PathBuf>,
    /// Entradas que no son recursos ni temporales, o directorios que no son
    /// reales; no se tocan.
    pub unknown: usize,
}

/// Directorios de recursos de un proyecto. Solo se obtiene prestado de un
/// [`crate::Project`] abierto, y no se puede clonar: toda publicación ocurre
/// mientras el proyecto o un [`crate::AssetPublisher`] mantiene su bloqueo
/// compartido. Un [`crate::AssetReader`] usa uno propio, solo para leer.
pub struct AssetStore {
    /// Ruta canónica del proyecto.
    root: PathBuf,
}

impl std::fmt::Debug for AssetStore {
    /// No muestra rutas.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssetStore").finish_non_exhaustive()
    }
}

impl AssetStore {
    /// `root` debe ser la ruta canónica del proyecto.
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
        }
    }

    fn pages(&self) -> PathBuf {
        self.root.join(PAGES_DIRECTORY)
    }

    fn page_directory(&self, page_id: PageId) -> PathBuf {
        self.pages().join(page_id.to_string())
    }

    fn assets_directory(&self, page_id: PageId) -> PathBuf {
        self.page_directory(page_id).join(ASSETS_DIRECTORY)
    }

    fn file_path(&self, key: AssetKey) -> PathBuf {
        self.assets_directory(key.page_id)
            .join(key.fingerprint.to_hex())
    }

    /// Crea si falta `pages/<id>/assets` componente a componente y
    /// comprueba que es un directorio real en su ubicación exacta.
    fn prepare_directory(&self, page_id: PageId) -> Result<PathBuf, StoreError> {
        let directory = self.assets_directory(page_id);
        for component in [
            self.pages(),
            self.page_directory(page_id),
            directory.clone(),
        ] {
            paths::ensure_directory(&component)?;
        }
        paths::exact_location(&directory, &directory)?;
        Ok(directory)
    }

    /// Comprueba sin crear nada que `pages/<id>/assets` es un directorio
    /// real en su ubicación exacta. Si falta, el recurso está ausente.
    fn existing_directory(&self, page_id: PageId) -> Result<PathBuf, StoreError> {
        let directory = self.assets_directory(page_id);
        for component in [
            self.pages(),
            self.page_directory(page_id),
            directory.clone(),
        ] {
            if paths::directory_state(&component)? == DirectoryState::Missing {
                return Err(StoreError::MissingAsset);
            }
        }
        paths::exact_location(&directory, &directory)?;
        Ok(directory)
    }

    fn existing_file(&self, key: AssetKey) -> Result<(PathBuf, fs::Metadata), StoreError> {
        self.existing_directory(key.page_id)?;
        let path = self.file_path(key);
        let metadata = regular_file(&path)?;
        Ok((path, metadata))
    }

    /// Ruta en disco de un recurso ya publicado, comprobando que cada
    /// componente es un directorio real sin enlaces y que el recurso es un
    /// archivo regular en su ubicación exacta.
    pub fn locate(&self, key: AssetKey) -> Result<PathBuf, StoreError> {
        let (path, _) = self.existing_file(key)?;
        Ok(path)
    }

    /// Ruta relativa al proyecto de un recurso (`pages/<PageId>/assets/<sha256>`).
    pub fn relative_path(key: AssetKey) -> String {
        format!(
            "{PAGES_DIRECTORY}/{}/{ASSETS_DIRECTORY}/{}",
            key.page_id,
            key.fingerprint.to_hex()
        )
    }

    /// Publica unos bytes como recurso inmutable de una página.
    pub fn publish(&self, page_id: PageId, bytes: &[u8]) -> Result<PublishedAsset, StoreError> {
        self.publish_reader(page_id, bytes)
    }

    /// Publica el contenido de un flujo, calculando su huella al copiarlo.
    fn publish_reader(
        &self,
        page_id: PageId,
        reader: impl Read,
    ) -> Result<PublishedAsset, StoreError> {
        let directory = self.prepare_directory(page_id)?;
        let mut temporary = tempfile::Builder::new()
            .prefix(TEMPORARY_PREFIX)
            .tempfile_in(&directory)?;
        let (fingerprint, byte_len) = copy_hashing(reader, &mut temporary)?;
        temporary.flush()?;
        temporary.as_file().sync_all()?;
        let key = AssetKey {
            page_id,
            fingerprint,
        };
        let published = PublishedAsset { key, byte_len };
        let target = self.file_path(key);
        let temporary = match temporary.persist_noclobber(&target) {
            Ok(file) => {
                drop(file);
                return self.finish_publication(&directory, &target, published);
            }
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => error.file,
            Err(error) => return Err(error.error.into()),
        };
        match self.verify(key, Some(byte_len)) {
            Ok(()) => {
                // El temporal se elimina al soltarlo; el existente se sella
                // por si una publicación anterior se interrumpió antes.
                drop(temporary);
                paths::seal(&target)?;
                // La publicación interrumpida pudo no sincronizar el
                // directorio tras su renombrado.
                paths::sync_directory(&directory)?;
                Ok(published)
            }
            Err(StoreError::CorruptAsset) => {
                // Un archivo regular con otra huella: se aparta sin tocar
                // sus atributos y se publica el temporal verificado.
                self.set_aside(&directory, &target)?;
                temporary
                    .persist_noclobber(&target)
                    .map_err(|error| StoreError::from(error.error))?;
                self.finish_publication(&directory, &target, published)
            }
            Err(other) => Err(other),
        }
    }

    fn finish_publication(
        &self,
        directory: &Path,
        target: &Path,
        published: PublishedAsset,
    ) -> Result<PublishedAsset, StoreError> {
        paths::seal(target)?;
        paths::sync_directory(directory)?;
        Ok(published)
    }

    /// Renombra un recurso dañado a un temporal del mismo directorio y trata
    /// de borrarlo. Si no se puede borrar (por ejemplo, porque tiene otro
    /// enlace duro), queda como temporal para la limpieza.
    fn set_aside(&self, directory: &Path, target: &Path) -> Result<(), StoreError> {
        let aside = tempfile::Builder::new()
            .prefix(TEMPORARY_PREFIX)
            .make_in(directory, |candidate| fs::rename(target, candidate))?;
        let path = aside
            .into_temp_path()
            .keep()
            .map_err(|error| StoreError::from(error.error))?;
        let _ = paths::remove_file(&path);
        Ok(())
    }

    /// Comprueba que el recurso existe en su ubicación, es un archivo regular
    /// y coincide con su huella y, si se indica, con su tamaño.
    pub fn verify(&self, key: AssetKey, byte_len: Option<u64>) -> Result<(), StoreError> {
        let (path, _) = self.existing_file(key)?;
        let file = open_regular(&path)?;
        let (found, length) = sha256_reader(file)?;
        if found != key.fingerprint || byte_len.is_some_and(|expected| expected != length) {
            return Err(StoreError::CorruptAsset);
        }
        Ok(())
    }

    /// Comprobación de un recurso registrado con la profundidad indicada.
    pub(crate) fn check(
        &self,
        key: AssetKey,
        byte_len: u64,
        depth: CheckDepth,
    ) -> Result<(), StoreError> {
        match depth {
            CheckDepth::Full => self.verify(key, Some(byte_len)),
            CheckDepth::Quick => {
                let (_, metadata) = self.existing_file(key)?;
                if metadata.len() == byte_len {
                    Ok(())
                } else {
                    Err(StoreError::CorruptAsset)
                }
            }
        }
    }

    /// Comprobación previa a confirmar un recurso publicado: existencia,
    /// tipo, tamaño y solo lectura. La huella completa ya se calculó al
    /// publicarlo y la limpieza no puede retirarlo mientras haya otra
    /// apertura del proyecto (véase `lock`).
    pub(crate) fn check_published(&self, asset: &PublishedAsset) -> Result<(), StoreError> {
        let (_, metadata) = self.existing_file(asset.key())?;
        if metadata.len() != asset.byte_len() || !metadata.permissions().readonly() {
            return Err(StoreError::CorruptAsset);
        }
        Ok(())
    }

    /// Lee un recurso de `byte_len` bytes y comprueba su huella antes de
    /// devolverlo. Nunca lee más de `byte_len` bytes.
    pub fn read(&self, asset: &AssetRef, byte_len: u64) -> Result<Vec<u8>, StoreError> {
        let (path, metadata) = self.existing_file(AssetKey::from(*asset))?;
        if metadata.len() != byte_len {
            return Err(StoreError::CorruptAsset);
        }
        read_verified(&path, byte_len, asset.fingerprint)
    }

    /// Como [`Self::read`], para quien no conoce el tamaño registrado: usa el
    /// del archivo. Si supera `max_bytes`, devuelve
    /// [`StoreError::AssetTooLarge`] sin abrirlo ni reservar memoria.
    pub(crate) fn read_within(
        &self,
        asset: &AssetRef,
        max_bytes: u64,
    ) -> Result<Vec<u8>, StoreError> {
        let (path, metadata) = self.existing_file(AssetKey::from(*asset))?;
        let byte_len = metadata.len();
        if byte_len > max_bytes {
            return Err(StoreError::AssetTooLarge {
                byte_len,
                max_bytes,
            });
        }
        read_verified(&path, byte_len, asset.fingerprint)
    }

    /// Recorre `pages/<PageId>/assets/` sin seguir enlaces.
    pub(crate) fn scan(&self) -> Result<DiskScan, StoreError> {
        let mut scan = DiskScan::default();
        if paths::directory_state(&self.pages())? == DirectoryState::Missing {
            return Ok(scan);
        }
        for page in fs::read_dir(self.pages())? {
            let page = page?;
            // `DirEntry::file_type` no sigue enlaces ni uniones.
            let Some(page_id) = canonical_name::<PageId>(&page.file_name())
                .filter(|_| page.file_type().is_ok_and(|kind| kind.is_dir()))
            else {
                scan.unknown += 1;
                continue;
            };
            let directory = match self.existing_directory(page_id) {
                Ok(directory) => directory,
                Err(StoreError::MissingAsset) => continue,
                Err(StoreError::UnsafePath) => {
                    scan.unknown += 1;
                    continue;
                }
                Err(other) => return Err(other),
            };
            for file in fs::read_dir(&directory)? {
                let file = file?;
                if !file.file_type()?.is_file() {
                    scan.unknown += 1;
                    continue;
                }
                let name = file.file_name();
                if name
                    .to_str()
                    .is_some_and(|name| name.starts_with(TEMPORARY_PREFIX))
                {
                    scan.temporaries.push(file.path());
                } else if let Some(fingerprint) = canonical_name::<Fingerprint>(&name) {
                    scan.files.push((
                        AssetKey {
                            page_id,
                            fingerprint,
                        },
                        file.path(),
                    ));
                } else {
                    scan.unknown += 1;
                }
            }
        }
        scan.files.sort();
        Ok(scan)
    }

    /// Recursos presentes en disco que no figuran en `keep`.
    pub(crate) fn orphans<'a>(
        scan: &'a DiskScan,
        keep: &BTreeSet<AssetKey>,
    ) -> impl Iterator<Item = &'a (AssetKey, PathBuf)> {
        scan.files
            .iter()
            .filter(move |(key, _)| !keep.contains(key))
    }
}

fn regular_file(path: &Path) -> Result<fs::Metadata, StoreError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        if error.kind() == ErrorKind::NotFound {
            StoreError::MissingAsset
        } else {
            StoreError::from(error)
        }
    })?;
    if metadata.file_type().is_file() {
        Ok(metadata)
    } else {
        Err(StoreError::InvalidAsset)
    }
}

/// Abre un archivo y confirma con el descriptor abierto que es regular, por
/// si la ruta cambió tras comprobarla.
fn open_regular(path: &Path) -> Result<File, StoreError> {
    let file = File::open(path)?;
    if file.metadata()?.file_type().is_file() {
        Ok(file)
    } else {
        Err(StoreError::InvalidAsset)
    }
}

/// Lee como mucho `byte_len` bytes, aunque el archivo haya crecido desde que se
/// midió, y los devuelve solo si son todos y coinciden con la huella.
fn read_verified(
    path: &Path,
    byte_len: u64,
    fingerprint: Fingerprint,
) -> Result<Vec<u8>, StoreError> {
    let capacity = usize::try_from(byte_len).map_err(|_| StoreError::CorruptAsset)?;
    let mut bytes = Vec::with_capacity(capacity);
    open_regular(path)?.take(byte_len).read_to_end(&mut bytes)?;
    if bytes.len() == capacity && crate::fingerprint::sha256(&bytes) == fingerprint {
        Ok(bytes)
    } else {
        Err(StoreError::CorruptAsset)
    }
}

/// Interpreta un nombre de archivo solo si está en su forma canónica.
fn canonical_name<T: std::str::FromStr + ToString>(name: &std::ffi::OsStr) -> Option<T> {
    let name = name.to_str()?;
    let value: T = name.parse().ok()?;
    (value.to_string() == name).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprint::sha256;

    /// Un archivo que crece después de medirlo no amplía la lectura.
    #[test]
    fn a_read_never_goes_past_the_measured_length() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("recurso");
        fs::write(&path, b"abcdef").unwrap();
        let read = |byte_len, content| read_verified(&path, byte_len, sha256(content));
        let bytes = read(3, b"abc").unwrap();
        assert_eq!((bytes.as_slice(), bytes.capacity()), (&b"abc"[..], 3));
        assert_eq!(read(3, b"abcdef"), Err(StoreError::CorruptAsset));
        // Tampoco vale uno que se acortó.
        assert_eq!(read(7, b"abcdef"), Err(StoreError::CorruptAsset));
    }
}
