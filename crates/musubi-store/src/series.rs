//! `series.sqlite`: guía de estilo, glosario y personajes de una serie (§4.5).
//!
//! Cada confirmación de la serie crea una versión con su instantánea
//! completa, inmutable. Un capítulo adopta una versión copiando esa
//! instantánea en su propia base mediante un comando del capítulo
//! ([`crate::ChapterWriter::adopt_series`]); las dos bases nunca comparten
//! una transacción.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use musubi_domain::stages::translation::{GlossaryEntry, KnownCharacter};
use musubi_domain::{
    ChapterStyle, EditorialText, Fingerprint, LinguisticGuide, Series, StyleGuide,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};

use crate::codec::{self, DecodeError, Decoded};
use crate::error::{DatabaseKind, StoreError};
use crate::fingerprint::sha256;
use crate::paths;
use crate::revision::{CommandKind, Committed, SeriesVersion};
use crate::schema::{self, OpenMode};
use crate::time::now_ms;

/// Prefijo del directorio hermano en el que se prepara una serie nueva.
const STAGING_PREFIX: &str = ".musubi-series-";

/// Datos aplicados de una versión de la serie: lo que necesita un capítulo
/// para reproducir sus entradas sin leer `series.sqlite`.
///
/// Solo [`SeriesStore`] la construye, a partir de una versión confirmada, de
/// modo que un capítulo no puede adoptar datos que no pasaron por la serie.
/// Su huella SHA-256 detecta incoherencias y daños entre la instantánea y
/// sus datos; no protege frente a una manipulación deliberada, porque quien
/// edita el archivo puede recalcularla.
#[derive(Clone, PartialEq)]
pub struct SeriesSnapshot {
    version: SeriesVersion,
    series: Series,
    glossary: Vec<GlossaryEntry>,
    characters: Vec<KnownCharacter>,
}

impl fmt::Debug for SeriesSnapshot {
    /// No muestra el nombre de la serie ni el contenido del glosario.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SeriesSnapshot")
            .field("series_id", &self.series.id)
            .field("version", &self.version)
            .field("glossary_entries", &self.glossary.len())
            .field("characters", &self.characters.len())
            .finish_non_exhaustive()
    }
}

/// Contenido lingüístico de una serie aplicada a un capítulo: lo que pueden
/// usar las peticiones de la biblia y de la traducción (§6.5).
///
/// No incluye la versión ni el nombre de la serie, la tipografía ni el
/// destino de las notas. Adoptar una versión que solo cambia esos datos deja
/// igual este valor y su huella, así que no debe dejar obsoleta ninguna
/// propuesta remota (§5.1).
#[derive(Clone, Copy, PartialEq)]
pub struct LinguisticContent<'a> {
    pub glossary: &'a [GlossaryEntry],
    pub characters: &'a [KnownCharacter],
    /// Guía efectiva: la de la serie con los ajustes del capítulo.
    pub guide: LinguisticGuide,
}

impl fmt::Debug for LinguisticContent<'_> {
    /// No muestra el contenido del glosario ni los nombres.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinguisticContent")
            .field("glossary_entries", &self.glossary.len())
            .field("characters", &self.characters.len())
            .finish_non_exhaustive()
    }
}

impl LinguisticContent<'_> {
    /// SHA-256 de la forma canónica. Cambia si cambia cualquiera de sus
    /// datos, incluido el orden del glosario o de los personajes.
    pub fn fingerprint(&self) -> Fingerprint {
        let value = json!({
            "glossary": self.glossary.iter().map(codec::glossary_entry).collect::<Vec<_>>(),
            "characters": self.characters.iter().map(codec::character).collect::<Vec<_>>(),
            "guide": codec::linguistic_guide(&self.guide),
        });
        sha256(codec::canonical(&value).as_bytes())
    }
}

impl SeriesSnapshot {
    pub const fn version(&self) -> SeriesVersion {
        self.version
    }

    pub const fn series(&self) -> &Series {
        &self.series
    }

    pub fn glossary(&self) -> &[GlossaryEntry] {
        &self.glossary
    }

    pub fn characters(&self) -> &[KnownCharacter] {
        &self.characters
    }

    /// Contenido lingüístico de la serie con los ajustes del capítulo.
    pub fn linguistic(&self, chapter: &ChapterStyle) -> LinguisticContent<'_> {
        LinguisticContent {
            glossary: &self.glossary,
            characters: &self.characters,
            guide: self.series.style.for_chapter(chapter).linguistic(),
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        json!({
            "version": self.version.get(),
            "series": codec::series(&self.series),
            "glossary": self.glossary.iter().map(codec::glossary_entry).collect::<Vec<_>>(),
            "characters": self.characters.iter().map(codec::character).collect::<Vec<_>>(),
        })
    }

    pub(crate) fn from_json(value: &Value) -> Decoded<Self> {
        let version = i64::try_from(codec::unsigned(codec::get(value, "version")?)?)
            .map_err(|_| DecodeError::Malformed)?;
        Ok(Self {
            version: SeriesVersion::from_sql(version).map_err(|_| DecodeError::Malformed)?,
            series: codec::decode_series(codec::get(value, "series")?)?,
            glossary: codec::decode_list(
                codec::get(value, "glossary")?,
                codec::decode_glossary_entry,
            )?,
            characters: codec::decode_list(
                codec::get(value, "characters")?,
                codec::decode_character,
            )?,
        })
    }

    /// JSON canónico con el que se guarda y se calcula la huella.
    pub(crate) fn canonical(&self) -> String {
        codec::canonical(&self.to_json())
    }

    /// SHA-256 de la forma canónica. El capítulo la guarda junto a la
    /// instantánea y la comprueba al leerla.
    pub fn fingerprint(&self) -> Fingerprint {
        sha256(self.canonical().as_bytes())
    }

    /// Reconstruye una instantánea guardada y comprueba su huella.
    pub(crate) fn from_stored(text: &str, fingerprint: &[u8]) -> Result<Self, StoreError> {
        let corrupt = StoreError::CorruptRecord {
            record: "series_snapshot",
        };
        let snapshot = codec::parse(text)
            .and_then(|value| Self::from_json(&value))
            .map_err(|error| decode_error("series_snapshot", error))?;
        let expected =
            Fingerprint::from_bytes(fingerprint.try_into().map_err(|_| corrupt.clone())?);
        // La forma canónica debe reproducirse byte a byte.
        if snapshot.canonical() != text || snapshot.fingerprint() != expected {
            return Err(corrupt);
        }
        Ok(snapshot)
    }
}

pub(crate) fn decode_error(record: &'static str, error: DecodeError) -> StoreError {
    match error {
        DecodeError::Malformed => StoreError::CorruptRecord { record },
        DecodeError::State(state) => StoreError::CorruptState(state),
    }
}

/// Base de una serie. Sus operaciones solo confirman en `series.sqlite`.
pub struct SeriesStore {
    connection: Connection,
}

impl fmt::Debug for SeriesStore {
    /// No muestra la ruta de la base, que `Connection` sí incluye.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SeriesStore").finish_non_exhaustive()
    }
}

impl SeriesStore {
    /// Crea `series.sqlite` con la versión 1 de la serie. La carpeta de `path`
    /// debe existir.
    ///
    /// La base se prepara en un directorio hermano temporal
    /// (`.musubi-series-*`) y se publica cuando está completa: una creación
    /// interrumpida deja como mucho ese directorio, que se puede borrar.
    ///
    /// Nunca sustituye un archivo. Si `path` ya existe, o lo crea otro proceso
    /// entretanto, devuelve [`StoreError::AlreadyExists`]. También si solo
    /// queda un `-wal`, `-shm` o `-journal` de otra base con ese nombre: SQLite
    /// lo aplicaría a la nueva.
    ///
    /// Tras publicarla, la abre con [`SeriesStore::open`]. Si esa apertura
    /// falla, devuelve su error con la serie ya creada y completa en `path`:
    /// otra llamada devolvería [`StoreError::AlreadyExists`], y para
    /// reutilizarla basta con abrirla.
    pub fn create(path: impl AsRef<Path>, series: &Series) -> Result<Self, StoreError> {
        let path = path.as_ref();
        if fs::symlink_metadata(path).is_ok() || schema::check_companions(path)? {
            return Err(StoreError::AlreadyExists);
        }
        let parent = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        let staging = tempfile::Builder::new()
            .prefix(STAGING_PREFIX)
            .tempdir_in(parent)?;
        let staged = prepare(staging.path(), series)?;
        paths::publish_new(staged, path)?;
        // La serie ya está completa en su destino: como en
        // [`crate::Project::create`], un fallo al sincronizar la carpeta o al
        // retirar el directorio vacío no se puede deshacer y se ignora.
        let _ = paths::sync_directory(parent);
        drop(staging);
        Self::open(path)
    }

    /// Abre una serie y comprueba que sus tablas vivas coinciden con la
    /// instantánea de su versión.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let connection = schema::open(path.as_ref(), DatabaseKind::Series, OpenMode::Existing)?;
        let store = Self { connection };
        store.current()?;
        Ok(store)
    }

    pub fn version(&self) -> Result<SeriesVersion, StoreError> {
        read_version(&self.connection)
    }

    /// Estado vigente, leído en una única transacción y comprobado contra
    /// la instantánea registrada de su versión.
    pub fn current(&self) -> Result<SeriesSnapshot, StoreError> {
        let transaction = self.connection.unchecked_transaction()?;
        read_checked(&transaction)
    }

    /// Instantánea inmutable de una versión confirmada.
    pub fn snapshot(&self, version: SeriesVersion) -> Result<SeriesSnapshot, StoreError> {
        read_snapshot(&self.connection, version)
    }

    /// Aplica un comando de la serie sobre la versión esperada. Si cambia el
    /// contenido, crea una versión nueva con su instantánea.
    pub fn commit<T>(
        &mut self,
        expected: SeriesVersion,
        command: &CommandKind,
        apply: impl FnOnce(&mut SeriesWriter<'_>) -> Result<T, StoreError>,
    ) -> Result<Committed<SeriesVersion, T>, StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = read_version(&transaction)?;
        if current != expected {
            return Err(StoreError::RevisionConflict {
                expected: expected.get(),
                current: current.get(),
            });
        }
        let before = read_checked(&transaction)?;
        let value = apply(&mut SeriesWriter {
            transaction: &transaction,
        })?;
        let mut after = read_live(&transaction)?;
        after.version = before.version;
        if after == before {
            return Ok(Committed {
                version: current,
                changed: false,
                value,
            });
        }
        let next = current.next()?;
        transaction.execute(
            "UPDATE series SET version = ?1 WHERE singleton = 1",
            [next.to_sql()?],
        )?;
        record_version(&transaction, next, Some(current), command)?;
        transaction.commit()?;
        Ok(Committed {
            version: next,
            changed: true,
            value,
        })
    }
}

/// Escritura de la serie dentro de una transacción de [`SeriesStore::commit`].
pub struct SeriesWriter<'a> {
    transaction: &'a Transaction<'a>,
}

/// Estado de la serie dentro de una confirmación todavía abierta, con sus
/// escrituras previas. Es un tipo distinto de [`SeriesSnapshot`]: no tiene
/// versión ni huella, así que un capítulo no puede adoptarlo.
///
/// ```compile_fail
/// fn adopt(
///     writer: &mut musubi_store::ChapterWriter<'_>,
///     draft: &musubi_store::SeriesDraft,
/// ) -> Result<(), musubi_store::StoreError> {
///     writer.adopt_series(draft)
/// }
/// ```
#[derive(Clone, PartialEq)]
pub struct SeriesDraft(SeriesSnapshot);

impl fmt::Debug for SeriesDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SeriesDraft")
            .field("series_id", &self.0.series.id)
            .field("glossary_entries", &self.0.glossary.len())
            .field("characters", &self.0.characters.len())
            .finish_non_exhaustive()
    }
}

impl SeriesDraft {
    pub const fn series(&self) -> &Series {
        &self.0.series
    }

    pub fn glossary(&self) -> &[GlossaryEntry] {
        &self.0.glossary
    }

    pub fn characters(&self) -> &[KnownCharacter] {
        &self.0.characters
    }
}

impl SeriesWriter<'_> {
    /// Estado con las escrituras previas de esta transacción, sin confirmar.
    pub fn current(&self) -> Result<SeriesDraft, StoreError> {
        read_live(self.transaction).map(SeriesDraft)
    }

    fn update_data(&mut self, name: &str, style: &StyleGuide) -> Result<(), StoreError> {
        self.transaction.execute(
            "UPDATE series SET data = ?1 WHERE singleton = 1",
            [series_data(name, style)],
        )?;
        Ok(())
    }

    pub fn set_name(&mut self, name: &str) -> Result<(), StoreError> {
        let current = self.current()?;
        self.update_data(name, &current.series().style)
    }

    pub fn set_style(&mut self, style: &StyleGuide) -> Result<(), StoreError> {
        let current = self.current()?;
        self.update_data(&current.series().name, style)
    }

    /// Sustituye el glosario. La base rechaza dos entradas con el mismo
    /// término de origen.
    pub fn set_glossary(&mut self, glossary: &[GlossaryEntry]) -> Result<(), StoreError> {
        self.transaction.execute("DELETE FROM glossary", [])?;
        let mut insert = self
            .transaction
            .prepare("INSERT INTO glossary(position, source, target) VALUES (?1, ?2, ?3)")?;
        for (position, entry) in glossary.iter().enumerate() {
            insert.execute(params![
                position_sql(position)?,
                entry.source.as_str(),
                entry.target.as_str()
            ])?;
        }
        Ok(())
    }

    /// Sustituye los personajes conocidos.
    pub fn set_characters(&mut self, characters: &[KnownCharacter]) -> Result<(), StoreError> {
        self.transaction.execute("DELETE FROM characters", [])?;
        let mut insert = self.transaction.prepare(
            "INSERT INTO characters(id, position, name, gender) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for (position, character) in characters.iter().enumerate() {
            insert.execute(params![
                character.id.to_string(),
                position_sql(position)?,
                character.name.as_str(),
                codec::gender_name(character.gender)
            ])?;
        }
        Ok(())
    }
}

/// Crea en `directory` una base con la versión 1 de la serie y la cierra con
/// todo su contenido en el archivo principal, que es lo único que se publica.
fn prepare(directory: &Path, series: &Series) -> Result<PathBuf, StoreError> {
    let path = directory.join("series.sqlite");
    let mut connection = schema::open(&path, DatabaseKind::Series, OpenMode::Create)?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute(
        "INSERT INTO series(singleton, id, data, version) VALUES (1, ?1, ?2, 1)",
        params![
            series.id.to_string(),
            series_data(&series.name, &series.style)
        ],
    )?;
    let command = CommandKind::new("series.create")?;
    record_version(&transaction, SeriesVersion::FIRST, None, &command)?;
    transaction.commit()?;
    // Al cerrar, SQLite no avisa si no pudo volcar el WAL.
    let busy: bool =
        connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    if busy {
        return Err(StoreError::Database {
            code: rusqlite::ffi::SQLITE_BUSY,
        });
    }
    connection.close().map_err(|(_, error)| error)?;
    Ok(path)
}

pub(crate) fn position_sql(position: usize) -> Result<i64, StoreError> {
    i64::try_from(position).map_err(|_| StoreError::CounterOverflow)
}

fn series_data(name: &str, style: &StyleGuide) -> String {
    codec::canonical(&json!({ "name": name, "style": codec::style(style) }))
}

fn read_version(connection: &Connection) -> Result<SeriesVersion, StoreError> {
    let version: i64 = connection
        .query_row(
            "SELECT version FROM series WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(StoreError::NotFound { entity: "la serie" })?;
    SeriesVersion::from_sql(version)
}

/// Tablas vivas de la serie.
fn read_live(connection: &Connection) -> Result<SeriesSnapshot, StoreError> {
    let (id, data, version): (String, String, i64) = connection
        .query_row(
            "SELECT id, data, version FROM series WHERE singleton = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .ok_or(StoreError::NotFound { entity: "la serie" })?;
    let series = codec::parse(&data)
        .and_then(|value| {
            Ok(Series {
                id: id.parse().map_err(|_| DecodeError::Malformed)?,
                name: codec::string(codec::get(&value, "name")?)?.to_owned(),
                style: codec::decode_style(codec::get(&value, "style")?)?,
            })
        })
        .map_err(|error| decode_error("series", error))?;

    let mut glossary_query =
        connection.prepare("SELECT source, target FROM glossary ORDER BY position")?;
    let glossary = glossary_query
        .query_map([], |row| {
            Ok(GlossaryEntry {
                source: EditorialText::new(row.get::<_, String>(0)?),
                target: EditorialText::new(row.get::<_, String>(1)?),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let mut character_query =
        connection.prepare("SELECT id, name, gender FROM characters ORDER BY position")?;
    let rows = character_query
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let corrupt = StoreError::CorruptRecord {
        record: "character",
    };
    let characters = rows
        .into_iter()
        .map(|(id, name, gender)| {
            Ok(KnownCharacter {
                id: id.parse().map_err(|_| corrupt.clone())?,
                name: EditorialText::new(name),
                gender: codec::gender_from_name(&gender).ok_or(corrupt.clone())?,
            })
        })
        .collect::<Result<Vec<_>, StoreError>>()?;

    Ok(SeriesSnapshot {
        version: SeriesVersion::from_sql(version)?,
        series,
        glossary,
        characters,
    })
}

fn read_snapshot(
    connection: &Connection,
    version: SeriesVersion,
) -> Result<SeriesSnapshot, StoreError> {
    let row: Option<(String, Vec<u8>)> = connection
        .query_row(
            "SELECT snapshot, fingerprint FROM series_versions WHERE version = ?1",
            [version.to_sql()?],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let (text, fingerprint) = row.ok_or(StoreError::NotFound {
        entity: "la versión de la serie",
    })?;
    let snapshot = SeriesSnapshot::from_stored(&text, &fingerprint)?;
    if snapshot.version != version {
        return Err(StoreError::CorruptRecord {
            record: "series_snapshot",
        });
    }
    Ok(snapshot)
}

/// Tablas vivas comprobadas contra la instantánea de su versión: un cambio
/// hecho fuera de Musubi sin versión nueva se rechaza.
fn read_checked(connection: &Connection) -> Result<SeriesSnapshot, StoreError> {
    let live = read_live(connection)?;
    if read_snapshot(connection, live.version)? != live {
        return Err(StoreError::CorruptRecord { record: "series" });
    }
    Ok(live)
}

fn record_version(
    transaction: &Transaction<'_>,
    version: SeriesVersion,
    parent: Option<SeriesVersion>,
    command: &CommandKind,
) -> Result<(), StoreError> {
    let mut snapshot = read_live(transaction)?;
    snapshot.version = version;
    let parent = parent.map(SeriesVersion::to_sql).transpose()?;
    transaction.execute(
        "INSERT INTO series_versions(version, parent, command, created_at_ms, snapshot, fingerprint)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            version.to_sql()?,
            parent,
            command.as_str(),
            now_ms(),
            snapshot.canonical(),
            snapshot.fingerprint().as_bytes().as_slice(),
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use musubi_domain::{RawUlid, SeriesId};

    #[test]
    fn a_prepared_series_is_complete_in_a_single_file() {
        let directory = tempfile::tempdir().unwrap();
        let series = Series {
            id: SeriesId::from_raw(RawUlid::from_parts(1, 1)),
            name: "Serie".to_owned(),
            style: StyleGuide::default(),
        };
        let path = prepare(directory.path(), &series).unwrap();
        let files: Vec<_> = fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(files, std::slice::from_ref(&path));
        let store = SeriesStore::open(&path).unwrap();
        assert_eq!(store.current().unwrap().series(), &series);
    }
}
