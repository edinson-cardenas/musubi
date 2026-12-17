//! Escrituras de una confirmación del capítulo.

use std::collections::BTreeSet;
use std::fmt;

use musubi_domain::{
    AssetRef, Chapter, ChapterContent, CleanPatch, CulturalNote, NoteId, Page, PageContent, PageId,
    Panel, PanelId, PatchId, RegionId, StageKind, TextRegion, UnitScope, UnitState,
};
use rusqlite::{Connection, params};

use super::read::{
    NoteColumns, PatchColumns, RegionColumns, event_text, load_note, load_page, load_page_content,
    load_panel, load_patch, load_region, page_assets, patch_assets, position_of,
    read_applied_series, region_assets, region_page, registered_len,
};
use super::units::{read_units, scope_key, stage_name, status_name};
use super::{EntityKind, StoredUnit};
use crate::assets::{AssetKey, AssetStore, PublishedAsset};
use crate::codec;
use crate::error::{ConstraintKind, StoreError};
use crate::revision::ProjectRevision;
use crate::series::{SeriesSnapshot, position_sql};

/// Escrituras de una confirmación. Cada método registra el cambio en el
/// historial; las lecturas ven las escrituras previas de la misma
/// transacción.
///
/// Con [`crate::Precondition::CheckedByCaller`] solo se admiten creaciones,
/// los `update_*` (que aplican el cambio sobre la entidad leída en esta
/// transacción), la confirmación de recursos y los estados de unidad. Los
/// `put_*` sobre entidades existentes, los `remove_*`, `put_chapter` y
/// `adopt_series` exigen una revisión de partida.
pub struct ChapterWriter<'a> {
    connection: &'a Connection,
    assets: &'a AssetStore,
    revision: ProjectRevision,
    chapter: Chapter,
    /// La confirmación comprobó la revisión de partida.
    guarded: bool,
    next_seq: i64,
    pub(super) writes: usize,
    touched_pages: BTreeSet<PageId>,
    touched_notes: BTreeSet<NoteId>,
    touched_patches: BTreeSet<PatchId>,
}

impl fmt::Debug for ChapterWriter<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChapterWriter")
            .field("revision", &self.revision)
            .field("guarded", &self.guarded)
            .field("writes", &self.writes)
            .finish_non_exhaustive()
    }
}

/// Estado anterior y posterior de una entidad, ya codificados.
struct Change<'a> {
    entity: EntityKind,
    id: &'a str,
    before: Option<String>,
    after: Option<String>,
    before_position: Option<i64>,
    after_position: Option<i64>,
    assets: BTreeSet<AssetKey>,
}

impl<'a> ChapterWriter<'a> {
    pub(super) fn new(
        connection: &'a Connection,
        assets: &'a AssetStore,
        revision: ProjectRevision,
        chapter: Chapter,
        guarded: bool,
    ) -> Self {
        Self {
            connection,
            assets,
            revision,
            chapter,
            guarded,
            next_seq: 0,
            writes: 0,
            touched_pages: BTreeSet::new(),
            touched_notes: BTreeSet::new(),
            touched_patches: BTreeSet::new(),
        }
    }

    /// Revisión que se creará si la confirmación tiene cambios.
    pub const fn revision(&self) -> ProjectRevision {
        self.revision
    }

    pub const fn chapter(&self) -> &Chapter {
        &self.chapter
    }

    fn require_guard(&self) -> Result<(), StoreError> {
        if self.guarded {
            Ok(())
        } else {
            Err(StoreError::UnguardedWrite)
        }
    }

    // -- Lecturas dentro de la transacción ---------------------------------

    pub fn page(&self, page_id: PageId) -> Result<Option<Page>, StoreError> {
        load_page(self.connection, page_id)
    }

    pub fn page_content(&self, page_id: PageId) -> Result<Option<PageContent>, StoreError> {
        load_page_content(self.connection, page_id)
    }

    pub fn panel(&self, panel_id: PanelId) -> Result<Option<Panel>, StoreError> {
        load_panel(self.connection, &panel_id.to_string())
    }

    pub fn region(&self, region_id: RegionId) -> Result<Option<TextRegion>, StoreError> {
        load_region(self.connection, &region_id.to_string())
    }

    pub fn note(&self, note_id: NoteId) -> Result<Option<CulturalNote>, StoreError> {
        load_note(self.connection, &note_id.to_string())
    }

    pub fn patch(&self, patch_id: PatchId) -> Result<Option<CleanPatch>, StoreError> {
        load_patch(self.connection, &patch_id.to_string())
    }

    pub fn applied_series(&self) -> Result<SeriesSnapshot, StoreError> {
        read_applied_series(self.connection)
    }

    pub fn unit(
        &self,
        stage: StageKind,
        scope: &UnitScope,
    ) -> Result<Option<StoredUnit>, StoreError> {
        Ok(read_units(self.connection, Some((stage, scope)))?.pop())
    }

    // -- Recursos ----------------------------------------------------------

    /// Confirma la referencia a un recurso publicado y lo inscribe en el
    /// registro; las entidades solo pueden referenciar recursos registrados.
    ///
    /// La huella completa se calculó al publicarlo, fuera de la transacción;
    /// aquí solo se comprueban existencia, tipo, tamaño y solo lectura.
    pub fn confirm_asset(&mut self, asset: &PublishedAsset) -> Result<(), StoreError> {
        let key = asset.key();
        if let Some(existing) = registered_len(self.connection, key)? {
            return if existing == asset.byte_len() {
                Ok(())
            } else {
                Err(StoreError::CorruptAsset)
            };
        }
        self.assets.check_published(asset)?;
        let byte_len = i64::try_from(asset.byte_len()).map_err(|_| StoreError::CorruptAsset)?;
        self.connection.execute(
            "INSERT INTO assets(page_id, fingerprint, byte_len, revision) VALUES (?1, ?2, ?3, ?4)",
            params![
                key.page_id.to_string(),
                key.fingerprint.as_bytes().as_slice(),
                byte_len,
                self.revision.to_sql()?
            ],
        )?;
        self.writes += 1;
        Ok(())
    }

    // -- Capítulo y serie --------------------------------------------------

    /// Cambia los ajustes del capítulo. Su ID y su serie son inmutables.
    pub fn put_chapter(&mut self, chapter: &Chapter) -> Result<(), StoreError> {
        self.require_guard()?;
        if chapter.id != self.chapter.id || chapter.series_id != self.chapter.series_id {
            return Err(StoreError::IdentityMismatch);
        }
        let before = codec::canonical(&codec::chapter(&self.chapter));
        let after = codec::canonical(&codec::chapter(chapter));
        if before == after {
            return Ok(());
        }
        self.connection
            .execute("UPDATE chapter SET data = ?1 WHERE singleton = 1", [&after])?;
        let id = chapter.id.to_string();
        self.record(Change {
            entity: EntityKind::Chapter,
            id: &id,
            before: Some(before),
            after: Some(after),
            before_position: None,
            after_position: None,
            assets: BTreeSet::new(),
        })?;
        self.chapter = chapter.clone();
        Ok(())
    }

    /// Adopta otra versión de la serie con sus datos (§4.5). La
    /// invalidación que provoca (§5.1) la decide el pipeline.
    pub fn adopt_series(&mut self, snapshot: &SeriesSnapshot) -> Result<(), StoreError> {
        self.require_guard()?;
        if snapshot.series().id != self.chapter.series_id {
            return Err(StoreError::IdentityMismatch);
        }
        let before = read_applied_series(self.connection)?.canonical();
        let after = snapshot.canonical();
        if before == after {
            return Ok(());
        }
        self.connection.execute(
            "UPDATE chapter SET series_version = ?1, series_snapshot = ?2, series_fingerprint = ?3
             WHERE singleton = 1",
            params![
                snapshot.version().to_sql()?,
                after,
                snapshot.fingerprint().as_bytes().as_slice()
            ],
        )?;
        let id = snapshot.series().id.to_string();
        self.record(Change {
            entity: EntityKind::Series,
            id: &id,
            before: Some(before),
            after: Some(after),
            before_position: None,
            after_position: None,
            assets: BTreeSet::new(),
        })
    }

    // -- Páginas -------------------------------------------------------------

    /// Crea una página con sus viñetas y regiones en el orden que exigen las
    /// claves foráneas. Se admite con cualquier condición: no sustituye nada.
    pub fn insert_page_content(&mut self, content: &PageContent) -> Result<(), StoreError> {
        let page_id = content.page.id();
        if self.page(page_id)?.is_some() {
            return Err(StoreError::Constraint {
                constraint: ConstraintKind::Unique,
            });
        }
        let data = codec::canonical(&codec::page(content.page.clone()));
        self.write_page_row(&content.page, &data, false)?;
        // El historial sigue el orden de dependencias: página, viñetas y
        // regiones. Las secuencias, que referencian regiones, se escriben al
        // final de la misma transacción.
        let id = page_id.to_string();
        self.record(Change {
            entity: EntityKind::Page,
            id: &id,
            before: None,
            after: Some(data),
            before_position: None,
            after_position: None,
            assets: page_assets(&content.page),
        })?;
        for panel in &content.panels {
            self.put_panel(panel)?;
        }
        for region in &content.regions {
            self.put_region(region)?;
        }
        self.write_sequences(&content.page)?;
        self.touched_pages.insert(page_id);
        Ok(())
    }

    /// Crea una página o, con revisión de partida, la sustituye, incluidas
    /// sus secuencias fijadas.
    pub fn put_page(&mut self, page: &Page) -> Result<(), StoreError> {
        let before = load_page(self.connection, page.id())?;
        if before.is_some() {
            self.require_guard()?;
        }
        self.write_page(page, before)
    }

    /// Modifica una página existente sobre su estado en esta transacción.
    pub fn update_page(
        &mut self,
        page_id: PageId,
        update: impl FnOnce(&mut Page) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let before = load_page(self.connection, page_id)?.ok_or(StoreError::NotFound {
            entity: "la página",
        })?;
        let mut page = before.clone();
        update(&mut page)?;
        if page.id() != page_id {
            return Err(StoreError::IdentityMismatch);
        }
        self.write_page(&page, Some(before))
    }

    fn write_page(&mut self, page: &Page, before: Option<Page>) -> Result<(), StoreError> {
        let id = page.id().to_string();
        let data = codec::canonical(&codec::page(page.clone()));
        let before_data = before
            .as_ref()
            .map(|page| codec::canonical(&codec::page(page.clone())));
        if before_data.as_deref() == Some(data.as_str()) {
            return Ok(());
        }
        self.write_page_row(page, &data, before.is_some())?;
        self.write_sequences(page)?;
        let mut assets = page_assets(page);
        if let Some(before) = &before {
            assets.extend(page_assets(before));
        }
        self.record(Change {
            entity: EntityKind::Page,
            id: &id,
            before: before_data,
            after: Some(data),
            before_position: None,
            after_position: None,
            assets,
        })?;
        self.touched_pages.insert(page.id());
        Ok(())
    }

    fn write_page_row(&self, page: &Page, data: &str, exists: bool) -> Result<(), StoreError> {
        let id = page.id().to_string();
        let source = page.source();
        let fingerprint = source.fingerprint.as_bytes().as_slice();
        let number = i64::from(page.number().get());
        let sql = if exists {
            "UPDATE pages SET chapter_id = ?2, number = ?3, source_page = ?4, source_fp = ?5,
                              data = ?6 WHERE id = ?1"
        } else {
            "INSERT INTO pages(id, chapter_id, number, source_page, source_fp, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
        };
        self.connection.execute(
            sql,
            params![
                id,
                page.chapter_id().to_string(),
                number,
                source.page_id.to_string(),
                fingerprint,
                data
            ],
        )?;
        Ok(())
    }

    fn write_sequences(&self, page: &Page) -> Result<(), StoreError> {
        let id = page.id().to_string();
        self.connection
            .execute("DELETE FROM page_region_sequence WHERE page_id = ?1", [&id])?;
        self.connection
            .execute("DELETE FROM page_panel_sequence WHERE page_id = ?1", [&id])?;
        for (position, region) in page.region_sequence().iter().enumerate() {
            self.connection.execute(
                "INSERT INTO page_region_sequence(page_id, position, region_id) VALUES (?1, ?2, ?3)",
                params![id, position_sql(position)?, region.to_string()],
            )?;
        }
        for (position, panel) in page.panel_sequence().iter().enumerate() {
            self.connection.execute(
                "INSERT INTO page_panel_sequence(page_id, position, panel_id) VALUES (?1, ?2, ?3)",
                params![id, position_sql(position)?, panel.to_string()],
            )?;
        }
        Ok(())
    }

    // -- Viñetas -------------------------------------------------------------

    /// Crea una viñeta o, con revisión de partida, la sustituye.
    pub fn put_panel(&mut self, panel: &Panel) -> Result<(), StoreError> {
        let before = load_panel(self.connection, &panel.id().to_string())?;
        if before.is_some() {
            self.require_guard()?;
        }
        self.write_panel(panel, before)
    }

    /// Modifica una viñeta existente sobre su estado en esta transacción.
    pub fn update_panel(
        &mut self,
        panel_id: PanelId,
        update: impl FnOnce(&mut Panel) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let before = self.panel(panel_id)?.ok_or(StoreError::NotFound {
            entity: "la viñeta",
        })?;
        let mut panel = before.clone();
        update(&mut panel)?;
        if panel.id() != panel_id {
            return Err(StoreError::IdentityMismatch);
        }
        self.write_panel(&panel, Some(before))
    }

    fn write_panel(&mut self, panel: &Panel, before: Option<Panel>) -> Result<(), StoreError> {
        let id = panel.id().to_string();
        let page_id = panel.page_id().to_string();
        let data = codec::canonical(&codec::panel(panel.clone()));
        let before_data = before
            .as_ref()
            .map(|panel| codec::canonical(&codec::panel(panel.clone())));
        if before_data.as_deref() == Some(data.as_str()) {
            return Ok(());
        }
        let before_position = position_of(self.connection, EntityKind::Panel, &id)?;
        let after_position = match &before {
            Some(existing) if existing.page_id() != panel.page_id() => {
                return Err(StoreError::IdentityMismatch);
            }
            Some(_) => {
                self.connection.execute(
                    "UPDATE panels SET data = ?2 WHERE id = ?1",
                    params![id, data],
                )?;
                before_position
            }
            None => Some(self.connection.query_row(
                "INSERT INTO panels(id, page_id, position, data)
                 VALUES (?1, ?2, (SELECT coalesce(max(position) + 1, 0) FROM panels
                                   WHERE page_id = ?2), ?3)
                 RETURNING position",
                params![id, page_id, data],
                |row| row.get(0),
            )?),
        };
        self.record(Change {
            entity: EntityKind::Panel,
            id: &id,
            before: before_data,
            after: Some(data),
            before_position,
            after_position,
            assets: BTreeSet::new(),
        })?;
        self.touched_pages.insert(panel.page_id());
        Ok(())
    }

    /// Borra una viñeta (exige revisión de partida). La base lo rechaza si
    /// una región o la secuencia de la página todavía la referencian.
    pub fn remove_panel(&mut self, panel_id: PanelId) -> Result<(), StoreError> {
        self.require_guard()?;
        let id = panel_id.to_string();
        let before = load_panel(self.connection, &id)?.ok_or(StoreError::NotFound {
            entity: "la viñeta",
        })?;
        let position = position_of(self.connection, EntityKind::Panel, &id)?;
        self.connection
            .execute("DELETE FROM panels WHERE id = ?1", [&id])?;
        self.touched_pages.insert(before.page_id());
        self.record(Change {
            entity: EntityKind::Panel,
            id: &id,
            before: Some(codec::canonical(&codec::panel(before))),
            after: None,
            before_position: position,
            after_position: None,
            assets: BTreeSet::new(),
        })
    }

    // -- Regiones ------------------------------------------------------------

    /// Crea una región o, con revisión de partida, la sustituye.
    pub fn put_region(&mut self, region: &TextRegion) -> Result<(), StoreError> {
        let before = load_region(self.connection, &region.id().to_string())?;
        if before.is_some() {
            self.require_guard()?;
        }
        self.write_region(region, before)
    }

    /// Modifica una región existente sobre su estado en esta transacción. Es
    /// la vía del pipeline para proponer valores: las protecciones del
    /// dominio (§4.3) se aplican sobre el estado confirmado vigente.
    pub fn update_region(
        &mut self,
        region_id: RegionId,
        update: impl FnOnce(&mut TextRegion) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let before = self.region(region_id)?.ok_or(StoreError::NotFound {
            entity: "la región",
        })?;
        let mut region = before.clone();
        update(&mut region)?;
        if region.id() != region_id {
            return Err(StoreError::IdentityMismatch);
        }
        self.write_region(&region, Some(before))
    }

    fn write_region(
        &mut self,
        region: &TextRegion,
        before: Option<TextRegion>,
    ) -> Result<(), StoreError> {
        let id = region.id().to_string();
        let data = codec::canonical(&codec::region(region.clone()));
        let before_data = before
            .as_ref()
            .map(|region| codec::canonical(&codec::region(region.clone())));
        if before_data.as_deref() == Some(data.as_str()) {
            return Ok(());
        }
        let columns = RegionColumns::of(region);
        let before_position = position_of(self.connection, EntityKind::Region, &id)?;
        let after_position = match &before {
            Some(existing) if existing.page_id() != region.page_id() => {
                return Err(StoreError::IdentityMismatch);
            }
            Some(_) => {
                self.connection.execute(
                    "UPDATE regions SET panel_id = ?2, text_mask_page = ?3, text_mask_fp = ?4,
                            bubble_mask_page = ?5, bubble_mask_fp = ?6, data = ?7
                     WHERE id = ?1",
                    params![
                        id,
                        columns.panel_id,
                        columns.text_mask_page,
                        columns.text_mask_fp,
                        columns.bubble_mask_page,
                        columns.bubble_mask_fp,
                        data
                    ],
                )?;
                before_position
            }
            None => Some(self.connection.query_row(
                "INSERT INTO regions(id, page_id, position, panel_id, text_mask_page,
                                     text_mask_fp, bubble_mask_page, bubble_mask_fp, data)
                 VALUES (?1, ?2, (SELECT coalesce(max(position) + 1, 0) FROM regions
                                  WHERE page_id = ?2), ?3, ?4, ?5, ?6, ?7, ?8)
                 RETURNING position",
                params![
                    id,
                    columns.page_id,
                    columns.panel_id,
                    columns.text_mask_page,
                    columns.text_mask_fp,
                    columns.bubble_mask_page,
                    columns.bubble_mask_fp,
                    data
                ],
                |row| row.get(0),
            )?),
        };
        let mut assets = region_assets(region);
        if let Some(before) = &before {
            assets.extend(region_assets(before));
        }
        self.record(Change {
            entity: EntityKind::Region,
            id: &id,
            before: before_data,
            after: Some(data),
            before_position,
            after_position,
            assets,
        })?;
        self.touched_pages.insert(region.page_id());
        Ok(())
    }

    /// Borra una región (exige revisión de partida). La base lo rechaza si
    /// una nota o la secuencia de la página todavía la referencian.
    pub fn remove_region(&mut self, region_id: RegionId) -> Result<(), StoreError> {
        self.require_guard()?;
        let id = region_id.to_string();
        let before = load_region(self.connection, &id)?.ok_or(StoreError::NotFound {
            entity: "la región",
        })?;
        let position = position_of(self.connection, EntityKind::Region, &id)?;
        self.connection
            .execute("DELETE FROM regions WHERE id = ?1", [&id])?;
        self.touched_pages.insert(before.page_id());
        let assets = region_assets(&before);
        self.record(Change {
            entity: EntityKind::Region,
            id: &id,
            before: Some(codec::canonical(&codec::region(before))),
            after: None,
            before_position: position,
            after_position: None,
            assets,
        })
    }

    // -- Notas ---------------------------------------------------------------

    /// Crea una nota o, con revisión de partida, la sustituye.
    pub fn put_note(&mut self, note: &CulturalNote) -> Result<(), StoreError> {
        let before = load_note(self.connection, &note.id().to_string())?;
        if before.is_some() {
            self.require_guard()?;
        }
        self.write_note(note, before)
    }

    /// Modifica una nota existente sobre su estado en esta transacción.
    pub fn update_note(
        &mut self,
        note_id: NoteId,
        update: impl FnOnce(&mut CulturalNote) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let before = self
            .note(note_id)?
            .ok_or(StoreError::NotFound { entity: "la nota" })?;
        let mut note = before.clone();
        update(&mut note)?;
        if note.id() != note_id {
            return Err(StoreError::IdentityMismatch);
        }
        self.write_note(&note, Some(before))
    }

    fn write_note(
        &mut self,
        note: &CulturalNote,
        before: Option<CulturalNote>,
    ) -> Result<(), StoreError> {
        let id = note.id().to_string();
        let data = codec::canonical(&codec::note(note.clone()));
        let before_data = before
            .as_ref()
            .map(|note| codec::canonical(&codec::note(note.clone())));
        if before_data.as_deref() == Some(data.as_str()) {
            return Ok(());
        }
        let columns = NoteColumns::of(note);
        let before_position = position_of(self.connection, EntityKind::Note, &id)?;
        let after_position = if before.is_some() {
            self.connection.execute(
                "UPDATE notes SET chapter_id = ?2, origin_region_id = ?3, anchor_region_id = ?4,
                                  data = ?5 WHERE id = ?1",
                params![id, columns.chapter_id, columns.origin, columns.anchor, data],
            )?;
            before_position
        } else {
            Some(self.connection.query_row(
                "INSERT INTO notes(id, chapter_id, position, origin_region_id, anchor_region_id, data)
                 VALUES (?1, ?2, (SELECT coalesce(max(position) + 1, 0) FROM notes), ?3, ?4, ?5)
                 RETURNING position",
                params![id, columns.chapter_id, columns.origin, columns.anchor, data],
                |row| row.get(0),
            )?)
        };
        self.record(Change {
            entity: EntityKind::Note,
            id: &id,
            before: before_data,
            after: Some(data),
            before_position,
            after_position,
            assets: BTreeSet::new(),
        })?;
        self.touched_notes.insert(note.id());
        Ok(())
    }

    /// Borra una nota (exige revisión de partida).
    pub fn remove_note(&mut self, note_id: NoteId) -> Result<(), StoreError> {
        self.require_guard()?;
        let id = note_id.to_string();
        let before =
            load_note(self.connection, &id)?.ok_or(StoreError::NotFound { entity: "la nota" })?;
        let position = position_of(self.connection, EntityKind::Note, &id)?;
        self.connection
            .execute("DELETE FROM notes WHERE id = ?1", [&id])?;
        self.record(Change {
            entity: EntityKind::Note,
            id: &id,
            before: Some(codec::canonical(&codec::note(before))),
            after: None,
            before_position: position,
            after_position: None,
            assets: BTreeSet::new(),
        })
    }

    // -- Parches -------------------------------------------------------------

    /// Crea un parche o, con revisión de partida, lo sustituye. Un parche
    /// nuevo se aplica después de los existentes: su orden es el de los
    /// comandos persistidos (§4.4).
    pub fn put_patch(&mut self, patch: &CleanPatch) -> Result<(), StoreError> {
        let before = load_patch(self.connection, &patch.id.to_string())?;
        if before.is_some() {
            self.require_guard()?;
        }
        self.write_patch(patch, before)
    }

    /// Modifica un parche existente sobre su estado en esta transacción.
    pub fn update_patch(
        &mut self,
        patch_id: PatchId,
        update: impl FnOnce(&mut CleanPatch) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let before = self.patch(patch_id)?.ok_or(StoreError::NotFound {
            entity: "el parche",
        })?;
        let mut patch = before;
        update(&mut patch)?;
        if patch.id != patch_id {
            return Err(StoreError::IdentityMismatch);
        }
        self.write_patch(&patch, Some(before))
    }

    fn write_patch(
        &mut self,
        patch: &CleanPatch,
        before: Option<CleanPatch>,
    ) -> Result<(), StoreError> {
        let id = patch.id.to_string();
        let data = codec::canonical(&codec::patch(patch));
        let before_data = before
            .as_ref()
            .map(|patch| codec::canonical(&codec::patch(patch)));
        if before_data.as_deref() == Some(data.as_str()) {
            return Ok(());
        }
        let columns = PatchColumns::of(patch);
        let before_position = position_of(self.connection, EntityKind::Patch, &id)?;
        let after_position = match &before {
            Some(existing) if existing.page_id != patch.page_id => {
                return Err(StoreError::IdentityMismatch);
            }
            Some(_) => {
                self.connection.execute(
                    "UPDATE patches SET mask_page = ?2, mask_fp = ?3, paint_page = ?4, paint_fp = ?5,
                                        data = ?6 WHERE id = ?1",
                    params![
                        id,
                        columns.mask_page,
                        columns.mask_fp,
                        columns.paint_page,
                        columns.paint_fp,
                        data
                    ],
                )?;
                before_position
            }
            None => Some(self.connection.query_row(
                "INSERT INTO patches(id, page_id, apply_order, mask_page, mask_fp, paint_page,
                                     paint_fp, data)
                 VALUES (?1, ?2, (SELECT coalesce(max(apply_order) + 1, 0) FROM patches),
                         ?3, ?4, ?5, ?6, ?7)
                 RETURNING apply_order",
                params![
                    id,
                    columns.page_id,
                    columns.mask_page,
                    columns.mask_fp,
                    columns.paint_page,
                    columns.paint_fp,
                    data
                ],
                |row| row.get(0),
            )?),
        };
        let mut assets = patch_assets(patch);
        if let Some(before) = &before {
            assets.extend(patch_assets(before));
        }
        self.record(Change {
            entity: EntityKind::Patch,
            id: &id,
            before: before_data,
            after: Some(data),
            before_position,
            after_position,
            assets,
        })?;
        self.touched_patches.insert(patch.id);
        Ok(())
    }

    /// Borra un parche (exige revisión de partida).
    pub fn remove_patch(&mut self, patch_id: PatchId) -> Result<(), StoreError> {
        self.require_guard()?;
        let id = patch_id.to_string();
        let before = load_patch(self.connection, &id)?.ok_or(StoreError::NotFound {
            entity: "el parche",
        })?;
        let position = position_of(self.connection, EntityKind::Patch, &id)?;
        self.connection
            .execute("DELETE FROM patches WHERE id = ?1", [&id])?;
        self.touched_pages.insert(before.page_id);
        let assets = patch_assets(&before);
        self.record(Change {
            entity: EntityKind::Patch,
            id: &id,
            before: Some(codec::canonical(&codec::patch(&before))),
            after: None,
            before_position: position,
            after_position: None,
            assets,
        })
    }

    // -- Unidades de trabajo -----------------------------------------------

    /// Guarda el estado de una unidad, su huella de entradas y los recursos
    /// que produjo. Los recursos deben estar confirmados.
    pub fn put_unit_state(
        &mut self,
        state: &UnitState,
        outputs: &[AssetRef],
    ) -> Result<(), StoreError> {
        if let Some(existing) = self.unit(state.stage, &state.scope)?
            && existing.state == *state
            && existing.outputs == outputs
        {
            return Ok(());
        }
        let stage = stage_name(state.stage);
        let scope = scope_key(&state.scope);
        self.connection.execute(
            "INSERT INTO work_units(stage, scope, status, input_key, revision)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(stage, scope) DO UPDATE SET
                status = excluded.status, input_key = excluded.input_key,
                revision = excluded.revision",
            params![
                stage,
                scope,
                status_name(state.status),
                state.input_key.as_ref().map(|key| key.as_bytes().to_vec()),
                self.revision.to_sql()?
            ],
        )?;
        self.connection.execute(
            "DELETE FROM work_unit_outputs WHERE stage = ?1 AND scope = ?2",
            params![stage, scope],
        )?;
        for (position, output) in outputs.iter().enumerate() {
            self.connection.execute(
                "INSERT INTO work_unit_outputs(stage, scope, position, page_id, fingerprint, role)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    stage,
                    scope,
                    position_sql(position)?,
                    output.page_id.to_string(),
                    output.fingerprint.as_bytes().as_slice(),
                    codec::asset_role_name(output.role)
                ],
            )?;
        }
        self.writes += 1;
        Ok(())
    }

    // -- Historial y validación -------------------------------------------

    fn record(&mut self, change: Change<'_>) -> Result<(), StoreError> {
        let before = change
            .before
            .map(|state| event_text(change.entity, &state, change.before_position));
        let after = change
            .after
            .map(|state| event_text(change.entity, &state, change.after_position));
        self.connection.execute(
            "INSERT INTO project_events(revision, seq, entity, entity_id, before, after)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                self.revision.to_sql()?,
                self.next_seq,
                change.entity.name(),
                change.id,
                before,
                after
            ],
        )?;
        let event = self.connection.last_insert_rowid();
        for asset in change.assets {
            self.connection.execute(
                "INSERT INTO event_assets(event_id, page_id, fingerprint) VALUES (?1, ?2, ?3)",
                params![
                    event,
                    asset.page_id.to_string(),
                    asset.fingerprint.as_bytes().as_slice()
                ],
            )?;
        }
        self.next_seq += 1;
        self.writes += 1;
        Ok(())
    }

    /// Registra la creación del capítulo y de la serie aplicada.
    pub(super) fn record_creation(
        &mut self,
        chapter: &str,
        series_id: &str,
        series: &str,
    ) -> Result<(), StoreError> {
        let id = self.chapter.id.to_string();
        self.record(Change {
            entity: EntityKind::Chapter,
            id: &id,
            before: None,
            after: Some(chapter.to_owned()),
            before_position: None,
            after_position: None,
            assets: BTreeSet::new(),
        })?;
        self.record(Change {
            entity: EntityKind::Series,
            id: series_id,
            before: None,
            after: Some(series.to_owned()),
            before_position: None,
            after_position: None,
            assets: BTreeSet::new(),
        })
    }

    /// Valida con el dominio las páginas, notas y parches afectados, junto
    /// con las páginas de las regiones que usan esas notas.
    pub(super) fn validate(&self) -> Result<(), StoreError> {
        if self.touched_pages.is_empty()
            && self.touched_notes.is_empty()
            && self.touched_patches.is_empty()
        {
            return Ok(());
        }
        let mut pages = self.touched_pages.clone();
        let mut notes = Vec::new();
        for id in &self.touched_notes {
            if let Some(note) = load_note(self.connection, &id.to_string())? {
                for region in [note.origin_region_id(), note.anchor().value().region_id()] {
                    if let Some(page) = region_page(self.connection, region)? {
                        pages.insert(page);
                    }
                }
                notes.push(note);
            }
        }
        let mut patches = Vec::new();
        for id in &self.touched_patches {
            if let Some(patch) = load_patch(self.connection, &id.to_string())? {
                pages.insert(patch.page_id);
                patches.push(patch);
            }
        }
        let mut contents = Vec::new();
        for page in pages {
            if let Some(content) = load_page_content(self.connection, page)? {
                contents.push(content);
            }
        }
        ChapterContent {
            chapter: self.chapter.clone(),
            pages: contents,
            notes,
            patches,
        }
        .validate()?;
        Ok(())
    }
}
