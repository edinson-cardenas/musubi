//! Restauración de una edición al deshacer y rehacer (§4.4, §6.2).
//!
//! Restaurar una edición es aplicar sus cambios netos en sentido contrario
//! (deshacer) o en el mismo (rehacer), con las reglas de
//! [`musubi_domain::history`]. El orden importa: primero se activan los
//! elementos archivados, después se restauran campos, y por último se archiva
//! lo que creó la edición y se recuperan los conflictos de reconciliación y
//! las unidades de trabajo.

use std::collections::BTreeSet;

use musubi_domain::{
    CleanPatch, CulturalNote, EditorialField, ElementRef, FieldConflict, Page, PageId, Panel,
    PanelConflictRecord, ReferenceError, RegionConflictRecord, RegionId, TextRegion,
    note_has_intervention, restore_conflicts,
};
use rusqlite::Connection;

use super::super::history::{
    EditState, EditorialAction, NetChange, NetChanges, Stack, Transition, last_application,
};
use super::super::read::{
    ArchivableTable, Presence, archived_state, corrupt, load_note, load_page, load_panel,
    load_patch, load_region, presence,
};
use super::super::units::read_unit_changes;
use super::super::{EntityKind, EntitySnapshot, UnitChange};
use super::{ChapterWriter, LostDetections, Mode};
use crate::error::StoreError;
use crate::revision::ProjectRevision;

/// Entidad con campos editoriales que se pueden restaurar.
trait Restorable: Sized {
    fn element(&self) -> ElementRef;
    fn page_id(&self) -> Option<PageId>;
    /// Estado vigente, solo si está activa.
    fn load_active(connection: &Connection, id: &str) -> Result<Option<Self>, StoreError>;
    fn from_snapshot(snapshot: &EntitySnapshot) -> Option<&Self>;
    fn restore(&self, from: &Self, to: &Self) -> Result<Self, FieldConflict>;
    fn changed(&self, other: &Self) -> Vec<EditorialField>;
    fn later_change(&self, left: &Self) -> Option<EditorialField>;
    fn write(&self, writer: &mut ChapterWriter<'_>, before: Self) -> Result<(), StoreError>;
}

macro_rules! restorable {
    ($entity:ty, $element:ident($id:expr), $page:expr, $load:expr, $snapshot:pat => $value:expr, $write:ident) => {
        impl Restorable for $entity {
            fn element(&self) -> ElementRef {
                let id: fn(&Self) -> _ = $id;
                ElementRef::$element(id(self))
            }

            fn page_id(&self) -> Option<PageId> {
                let page: fn(&Self) -> Option<PageId> = $page;
                page(self)
            }

            fn load_active(connection: &Connection, id: &str) -> Result<Option<Self>, StoreError> {
                $load(connection, id)
            }

            fn from_snapshot(snapshot: &EntitySnapshot) -> Option<&Self> {
                match snapshot {
                    $snapshot => Some($value),
                    _ => None,
                }
            }

            fn restore(&self, from: &Self, to: &Self) -> Result<Self, FieldConflict> {
                self.restore_fields(from, to)
            }

            fn changed(&self, other: &Self) -> Vec<EditorialField> {
                self.changed_fields(other)
            }

            fn later_change(&self, left: &Self) -> Option<EditorialField> {
                self.later_human_change(left)
            }

            fn write(
                &self,
                writer: &mut ChapterWriter<'_>,
                before: Self,
            ) -> Result<(), StoreError> {
                writer.$write(self, Some(before))
            }
        }
    };
}

fn load_page_by_name(connection: &Connection, id: &str) -> Result<Option<Page>, StoreError> {
    load_page(connection, id.parse().map_err(|_| corrupt("event"))?)
}

restorable!(Page, Page(Page::id), |page| Some(page.id()), load_page_by_name,
    EntitySnapshot::Page(page) => page, write_page);
restorable!(Panel, Panel(Panel::id), |panel| Some(panel.page_id()), load_panel,
    EntitySnapshot::Panel(panel) => panel, write_panel);
restorable!(TextRegion, Region(TextRegion::id), |region| Some(region.page_id()), load_region,
    EntitySnapshot::Region(region) => region, write_region);
// Una nota no tiene ordinal que renumerar en ninguna página.
restorable!(CulturalNote, Note(CulturalNote::id), |_| None, load_note,
    EntitySnapshot::Note(note) => note, write_note);
restorable!(CleanPatch, Patch(|patch| patch.id), |_| None, load_patch,
    EntitySnapshot::Patch(patch) => patch, write_patch);

fn later_change(element: ElementRef, field: EditorialField) -> StoreError {
    StoreError::LaterChange { element, field }
}

/// Estados `from` y `to` de una entidad, con su tipo.
fn typed<T: Restorable>(state: &EditState) -> Result<Option<&T>, StoreError> {
    state
        .snapshot
        .as_ref()
        .map(|snapshot| T::from_snapshot(snapshot).ok_or(corrupt("event")))
        .transpose()
}

/// Elemento de un cambio cuyo estado vigente puede no existir.
fn element_of<T: Restorable>(change: &NetChange) -> Result<ElementRef, StoreError> {
    let state = match typed::<T>(&change.to)? {
        Some(state) => Some(state),
        None => typed::<T>(&change.from)?,
    };
    state.map(T::element).ok_or(corrupt("event"))
}

const fn archivable_table(kind: EntityKind) -> Option<ArchivableTable> {
    match kind {
        EntityKind::Panel => Some(ArchivableTable::Panels),
        EntityKind::Region => Some(ArchivableTable::Regions),
        EntityKind::Note => Some(ArchivableTable::Notes),
        EntityKind::Patch => Some(ArchivableTable::Patches),
        EntityKind::Page | EntityKind::Chapter | EntityKind::Series => None,
    }
}

/// Las viñetas se activan antes que las regiones, y estas antes que sus
/// notas. Se archivan en el orden contrario.
const ACTIVATION_ORDER: [EntityKind; 4] = [
    EntityKind::Panel,
    EntityKind::Region,
    EntityKind::Note,
    EntityKind::Patch,
];

impl ChapterWriter<'_> {
    /// Deshace o rehace la edición `target`, que debe ser la siguiente de la
    /// pila, y deja el escritor en modo de efectos derivados.
    pub(in super::super) fn restore_edit(
        &mut self,
        action: EditorialAction,
        target: ProjectRevision,
    ) -> Result<(), StoreError> {
        Stack::read(self.connection)?.check_next(action)?;
        let reverse = matches!(action, EditorialAction::Undo { .. });
        let net = NetChanges::read(self.connection, target, reverse)?;
        self.restore_net(&net, reverse)?;
        self.sync_conflict_issues()?;
        if let Some(application) = last_application(self.connection, action)? {
            self.restore_units(application)?;
        }
        self.validate().map_err(reference_conflict)?;
        self.mode = Mode::DerivedOnly;
        Ok(())
    }

    /// Devuelve a su estado anterior las unidades que cambió la revisión
    /// `application`, con su clave, salidas, resultado y revisión. No toca
    /// las que cambiaron después: su estado ya no depende del comando.
    fn restore_units(&mut self, application: ProjectRevision) -> Result<(), StoreError> {
        let mut net: Vec<UnitChange> = Vec::new();
        for change in read_unit_changes(self.connection, application.to_sql()?)? {
            match net
                .iter_mut()
                .find(|other| other.stage == change.stage && other.scope == change.scope)
            {
                Some(earlier) => earlier.after = change.after,
                None => net.push(change),
            }
        }
        for change in net {
            // El estado incluye la revisión en la que se confirmó, así que
            // una unidad repetida con el mismo resultado cuenta como cambiada.
            let current = self.unit(change.stage, &change.scope)?;
            if current == change.after && current != change.before {
                self.replace_unit(UnitChange {
                    before: current,
                    after: change.before,
                    ..change
                })?;
            }
        }
        Ok(())
    }

    fn restore_net(&mut self, net: &NetChanges, reverse: bool) -> Result<(), StoreError> {
        let of_kind = |kind: EntityKind| {
            net.entities
                .iter()
                .filter(move |((entity, _), _)| *entity == kind)
                .map(|((_, id), change)| (id.as_str(), change))
        };
        for kind in ACTIVATION_ORDER {
            for (id, change) in of_kind(kind) {
                if !change.from.active && change.to.active {
                    self.activate(kind, id, change)?;
                }
            }
        }
        let mut reordered = BTreeSet::new();
        for ((kind, id), change) in &net.entities {
            match kind {
                EntityKind::Page => self.restore_entity::<Page>(id, change, &mut reordered)?,
                EntityKind::Panel => self.restore_entity::<Panel>(id, change, &mut reordered)?,
                EntityKind::Region => {
                    self.restore_entity::<TextRegion>(id, change, &mut reordered)?;
                }
                EntityKind::Note => {
                    self.restore_entity::<CulturalNote>(id, change, &mut reordered)?;
                }
                EntityKind::Patch => {
                    self.restore_entity::<CleanPatch>(id, change, &mut reordered)?;
                }
                EntityKind::Chapter | EntityKind::Series => return Err(corrupt("event")),
            }
        }
        let resolved = if reverse {
            LostDetections::default()
        } else {
            self.resolved_again(net)?
        };
        for kind in ACTIVATION_ORDER.into_iter().rev() {
            for (id, change) in of_kind(kind) {
                if change.from.active && !change.to.active {
                    self.deactivate(kind, id)?;
                }
                if !change.to.active {
                    self.restore_dismissal(kind, id, change)?;
                }
            }
        }
        self.lost.regions = &self.lost.regions - &resolved.regions;
        self.lost.panels = &self.lost.panels - &resolved.panels;
        for (page, change) in &net.region_conflicts {
            self.restore_region_conflicts(*page, change)?;
        }
        for (page, change) in &net.panel_conflicts {
            self.restore_panel_conflicts(*page, change)?;
        }
        for page in reordered {
            self.renumber(page)?;
        }
        Ok(())
    }

    /// Páginas en las que rehacer la edición vuelve a resolver el mismo
    /// conflicto: archiva sus elementos, pero no pierde las detecciones.
    fn resolved_again(&self, net: &NetChanges) -> Result<LostDetections, StoreError> {
        let mut resolved = LostDetections::default();
        for (page, change) in &net.region_conflicts {
            if !change.lost && self.conflicts(*page)?.regions == change.from {
                resolved.regions.insert(*page);
            }
        }
        for (page, change) in &net.panel_conflicts {
            if !change.lost && self.conflicts(*page)?.panels == change.from {
                resolved.panels.insert(*page);
            }
        }
        Ok(resolved)
    }

    /// Repone el descarte de una región o una viñeta archivada, o lo retira si
    /// lo puso la edición.
    fn restore_dismissal(
        &mut self,
        kind: EntityKind,
        id: &str,
        change: &NetChange,
    ) -> Result<(), StoreError> {
        if change.from.dismissed == change.to.dismissed {
            return Ok(());
        }
        let bad = |_| corrupt("event");
        let element = match kind {
            EntityKind::Region => ElementRef::Region(id.parse().map_err(bad)?),
            EntityKind::Panel => ElementRef::Panel(id.parse().map_err(bad)?),
            _ => return Err(corrupt("event")),
        };
        let table = archivable_table(kind).ok_or(corrupt("event"))?;
        let dismissed = change.to.dismissed;
        match (presence(self.connection, table, id)?, element) {
            (Some(Presence::Active) | None, _) if dismissed => {
                Err(later_change(element, EditorialField::Existence))
            }
            (Some(Presence::Active) | None, _) => Ok(()),
            (Some(_), ElementRef::Region(region)) => self.set_region_dismissed(region, dismissed),
            (Some(_), ElementRef::Panel(panel)) => self.set_panel_dismissed(panel, dismissed),
            (Some(_), _) => Err(corrupt("event")),
        }
    }

    /// Restaura del archivo un elemento. Si ya está activo no hace nada.
    fn activate(
        &mut self,
        kind: EntityKind,
        id: &str,
        change: &NetChange,
    ) -> Result<(), StoreError> {
        let table = archivable_table(kind).ok_or(corrupt("event"))?;
        match archived_state(self.connection, table, id)? {
            Some(None) => Ok(()),
            Some(Some(_)) => {
                let bad = |_| corrupt("event");
                match table {
                    ArchivableTable::Panels => self.restore_panel(id.parse().map_err(bad)?),
                    ArchivableTable::Regions => self.restore_region(id.parse().map_err(bad)?),
                    ArchivableTable::Notes => self.restore_note(id.parse().map_err(bad)?),
                    ArchivableTable::Patches => self.restore_patch(id.parse().map_err(bad)?),
                }
            }
            // Se borró después con un comando que no entra en la pila.
            None => {
                let element = match table {
                    ArchivableTable::Panels => element_of::<Panel>(change),
                    ArchivableTable::Regions => element_of::<TextRegion>(change),
                    ArchivableTable::Notes => element_of::<CulturalNote>(change),
                    ArchivableTable::Patches => element_of::<CleanPatch>(change),
                }?;
                Err(later_change(element, EditorialField::Existence))
            }
        }
    }

    /// Restaura los campos que cambió la edición y anota en `reordered` las
    /// páginas cuyos ordinales hay que derivar de nuevo.
    fn restore_entity<T: Restorable>(
        &mut self,
        id: &str,
        change: &NetChange,
        reordered: &mut BTreeSet<PageId>,
    ) -> Result<(), StoreError> {
        if !change.from.active && !change.to.active {
            return Ok(());
        }
        let current = T::load_active(self.connection, id)?;
        let (from, to) = (typed::<T>(&change.from)?, typed::<T>(&change.to)?);
        let Some(current) = current else {
            // Archivado entretanto. Si la edición lo creó o lo restauró ya
            // está como debe; si no, sus campos no se pueden restaurar.
            return if change.to.active {
                Err(later_change(
                    element_of::<T>(change)?,
                    EditorialField::Existence,
                ))
            } else {
                Ok(())
            };
        };
        let element = current.element();
        if change.from.active
            && !change.to.active
            && let Some(field) = from.and_then(|from| current.later_change(from))
        {
            return Err(later_change(element, field));
        }
        let page = current.page_id();
        let mut moved = change.from.active != change.to.active;
        // Al rehacer una creación no hay estado anterior: la fila conserva
        // también lo que el pipeline propuso después de crearla.
        if let (Some(from), Some(to)) = (from, to) {
            moved |= from.changed(to).iter().any(|field| {
                matches!(
                    field,
                    EditorialField::Geometry
                        | EditorialField::Panel
                        | EditorialField::RegionSequence
                        | EditorialField::PanelSequence
                )
            });
            let restored = current
                .restore(from, to)
                .map_err(|FieldConflict(field)| later_change(element, field))?;
            restored.write(self, current)?;
        }
        if moved {
            reordered.extend(page);
        }
        Ok(())
    }

    /// Archiva un elemento activo y retira las referencias automáticas que
    /// recibió después. Una referencia del editor es un conflicto.
    fn deactivate(&mut self, kind: EntityKind, id: &str) -> Result<(), StoreError> {
        let table = archivable_table(kind).ok_or(corrupt("event"))?;
        if archived_state(self.connection, table, id)? != Some(None) {
            return Ok(());
        }
        let bad = |_| corrupt("event");
        match table {
            ArchivableTable::Panels => {
                let panel = id.parse().map_err(bad)?;
                self.release_panel(panel, false)?;
                self.archive_panel(panel)
            }
            ArchivableTable::Regions => {
                let region = id.parse().map_err(bad)?;
                self.archive_automatic_notes(region)?;
                self.archive_region(region)
            }
            ArchivableTable::Notes => self.archive_note(id.parse().map_err(bad)?),
            ArchivableTable::Patches => self.archive_patch(id.parse().map_err(bad)?),
        }
    }

    /// Archiva con su región las notas sin intervención editorial, igual que
    /// la reconciliación (§4.4), también si tocan otra página. Una nota
    /// intervenida es un conflicto.
    fn archive_automatic_notes(&mut self, region_id: RegionId) -> Result<(), StoreError> {
        let region = self.region(region_id)?.ok_or(StoreError::NotFound {
            entity: "la región",
        })?;
        for note in self.notes_of_region(&region)? {
            if note_has_intervention(&note) {
                return Err(later_change(
                    ElementRef::Note(note.id()),
                    EditorialField::Anchor,
                ));
            }
            let scopes = self.note_scopes(&note)?;
            self.plan_scopes = Some(scopes);
            let archived = self.archive_note(note.id());
            self.plan_scopes = None;
            archived?;
        }
        Ok(())
    }

    fn restore_region_conflicts(
        &mut self,
        page: PageId,
        Transition { from, to, .. }: &Transition<Vec<RegionConflictRecord>>,
    ) -> Result<(), StoreError> {
        let changed = later_change(ElementRef::Page(page), EditorialField::RegionConflicts);
        let current = self.conflicts(page)?.regions;
        let restored = restore_conflicts(&current, from, to).ok_or(changed.clone())?;
        for region in restored.iter().flat_map(|conflict| &conflict.existing) {
            if self.region(*region)?.is_none() {
                return Err(changed);
            }
        }
        self.save_region_conflicts(page, &restored)
    }

    fn restore_panel_conflicts(
        &mut self,
        page: PageId,
        Transition { from, to, .. }: &Transition<Vec<PanelConflictRecord>>,
    ) -> Result<(), StoreError> {
        let changed = later_change(ElementRef::Page(page), EditorialField::PanelConflicts);
        let current = self.conflicts(page)?.panels;
        let restored = restore_conflicts(&current, from, to).ok_or(changed.clone())?;
        for panel in restored.iter().flat_map(|conflict| &conflict.existing) {
            if self.panel(*panel)?.is_none() {
                return Err(changed);
            }
        }
        self.write_panel_conflicts(page, &restored)
    }
}

/// Un campo restaurado apunta a un elemento que ya no está activo: se
/// informa del campo en lugar de la referencia.
fn reference_conflict(error: StoreError) -> StoreError {
    let StoreError::InvalidReference(reference) = &error else {
        return error;
    };
    let (element, field) = match reference {
        ReferenceError::PanelOutsidePage { region, .. } => {
            (ElementRef::Region(*region), EditorialField::Panel)
        }
        ReferenceError::UnknownInSequence {
            page,
            element: ElementRef::Panel(_),
        } => (ElementRef::Page(*page), EditorialField::PanelSequence),
        ReferenceError::UnknownInSequence { page, .. } => {
            (ElementRef::Page(*page), EditorialField::RegionSequence)
        }
        ReferenceError::NoteRegionOutsideChapter { note, .. } => {
            (ElementRef::Note(*note), EditorialField::Anchor)
        }
        _ => return error,
    };
    later_change(element, field)
}
