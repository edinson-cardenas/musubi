//! Apertura de archivos ajenos o sin acceso y creación de la serie: no se
//! escribe junto a una base que no es de Musubi ni se sustituye un archivo
//! (S1.6, §4.5, §6.2).

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Barrier;
use std::time::SystemTime;

use common::{fixture, series_snapshot};
use musubi_domain::{RawUlid, SequentialIdGenerator, Series, SeriesId, StyleGuide};
use musubi_store::{
    DatabaseFailure, DatabaseKind, PROJECT_DATABASE, Project, SeriesStore, StoreError,
};
use rusqlite::Connection;

/// Archivos y directorios de una carpeta, con su contenido y su fecha.
fn contents(folder: &Path) -> BTreeMap<String, (Option<Vec<u8>>, SystemTime)> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let bytes = entry
                .file_type()
                .unwrap()
                .is_file()
                .then(|| std::fs::read(entry.path()).unwrap());
            let modified = std::fs::metadata(entry.path()).unwrap().modified().unwrap();
            let name = entry.file_name().into_string().unwrap();
            (name, (bytes, modified))
        })
        .collect()
}

fn companion(path: &Path, suffix: &str) -> PathBuf {
    let mut companion = path.as_os_str().to_owned();
    companion.push(suffix);
    companion.into()
}

/// Ejecuta `sql` sobre la base de `path` y deja sus archivos como si el
/// proceso se hubiera cortado sin volcar el WAL.
fn interrupted_write(path: &Path, sql: &str) {
    let copies = tempfile::tempdir().unwrap();
    let connection = Connection::open(path).unwrap();
    connection
        .execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")
        .unwrap();
    connection.execute_batch(sql).unwrap();
    for suffix in ["", "-wal", "-shm"] {
        let copy = copies.path().join(format!("copia{suffix}"));
        std::fs::copy(companion(path, suffix), copy).unwrap();
    }
    drop(connection);
    for suffix in ["", "-wal", "-shm"] {
        let copy = copies.path().join(format!("copia{suffix}"));
        std::fs::copy(copy, companion(path, suffix)).unwrap();
    }
    assert!(std::fs::metadata(companion(path, "-wal")).unwrap().len() > 0);
}

fn new_series(number: u128) -> Series {
    Series {
        id: SeriesId::from_raw(RawUlid::from_parts(1, number)),
        name: format!("Serie {number}"),
        style: StyleGuide::default(),
    }
}

/// Carpeta con una base cerrada de la clase indicada, y su ruta.
fn musubi_base(kind: DatabaseKind) -> (tempfile::TempDir, PathBuf) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join(PROJECT_DATABASE);
    match kind {
        DatabaseKind::Project => {
            let fixture = fixture();
            drop(fixture.project);
            std::fs::copy(fixture.root.join(PROJECT_DATABASE), &path).unwrap();
        }
        DatabaseKind::Series => {
            drop(SeriesStore::create(&path, &new_series(1)).unwrap());
        }
    }
    (folder, path)
}

/// Abre la base como proyecto o como serie.
fn open_error(kind: DatabaseKind, path: &Path) -> StoreError {
    match kind {
        DatabaseKind::Project => Project::open(path.parent().unwrap()).map(drop),
        DatabaseKind::Series => SeriesStore::open(path).map(drop),
    }
    .unwrap_err()
}

#[test]
fn a_foreign_or_newer_file_is_rejected_without_touching_its_folder() {
    const FOREIGN: &str = "CREATE TABLE notas(x); INSERT INTO notas VALUES ('ajena');";
    let kinds = [DatabaseKind::Project, DatabaseKind::Series];
    for (kind, other) in [(kinds[0], kinds[1]), (kinds[1], kinds[0])] {
        let wrong = StoreError::WrongDatabase { expected: kind };
        let too_new = StoreError::SchemaTooNew {
            found: 99,
            supported: kind.schema_version(),
        };
        let mut cases = Vec::new();

        for bytes in [&b""[..], b"nota", &[7; 9000]] {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join(PROJECT_DATABASE);
            std::fs::write(&path, bytes).unwrap();
            cases.push((folder, path, wrong.clone()));
        }

        let foreign = || {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join(PROJECT_DATABASE);
            Connection::open(&path)
                .unwrap()
                .execute_batch(FOREIGN)
                .unwrap();
            (folder, path)
        };
        let (folder, path) = foreign();
        cases.push((folder, path, wrong.clone()));
        let (folder, path) = foreign();
        interrupted_write(&path, "PRAGMA application_id = 5; PRAGMA user_version = 2;");
        cases.push((folder, path, wrong.clone()));

        let (folder, path) = musubi_base(other);
        cases.push((folder, path, wrong.clone()));

        let (folder, path) = musubi_base(kind);
        Connection::open(&path)
            .unwrap()
            .execute_batch("PRAGMA user_version = 99;")
            .unwrap();
        cases.push((folder, path, too_new.clone()));
        // La versión posterior solo consta en el WAL.
        let (folder, path) = musubi_base(kind);
        interrupted_write(&path, "PRAGMA user_version = 99;");
        cases.push((folder, path, too_new.clone()));

        for (index, (folder, path, expected)) in cases.into_iter().enumerate() {
            let before = contents(folder.path());
            assert_eq!(open_error(kind, &path), expected, "{kind:?} {index}");
            assert_eq!(contents(folder.path()), before, "{kind:?} {index}");
        }
    }
}

#[test]
fn a_musubi_base_with_a_pending_wal_still_opens() {
    let fixture = fixture();
    let expected = fixture.project.load().unwrap();
    drop(fixture.project);
    interrupted_write(
        &fixture.root.join(PROJECT_DATABASE),
        "ANALYZE; PRAGMA user_version = 4;",
    );
    let (project, report) = Project::open(&fixture.root).unwrap();
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(project.load().unwrap(), expected);
}

/// Mientras viva el valor devuelto, nadie más puede abrir el archivo. `None` si
/// el sistema no lo impide, como a un administrador en Unix.
#[cfg(windows)]
fn block_access(path: &Path) -> Option<impl Drop + use<>> {
    use std::os::windows::fs::OpenOptionsExt;
    struct Blocked(#[allow(dead_code)] std::fs::File);
    impl Drop for Blocked {
        fn drop(&mut self) {}
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(path)
        .unwrap();
    Some(Blocked(file))
}

#[cfg(unix)]
fn block_access(path: &Path) -> Option<impl Drop + use<>> {
    use std::os::unix::fs::PermissionsExt;
    struct Blocked(PathBuf, std::fs::Permissions);
    impl Drop for Blocked {
        fn drop(&mut self) {
            std::fs::set_permissions(&self.0, self.1.clone()).unwrap();
        }
    }
    let original = std::fs::metadata(path).unwrap().permissions();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0)).unwrap();
    let blocked = Blocked(path.to_owned(), original);
    std::fs::File::open(path).is_err().then_some(blocked)
}

#[test]
fn a_file_without_access_is_neither_missing_nor_damaged() {
    for kind in [DatabaseKind::Project, DatabaseKind::Series] {
        let (folder, path) = musubi_base(kind);
        let Some(blocked) = block_access(&path) else {
            return;
        };
        let error = open_error(kind, &path);
        drop(blocked);
        assert_eq!(
            error.database_failure(),
            Some(DatabaseFailure::NoAccess),
            "{error:?}"
        );
        let names: Vec<_> = contents(folder.path()).into_keys().collect();
        assert_eq!(names, [PROJECT_DATABASE], "{kind:?}");
        // Al recuperar el acceso, el mismo archivo se abre.
        match kind {
            DatabaseKind::Project => drop(Project::open(folder.path()).unwrap()),
            DatabaseKind::Series => drop(SeriesStore::open(&path).unwrap()),
        }
    }
}

/// Una base antigua que no se puede migrar porque es de solo lectura no está
/// dañada.
#[test]
fn a_read_only_base_that_needs_a_migration_is_not_damaged() {
    let fixture = fixture();
    drop(fixture.project);
    common::downgrade(&fixture.root, 1);
    let path = fixture.root.join(PROJECT_DATABASE);
    let original = std::fs::metadata(&path).unwrap().permissions();
    let mut read_only = original.clone();
    read_only.set_readonly(true);
    std::fs::set_permissions(&path, read_only).unwrap();
    if std::fs::OpenOptions::new().write(true).open(&path).is_ok() {
        return;
    }
    let error = Project::open(&fixture.root).unwrap_err();
    std::fs::set_permissions(&path, original).unwrap();
    assert_eq!(
        error.database_failure(),
        Some(DatabaseFailure::NoAccess),
        "{error:?}"
    );
    assert!(Project::open(&fixture.root).is_ok());
}

#[test]
fn a_created_series_leaves_only_its_database() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("nueva.sqlite");
    let mut ids = SequentialIdGenerator::new(1);
    let snapshot = series_snapshot(&mut ids, &path);
    let names: Vec<_> = contents(folder.path()).into_keys().collect();
    assert_eq!(names, ["nueva.sqlite"]);
    let store = SeriesStore::open(&path).unwrap();
    assert_eq!(store.current().unwrap(), snapshot);
}

#[test]
fn creating_a_series_never_replaces_what_is_already_there() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("ajeno.sqlite");
    std::fs::write(&file, b"ajeno").unwrap();
    let empty = folder.path().join("vacio.sqlite");
    std::fs::write(&empty, b"").unwrap();
    let directory = folder.path().join("carpeta");
    std::fs::create_dir(&directory).unwrap();
    // SQLite aplicaría a la base nueva un WAL huérfano con su nombre.
    let orphan = folder.path().join("huerfano.sqlite");
    std::fs::write(companion(&orphan, "-wal"), b"wal").unwrap();
    let before = contents(folder.path());
    for path in [&file, &empty, &directory, &orphan] {
        assert_eq!(
            SeriesStore::create(path, &new_series(1)).unwrap_err(),
            StoreError::AlreadyExists,
        );
        assert_eq!(contents(folder.path()), before);
    }
}

#[test]
fn only_one_of_several_simultaneous_creations_wins() {
    for _ in 0..8 {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("serie.sqlite");
        let barrier = Barrier::new(4);
        let results: Vec<_> = std::thread::scope(|scope| {
            let threads: Vec<_> = (1..=4)
                .map(|number| {
                    let (path, barrier) = (&path, &barrier);
                    scope.spawn(move || {
                        let series = new_series(number);
                        barrier.wait();
                        SeriesStore::create(path, &series).map(|_| series)
                    })
                })
                .collect();
            threads
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .collect()
        });
        let winners: Vec<_> = results.iter().flatten().collect();
        assert_eq!(winners.len(), 1, "{results:?}");
        for error in results.iter().filter_map(|result| result.as_ref().err()) {
            assert_eq!(*error, StoreError::AlreadyExists);
        }
        let store = SeriesStore::open(&path).unwrap();
        assert_eq!(store.current().unwrap().series(), winners[0]);
        drop(store);
        let names: Vec<_> = contents(folder.path()).into_keys().collect();
        assert_eq!(names, ["serie.sqlite"]);
    }
}
