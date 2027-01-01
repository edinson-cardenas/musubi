//! Lecturas de `project.sqlite`, proyecciones en columnas e historial.
//!
//! Cada entidad se guarda como JSON canónico en `data` y algunas
//! proyecciones en columnas para las claves foráneas. Al leer se reconstruye
//! con `from_persisted` y se exige que las columnas coincidan con el JSON.
//!
//! Las lecturas de estado vigente excluyen las viñetas, regiones, notas y parches
//! archivadas (`archived_revision IS NOT NULL`); las funciones `*_archived`
//! las devuelven aparte.

use std::collections::{BTreeMap, BTreeSet};

use musubi_domain::{
    Chapter, ChapterContent, CleanPatch, CulturalNote, Fingerprint, NoteId, Page, PageContent,
    PageId, PageNote, Panel, PatchAction, RegionId, TextRegion,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use super::history::{read_action, read_conflict_changes};
use super::units::read_unit_changes;
use super::{Archived, EntityChange, EntityKind, EntitySnapshot, RevisionRecord};
use crate::assets::AssetKey;
use crate::codec;
use crate::error::StoreError;
use crate::revision::{CommandKind, ProjectRevision, RevisionScope, SeriesVersion};
use crate::series::{SeriesSnapshot, decode_error};
use crate::time::now_ms;

// ---------------------------------------------------------------------------
// Proyecciones en columnas

pub(crate) fn page_assets(page: &Page) -> BTreeSet<AssetKey> {
    BTreeSet::from([AssetKey::from(*page.source())])
}

pub(crate) fn region_assets(region: &TextRegion) -> BTreeSet<AssetKey> {
    [region.text_mask().value(), region.bubble_mask().value()]
        .into_iter()
        .flatten()
        .map(|mask| AssetKey::from(mask.asset))
        .collect()
}

pub(crate) fn patch_assets(patch: &CleanPatch) -> BTreeSet<AssetKey> {
    let mut assets = BTreeSet::from([AssetKey::from(patch.mask.asset)]);
    if let PatchAction::Paint(paint) = patch.action {
        assets.insert(AssetKey::from(paint));
    }
    assets
}

fn fingerprint_bytes(fingerprint: Fingerprint) -> Vec<u8> {
    fingerprint.as_bytes().to_vec()
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RegionColumns {
    pub(crate) page_id: String,
    pub(crate) panel_id: Option<String>,
    pub(crate) text_mask_page: Option<String>,
    pub(crate) text_mask_fp: Option<Vec<u8>>,
    pub(crate) bubble_mask_page: Option<String>,
    pub(crate) bubble_mask_fp: Option<Vec<u8>>,
}

impl RegionColumns {
    pub(crate) fn of(region: &TextRegion) -> Self {
        let text = region.text_mask().value().map(|mask| mask.asset);
        let bubble = region.bubble_mask().value().map(|mask| mask.asset);
        Self {
            page_id: region.page_id().to_string(),
            panel_id: region.panel_id().value().map(ToString::to_string),
            text_mask_page: text.map(|asset| asset.page_id.to_string()),
            text_mask_fp: text.map(|asset| fingerprint_bytes(asset.fingerprint)),
            bubble_mask_page: bubble.map(|asset| asset.page_id.to_string()),
            bubble_mask_fp: bubble.map(|asset| fingerprint_bytes(asset.fingerprint)),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NoteColumns {
    pub(crate) chapter_id: String,
    pub(crate) origin: String,
    pub(crate) anchor: String,
}

impl NoteColumns {
    pub(crate) fn of(note: &CulturalNote) -> Self {
        Self {
            chapter_id: note.chapter_id().to_string(),
            origin: note.origin_region_id().to_string(),
            anchor: note.anchor().value().region_id().to_string(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PatchColumns {
    pub(crate) page_id: String,
    pub(crate) mask_page: String,
    pub(crate) mask_fp: Vec<u8>,
    pub(crate) paint_page: Option<String>,
    pub(crate) paint_fp: Option<Vec<u8>>,
}

impl PatchColumns {
    pub(crate) fn of(patch: &CleanPatch) -> Self {
        let paint = match patch.action {
            PatchAction::Paint(paint) => Some(paint),
            PatchAction::Restore => None,
        };
        Self {
            page_id: patch.page_id.to_string(),
            mask_page: patch.mask.asset.page_id.to_string(),
            mask_fp: fingerprint_bytes(patch.mask.asset.fingerprint),
            paint_page: paint.map(|asset| asset.page_id.to_string()),
            paint_fp: paint.map(|asset| fingerprint_bytes(asset.fingerprint)),
        }
    }
}

// ---------------------------------------------------------------------------
// Lectura

pub(crate) struct ChapterRow {
    pub(crate) chapter: Chapter,
    /// Última confirmación del proyecto.
    pub(crate) revision: ProjectRevision,
    /// Revisión del alcance [`RevisionScope::Chapter`].
    pub(crate) settings_revision: ProjectRevision,
}

pub(crate) fn decode_json<T>(
    record: &'static str,
    text: &str,
    decode: impl FnOnce(&Value) -> codec::Decoded<T>,
) -> Result<T, StoreError> {
    codec::parse(text)
        .and_then(|value| decode(&value))
        .map_err(|error| decode_error(record, error))
}

pub(crate) fn corrupt(record: &'static str) -> StoreError {
    StoreError::CorruptRecord { record }
}

pub(crate) fn read_chapter(connection: &Connection) -> Result<ChapterRow, StoreError> {
    let (id, series_id, data, revision, settings): (String, String, String, i64, i64) = connection
        .query_row(
            "SELECT id, series_id, data, revision, settings_revision FROM chapter
             WHERE singleton = 1",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?
        .ok_or(StoreError::NotFound {
            entity: "el capítulo",
        })?;
    let chapter = decode_json("chapter", &data, codec::decode_chapter)?;
    if chapter.id.to_string() != id || chapter.series_id.to_string() != series_id {
        return Err(corrupt("chapter"));
    }
    let revision = ProjectRevision::from_sql(revision)?;
    let settings_revision = ProjectRevision::from_sql(settings)?;
    if settings_revision > revision {
        return Err(corrupt("chapter"));
    }
    Ok(ChapterRow {
        chapter,
        revision,
        settings_revision,
    })
}

fn checked_scope_revision(
    value: i64,
    commit: ProjectRevision,
) -> Result<ProjectRevision, StoreError> {
    let revision = ProjectRevision::from_sql(value)?;
    if revision > commit {
        return Err(corrupt("page"));
    }
    Ok(revision)
}

/// Revisión del alcance de una página, si existe.
pub(crate) fn read_page_revision(
    connection: &Connection,
    page_id: PageId,
    commit: ProjectRevision,
) -> Result<Option<ProjectRevision>, StoreError> {
    let revision: Option<i64> = connection
        .query_row(
            "SELECT revision FROM pages WHERE id = ?1",
            [page_id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    revision
        .map(|revision| checked_scope_revision(revision, commit))
        .transpose()
}

/// Revisiones de todos los alcances: el capítulo y cada página.
pub(crate) fn read_all_revisions(
    connection: &Connection,
    row: &ChapterRow,
) -> Result<BTreeMap<RevisionScope, ProjectRevision>, StoreError> {
    let mut scopes = BTreeMap::from([(RevisionScope::Chapter, row.settings_revision)]);
    let mut statement = connection.prepare("SELECT id, revision FROM pages")?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (id, revision) in rows {
        let page: PageId = id.parse().map_err(|_| corrupt("page"))?;
        scopes.insert(
            RevisionScope::Page(page),
            checked_scope_revision(revision, row.revision)?,
        );
    }
    Ok(scopes)
}

pub(crate) fn read_applied_series(connection: &Connection) -> Result<SeriesSnapshot, StoreError> {
    let (series_id, version, text, fingerprint): (String, i64, String, Vec<u8>) = connection
        .query_row(
            "SELECT series_id, series_version, series_snapshot, series_fingerprint
             FROM chapter WHERE singleton = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?
        .ok_or(StoreError::NotFound {
            entity: "el capítulo",
        })?;
    let snapshot = SeriesSnapshot::from_stored(&text, &fingerprint)?;
    if snapshot.series().id.to_string() != series_id
        || snapshot.version() != SeriesVersion::from_sql(version)?
    {
        return Err(corrupt("series_snapshot"));
    }
    Ok(snapshot)
}

pub(crate) fn load_page(
    connection: &Connection,
    page_id: PageId,
) -> Result<Option<Page>, StoreError> {
    let id = page_id.to_string();
    let row: Option<(String, String, i64, String, Vec<u8>)> = connection
        .query_row(
            "SELECT data, chapter_id, number, source_page, source_fp FROM pages WHERE id = ?1",
            [&id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    let Some((data, chapter_id, number, source_page, source_fp)) = row else {
        return Ok(None);
    };
    let page = decode_json("page", &data, codec::decode_page)?;
    let source = page.source();
    if page.id() != page_id
        || page.chapter_id().to_string() != chapter_id
        || i64::from(page.number().get()) != number
        || source.page_id.to_string() != source_page
        || source.fingerprint.as_bytes().as_slice() != source_fp.as_slice()
        || read_sequence(connection, "page_region_sequence", "region_id", &id)?
            != page
                .region_sequence()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        || read_sequence(connection, "page_panel_sequence", "panel_id", &id)?
            != page
                .panel_sequence()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
    {
        return Err(corrupt("page"));
    }
    Ok(Some(page))
}

fn read_sequence(
    connection: &Connection,
    table: &'static str,
    column: &'static str,
    page_id: &str,
) -> Result<Vec<String>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {column} FROM {table} WHERE page_id = ?1 ORDER BY position"
    ))?;
    let rows = statement
        .query_map([page_id], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(rows)
}

pub(crate) fn load_panel(connection: &Connection, id: &str) -> Result<Option<Panel>, StoreError> {
    let row: Option<(String, String)> = connection
        .query_row(
            "SELECT data, page_id FROM panels WHERE id = ?1 AND archived_revision IS NULL",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    row.map(|(data, page_id)| check_panel(id, &data, &page_id))
        .transpose()
}

fn check_panel(id: &str, data: &str, page_id: &str) -> Result<Panel, StoreError> {
    let panel = decode_json("panel", data, codec::decode_panel)?;
    if panel.id().to_string() != id || panel.page_id().to_string() != page_id {
        return Err(corrupt("panel"));
    }
    Ok(panel)
}

const REGION_COLUMNS: &str = "id, data, page_id, panel_id, text_mask_page, text_mask_fp,
                              bubble_mask_page, bubble_mask_fp";

type RegionRow = (String, String, RegionColumns);

fn region_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RegionRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        RegionColumns {
            page_id: row.get(2)?,
            panel_id: row.get(3)?,
            text_mask_page: row.get(4)?,
            text_mask_fp: row.get(5)?,
            bubble_mask_page: row.get(6)?,
            bubble_mask_fp: row.get(7)?,
        },
    ))
}

fn check_region((id, data, columns): RegionRow) -> Result<TextRegion, StoreError> {
    let region = decode_json("region", &data, codec::decode_region)?;
    if region.id().to_string() != id || RegionColumns::of(&region) != columns {
        return Err(corrupt("region"));
    }
    Ok(region)
}

pub(crate) fn load_region(
    connection: &Connection,
    id: &str,
) -> Result<Option<TextRegion>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {REGION_COLUMNS} FROM regions WHERE id = ?1 AND archived_revision IS NULL"
            ),
            [id],
            region_row,
        )
        .optional()?
        .map(check_region)
        .transpose()
}

pub(crate) fn region_page(
    connection: &Connection,
    region: RegionId,
) -> Result<Option<PageId>, StoreError> {
    let page: Option<String> = connection
        .query_row(
            "SELECT page_id FROM regions WHERE id = ?1",
            [region.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    page.map(|page| page.parse().map_err(|_| corrupt("region")))
        .transpose()
}

type NoteRow = (String, String, NoteColumns);

fn note_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<NoteRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        NoteColumns {
            chapter_id: row.get(2)?,
            origin: row.get(3)?,
            anchor: row.get(4)?,
        },
    ))
}

fn check_note((id, data, columns): NoteRow) -> Result<CulturalNote, StoreError> {
    let note = decode_json("note", &data, codec::decode_note)?;
    if note.id().to_string() != id || NoteColumns::of(&note) != columns {
        return Err(corrupt("note"));
    }
    Ok(note)
}

const NOTE_COLUMNS: &str = "id, data, chapter_id, origin_region_id, anchor_region_id";

pub(crate) fn load_note(
    connection: &Connection,
    id: &str,
) -> Result<Option<CulturalNote>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {NOTE_COLUMNS} FROM notes WHERE id = ?1 AND archived_revision IS NULL"
            ),
            [id],
            note_row,
        )
        .optional()?
        .map(check_note)
        .transpose()
}

type PatchRow = (String, String, PatchColumns);

fn patch_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PatchRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        PatchColumns {
            page_id: row.get(2)?,
            mask_page: row.get(3)?,
            mask_fp: row.get(4)?,
            paint_page: row.get(5)?,
            paint_fp: row.get(6)?,
        },
    ))
}

fn check_patch((id, data, columns): PatchRow) -> Result<CleanPatch, StoreError> {
    let patch = decode_json("patch", &data, codec::decode_patch)?;
    if patch.id.to_string() != id || PatchColumns::of(&patch) != columns {
        return Err(corrupt("patch"));
    }
    Ok(patch)
}

const PATCH_COLUMNS: &str = "id, data, page_id, mask_page, mask_fp, paint_page, paint_fp";

pub(crate) fn load_patch(
    connection: &Connection,
    id: &str,
) -> Result<Option<CleanPatch>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {PATCH_COLUMNS} FROM patches WHERE id = ?1 AND archived_revision IS NULL"
            ),
            [id],
            patch_row,
        )
        .optional()?
        .map(check_patch)
        .transpose()
}

pub(crate) fn load_page_content(
    connection: &Connection,
    page_id: PageId,
) -> Result<Option<PageContent>, StoreError> {
    let Some(page) = load_page(connection, page_id)? else {
        return Ok(None);
    };
    let id = page_id.to_string();
    let mut statement = connection.prepare_cached(
        "SELECT id, data, page_id FROM panels WHERE page_id = ?1 AND archived_revision IS NULL
         ORDER BY position",
    )?;
    let panels = statement
        .query_map([&id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|(id, data, page)| check_panel(&id, &data, &page))
        .collect::<Result<Vec<_>, _>>()?;
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {REGION_COLUMNS} FROM regions WHERE page_id = ?1 AND archived_revision IS NULL
         ORDER BY position"
    ))?;
    let regions = statement
        .query_map([&id], region_row)?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(check_region)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(PageContent {
        page,
        panels,
        regions,
    }))
}

pub(crate) fn load_chapter_content(connection: &Connection) -> Result<ChapterContent, StoreError> {
    let chapter = read_chapter(connection)?.chapter;
    super::import::check_slots(connection)?;
    let mut statement = connection.prepare("SELECT id FROM pages ORDER BY number")?;
    let page_ids = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut pages = Vec::with_capacity(page_ids.len());
    for id in page_ids {
        let page_id: PageId = id.parse().map_err(|_| corrupt("page"))?;
        pages.push(load_page_content(connection, page_id)?.ok_or(corrupt("page"))?);
    }
    let mut statement = connection.prepare(&format!(
        "SELECT {NOTE_COLUMNS} FROM notes WHERE archived_revision IS NULL ORDER BY position"
    ))?;
    let notes = statement
        .query_map([], note_row)?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(check_note)
        .collect::<Result<Vec<_>, _>>()?;
    let mut statement = connection.prepare(&format!(
        "SELECT {PATCH_COLUMNS} FROM patches WHERE archived_revision IS NULL ORDER BY apply_order"
    ))?;
    let patches = statement
        .query_map([], patch_row)?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(check_patch)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ChapterContent {
        chapter,
        pages,
        notes,
        patches,
    })
}

fn decode_state(entity: EntityKind, text: &str) -> Result<EntitySnapshot, StoreError> {
    let record = "event";
    Ok(match entity {
        EntityKind::Chapter => {
            EntitySnapshot::Chapter(decode_json(record, text, codec::decode_chapter)?)
        }
        EntityKind::Series => {
            EntitySnapshot::Series(decode_json(record, text, SeriesSnapshot::from_json)?)
        }
        EntityKind::Page => EntitySnapshot::Page(decode_json(record, text, codec::decode_page)?),
        EntityKind::Panel => EntitySnapshot::Panel(decode_json(record, text, codec::decode_panel)?),
        EntityKind::Region => {
            EntitySnapshot::Region(Box::new(decode_json(record, text, codec::decode_region)?))
        }
        EntityKind::Note => {
            EntitySnapshot::Note(Box::new(decode_json(record, text, codec::decode_note)?))
        }
        EntityKind::Patch => EntitySnapshot::Patch(decode_json(record, text, codec::decode_patch)?),
    })
}

/// Situación de una entidad archivable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Presence {
    Active,
    Archived,
    /// Región o viñeta archivada por el editor, que absorbe detecciones (§4.4).
    Dismissed,
}

impl Presence {
    const ALL: [Self; 3] = [Self::Active, Self::Archived, Self::Dismissed];

    pub(crate) const fn is_archived(self) -> bool {
        !matches!(self, Self::Active)
    }

    const fn event_prefix(self) -> &'static str {
        match self {
            Self::Active => "{\"position\":",
            Self::Archived => "{\"archived\":true,\"position\":",
            Self::Dismissed => "{\"archived\":true,\"dismissed\":true,\"position\":",
        }
    }
}

/// Texto de un evento. Las entidades con orden persistido guardan también
/// su posición (`position` o `apply_order`) para poder restaurarlo. Las
/// archivadas lo indican con `"archived":true` y las regiones y viñetas que
/// descartó el editor, además, con `"dismissed":true`.
pub(crate) fn event_text(
    entity: EntityKind,
    state: &str,
    position: Option<i64>,
    presence: Presence,
) -> String {
    match (entity.ordered(), position) {
        (true, Some(position)) => {
            format!("{}{position},\"state\":{state}}}", presence.event_prefix())
        }
        _ => state.to_owned(),
    }
}

/// Estado decodificado de un evento: entidad, posición y situación.
type EventState = (EntitySnapshot, Option<u64>, Presence);

/// Separa la posición y el estado de un evento sin volver a serializar el
/// estado: `serde_json` no garantiza la ida y vuelta exacta de los `f64`
/// sin `float_roundtrip`, y el estado se guarda con los bytes de `data`.
fn decode_event(entity: EntityKind, text: &str) -> Result<EventState, StoreError> {
    if !entity.ordered() {
        return Ok((decode_state(entity, text)?, None, Presence::Active));
    }
    let (presence, rest) = Presence::ALL
        .into_iter()
        .find_map(|presence| Some((presence, text.strip_prefix(presence.event_prefix())?)))
        .ok_or(corrupt("event"))?;
    let possible = match presence {
        Presence::Active => true,
        Presence::Archived => entity.archivable(),
        Presence::Dismissed => matches!(entity, EntityKind::Region | EntityKind::Panel),
    };
    if !possible {
        return Err(corrupt("event"));
    }
    let (position, state) = Some(rest)
        .and_then(|rest| rest.split_once(",\"state\":"))
        .and_then(|(position, rest)| Some((position, rest.strip_suffix('}')?)))
        .ok_or(corrupt("event"))?;
    let position: u64 = position.parse().map_err(|_| corrupt("event"))?;
    let signed = i64::try_from(position).map_err(|_| corrupt("event"))?;
    if event_text(entity, state, Some(signed), presence) != text {
        return Err(corrupt("event"));
    }
    Ok((decode_state(entity, state)?, Some(position), presence))
}

pub(crate) fn read_history(connection: &Connection) -> Result<Vec<RevisionRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT revision, parent, command, created_at_ms FROM revisions ORDER BY revision",
    )?;
    let revisions = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut records = Vec::with_capacity(revisions.len());
    for (revision, parent, command, created_at_ms) in revisions {
        records.push(RevisionRecord {
            revision: ProjectRevision::from_sql(revision)?,
            parent: parent.map(ProjectRevision::from_sql).transpose()?,
            command: CommandKind::new(&command).map_err(|_| corrupt("revision"))?,
            created_at_ms,
            changes: read_changes(connection, revision)?,
            conflicts: read_conflict_changes(connection, revision)?,
            units: read_unit_changes(connection, revision)?,
            action: read_action(connection, revision)?,
        });
    }
    Ok(records)
}

pub(crate) fn read_changes(
    connection: &Connection,
    revision: i64,
) -> Result<Vec<EntityChange>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT id, entity, entity_id, before, after FROM project_events
         WHERE revision = ?1 ORDER BY seq",
    )?;
    let rows = statement
        .query_map([revision], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut assets_query = connection.prepare_cached(
        "SELECT page_id, fingerprint FROM event_assets WHERE event_id = ?1
         ORDER BY page_id, fingerprint",
    )?;
    let mut changes = Vec::with_capacity(rows.len());
    for (event, entity, entity_id, before, after) in rows {
        let entity = EntityKind::from_name(&entity).ok_or(corrupt("event"))?;
        let assets = assets_query
            .query_map([event], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .map(|(page, fingerprint)| asset_key(&page, &fingerprint))
            .collect::<Result<Vec<_>, _>>()?;
        let before = before.map(|text| decode_event(entity, &text)).transpose()?;
        let after = after.map(|text| decode_event(entity, &text)).transpose()?;
        let is = |state: &Option<EventState>, test: fn(Presence) -> bool| {
            state
                .as_ref()
                .is_some_and(|(_, _, presence)| test(*presence))
        };
        changes.push(EntityChange {
            entity,
            entity_id,
            before_position: before.as_ref().and_then(|(_, position, _)| *position),
            after_position: after.as_ref().and_then(|(_, position, _)| *position),
            before_archived: is(&before, Presence::is_archived),
            after_archived: is(&after, Presence::is_archived),
            before_dismissed: is(&before, |presence| presence == Presence::Dismissed),
            after_dismissed: is(&after, |presence| presence == Presence::Dismissed),
            before: before.map(|(state, _, _)| state),
            after: after.map(|(state, _, _)| state),
            assets,
        });
    }
    Ok(changes)
}

pub(crate) fn asset_key(page: &str, fingerprint: &[u8]) -> Result<AssetKey, StoreError> {
    Ok(AssetKey {
        page_id: page.parse().map_err(|_| corrupt("asset"))?,
        fingerprint: Fingerprint::from_bytes(fingerprint.try_into().map_err(|_| corrupt("asset"))?),
    })
}

pub(crate) fn read_registered(connection: &Connection) -> Result<Vec<(AssetKey, u64)>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT page_id, fingerprint, byte_len FROM assets ORDER BY page_id, fingerprint",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(page, fingerprint, byte_len)| {
            Ok((
                asset_key(&page, &fingerprint)?,
                u64::try_from(byte_len).map_err(|_| corrupt("asset"))?,
            ))
        })
        .collect()
}

/// Referencias a recursos del estado vigente: páginas, regiones activas,
/// parches activos y salidas de unidades de trabajo. Las máscaras de regiones
/// y parches archivados no son estado vigente; siguen protegidas por el registro de
/// recursos y el historial.
const CURRENT_REFERENCES: &str = "
    SELECT source_page, source_fp FROM pages
    UNION SELECT text_mask_page, text_mask_fp FROM regions
        WHERE text_mask_fp IS NOT NULL AND archived_revision IS NULL
    UNION SELECT bubble_mask_page, bubble_mask_fp FROM regions
        WHERE bubble_mask_fp IS NOT NULL AND archived_revision IS NULL
    UNION SELECT mask_page, mask_fp FROM patches WHERE archived_revision IS NULL
    UNION SELECT paint_page, paint_fp FROM patches
        WHERE paint_fp IS NOT NULL AND archived_revision IS NULL
    UNION SELECT page_id, fingerprint FROM work_unit_outputs";

fn asset_set(connection: &Connection, sql: &str) -> Result<BTreeSet<AssetKey>, StoreError> {
    let mut statement = connection.prepare(sql)?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.iter()
        .map(|(page, fingerprint)| asset_key(page, fingerprint))
        .collect()
}

/// Recursos que usa el estado vigente del capítulo, incluidas las salidas
/// de unidades de trabajo.
pub(crate) fn read_in_use(connection: &Connection) -> Result<BTreeSet<AssetKey>, StoreError> {
    asset_set(connection, CURRENT_REFERENCES)
}

/// Recursos que la limpieza nunca retira: los registrados, los del estado
/// vigente, las salidas de unidades y los del historial. Normalmente los
/// tres últimos están incluidos en el registro por sus claves foráneas; la
/// unión protege también una base cuyo registro se alteró fuera de Musubi.
pub(crate) fn read_protected(connection: &Connection) -> Result<BTreeSet<AssetKey>, StoreError> {
    asset_set(
        connection,
        &format!(
            "SELECT page_id, fingerprint FROM assets
             UNION SELECT page_id, fingerprint FROM event_assets
             UNION SELECT page_id, fingerprint FROM unit_event_assets
             UNION {CURRENT_REFERENCES}"
        ),
    )
}

/// Tamaño registrado de un recurso confirmado.
pub(crate) fn registered_len(
    connection: &Connection,
    key: AssetKey,
) -> Result<Option<u64>, StoreError> {
    let length: Option<i64> = connection
        .query_row(
            "SELECT byte_len FROM assets WHERE page_id = ?1 AND fingerprint = ?2",
            params![
                key.page_id.to_string(),
                key.fingerprint.as_bytes().as_slice()
            ],
            |row| row.get(0),
        )
        .optional()?;
    length
        .map(|length| u64::try_from(length).map_err(|_| corrupt("asset")))
        .transpose()
}

/// Posición persistida de una entidad ordenada.
pub(crate) fn position_of(
    connection: &Connection,
    entity: EntityKind,
    id: &str,
) -> Result<Option<i64>, StoreError> {
    let sql = match entity {
        EntityKind::Panel => "SELECT position FROM panels WHERE id = ?1",
        EntityKind::Region => "SELECT position FROM regions WHERE id = ?1",
        EntityKind::Note => "SELECT position FROM notes WHERE id = ?1",
        EntityKind::Patch => "SELECT apply_order FROM patches WHERE id = ?1",
        EntityKind::Chapter | EntityKind::Series | EntityKind::Page => return Ok(None),
    };
    Ok(connection
        .query_row(sql, [id], |row| row.get(0))
        .optional()?)
}

pub(crate) fn insert_revision(
    connection: &Connection,
    revision: ProjectRevision,
    parent: Option<ProjectRevision>,
    command: &CommandKind,
) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO revisions(revision, parent, command, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
        params![
            revision.to_sql()?,
            parent.map(ProjectRevision::to_sql).transpose()?,
            command.as_str(),
            now_ms()
        ],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Archivado, notas por página y conflictos de reconciliación

/// Tabla de una entidad archivable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArchivableTable {
    Panels,
    Regions,
    Notes,
    Patches,
}

impl ArchivableTable {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Panels => "panels",
            Self::Regions => "regions",
            Self::Notes => "notes",
            Self::Patches => "patches",
        }
    }

    pub(crate) const fn entity(self) -> EntityKind {
        match self {
            Self::Panels => EntityKind::Panel,
            Self::Regions => EntityKind::Region,
            Self::Notes => EntityKind::Note,
            Self::Patches => EntityKind::Patch,
        }
    }
}

/// `None` si la fila no existe; `Some(None)` si está activa y
/// `Some(Some(revisión))` si está archivada.
pub(crate) fn archived_state(
    connection: &Connection,
    table: ArchivableTable,
    id: &str,
) -> Result<Option<Option<ProjectRevision>>, StoreError> {
    let state: Option<Option<i64>> = connection
        .query_row(
            &format!(
                "SELECT archived_revision FROM {} WHERE id = ?1",
                table.name()
            ),
            [id],
            |row| row.get(0),
        )
        .optional()?;
    state
        .map(|archived| archived.map(ProjectRevision::from_sql).transpose())
        .transpose()
}

/// Situación de una fila; `None` si no existe.
pub(crate) fn presence(
    connection: &Connection,
    table: ArchivableTable,
    id: &str,
) -> Result<Option<Presence>, StoreError> {
    let dismissed = match table {
        ArchivableTable::Regions | ArchivableTable::Panels => "dismissed",
        ArchivableTable::Notes | ArchivableTable::Patches => "0",
    };
    let row: Option<(bool, bool)> = connection
        .query_row(
            &format!(
                "SELECT archived_revision IS NOT NULL, {dismissed} FROM {} WHERE id = ?1",
                table.name()
            ),
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(
        row.map(|(archived, dismissed)| match (archived, dismissed) {
            (false, _) => Presence::Active,
            (true, false) => Presence::Archived,
            (true, true) => Presence::Dismissed,
        }),
    )
}

/// Viñetas de una página que descartó el editor, en su orden persistido.
pub(crate) fn read_dismissed_panels(
    connection: &Connection,
    page_id: PageId,
) -> Result<Vec<Panel>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT id, data, page_id FROM panels WHERE page_id = ?1 AND dismissed = 1
         ORDER BY position",
    )?;
    let rows = statement
        .query_map([page_id.to_string()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.iter()
        .map(|(id, data, page)| check_panel(id, data, page))
        .collect()
}

/// Regiones de una página que descartó el editor, en su orden persistido.
pub(crate) fn read_dismissed_regions(
    connection: &Connection,
    page_id: PageId,
) -> Result<Vec<TextRegion>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {REGION_COLUMNS} FROM regions WHERE page_id = ?1 AND dismissed = 1
         ORDER BY position"
    ))?;
    let rows = statement
        .query_map([page_id.to_string()], region_row)?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter().map(check_region).collect()
}

pub(crate) fn load_archived_panel(
    connection: &Connection,
    id: &str,
) -> Result<Option<Panel>, StoreError> {
    let row: Option<(String, String)> = connection
        .query_row(
            "SELECT data, page_id FROM panels WHERE id = ?1 AND archived_revision IS NOT NULL",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    row.map(|(data, page_id)| check_panel(id, &data, &page_id))
        .transpose()
}

pub(crate) fn load_archived_region(
    connection: &Connection,
    id: &str,
) -> Result<Option<TextRegion>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {REGION_COLUMNS} FROM regions WHERE id = ?1 AND archived_revision IS NOT NULL"
            ),
            [id],
            region_row,
        )
        .optional()?
        .map(check_region)
        .transpose()
}

pub(crate) fn load_archived_note(
    connection: &Connection,
    id: &str,
) -> Result<Option<CulturalNote>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {NOTE_COLUMNS} FROM notes WHERE id = ?1 AND archived_revision IS NOT NULL"
            ),
            [id],
            note_row,
        )
        .optional()?
        .map(check_note)
        .transpose()
}

pub(crate) fn load_archived_patch(
    connection: &Connection,
    id: &str,
) -> Result<Option<CleanPatch>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {PATCH_COLUMNS} FROM patches WHERE id = ?1 AND archived_revision IS NOT NULL"
            ),
            [id],
            patch_row,
        )
        .optional()?
        .map(check_patch)
        .transpose()
}

/// Parches archivados, en su orden de aplicación.
pub(crate) fn read_archived_patches(
    connection: &Connection,
) -> Result<Vec<Archived<CleanPatch>>, StoreError> {
    let mut statement = connection.prepare(&format!(
        "SELECT {PATCH_COLUMNS}, archived_revision FROM patches
         WHERE archived_revision IS NOT NULL ORDER BY apply_order"
    ))?;
    let rows = statement
        .query_map([], |row| Ok((patch_row(row)?, archived_revision(row, 7)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(row, revision)| {
            Ok(Archived {
                value: check_patch(row)?,
                archived_in: ProjectRevision::from_sql(revision)?,
            })
        })
        .collect()
}

fn archived_revision(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<i64> {
    row.get(index)
}

/// Viñetas archivadas de una página, en su orden persistido.
pub(crate) fn read_archived_panels(
    connection: &Connection,
    page_id: PageId,
) -> Result<Vec<Archived<Panel>>, StoreError> {
    let id = page_id.to_string();
    let mut statement = connection.prepare(
        "SELECT id, data, page_id, archived_revision FROM panels
         WHERE page_id = ?1 AND archived_revision IS NOT NULL ORDER BY position",
    )?;
    let rows = statement
        .query_map([&id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                archived_revision(row, 3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(id, data, page, revision)| {
            Ok(Archived {
                value: check_panel(&id, &data, &page)?,
                archived_in: ProjectRevision::from_sql(revision)?,
            })
        })
        .collect()
}

/// Regiones archivadas de una página, en su orden persistido.
pub(crate) fn read_archived_regions(
    connection: &Connection,
    page_id: PageId,
) -> Result<Vec<Archived<TextRegion>>, StoreError> {
    let mut statement = connection.prepare(&format!(
        "SELECT {REGION_COLUMNS}, archived_revision FROM regions
         WHERE page_id = ?1 AND archived_revision IS NOT NULL ORDER BY position"
    ))?;
    let rows = statement
        .query_map([page_id.to_string()], |row| {
            Ok((region_row(row)?, archived_revision(row, 8)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(row, revision)| {
            Ok(Archived {
                value: check_region(row)?,
                archived_in: ProjectRevision::from_sql(revision)?,
            })
        })
        .collect()
}

/// Notas archivadas del capítulo, en su orden persistido.
pub(crate) fn read_archived_notes(
    connection: &Connection,
) -> Result<Vec<Archived<CulturalNote>>, StoreError> {
    let mut statement = connection.prepare(&format!(
        "SELECT {NOTE_COLUMNS}, archived_revision FROM notes
         WHERE archived_revision IS NOT NULL ORDER BY position"
    ))?;
    let rows = statement
        .query_map([], |row| Ok((note_row(row)?, archived_revision(row, 5)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(row, revision)| {
            Ok(Archived {
                value: check_note(row)?,
                archived_in: ProjectRevision::from_sql(revision)?,
            })
        })
        .collect()
}

/// Notas activas cuyo origen o anclaje es una región (activa o archivada)
/// de la página, en su orden persistido.
pub(crate) fn active_notes_on_page(
    connection: &Connection,
    page_id: PageId,
) -> Result<Vec<CulturalNote>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {NOTE_COLUMNS} FROM notes
         WHERE archived_revision IS NULL
           AND (origin_region_id IN (SELECT id FROM regions WHERE page_id = ?1)
                OR anchor_region_id IN (SELECT id FROM regions WHERE page_id = ?1))
         ORDER BY position"
    ))?;
    let rows = statement
        .query_map([page_id.to_string()], note_row)?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter().map(check_note).collect()
}

/// Notas activas de una página con las páginas de su región de origen y de
/// su región de anclaje, entrada de la reconciliación (§4.4).
pub(crate) fn page_notes(
    connection: &Connection,
    page_id: PageId,
) -> Result<Vec<PageNote>, StoreError> {
    let page_of = |region: RegionId| {
        region_page(connection, region)?.ok_or(StoreError::CorruptRecord { record: "notes" })
    };
    active_notes_on_page(connection, page_id)?
        .into_iter()
        .map(|note| {
            Ok(PageNote {
                origin_page: page_of(note.origin_region_id())?,
                anchor_page: page_of(note.anchor().value().region_id())?,
                note,
            })
        })
        .collect()
}

/// IDs de las notas activas de una página (véase [`active_notes_on_page`]).
pub(crate) fn active_note_ids_on_page(
    connection: &Connection,
    page_id: PageId,
) -> Result<Vec<NoteId>, StoreError> {
    Ok(active_notes_on_page(connection, page_id)?
        .iter()
        .map(CulturalNote::id)
        .collect())
}

/// Elemento de un registro de conflictos de reconciliación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConflictElement {
    Region,
    Panel,
}

impl ConflictElement {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Region => "region",
            Self::Panel => "panel",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        [Self::Region, Self::Panel]
            .into_iter()
            .find(|element| element.name() == name)
    }
}

/// JSON guardado de los conflictos de una página.
pub(crate) fn read_conflicts(
    connection: &Connection,
    page_id: PageId,
    element: ConflictElement,
) -> Result<Option<String>, StoreError> {
    Ok(connection
        .query_row(
            "SELECT data FROM reconciliation_conflicts WHERE page_id = ?1 AND element = ?2",
            params![page_id.to_string(), element.name()],
            |row| row.get(0),
        )
        .optional()?)
}
