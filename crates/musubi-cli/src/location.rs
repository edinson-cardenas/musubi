//! Dónde se puede guardar un proyecto o una serie (§4.5).
//!
//! SQLite en modo WAL no funciona sobre una red, y un programa que sincroniza
//! una carpeta puede copiar la base a medio escribir. Una ruta de red se
//! rechaza y una carpeta de OneDrive solo se avisa (decisión del usuario del
//! 2026-12-23).

use std::io;
use std::path::{self, Component, Path, PathBuf, Prefix};

/// Variables con las que OneDrive publica sus carpetas.
const ONEDRIVE_VARIABLES: [&str; 3] = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Location {
    Local,
    Network,
    Synced,
}

/// Lo que hace falta saber del equipo para clasificar una ruta.
pub struct Locations {
    synced: Vec<PathBuf>,
    canonicalize: fn(&Path) -> io::Result<PathBuf>,
}

impl Locations {
    pub fn system() -> Self {
        let synced = ONEDRIVE_VARIABLES
            .iter()
            .filter_map(std::env::var_os)
            .filter(|folder| !folder.is_empty())
            .map(PathBuf::from);
        Self::new(synced.collect(), |path| std::fs::canonicalize(path))
    }

    /// `canonicalize` resuelve los enlaces y las unidades asignadas de una
    /// ruta existente.
    pub fn new(synced: Vec<PathBuf>, canonicalize: fn(&Path) -> io::Result<PathBuf>) -> Self {
        Self {
            synced,
            canonicalize,
        }
    }

    pub(crate) fn classify(&self, path: &Path) -> Location {
        let absolute = path::absolute(path).unwrap_or_else(|_| path.to_owned());
        // Primero la ruta tal como se escribió: resolver una de red esperaría
        // a un servidor.
        if is_network(&absolute) {
            return Location::Network;
        }
        let real = self.resolve(&absolute);
        if is_network(&real) {
            Location::Network
        } else if self
            .synced
            .iter()
            .any(|folder| is_within(&real, &self.resolve(folder)))
        {
            Location::Synced
        } else {
            Location::Local
        }
    }

    /// Las dos rutas llevan al mismo archivo.
    pub(crate) fn same_file(&self, left: &Path, right: &Path) -> bool {
        let [left, right] = [left, right].map(|path| self.resolve(path));
        is_within(&left, &right) && is_within(&right, &left)
    }

    /// `path` es `folder` o está dentro de ella.
    pub(crate) fn contains(&self, folder: &Path, path: &Path) -> bool {
        is_within(&self.resolve(path), &self.resolve(folder))
    }

    /// Ruta real. Lo que todavía no existe se añade a la de su primer
    /// antecesor que sí. Una ruta de red se queda como se escribió: resolverla
    /// esperaría a un servidor.
    fn resolve(&self, path: &Path) -> PathBuf {
        let absolute = path::absolute(path).unwrap_or_else(|_| path.to_owned());
        if is_network(&absolute) {
            return absolute;
        }
        for ancestor in absolute.ancestors() {
            if let Ok(real) = (self.canonicalize)(ancestor) {
                let rest = absolute.strip_prefix(ancestor).unwrap_or(Path::new(""));
                return real.join(rest);
            }
        }
        absolute
    }
}

/// Ruta UNC, también con los prefijos `\\?\` y `\\.\`. Solo existen en
/// Windows; en los demás sistemas no se detectan los montajes de red.
fn is_network(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    match prefix.kind() {
        Prefix::UNC(..) | Prefix::VerbatimUNC(..) => true,
        // En minúsculas, `\\?\unc\` no se reconoce como `VerbatimUNC`.
        Prefix::DeviceNS(name) | Prefix::Verbatim(name) => name.eq_ignore_ascii_case("UNC"),
        _ => false,
    }
}

/// Compara dos rutas absolutas. No tiene en cuenta la raíz, porque
/// `\\?\UNC\servidor\recurso` no la lleva y `\\servidor\recurso` sí.
fn is_within(path: &Path, folder: &Path) -> bool {
    let [mut path, mut folder] = [path, folder].map(|path| {
        path.components()
            .filter(|component| *component != Component::RootDir)
    });
    folder.all(|expected| path.next().is_some_and(|found| same(found, expected)))
}

/// Compara dos componentes sin distinguir mayúsculas en Windows ni el prefijo
/// `\\?\C:` de `C:`, o `\\?\UNC\servidor` de `\\servidor`.
fn same(left: Component<'_>, right: Component<'_>) -> bool {
    let key = |component: Component<'_>| {
        let text = match component {
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                    format!("{}:", char::from(letter))
                }
                Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                    format!(
                        r"\\{}\{}",
                        server.to_string_lossy(),
                        share.to_string_lossy()
                    )
                }
                _ => prefix.as_os_str().to_string_lossy().into_owned(),
            },
            other => other.as_os_str().to_string_lossy().into_owned(),
        };
        if cfg!(windows) {
            text.to_lowercase()
        } else {
            text
        }
    };
    left == right || key(left) == key(right)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn missing(_: &Path) -> io::Result<PathBuf> {
        Err(io::ErrorKind::NotFound.into())
    }

    #[cfg(windows)]
    fn unreachable(path: &Path) -> io::Result<PathBuf> {
        panic!("no debe consultarse el servidor de {path:?}")
    }

    #[test]
    fn a_folder_inside_onedrive_is_synced_even_before_it_exists() {
        let root = tempfile::tempdir().unwrap();
        let synced = root.path().join("OneDrive");
        std::fs::create_dir(&synced).unwrap();
        let locations = Locations::new(vec![synced.clone()], |path| std::fs::canonicalize(path));
        for (path, expected) in [
            (synced.join("manga").join("cap01.musubi"), Location::Synced),
            (synced.clone(), Location::Synced),
            (synced.join("..").join("cap01.musubi"), Location::Local),
            (root.path().join("OneDrive2"), Location::Local),
        ] {
            assert_eq!(locations.classify(&path), expected, "{path:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn network_paths_are_recognised_as_written() {
        let locations = Locations::new(Vec::new(), unreachable);
        for path in [
            r"\\servidor\manga\cap01.musubi",
            r"//servidor/manga/cap01.musubi",
            r"\\?\UNC\servidor\manga\cap01.musubi",
            r"\\.\UNC\servidor\manga\cap01.musubi",
            r"\\?\unc\servidor\manga\cap01.musubi",
            r"\\.\unc\servidor\manga\cap01.musubi",
        ] {
            assert_eq!(
                locations.classify(Path::new(path)),
                Location::Network,
                "{path}"
            );
        }
        let local = Locations::new(Vec::new(), missing);
        for path in [r"C:\manga\cap01.musubi", r"\\?\C:\manga\cap01.musubi"] {
            assert_eq!(local.classify(Path::new(path)), Location::Local, "{path}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn network_paths_are_compared_without_asking_the_server() {
        // La carpeta de OneDrive también puede estar en una red.
        let locations = Locations::new(vec![r"\\servidor\OneDrive".into()], |path| {
            if is_network(path) {
                unreachable(path)
            } else {
                missing(path)
            }
        });
        let [local, network] = [r"C:\manga", r"\\servidor\manga"].map(Path::new);
        for (folder, path, expected) in [
            (network, r"\\servidor\manga\1.png", true),
            (network, r"\\?\UNC\SERVIDOR\Manga\1.png", true),
            (network, r"\\servidor\otra\1.png", false),
            (network, r"C:\manga\1.png", false),
            (local, r"\\servidor\manga\1.png", false),
            (local, r"\\?\unc\servidor\manga\1.png", false),
            (local, r"C:\Manga\1.png", true),
        ] {
            let path = Path::new(path);
            assert_eq!(locations.contains(folder, path), expected, "{path:?}");
            assert!(!locations.same_file(folder, path));
        }
        assert!(locations.same_file(network, Path::new(r"\\?\UNC\servidor\manga")));
        assert_eq!(locations.classify(local), Location::Local);
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_letter_assigned_to_a_server_is_a_network_path() {
        fn mapped(path: &Path) -> io::Result<PathBuf> {
            match path.to_str() {
                Some(r"Z:\") => Ok(r"\\?\UNC\servidor\manga".into()),
                Some(r"C:\") => Ok(r"\\?\C:\".into()),
                _ => missing(path),
            }
        }
        let locations = Locations::new(vec![r"c:\users\ana\onedrive".into()], mapped);
        for (path, expected) in [
            (r"Z:\cap01.musubi", Location::Network),
            (r"C:\cap01.musubi", Location::Local),
            (r"C:\Users\Ana\OneDrive\cap01.musubi", Location::Synced),
        ] {
            assert_eq!(locations.classify(Path::new(path)), expected, "{path}");
        }
    }
}
