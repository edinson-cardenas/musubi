//! Una ruta relativa que empieza por `file:` es un archivo, no una URI de
//! SQLite (§6.2). La prueba cambia el directorio de trabajo del proceso, así
//! que debe seguir sola en este archivo.

use std::path::PathBuf;

use musubi_domain::{RawUlid, Series, SeriesId, StyleGuide};
use musubi_store::SeriesStore;

/// Restaura el directorio de trabajo también si la prueba falla.
struct WorkingDirectory(PathBuf);

impl Drop for WorkingDirectory {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.0);
    }
}

/// En Windows, `file:serie.sqlite` es un flujo alternativo del archivo `file`;
/// en Unix, un nombre corriente. Como URI, SQLite abriría `serie.sqlite`.
#[test]
fn a_relative_path_starting_with_file_is_not_a_uri() {
    let folder = tempfile::tempdir().unwrap();
    // Se declara después de `folder` para actuar antes de que se borre: Windows
    // no borra el directorio de trabajo de un proceso.
    let _original = WorkingDirectory(std::env::current_dir().unwrap());
    std::env::set_current_dir(folder.path()).unwrap();
    let [wanted, other] = [1, 2].map(|number| Series {
        id: SeriesId::from_raw(RawUlid::from_parts(1, number)),
        name: format!("Serie {number}"),
        style: StyleGuide::default(),
    });
    drop(SeriesStore::create("copia.sqlite", &wanted).unwrap());
    drop(SeriesStore::create("serie.sqlite", &other).unwrap());
    let bytes = std::fs::read("copia.sqlite").unwrap();
    std::fs::write("file:serie.sqlite", bytes).unwrap();

    let opened = SeriesStore::open("file:serie.sqlite")
        .and_then(|store| store.current())
        .map(|snapshot| snapshot.series().id);
    assert_eq!(opened, Ok(wanted.id));
}
