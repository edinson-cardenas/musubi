//! Archivado editorial y resolución de conflictos de reconciliación (§4.4).
//!
//! Un elemento activo no puede referenciar uno archivado. Aquí está la única
//! operación que archiva una región con sus notas y su sitio en la secuencia
//! manual, y la que archiva una viñeta con sus asociaciones. Las usan el
//! comando de archivar y la aceptación de detecciones.

use std::collections::BTreeSet;

use musubi_domain::{
    ConflictResolution, CulturalNote, EditorialField, ElementRef, IdGenerator, NoteId, PageId,
    PanelId, ReconciliationConflict, RegionConflictRecord, RegionId, StageKind, TextRegion,
    UnitScope, panel_absorbs, region_absorbs,
};

use super::super::read::{
    ArchivableTable, Presence, active_notes_on_page, corrupt, load_archived_panel,
    load_archived_region, presence, region_assets,
};
use super::{ChapterWriter, ResolvedConflict};
use crate::assets::AssetKey;
use crate::codec;
use crate::error::StoreError;
use crate::revision::RevisionScope;

impl ChapterWriter<'_> {
    // -- Archivar ------------------------------------------------------------

    /// Comando de archivar una región (§4.4). Archiva también las notas que
    /// la tienen como origen o anclaje, aunque estén editadas, la quita de la
    /// secuencia manual y vuelve a derivar los ordinales. Devuelve las notas
    /// archivadas.
    ///
    /// Exige la revisión de su página y la de las páginas de esas notas; si
    /// falta alguna devuelve [`StoreError::UnguardedWrite`] sin escribir.
    ///
    /// Si la página ya se ha detectado, la región queda **descartada**, con las
    /// reglas de [`Self::discard_panel`]. Si no, el editor solo retira lo que
    /// dibujó: no ha rechazado ninguna detección, y la primera puede encontrar
    /// ese texto. Tampoco queda descartada si el detector la había dividido.
    pub fn discard_region(&mut self, region_id: RegionId) -> Result<Vec<NoteId>, StoreError> {
        let region = self.active_region(region_id)?;
        let page = region.page_id();
        let detect = self.unit(StageKind::Detect, &UnitScope::Page(page))?;
        let is_split = self.is_split(&region)?;
        let notes = self.retire_region(region_id)?;
        if !is_split && detect.is_some_and(|unit| unit.has_result()) {
            self.set_region_dismissed(region_id, true)?;
        }
        self.renumber(page)?;
        Ok(notes)
    }

    /// La región está en conflicto con dos o más detecciones pendientes que
    /// coinciden con ella: el detector ha encontrado varios textos donde el
    /// editor tenía uno. Descartarla los absorbería sin que nadie los viera.
    fn is_split(&self, region: &TextRegion) -> Result<bool, StoreError> {
        let conflicts = self.conflicts(region.page_id())?.regions;
        let inside = conflicts
            .iter()
            .filter(|conflict| conflict.existing.contains(&region.id()))
            .flat_map(|conflict| &conflict.proposals)
            .filter(|proposal| region_absorbs(region, &[], &proposal.detection))
            .count();
        Ok(inside >= 2)
    }

    /// Comando de archivar una viñeta (§4.4). Las regiones asociadas quedan
    /// sin viñeta y vuelven a admitir propuestas, también las que asoció el
    /// editor. La quita de la secuencia manual y vuelve a derivar los
    /// ordinales. Exige la revisión de su página.
    ///
    /// La viñeta queda **descartada**: absorbe las detecciones que coinciden
    /// con ella, salvo que una viñeta activa pueda emparejarse con ellas y se
    /// parezca tanto o más, hasta que se restaure o se deshaga el comando.
    pub fn discard_panel(&mut self, panel_id: PanelId) -> Result<(), StoreError> {
        let page = self.active_panel_page(panel_id)?;
        self.retire_panel(panel_id)?;
        self.set_panel_dismissed(panel_id, true)?;
        self.renumber(page)
    }

    fn active_region(&self, id: RegionId) -> Result<TextRegion, StoreError> {
        self.reject_archived(ArchivableTable::Regions, &id.to_string(), "la región")?;
        self.region(id)?.ok_or(StoreError::NotFound {
            entity: "la región",
        })
    }

    fn active_panel_page(&self, id: PanelId) -> Result<PageId, StoreError> {
        self.reject_archived(ArchivableTable::Panels, &id.to_string(), "la viñeta")?;
        self.panel(id)?
            .map(|panel| panel.page_id())
            .ok_or(StoreError::NotFound {
                entity: "la viñeta",
            })
    }

    /// Archiva una región con todo lo que la referencia. No vuelve a numerar.
    fn retire_region(&mut self, region_id: RegionId) -> Result<Vec<NoteId>, StoreError> {
        let region = self.active_region(region_id)?;
        let page_id = region.page_id();
        let notes = self.notes_of_region(&region)?;
        // Antes de escribir nada: una nota puede tocar otra página.
        self.require_guard(self.retired_scopes(&region, &notes)?)?;
        let mut archived = Vec::with_capacity(notes.len());
        for note in notes {
            self.archive_note(note.id())?;
            archived.push(note.id());
        }
        self.update_page(page_id, |page| {
            let mut sequence = page.region_sequence().to_vec();
            sequence.retain(|id| *id != region_id);
            page.set_region_sequence_by_human(sequence);
            Ok(())
        })?;
        self.archive_region(region_id)?;
        Ok(archived)
    }

    fn retired_scopes(
        &self,
        region: &TextRegion,
        notes: &[CulturalNote],
    ) -> Result<BTreeSet<RevisionScope>, StoreError> {
        let mut scopes = BTreeSet::from([RevisionScope::Page(region.page_id())]);
        for note in notes {
            scopes.extend(self.note_scopes(note)?);
        }
        Ok(scopes)
    }

    /// Archiva una viñeta con todo lo que la referencia, sin descartarla. No
    /// vuelve a numerar.
    fn retire_panel(&mut self, panel_id: PanelId) -> Result<(), StoreError> {
        let page_id = self.active_panel_page(panel_id)?;
        self.require_guard([RevisionScope::Page(page_id)])?;
        self.release_panel(panel_id, true)?;
        self.update_page(page_id, |page| {
            let mut sequence = page.panel_sequence().to_vec();
            sequence.retain(|id| *id != panel_id);
            page.set_panel_sequence_by_human(sequence);
            Ok(())
        })?;
        self.archive_panel(panel_id)
    }

    /// Descarta una viñeta archivada o retira su descarte.
    pub(super) fn set_panel_dismissed(
        &mut self,
        panel_id: PanelId,
        dismissed: bool,
    ) -> Result<(), StoreError> {
        let id = panel_id.to_string();
        let panel = load_archived_panel(self.connection, &id)?
            .ok_or_else(|| self.not_archived(ArchivableTable::Panels, &id, "la viñeta"))?;
        let page = panel.page_id();
        let data = codec::canonical(&codec::panel(panel));
        self.set_dismissed(
            ArchivableTable::Panels,
            &id,
            page,
            data,
            BTreeSet::new(),
            dismissed,
        )
    }

    /// Descarta una región archivada o retira su descarte.
    pub(super) fn set_region_dismissed(
        &mut self,
        region_id: RegionId,
        dismissed: bool,
    ) -> Result<(), StoreError> {
        let id = region_id.to_string();
        let region = load_archived_region(self.connection, &id)?
            .ok_or_else(|| self.not_archived(ArchivableTable::Regions, &id, "la región"))?;
        let (page, assets) = (region.page_id(), region_assets(&region));
        let data = codec::canonical(&codec::region(region));
        self.set_dismissed(ArchivableTable::Regions, &id, page, data, assets, dismissed)
    }

    fn set_dismissed(
        &mut self,
        table: ArchivableTable,
        id: &str,
        page: PageId,
        data: String,
        assets: BTreeSet<AssetKey>,
        dismissed: bool,
    ) -> Result<(), StoreError> {
        let next = if dismissed {
            Presence::Dismissed
        } else {
            Presence::Archived
        };
        if presence(self.connection, table, id)? == Some(next) {
            return Ok(());
        }
        self.touch(RevisionScope::Page(page))?;
        self.set_presence(table, id, data, assets, next)
    }

    /// Retira el `panel_id` de las regiones activas asociadas a `panel_id`.
    /// Con `by_editor`, el editor archiva la viñeta y también se retiran sus
    /// asociaciones humanas; si no, son un conflicto.
    pub(super) fn release_panel(
        &mut self,
        panel_id: PanelId,
        by_editor: bool,
    ) -> Result<(), StoreError> {
        let page_id = self.active_panel_page(panel_id)?;
        let content = self.page_content(page_id)?.ok_or(StoreError::NotFound {
            entity: "la página",
        })?;
        for before in content.regions {
            if before.panel_id().value() != Some(&panel_id) {
                continue;
            }
            let mut region = before.clone();
            if by_editor {
                let _ = region.panel_id_mut().reenable_proposals();
            }
            if !region.panel_id_mut().retract_proposal().is_applied() {
                return Err(StoreError::LaterChange {
                    element: ElementRef::Region(region.id()),
                    field: EditorialField::Panel,
                });
            }
            self.write_region(&region, Some(before))?;
        }
        Ok(())
    }

    /// Notas activas que originan o anclan una región.
    pub(super) fn notes_of_region(
        &self,
        region: &TextRegion,
    ) -> Result<Vec<CulturalNote>, StoreError> {
        let id = region.id();
        Ok(active_notes_on_page(self.connection, region.page_id())?
            .into_iter()
            .filter(|note| note.origin_region_id() == id || note.anchor().value().region_id() == id)
            .collect())
    }

    // -- Resolución de conflictos --------------------------------------------

    /// Guarda los conflictos de regiones de la página y ajusta la incidencia
    /// `RegionConflict`, que se deriva de ellos.
    pub(super) fn save_region_conflicts(
        &mut self,
        page: PageId,
        conflicts: &[RegionConflictRecord],
    ) -> Result<(), StoreError> {
        self.write_region_conflicts(page, conflicts)?;
        self.sync_page_conflict_issues(page)
    }

    /// Resuelve el conflicto de reconciliación al que pertenece `region_id`
    /// (§4.4). Es una decisión del editor: en modo pipeline devuelve
    /// [`StoreError::UnguardedWrite`]. Exige la revisión de la página y, al
    /// aceptar las detecciones, la de las páginas de las notas que se
    /// archivan.
    ///
    /// * [`ConflictResolution::KeepExisting`] descarta las detecciones y
    ///   retira la incidencia `RegionConflict`.
    /// * [`ConflictResolution::AcceptDetections`] archiva las regiones del
    ///   conflicto y crea las detectadas con el ID reservado de su
    ///   propuesta, o con uno de `ids` si ese ya se usó en una aceptación que
    ///   se deshizo. Archiva también las notas que originan o anclan esas
    ///   regiones, aunque estén editadas, y las quita de la secuencia manual:
    ///   no pueden referenciar una región archivada. El resultado las enumera.
    ///   Las regiones archivadas no quedan descartadas, y se retira el
    ///   descarte de las que todavía intervendrían en una detección aceptada
    ///   ([`region_absorbs`]).
    ///
    /// Falla con [`StoreError::NotFound`] si la región no está en conflicto.
    pub fn resolve_region_conflict(
        &mut self,
        region_id: RegionId,
        resolution: ConflictResolution,
        ids: &mut (impl IdGenerator + ?Sized),
    ) -> Result<ResolvedConflict<RegionId>, StoreError> {
        let page_id = self
            .region(region_id)?
            .ok_or(StoreError::NotFound {
                entity: "la región",
            })?
            .page_id();
        self.require_guard([RevisionScope::Page(page_id)])?;
        let mut conflicts = self.conflicts(page_id)?.regions;
        let conflict = take_conflict(&mut conflicts, region_id)?;
        let mut resolved = ResolvedConflict {
            created: Vec::new(),
            archived: Vec::new(),
            archived_notes: Vec::new(),
        };
        if resolution == ConflictResolution::KeepExisting {
            self.save_region_conflicts(page_id, &conflicts)?;
            return Ok(resolved);
        }

        // Antes de escribir nada: una nota puede tocar otra página.
        for region in &conflict.existing {
            let region = self.region(*region)?.ok_or(corrupt("reconciliation"))?;
            let notes = self.notes_of_region(&region)?;
            self.require_guard(self.retired_scopes(&region, &notes)?)?;
        }
        self.save_region_conflicts(page_id, &conflicts)?;
        for region in conflict.existing {
            resolved.archived_notes.extend(self.retire_region(region)?);
            resolved.archived.push(region);
        }
        for proposal in &conflict.proposals {
            let mut id = proposal.id;
            while self.exists(ArchivableTable::Regions, &id.to_string())? {
                id = RegionId::generate(ids);
            }
            self.put_region(&proposal.detection.to_region(id, page_id)?)?;
            resolved.created.push(id);
        }
        // Como en las viñetas: con las regiones creadas ya activas.
        let active = self
            .page_content(page_id)?
            .ok_or(StoreError::NotFound {
                entity: "la página",
            })?
            .regions;
        for region in self.dismissed_regions(page_id)? {
            if conflict
                .proposals
                .iter()
                .any(|proposal| region_absorbs(&region, &active, &proposal.detection))
            {
                self.set_region_dismissed(region.id(), false)?;
            }
        }
        self.renumber(page_id)?;
        Ok(resolved)
    }

    /// Resuelve el conflicto de reconciliación al que pertenece `panel_id`,
    /// con las reglas de [`Self::resolve_region_conflict`]. Al aceptar las
    /// detecciones, las regiones asociadas a una viñeta archivada quedan sin
    /// viñeta y vuelven a admitir propuestas. Las viñetas archivadas no quedan
    /// descartadas, y se retira el descarte de las que todavía intervendrían
    /// en una detección aceptada ([`panel_absorbs`]): si no, chocaría con
    /// ella en cada detección. Los demás descartes se conservan.
    pub fn resolve_panel_conflict(
        &mut self,
        panel_id: PanelId,
        resolution: ConflictResolution,
        ids: &mut (impl IdGenerator + ?Sized),
    ) -> Result<ResolvedConflict<PanelId>, StoreError> {
        let page_id = self
            .panel(panel_id)?
            .ok_or(StoreError::NotFound {
                entity: "la viñeta",
            })?
            .page_id();
        self.require_guard([RevisionScope::Page(page_id)])?;
        let mut conflicts = self.conflicts(page_id)?.panels;
        let conflict = take_conflict(&mut conflicts, panel_id)?;
        let mut resolved = ResolvedConflict {
            created: Vec::new(),
            archived: Vec::new(),
            archived_notes: Vec::new(),
        };
        self.write_panel_conflicts(page_id, &conflicts)?;
        if resolution == ConflictResolution::KeepExisting {
            return Ok(resolved);
        }

        for panel in conflict.existing {
            self.retire_panel(panel)?;
            resolved.archived.push(panel);
        }
        for proposal in &conflict.proposals {
            let mut id = proposal.id;
            while self.exists(ArchivableTable::Panels, &id.to_string())? {
                id = PanelId::generate(ids);
            }
            self.put_panel(&proposal.detection.to_panel(id, page_id))?;
            resolved.created.push(id);
        }
        // Con las viñetas creadas ya activas: solo estorban los descartes
        // que siguen ganándoles o empatando.
        let active = self
            .page_content(page_id)?
            .ok_or(StoreError::NotFound {
                entity: "la página",
            })?
            .panels;
        for panel in self.dismissed_panels(page_id)? {
            if conflict
                .proposals
                .iter()
                .any(|proposal| panel_absorbs(&panel, &active, &proposal.detection))
            {
                self.set_panel_dismissed(panel.id(), false)?;
            }
        }
        self.renumber(page_id)?;
        Ok(resolved)
    }

    fn exists(&self, table: ArchivableTable, id: &str) -> Result<bool, StoreError> {
        Ok(presence(self.connection, table, id)?.is_some())
    }
}

/// Saca de `conflicts` el que contiene `id`.
fn take_conflict<Id: Copy + Ord, D>(
    conflicts: &mut Vec<ReconciliationConflict<Id, D>>,
    id: Id,
) -> Result<ReconciliationConflict<Id, D>, StoreError> {
    let position = conflicts
        .iter()
        .position(|conflict| conflict.existing.contains(&id))
        .ok_or(StoreError::NotFound {
            entity: "el conflicto",
        })?;
    Ok(conflicts.remove(position))
}
