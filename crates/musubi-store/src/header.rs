//! Lectura de la cabecera de una base sin modificar ningún archivo.
//!
//! Abrir una base con SQLite de la forma habitual puede crear su `-shm`,
//! recuperar su `-wal` o volcarlo al cerrar. Antes de saber que el archivo es
//! de Musubi no se puede hacer nada de eso, así que la identidad se lee de la
//! cabecera de 100 bytes de la primera página
//! ([formato](https://sqlite.org/fileformat2.html#the_database_header)):
//!
//! * Si el `-wal` contiene una versión confirmada de esa página, es la
//!   vigente: una base puede haberse migrado sin volcar todavía el cambio.
//!   Se comprueba la cadena de sumas igual que la recuperación de SQLite.
//! * Si no, se lee del archivo principal con una conexión `immutable`, que no
//!   toma bloqueos ni usa archivos auxiliares. No se abre con la biblioteca
//!   estándar porque en Unix cerrar un descriptor propio soltaría los
//!   bloqueos que otra conexión de este proceso tenga sobre la base.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufReader, ErrorKind, Read};
use std::path::Path;

use rusqlite::{Connection, OpenFlags};

use crate::error::StoreError;

const HEADER_LEN: usize = 100;
const USER_VERSION_OFFSET: usize = 60;
const APPLICATION_ID_OFFSET: usize = 68;

const WAL_HEADER_LEN: usize = 32;
const WAL_FRAME_HEADER_LEN: usize = 24;
/// Marca de un WAL. Su último bit indica el orden de bytes de las sumas.
const WAL_MAGIC: u32 = 0x377F_0682;

/// Identidad que declara una base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DeclaredIdentity {
    pub application_id: i32,
    pub user_version: i32,
}

/// Lee la identidad de la base `path`, cuyo `-wal` sería `wal`. No crea ni
/// modifica ningún archivo. Una base vacía declara ceros.
pub(crate) fn read_identity(path: &Path, wal: &Path) -> Result<DeclaredIdentity, StoreError> {
    // SQLite descarta el WAL de una base vacía.
    if std::fs::metadata(path)?.len() > 0
        && let Some(identity) = wal_identity(wal)?
    {
        return Ok(identity);
    }
    let connection = Connection::open_with_flags(
        immutable_uri(path),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_URI,
    )?;
    // Solo se lee la primera página. Con esta opción SQLite no rechaza un
    // archivo más corto de lo que declara, como el que deja un volcado del WAL
    // a medias; la apertura normal comprueba después la integridad.
    connection.pragma_update(None, "writable_schema", true)?;
    let read = |name| connection.pragma_query_value(None, name, |row| row.get(0));
    Ok(DeclaredIdentity {
        application_id: read("application_id")?,
        user_version: read("user_version")?,
    })
}

/// URI `immutable` de una ruta. Codifica todo lo que no es alfanumérico, de
/// modo que ningún carácter de la ruta se interpreta como parte de la URI.
fn immutable_uri(path: &Path) -> String {
    let mut uri = String::from("file:");
    for byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() {
            uri.push(char::from(*byte));
        } else {
            // Escribir en una cadena no falla.
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri.push_str("?immutable=1");
    uri
}

fn wal_identity(wal: &Path) -> Result<Option<DeclaredIdentity>, StoreError> {
    let file = match File::open(wal) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let header = committed_header(BufReader::new(file))?;
    Ok(header.map(|header| DeclaredIdentity {
        application_id: word(&header, APPLICATION_ID_OFFSET).cast_signed(),
        user_version: word(&header, USER_VERSION_OFFSET).cast_signed(),
    }))
}

/// Cabecera de la base en la última confirmación válida del WAL, si alguna
/// contiene la primera página. Como SQLite, ignora todo lo que sigue al primer
/// marco que no encadena. Solo retiene una página a la vez.
fn committed_header(mut wal: impl Read) -> std::io::Result<Option<[u8; HEADER_LEN]>> {
    let mut header = [0; WAL_HEADER_LEN];
    if !read_full(&mut wal, &mut header)? || word(&header, 0) & !1 != WAL_MAGIC {
        return Ok(None);
    }
    let mut sum = Checksum {
        big_endian: word(&header, 0) & 1 == 1,
        value: (0, 0),
    };
    sum.add(&header[..24]);
    let page_size = word(&header, 8);
    if sum.value != (word(&header, 24), word(&header, 28))
        || !page_size.is_power_of_two()
        || !(512..=65_536).contains(&page_size)
    {
        return Ok(None);
    }
    let mut page = vec![0; page_size as usize];
    let mut frame = [0; WAL_FRAME_HEADER_LEN];
    let mut pending = None;
    let mut committed = None;
    while read_full(&mut wal, &mut frame)? && read_full(&mut wal, &mut page)? {
        sum.add(&frame[..8]);
        sum.add(&page);
        let page_number = word(&frame, 0);
        if page_number == 0
            || frame[8..16] != header[16..24]
            || sum.value != (word(&frame, 16), word(&frame, 20))
        {
            break;
        }
        if page_number == 1 {
            pending = page.first_chunk().copied();
        }
        // El último marco de una transacción lleva el tamaño de la base.
        if word(&frame, 4) != 0 && pending.is_some() {
            committed = pending.take();
        }
    }
    Ok(committed)
}

/// Suma acumulada de los marcos de un WAL.
struct Checksum {
    big_endian: bool,
    value: (u32, u32),
}

impl Checksum {
    /// `bytes` debe tener una longitud múltiplo de 8.
    fn add(&mut self, bytes: &[u8]) {
        let read = |bytes: &[u8; 4]| match self.big_endian {
            true => u32::from_be_bytes(*bytes),
            false => u32::from_le_bytes(*bytes),
        };
        let (mut first, mut second) = self.value;
        for pair in bytes.as_chunks::<4>().0.as_chunks::<2>().0 {
            first = first.wrapping_add(read(&pair[0])).wrapping_add(second);
            second = second.wrapping_add(read(&pair[1])).wrapping_add(first);
        }
        self.value = (first, second);
    }
}

/// Entero de 32 bits en el orden de bytes de las cabeceras de SQLite.
fn word(bytes: &[u8], offset: usize) -> u32 {
    let mut value = [0; 4];
    value.copy_from_slice(&bytes[offset..offset + 4]);
    u32::from_be_bytes(value)
}

/// Llena `buffer`. Devuelve `false` si el flujo termina antes.
fn read_full(reader: &mut impl Read, buffer: &mut [u8]) -> std::io::Result<bool> {
    match reader.read_exact(buffer) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn wal_path(path: &Path) -> PathBuf {
        let mut wal = path.as_os_str().to_owned();
        wal.push("-wal");
        wal.into()
    }

    fn identity(application_id: i32, user_version: i32) -> DeclaredIdentity {
        DeclaredIdentity {
            application_id,
            user_version,
        }
    }

    #[test]
    fn the_identity_includes_only_committed_wal_frames() {
        let directory = tempfile::tempdir().unwrap();
        // La ruta no se interpreta como parte de la URI.
        let path = directory.path().join("base #1%20 año&x=1.sqlite");
        let wal = wal_path(&path);
        for page_size in [512, 4096, 65_536] {
            let connection = Connection::open(&path).unwrap();
            connection
                .pragma_update(None, "page_size", page_size)
                .unwrap();
            connection
                .execute_batch(
                    "PRAGMA application_id = -7; PRAGMA user_version = 3;
                     CREATE TABLE t(x); PRAGMA journal_mode = WAL;
                     PRAGMA wal_autocheckpoint = 0;",
                )
                .unwrap();
            assert_eq!(read_identity(&path, &wal).unwrap(), identity(-7, 3));

            connection
                .execute_batch("PRAGMA user_version = 4; INSERT INTO t VALUES (zeroblob(200000));")
                .unwrap();
            assert_eq!(read_identity(&path, &wal).unwrap(), identity(-7, 4));

            // Una segunda confirmación que no llegó entera no cuenta.
            let complete = std::fs::read(&wal).unwrap();
            connection
                .execute_batch("PRAGMA user_version = 5;")
                .unwrap();
            let longer = std::fs::read(&wal).unwrap();
            assert!(longer.len() > complete.len());
            let version = |bytes: &[u8]| {
                committed_header(bytes)
                    .unwrap()
                    .map(|header| word(&header, USER_VERSION_OFFSET))
            };
            assert_eq!(version(&longer), Some(5));
            assert_eq!(version(&longer[..longer.len() - 1]), Some(4));
            let mut damaged = longer.clone();
            *damaged.last_mut().unwrap() ^= 1;
            assert_eq!(version(&damaged), Some(4));
            // Ni una cabecera dañada.
            damaged[20] ^= 1;
            assert_eq!(version(&damaged), None);
            assert_eq!(version(b""), None);
            drop(connection);
            std::fs::remove_file(&path).unwrap();
        }
    }

    /// Un volcado del WAL interrumpido deja la primera página al día y un
    /// archivo más corto de lo que declara.
    #[test]
    fn a_shorter_file_still_declares_its_identity() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("base.sqlite");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "PRAGMA application_id = 9; PRAGMA user_version = 2;
                 CREATE TABLE t(x); INSERT INTO t VALUES (zeroblob(50000));",
            )
            .unwrap();
        drop(connection);
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(4096).unwrap();
        drop(file);
        assert_eq!(
            read_identity(&path, &wal_path(&path)).unwrap(),
            identity(9, 2)
        );
    }
}
