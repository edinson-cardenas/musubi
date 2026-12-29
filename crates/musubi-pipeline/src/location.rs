//! Dónde se puede guardar un proyecto o una serie (§4.5).
//!
//! SQLite en modo WAL no funciona sobre una red, y un programa que sincroniza
//! una carpeta puede copiar la base a medio escribir. Una ruta de red se
//! rechaza y una carpeta de OneDrive solo se avisa (decisión del usuario del
//! 2026-12-23). La CLI y Desktop aplican esta misma regla.
//!
//! En Windows se reconoce lo que se admite, y no lo que está en una red: hay
//! demasiadas formas de escribir la misma ruta (`\\?\GLOBALROOT\...`,
//! `\??\UNC\...`). Lo demás se rechaza sin consultarlo.

use std::ffi::OsStr;
use std::io;
use std::path::{self, Component, Path, PathBuf, Prefix};

/// Variables con las que OneDrive publica sus carpetas.
const ONEDRIVE_VARIABLES: [&str; 3] = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    /// En un disco de este equipo.
    Local,
    /// En una red, o en una ruta de dispositivo, que también puede llevar a
    /// una. Ninguna se admite.
    Network,
    /// En una carpeta de OneDrive. Se admite, pero hay que avisarlo.
    Synced,
}

/// Lo que hace falta saber del equipo para clasificar una ruta.
pub struct Locations {
    synced: Vec<PathBuf>,
    canonicalize: fn(&Path) -> io::Result<PathBuf>,
}

impl Locations {
    /// Los de este equipo.
    pub fn system() -> Self {
        let synced = ONEDRIVE_VARIABLES
            .iter()
            .filter_map(std::env::var_os)
            .filter(|folder| !folder.is_empty())
            .map(PathBuf::from);
        Self::new(synced.collect(), |path| std::fs::canonicalize(path))
    }

    /// `canonicalize` resuelve los enlaces y las unidades asignadas de una
    /// ruta existente. Solo recibe rutas de un disco.
    pub fn new(synced: Vec<PathBuf>, canonicalize: fn(&Path) -> io::Result<PathBuf>) -> Self {
        Self {
            synced,
            canonicalize,
        }
    }

    /// Ruta absoluta y dónde está. Hay que usar esa misma ruta después: si
    /// se vuelve a interpretar `path`, podría ser otra.
    pub fn classify(&self, path: &Path) -> (PathBuf, Location) {
        let (absolute, namespace) = absolute(path);
        // Primero la ruta tal como se escribió: resolver una de red esperaría
        // a un servidor.
        if namespace != Namespace::Disk {
            return (absolute, Location::Network);
        }
        let real = self.resolve(&absolute);
        let location = if namespace_of(&real) != Namespace::Disk {
            Location::Network
        } else if self
            .synced
            .iter()
            .any(|folder| is_within(&real, &self.resolve(folder)))
        {
            Location::Synced
        } else {
            Location::Local
        };
        (absolute, location)
    }

    /// Las dos rutas llevan al mismo archivo.
    pub fn same_file(&self, left: &Path, right: &Path) -> bool {
        let [left, right] = [left, right].map(|path| self.resolve(path));
        is_within(&left, &right) && is_within(&right, &left)
    }

    /// `path` es `folder` o está dentro de ella.
    pub fn contains(&self, folder: &Path, path: &Path) -> bool {
        is_within(&self.resolve(path), &self.resolve(folder))
    }

    /// Ruta real. Lo que todavía no existe se añade a la de su primer
    /// antecesor que sí. Una ruta de red se queda como se escribió: resolverla
    /// esperaría a un servidor.
    fn resolve(&self, path: &Path) -> PathBuf {
        let (absolute, namespace) = absolute(path);
        if namespace != Namespace::Disk {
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

/// Qué nombra una ruta de Windows. En los demás sistemas todas son de un
/// disco: no se detectan los montajes de red.
///
/// El orden importa: van de la menos a la más restrictiva, y [`absolute`] se
/// queda con la mayor de las dos que obtiene.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Namespace {
    /// `C:\`, `\\?\C:\` o `\\?\Volume{...}\`.
    Disk,
    /// `\\servidor\recurso` o `\\?\UNC\servidor\recurso`.
    Share,
    /// Cualquier otra: un dispositivo o una ruta interna del sistema, que
    /// también puede llevar a una red.
    Device,
}

/// La ruta no es de un disco ni de una carpeta compartida. Como no se puede
/// comparar con otras sin consultarla, tampoco sirve para guardar un archivo.
pub fn is_device_path(path: &Path) -> bool {
    absolute(path).1 == Namespace::Device
}

/// Ruta absoluta y lo que nombra, sin consultar nada. Cuenta también cómo se
/// escribió: al hacerla absoluta, `\??\UNC\servidor` parece de un disco.
fn absolute(path: &Path) -> (PathBuf, Namespace) {
    let mut components = path.components();
    let written = match components.next() {
        Some(Component::Prefix(_)) => namespace_of(path),
        Some(Component::RootDir)
            if cfg!(windows) && components.next() == Some(Component::Normal("??".as_ref())) =>
        {
            Namespace::Device
        }
        _ => Namespace::Disk,
    };
    let absolute = path::absolute(path).unwrap_or_else(|_| path.to_owned());
    // La más restrictiva, según el orden de `Namespace`.
    let namespace = written.max(namespace_of(&absolute));
    (absolute, namespace)
}

/// Lo que nombra una ruta absoluta.
fn namespace_of(path: &Path) -> Namespace {
    if !cfg!(windows) {
        return Namespace::Disk;
    }
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Namespace::Device;
    };
    match prefix.kind() {
        Prefix::Disk(_) | Prefix::VerbatimDisk(_) => Namespace::Disk,
        Prefix::Verbatim(name) if is_volume(name) => Namespace::Disk,
        // `//?/GLOBALROOT/` se lee como una carpeta de un servidor `?`.
        Prefix::UNC(server, _) if server == "?" => Namespace::Device,
        Prefix::UNC(..) | Prefix::VerbatimUNC(..) => Namespace::Share,
        Prefix::Verbatim(_) | Prefix::DeviceNS(_) => Namespace::Device,
    }
}

/// `Volume{...}`: un volumen de este equipo, tenga letra o no.
fn is_volume(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        name.ends_with('}')
            && name
                .get(..7)
                .is_some_and(|start| start.eq_ignore_ascii_case("Volume{"))
    })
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
            assert_eq!(locations.classify(&path).1, expected, "{path:?}");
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
            r"\??\UNC\servidor\manga\cap01.musubi",
            r"/??/UNC/servidor/manga/cap01.musubi",
            r"\??\C:\manga\cap01.musubi",
            r"\\?\GLOBALROOT\Device\Mup\servidor\manga\cap01.musubi",
            r"\\.\GLOBALROOT\Device\Mup\servidor\manga\cap01.musubi",
            r"//?/GLOBALROOT/Device/Mup/servidor/manga/cap01.musubi",
            r"\\?\Volume\cap01.musubi",
            r"\\.\C:\manga\cap01.musubi",
            r"\\.\pipe\cap01.musubi",
            "NUL",
        ] {
            assert_eq!(
                locations.classify(Path::new(path)).1,
                Location::Network,
                "{path}"
            );
        }
        let local = Locations::new(Vec::new(), missing);
        for path in [
            r"C:\manga\cap01.musubi",
            r"\\?\C:\manga\cap01.musubi",
            r"\\?\Volume{0a1b2c3d-0000-0000-0000-100000000000}\manga\cap01.musubi",
            r"\\?\volume{0a1b2c3d-0000-0000-0000-100000000000}\cap01.musubi",
        ] {
            let classified = local.classify(Path::new(path));
            assert_eq!(classified, (path.into(), Location::Local));
        }
    }

    /// Un disco puede llevar a una ruta que no es de ninguno.
    #[cfg(windows)]
    #[test]
    fn a_path_that_resolves_to_a_device_is_not_local() {
        let locations = Locations::new(Vec::new(), |_| {
            Ok(r"\\?\GLOBALROOT\Device\Mup\servidor\manga".into())
        });
        let (_, location) = locations.classify(Path::new(r"X:\cap01.musubi"));
        assert_eq!(location, Location::Network);
    }

    #[test]
    fn a_relative_path_is_classified_and_returned_as_absolute() {
        let locations = Locations::new(Vec::new(), missing);
        let path = Path::new("cap01.musubi");
        assert_eq!(
            locations.classify(path),
            (path::absolute(path).unwrap(), Location::Local)
        );
    }

    #[cfg(windows)]
    #[test]
    fn network_paths_are_compared_without_asking_the_server() {
        // La carpeta de OneDrive también puede estar en una red.
        let locations = Locations::new(vec![r"\\servidor\OneDrive".into()], |path| {
            if namespace_of(path) != Namespace::Disk {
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
        assert_eq!(locations.classify(local).1, Location::Local);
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
            assert_eq!(locations.classify(Path::new(path)).1, expected, "{path}");
        }
    }
}
