//! Pila de deshacer y rehacer, derivada de lo persistido (§6.2).
//!
//! `editorial_actions` guarda qué hizo cada revisión editorial. La pila se
//! obtiene al recorrerla en orden: una edición se añade a lo deshacible y
//! vacía lo rehacible, y `undo` y `redo` mueven la cima de una lista a la
//! otra. Siempre se refieren a la revisión de la edición original.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use musubi_domain::{PageId, PanelConflictRecord, RegionConflictRecord, RegionId};
use rusqlite::{Connection, params};

use super::read::{
    ConflictElement, corrupt, decode_json, load_archived_note, load_note, read_changes, region_page,
};
use super::{EntityKind, EntitySnapshot, PageConflicts};
use crate::codec;
use crate::error::StoreError;
use crate::revision::{CommandKind, ProjectRevision, RevisionScope};

/// Papel de una revisión en el historial editorial.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EditorialAction {
    Edit,
    /// Deshizo la edición `target`.
    Undo {
        target: ProjectRevision,
    },
    /// Rehízo la edición `target`.
    Redo {
        target: ProjectRevision,
    },
}

impl EditorialAction {
    const fn parts(self) -> (&'static str, Option<ProjectRevision>) {
        match self {
            Self::Edit => ("edit", None),
            Self::Undo { target } => ("undo", Some(target)),
            Self::Redo { target } => ("redo", Some(target)),
        }
    }

    fn from_parts(action: &str, target: Option<i64>) -> Result<Self, StoreError> {
        let target = target.map(ProjectRevision::from_sql).transpose()?;
        match (action, target) {
            ("edit", None) => Ok(Self::Edit),
            ("undo", Some(target)) => Ok(Self::Undo { target }),
            ("redo", Some(target)) => Ok(Self::Redo { target }),
            _ => Err(corrupt("editorial_action")),
        }
    }
}

/// Edición que se puede deshacer o rehacer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    /// Revisión de la edición original: es el `target` de
    /// [`super::Project::undo`] y [`super::Project::redo`].
    pub revision: ProjectRevision,
    pub command: CommandKind,
    /// Alcances que cambió la edición, incluidos los de sus efectos
    /// derivados, y las páginas actuales de sus notas. Hay que declararlos
    /// para deshacerla o rehacerla.
    pub scopes: BTreeSet<RevisionScope>,
}

/// Lo que se puede deshacer y rehacer, del comando más antiguo al siguiente
/// que toca, que es el último de cada lista.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditorialHistory {
    pub undo: Vec<HistoryEntry>,
    pub redo: Vec<HistoryEntry>,
}

impl EditorialHistory {
    /// Siguiente edición que se puede deshacer.
    pub fn next_undo(&self) -> Option<&HistoryEntry> {
        self.undo.last()
    }

    /// Siguiente edición que se puede rehacer.
    pub fn next_redo(&self) -> Option<&HistoryEntry> {
        self.redo.last()
    }
}

/// Siguiente edición que se puede deshacer y siguiente que se puede rehacer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NextEdits {
    pub undo: Option<HistoryEntry>,
    pub redo: Option<HistoryEntry>,
}

/// Cambio de los conflictos de reconciliación de una página por un comando
/// editorial. Solo contiene los del tipo de elemento que cambió.
#[derive(Debug, Clone, PartialEq)]
pub struct ConflictChange {
    pub page_id: PageId,
    pub before: PageConflicts,
    pub after: PageConflicts,
    /// El cambio descartó detecciones pendientes que nadie resolvió
    /// ([`super::LostDetections`]).
    pub proposals_lost: bool,
}

pub(crate) fn insert_action(
    connection: &Connection,
    revision: ProjectRevision,
    action: EditorialAction,
) -> Result<(), StoreError> {
    let (name, target) = action.parts();
    connection.execute(
        "INSERT INTO editorial_actions(revision, action, target) VALUES (?1, ?2, ?3)",
        params![
            revision.to_sql()?,
            name,
            target.map(ProjectRevision::to_sql).transpose()?
        ],
    )?;
    Ok(())
}

pub(crate) fn read_action(
    connection: &Connection,
    revision: i64,
) -> Result<Option<EditorialAction>, StoreError> {
    let mut statement = connection
        .prepare_cached("SELECT action, target FROM editorial_actions WHERE revision = ?1")?;
    let mut rows = statement.query([revision])?;
    rows.next()?
        .map(|row| EditorialAction::from_parts(&row.get::<_, String>(0)?, row.get(1)?))
        .transpose()
}

/// Revisiones que se pueden deshacer y rehacer; la siguiente es la última.
#[derive(Debug, Default)]
pub(crate) struct Stack {
    undo: Vec<ProjectRevision>,
    redo: Vec<ProjectRevision>,
}

impl Stack {
    pub(crate) fn read(connection: &Connection) -> Result<Self, StoreError> {
        let mut statement = connection
            .prepare("SELECT revision, action, target FROM editorial_actions ORDER BY revision")?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut stack = Self::default();
        for (revision, action, target) in rows {
            stack.push(
                ProjectRevision::from_sql(revision)?,
                EditorialAction::from_parts(&action, target)?,
            )?;
        }
        Ok(stack)
    }

    fn push(
        &mut self,
        revision: ProjectRevision,
        action: EditorialAction,
    ) -> Result<(), StoreError> {
        let (from, to, target) = match action {
            EditorialAction::Edit => {
                self.undo.push(revision);
                self.redo.clear();
                return Ok(());
            }
            EditorialAction::Undo { target } => (&mut self.undo, &mut self.redo, target),
            EditorialAction::Redo { target } => (&mut self.redo, &mut self.undo, target),
        };
        if from.pop() != Some(target) {
            return Err(corrupt("editorial_action"));
        }
        to.push(target);
        Ok(())
    }

    /// Comprueba que `action` se refiere a la siguiente edición que se puede
    /// deshacer o rehacer.
    pub(crate) fn check_next(&self, action: EditorialAction) -> Result<(), StoreError> {
        let (next, target) = match action {
            EditorialAction::Edit => return Ok(()),
            EditorialAction::Undo { target } => (self.undo.last(), target),
            EditorialAction::Redo { target } => (self.redo.last(), target),
        };
        if next == Some(&target) {
            Ok(())
        } else {
            Err(StoreError::HistoryConflict {
                target: target.get(),
                next: next.map(|next| next.get()),
            })
        }
    }
}

/// Última revisión que dejó aplicada la edición (la propia edición o su
/// último `redo`) o, para rehacer, la última que la deshizo. Es la que hay que
/// revertir.
pub(crate) fn last_application(
    connection: &Connection,
    action: EditorialAction,
) -> Result<Option<ProjectRevision>, StoreError> {
    let (opposite, target) = match action {
        EditorialAction::Edit => return Ok(None),
        EditorialAction::Undo { target } => ("redo", target),
        EditorialAction::Redo { target } => ("undo", target),
    };
    let last: Option<i64> = connection.query_row(
        "SELECT max(revision) FROM editorial_actions WHERE target = ?1 AND action = ?2",
        params![target.to_sql()?, opposite],
        |row| row.get(0),
    )?;
    match (last, action) {
        (Some(last), _) => ProjectRevision::from_sql(last).map(Some),
        (None, EditorialAction::Undo { target }) => Ok(Some(target)),
        (None, _) => Err(corrupt("editorial_action")),
    }
}

/// Solo decodifica los cambios de la cima de cada lista.
pub(crate) fn read_next_edits(connection: &Connection) -> Result<NextEdits, StoreError> {
    let stack = Stack::read(connection)?;
    let entry = |revisions: &[ProjectRevision]| {
        revisions
            .last()
            .map(|revision| read_entry(connection, *revision))
            .transpose()
    };
    Ok(NextEdits {
        undo: entry(&stack.undo)?,
        redo: entry(&stack.redo)?,
    })
}

/// Las `limit` ediciones más próximas a la cima de cada lista.
pub(crate) fn read_editorial_history(
    connection: &Connection,
    limit: usize,
) -> Result<EditorialHistory, StoreError> {
    let stack = Stack::read(connection)?;
    let entries = |revisions: &[ProjectRevision]| {
        revisions[revisions.len().saturating_sub(limit)..]
            .iter()
            .map(|revision| read_entry(connection, *revision))
            .collect::<Result<Vec<_>, _>>()
    };
    Ok(EditorialHistory {
        undo: entries(&stack.undo)?,
        redo: entries(&stack.redo)?,
    })
}

fn read_entry(
    connection: &Connection,
    revision: ProjectRevision,
) -> Result<HistoryEntry, StoreError> {
    let sql = revision.to_sql()?;
    let command: String = connection
        .prepare_cached("SELECT command FROM revisions WHERE revision = ?1")?
        .query_row([sql], |row| row.get(0))?;
    let mut pages = BTreeSet::new();
    let note_pages = |region: RegionId| region_page(connection, region);
    for change in read_changes(connection, sql)? {
        // La nota puede haberse movido después: escribirla toca también las
        // páginas en las que está ahora.
        if change.entity == EntityKind::Note {
            let current = match load_note(connection, &change.entity_id)? {
                Some(note) => Some(note),
                None => load_archived_note(connection, &change.entity_id)?,
            };
            if let Some(note) = current {
                pages.extend(note_pages(note.origin_region_id())?);
                pages.extend(note_pages(note.anchor().value().region_id())?);
            }
        }
        for state in [&change.before, &change.after].into_iter().flatten() {
            match state {
                EntitySnapshot::Page(page) => {
                    pages.insert(page.id());
                }
                EntitySnapshot::Panel(panel) => {
                    pages.insert(panel.page_id());
                }
                EntitySnapshot::Region(region) => {
                    pages.insert(region.page_id());
                }
                EntitySnapshot::Patch(patch) => {
                    pages.insert(patch.page_id);
                }
                EntitySnapshot::Note(note) => {
                    pages.extend(note_pages(note.origin_region_id())?);
                    pages.extend(note_pages(note.anchor().value().region_id())?);
                }
                EntitySnapshot::Chapter(_) | EntitySnapshot::Series(_) => {
                    return Err(corrupt("editorial_action"));
                }
            }
        }
    }
    for change in read_conflict_changes(connection, sql)? {
        pages.insert(change.page_id);
    }
    Ok(HistoryEntry {
        revision,
        command: CommandKind::new(&command).map_err(|_| corrupt("revision"))?,
        scopes: pages.into_iter().map(RevisionScope::Page).collect(),
    })
}

fn decode_conflicts(
    element: ConflictElement,
    text: Option<&str>,
) -> Result<PageConflicts, StoreError> {
    let mut conflicts = PageConflicts::default();
    if let Some(text) = text {
        let record = "conflict_event";
        match element {
            ConflictElement::Region => {
                conflicts.regions = decode_json(record, text, codec::decode_region_conflicts)?;
            }
            ConflictElement::Panel => {
                conflicts.panels = decode_json(record, text, codec::decode_panel_conflicts)?;
            }
        }
    }
    Ok(conflicts)
}

type ConflictRow = (String, String, Option<String>, Option<String>, bool);

/// Cambios de conflictos de una revisión con el tipo de elemento de cada uno.
fn read_conflict_rows(
    connection: &Connection,
    revision: i64,
) -> Result<Vec<(ConflictElement, ConflictChange)>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT page_id, element, before, after, proposals_lost FROM conflict_events
         WHERE revision = ?1 ORDER BY seq",
    )?;
    let rows: Vec<ConflictRow> = statement
        .query_map([revision], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(page, element, before, after, proposals_lost)| {
            let element = ConflictElement::from_name(&element).ok_or(corrupt("conflict_event"))?;
            let change = ConflictChange {
                page_id: page.parse().map_err(|_| corrupt("conflict_event"))?,
                before: decode_conflicts(element, before.as_deref())?,
                after: decode_conflicts(element, after.as_deref())?,
                proposals_lost,
            };
            Ok((element, change))
        })
        .collect()
}

pub(crate) fn read_conflict_changes(
    connection: &Connection,
    revision: i64,
) -> Result<Vec<ConflictChange>, StoreError> {
    Ok(read_conflict_rows(connection, revision)?
        .into_iter()
        .map(|(_, change)| change)
        .collect())
}

/// Estado de una entidad en un extremo de una edición.
#[derive(Debug, Clone)]
pub(crate) struct EditState {
    pub(crate) snapshot: Option<EntitySnapshot>,
    pub(crate) active: bool,
    /// Región o viñeta archivada que absorbe detecciones.
    pub(crate) dismissed: bool,
}

/// Cambio neto de una entidad en una edición, aunque se escribiera varias
/// veces.
#[derive(Debug, Clone)]
pub(crate) struct NetChange {
    pub(crate) from: EditState,
    pub(crate) to: EditState,
}

/// Conflictos de una página antes y después, en el sentido en el que se
/// aplica el cambio.
#[derive(Debug)]
pub(crate) struct Transition<T> {
    pub(crate) from: T,
    pub(crate) to: T,
    /// La edición descartó detecciones pendientes.
    pub(crate) lost: bool,
}

/// Cambios de una edición en el sentido en el que se van a aplicar.
#[derive(Debug, Default)]
pub(crate) struct NetChanges {
    pub(crate) entities: BTreeMap<(EntityKind, String), NetChange>,
    pub(crate) region_conflicts: BTreeMap<PageId, Transition<Vec<RegionConflictRecord>>>,
    pub(crate) panel_conflicts: BTreeMap<PageId, Transition<Vec<PanelConflictRecord>>>,
}

impl NetChanges {
    /// Cambios de la edición `revision`. Con `reverse`, `from` es el estado
    /// que dejó la edición y `to`, el anterior.
    pub(crate) fn read(
        connection: &Connection,
        revision: ProjectRevision,
        reverse: bool,
    ) -> Result<Self, StoreError> {
        let revision = revision.to_sql()?;
        let mut net = Self::default();
        for change in read_changes(connection, revision)? {
            let state = |snapshot: Option<EntitySnapshot>, archived: bool, dismissed| EditState {
                active: snapshot.is_some() && !archived,
                snapshot,
                dismissed,
            };
            let from = state(
                change.before,
                change.before_archived,
                change.before_dismissed,
            );
            let to = state(change.after, change.after_archived, change.after_dismissed);
            net.entities
                .entry((change.entity, change.entity_id))
                .and_modify(|entry| entry.to = to.clone())
                .or_insert(NetChange { from, to });
        }
        for (element, change) in read_conflict_rows(connection, revision)? {
            let ConflictChange {
                page_id,
                before,
                after,
                proposals_lost: lost,
            } = change;
            match element {
                ConflictElement::Region => merge(
                    &mut net.region_conflicts,
                    page_id,
                    Transition {
                        from: before.regions,
                        to: after.regions,
                        lost,
                    },
                ),
                ConflictElement::Panel => merge(
                    &mut net.panel_conflicts,
                    page_id,
                    Transition {
                        from: before.panels,
                        to: after.panels,
                        lost,
                    },
                ),
            }
        }
        if reverse {
            for change in net.entities.values_mut() {
                std::mem::swap(&mut change.from, &mut change.to);
            }
            for change in net.region_conflicts.values_mut() {
                std::mem::swap(&mut change.from, &mut change.to);
            }
            for change in net.panel_conflicts.values_mut() {
                std::mem::swap(&mut change.from, &mut change.to);
            }
        }
        Ok(net)
    }
}

fn merge<T>(changes: &mut BTreeMap<PageId, Transition<T>>, page: PageId, change: Transition<T>) {
    match changes.entry(page) {
        Entry::Occupied(mut entry) => {
            let entry = entry.get_mut();
            entry.to = change.to;
            entry.lost |= change.lost;
        }
        Entry::Vacant(entry) => {
            entry.insert(change);
        }
    }
}
