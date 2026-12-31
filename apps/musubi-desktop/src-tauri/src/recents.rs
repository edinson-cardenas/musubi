//! Proyectos abiertos hace poco, para volver a ellos desde el Inicio.
//!
//! Se guardan en un archivo local del perfil del usuario, con la ruta de cada
//! uno. No sale del equipo ni llega a las trazas, y la interfaz solo recibe el
//! nombre del proyecto y el de su carpeta. Perder la lista no pierde ningún
//! proyecto.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::dto::{ProjectView, RecentProject};
use crate::error::CommandError;
use crate::workspace::project_name;

const FILE: &str = "recientes.json";
const FORMAT: u32 = 1;
/// Los más antiguos se olvidan.
const LIMIT: usize = 30;
/// Un archivo mayor no lo escribió Musubi.
const MAX_BYTES: u64 = 1 << 20;

#[derive(Serialize, Deserialize)]
struct Stored {
    format: u32,
    /// Del último que se abrió al más antiguo.
    projects: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    id: u32,
    path: PathBuf,
    language: String,
    pages: u32,
}

/// Lista de proyectos recientes. Sin carpeta donde guardarla, está vacía.
pub struct Recents {
    /// El cerrojo hace que cada cambio lea y escriba sin otro en medio. No
    /// cubre otra ventana de Musubi: el último cambio es el que queda.
    file: Mutex<Option<PathBuf>>,
}

impl Recents {
    pub fn new(directory: Option<PathBuf>) -> Self {
        Self {
            file: Mutex::new(directory.map(|directory| directory.join(FILE))),
        }
    }

    pub fn list(&self) -> Vec<RecentProject> {
        views(&self.current().unwrap_or_default())
    }

    /// Carpeta del proyecto `id`.
    pub fn directory(&self, id: u32) -> Result<PathBuf, CommandError> {
        self.current()
            .map_err(|_| CommandError::recents())?
            .into_iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.path)
            .ok_or_else(CommandError::forgotten)
    }

    fn current(&self) -> io::Result<Vec<Entry>> {
        read(self.lock().as_deref()).inspect_err(|error| {
            tracing::warn!(kind = ?error.kind(), "no se leyeron los proyectos recientes");
        })
    }

    /// Pone primero el proyecto de `directory`, que se acaba de abrir.
    pub fn remember(&self, directory: &Path, project: &ProjectView) {
        // Ya está abierto: no aparecer en la lista no lo impide.
        let _ = self.change(|entries| {
            let known = entries
                .iter()
                .position(|entry| same_path(&entry.path, directory))
                .map(|index| entries.remove(index).id);
            // `read` no deja ninguno en el máximo.
            let next = || 1 + entries.iter().map(|entry| entry.id).max().unwrap_or(0);
            let entry = Entry {
                id: known.unwrap_or_else(next),
                path: directory.to_owned(),
                language: project.source_language.clone(),
                pages: u32::try_from(project.pages.len()).unwrap_or(u32::MAX),
            };
            entries.insert(0, entry);
            entries.truncate(LIMIT);
        });
    }

    /// Quita un proyecto de la lista. Su carpeta no se toca.
    pub fn forget(&self, id: u32) -> Result<Vec<RecentProject>, CommandError> {
        self.change(|entries| entries.retain(|entry| entry.id != id))
            .map_err(|_| CommandError::recents())
    }

    /// Guarda la lista con un cambio y la devuelve. Si no se puede leer, no la
    /// sustituye.
    fn change(&self, edit: impl FnOnce(&mut Vec<Entry>)) -> io::Result<Vec<RecentProject>> {
        let file = self.lock();
        let changed = read(file.as_deref()).and_then(|mut entries| {
            edit(&mut entries);
            let views = views(&entries);
            write(file.as_deref(), entries)?;
            Ok(views)
        });
        changed.inspect_err(|error| {
            tracing::warn!(kind = ?error.kind(), "no se guardaron los proyectos recientes");
        })
    }

    fn lock(&self) -> MutexGuard<'_, Option<PathBuf>> {
        self.file.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn views(entries: &[Entry]) -> Vec<RecentProject> {
    entries
        .iter()
        .map(|entry| RecentProject {
            id: entry.id,
            name: project_name(&entry.path),
            folder: entry
                .path
                .parent()
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            source_language: entry.language.clone(),
            pages: entry.pages,
        })
        .collect()
}

/// Lo guardado, o nada si falta o está dañado. Falla si no se pudo leer o lo
/// guardó una versión posterior: eso no hay que sustituirlo.
fn read(file: Option<&Path>) -> io::Result<Vec<Entry>> {
    #[derive(Deserialize)]
    struct Header {
        format: u32,
    }

    let source = match file.map(File::open) {
        None => return Ok(Vec::new()),
        Some(Err(error)) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Some(source) => source?,
    };
    let mut text = Vec::new();
    source.take(MAX_BYTES).read_to_end(&mut text)?;
    if serde_json::from_slice::<Header>(&text).is_ok_and(|header| header.format > FORMAT) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let mut entries = match serde_json::from_slice::<Stored>(&text) {
        Ok(stored) if stored.format == FORMAT => stored.projects,
        _ => Vec::new(),
    };
    // Musubi no escribe ID repetidos: abrirían un proyecto distinto del elegido.
    let mut seen = BTreeSet::from([u32::MAX]);
    entries.retain(|entry| seen.insert(entry.id));
    entries.truncate(LIMIT);
    Ok(entries)
}

/// Sustituye el archivo de una vez: un corte deja el anterior.
fn write(file: Option<&Path>, projects: Vec<Entry>) -> io::Result<()> {
    let Some(file) = file else {
        return Ok(());
    };
    let format = FORMAT;
    let text = serde_json::to_vec(&Stored { format, projects })?;
    if let Some(directory) = file.parent() {
        fs::create_dir_all(directory)?;
    }
    // Otra ventana de Musubi usa su propio borrador.
    let draft = file.with_extension(format!("{}.tmp", std::process::id()));
    let written = File::create(&draft)
        .and_then(|mut target| {
            target.write_all(&text)?;
            target.sync_all()
        })
        .and_then(|()| fs::rename(&draft, file));
    if written.is_err() {
        // Contiene las mismas rutas que la lista.
        let _ = fs::remove_file(&draft);
    }
    written
}

/// Las dos rutas se escriben igual. En Windows no importan las mayúsculas ni el
/// separador. No consulta el disco.
fn same_path(left: &Path, right: &Path) -> bool {
    if !cfg!(windows) {
        return left == right;
    }
    let [left, right] =
        [left, right].map(|path| PathBuf::from(path.to_string_lossy().to_lowercase()));
    left == right
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::dto::PageItem;

    /// Carpeta temporal que se borra al terminar la prueba.
    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let unique = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("musubi-recientes-{}-{unique}", std::process::id());
            let path = std::env::temp_dir().join(name);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn recents(&self) -> Recents {
            Recents::new(Some(self.0.join("perfil")))
        }

        fn file(&self) -> PathBuf {
            self.0.join("perfil").join(FILE)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn project(pages: u32) -> ProjectView {
        let page = |number: u32| PageItem {
            id: number.to_string(),
            number,
            regions: 0,
            panels: 0,
            conflicts: 0,
            image: None,
            size: None,
            notice: None,
            unavailable: None,
        };
        ProjectView {
            name: String::new(),
            source_language: "ja".to_owned(),
            pages: (1..=pages).map(page).collect(),
            synced: false,
        }
    }

    fn names(recents: &Recents) -> Vec<String> {
        recents
            .list()
            .into_iter()
            .map(|recent| recent.name)
            .collect()
    }

    #[test]
    fn the_last_opened_project_comes_first_and_survives_a_restart() {
        let folder = Folder::new();
        let recents = folder.recents();
        assert_eq!(recents.list(), []);
        recents.remember(Path::new("C:/manga/Tren/cap01.musubi"), &project(2));
        recents.remember(Path::new("C:/manga/Torre/cap01.musubi"), &project(5));
        let expected = |id, folder: &str, pages| RecentProject {
            id,
            name: "cap01".to_owned(),
            folder: folder.to_owned(),
            source_language: "ja".to_owned(),
            pages,
        };
        let list = folder.recents().list();
        assert_eq!(list, [expected(2, "Torre", 5), expected(1, "Tren", 2)]);

        // Volver a abrirlo lo adelanta con sus páginas de ahora y el mismo ID.
        recents.remember(Path::new("C:/manga/Tren/cap01.musubi"), &project(3));
        let list = folder.recents().list();
        assert_eq!(list, [expected(1, "Tren", 3), expected(2, "Torre", 5)]);
        let directory = recents.directory(2).unwrap();
        assert_eq!(directory, Path::new("C:/manga/Torre/cap01.musubi"));
    }

    #[cfg(windows)]
    #[test]
    fn the_same_folder_with_other_capitals_is_not_repeated() {
        let folder = Folder::new();
        let recents = folder.recents();
        recents.remember(Path::new(r"C:\Manga\Órbita.musubi"), &project(1));
        recents.remember(Path::new(r"c:/manga/órbita.MUSUBI/"), &project(1));
        assert_eq!(names(&recents), ["órbita"]);
    }

    #[test]
    fn the_oldest_are_forgotten() {
        let folder = Folder::new();
        let recents = folder.recents();
        for number in 0..=LIMIT {
            let path = format!("C:/manga/{number}.musubi");
            recents.remember(Path::new(&path), &project(1));
        }
        let names = names(&recents);
        assert_eq!(names.len(), LIMIT);
        assert_eq!(names.first(), Some(&LIMIT.to_string()));
        assert_eq!(names.last(), Some(&"1".to_owned()));
    }

    #[test]
    fn forgetting_a_project_does_not_touch_its_folder() {
        let folder = Folder::new();
        let recents = folder.recents();
        let path = folder.0.join("cap01.musubi");
        fs::create_dir(&path).unwrap();
        recents.remember(&path, &project(1));
        recents.remember(Path::new("C:/manga/otro.musubi"), &project(1));
        let left = recents.forget(1).unwrap();
        assert_eq!(left, folder.recents().list());
        assert_eq!(names(&recents), ["otro"]);
        assert!(path.is_dir());
        assert!(recents.directory(1).is_err());
    }

    #[test]
    fn a_damaged_or_foreign_file_counts_as_an_empty_list() {
        let folder = Folder::new();
        let recents = folder.recents();
        recents.remember(Path::new("C:/manga/cap01.musubi"), &project(1));
        let valid = fs::read_to_string(folder.file()).unwrap();
        for text in [
            "",
            "{",
            "[]",
            &valid[..valid.len() - 1],
            &valid.replace("\"format\":1", "\"format\":0"),
        ] {
            fs::write(folder.file(), text).unwrap();
            assert_eq!(recents.list(), [], "{text}");
        }
        // Y se puede volver a usar.
        recents.remember(Path::new("C:/manga/cap02.musubi"), &project(1));
        assert_eq!(names(&recents), ["cap02"]);
    }

    #[test]
    fn a_list_that_cannot_be_read_is_not_replaced() {
        let folder = Folder::new();
        let recents = folder.recents();
        recents.remember(Path::new("C:/manga/cap01.musubi"), &project(1));
        // De una versión posterior, con campos que esta no conoce.
        let later = r#"{"format":2,"works":[]}"#;
        fs::write(folder.file(), later).unwrap();
        recents.remember(Path::new("C:/manga/cap02.musubi"), &project(1));
        assert_eq!(recents.list(), []);
        assert!(recents.forget(1).is_err());
        assert_eq!(fs::read_to_string(folder.file()).unwrap(), later);
        // Abrir una carpeta como archivo falla, y no es que no exista.
        fs::remove_file(folder.file()).unwrap();
        fs::create_dir(folder.file()).unwrap();
        assert!(recents.forget(1).is_err());
        assert!(folder.file().is_dir());
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_write_keeps_the_list_and_leaves_no_draft() {
        use std::os::windows::fs::OpenOptionsExt;

        const FILE_SHARE_READ: u32 = 1;
        let folder = Folder::new();
        let recents = folder.recents();
        recents.remember(Path::new("C:/manga/cap01.musubi"), &project(1));
        // Otro programa deja leer el archivo, pero no sustituirlo.
        let reader = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(folder.file())
            .unwrap();
        assert!(recents.forget(1).is_err());
        assert_eq!(names(&recents), ["cap01"]);
        // El borrador llevaría las mismas rutas.
        assert_eq!(fs::read_dir(folder.0.join("perfil")).unwrap().count(), 1);
        drop(reader);
        assert_eq!(recents.forget(1).unwrap(), []);
    }

    #[test]
    fn a_handmade_file_cannot_confuse_two_projects() {
        let folder = Folder::new();
        let recents = folder.recents();
        let entry = |id: u32, name: &str| {
            format!(r#"{{"id":{id},"path":"C:/{name}.musubi","language":"ja","pages":1}}"#)
        };
        let entries = [entry(5, "a"), entry(5, "b"), entry(u32::MAX, "c")].join(",");
        fs::create_dir_all(folder.0.join("perfil")).unwrap();
        let text = format!(r#"{{"format":1,"projects":[{entries}]}}"#);
        fs::write(folder.file(), text).unwrap();
        recents.remember(Path::new("C:/d.musubi"), &project(1));
        let list = recents.list().into_iter();
        let list: Vec<_> = list.map(|recent| (recent.id, recent.name)).collect();
        assert_eq!(list, [(6, "d".to_owned()), (5, "a".to_owned())]);
    }

    #[test]
    fn without_a_place_to_store_it_the_application_still_works() {
        let recents = Recents::new(None);
        recents.remember(Path::new("C:/manga/cap01.musubi"), &project(1));
        assert_eq!(recents.list(), []);

        // La carpeta del perfil es un archivo: no se puede escribir dentro.
        let folder = Folder::new();
        fs::write(folder.0.join("perfil"), "").unwrap();
        let recents = folder.recents();
        recents.remember(Path::new("C:/manga/cap01.musubi"), &project(1));
        assert_eq!(recents.list(), []);
        assert!(recents.forget(1).is_err());
    }
}
