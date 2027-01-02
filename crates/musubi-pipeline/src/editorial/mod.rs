//! Comandos del editor, historial y aprobación (§4.4, §6.2, §6.7).
//!
//! La CLI y Desktop editan el capítulo con [`Orchestrator::edit`],
//! [`Orchestrator::undo`] y [`Orchestrator::redo`]. Cada llamada es una
//! transacción que:
//!
//! 1. comprueba que el editor vio la revisión vigente de cada página que toca
//!    el comando, y la del capítulo si decide sobre un texto o una traducción
//!    o revisa un elemento, porque dependen de sus idiomas y su guía;
//! 2. aplica el cambio;
//! 3. marca los campos obsoletos y retira las revisiones afectadas;
//! 4. deja por repetir la unidad que produce un campo reactivado, y la
//!    detección cuyas propuestas pendientes se descartaron.
//!
//! Ningún comando ejecuta una etapa ni llama a un proveedor.

mod command;
pub(crate) mod inputs;
pub(crate) mod review;
pub(crate) mod settle;

use std::collections::BTreeSet;

use musubi_domain::reconcile::ConflictResolution;
use musubi_domain::{
    AssetRef, ChapterContent, ElementRef, PageId, ReferenceError, RegionId, StageKind, UnitScope,
};
use musubi_store::{
    AssetKey, ChapterWriter, CommandKind, Committed, EditorialHistory, HistoryEntry, NextEdits,
    Precondition, Project, ProjectRevision, RevisionScope, Revisions, StoreError,
};

pub use command::{
    EditedMask, EditedPatch, EditorialCommand, FieldEdit, NoteEdit, OptionalFieldEdit, PageEdit,
    RegionEdit, ReviewAction,
};
pub use inputs::{
    NoteReply, StaleField, TranslationContext, TranslationReply, decision_inputs, stale_fields,
};
pub use review::{
    EffectiveReview, ReviewBlock, ReviewState, ReviewTarget, SceneFingerprints, SceneOutput,
    SceneReader,
};

use self::command::notes_of;
use self::inputs::{Settings, unit_content};
use self::review::{Reviewer, Scenes, page_scene, scene_units, withdraw};
use self::settle::{NetChanges, reopen_producers, settle};
use crate::PipelineError;
use crate::fingerprint::Planner;
use crate::orchestrator::Orchestrator;
use crate::patches::{patch_action, patch_mask};
use crate::unit::{UnitKey, UnitStates};
use crate::view;

/// Resultado de un comando del editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditOutcome {
    /// Última revisión del proyecto.
    pub revision: ProjectRevision,
    /// El comando cambió algo.
    pub changed: bool,
    /// Elementos creados o restaurados.
    pub activated: Vec<ElementRef>,
    /// Elementos archivados, incluidas las notas que se archivan con su
    /// región.
    pub archived: Vec<ElementRef>,
    /// Elementos cuya revisión o aprobación se retiró.
    pub withdrawn: Vec<ReviewTarget>,
}

/// Lo que se lee de los recursos antes de abrir la transacción.
struct SceneCheck {
    scenes: Scenes,
    /// Recursos perdidos o dañados de las unidades de las que dependen esas
    /// escenas.
    damaged: BTreeSet<AssetRef>,
}

impl Orchestrator {
    /// Confirma un comando del editor. `seen` son las revisiones de la lectura
    /// sobre la que decidió.
    ///
    /// Falla con [`StoreError::ScopeConflict`] si `seen` no incluye un alcance
    /// que toca o lee el comando (`expected` es 0) o si ya no está vigente, y
    /// con [`StoreError::Review`] si la revisión que se aprueba no es la
    /// vigente. Un parche que no se podría aplicar, al crearlo o al confirmarlo, es
    /// [`PipelineError::Patch`]. Un comando que no cambia nada no entra en la pila de deshacer.
    pub fn edit(
        &self,
        project: &mut Project,
        command: &EditorialCommand,
        seen: &Revisions,
    ) -> Result<EditOutcome, PipelineError> {
        let (content, _) = project.load()?;
        let scopes = command_scopes(project, &content, command)?;
        let expected = expect_seen(project, seen, &scopes)?;
        let kind = CommandKind::new(&command.name())?;
        match command {
            EditorialCommand::CreatePatch { page, mask, patch } => {
                self.check_patch(project, *page, &patch_mask(mask), &patch_action(patch))?;
            }
            EditorialCommand::ConfirmPatch(id) => {
                if let Some(patch) = content.patches.iter().find(|patch| patch.id == *id) {
                    self.check_patch(project, patch.page_id, &patch.mask, &patch.action)?;
                }
            }
            _ => {}
        }
        let review = review_of(command);
        let check = match review {
            Some((target, ..)) => {
                self.check_scenes(project, &content, |planner| scene_keys(planner, &[target]))?
            }
            None if command.is_restore() => {
                self.check_scenes(project, &content, |_| page_scenes(&content, &scopes))?
            }
            None => self.no_scenes(),
        };
        let mut blocked = None;
        let apply = |writer: &mut ChapterWriter<'_>| {
            match review {
                Some((target, action, revision)) => {
                    let current =
                        self.with_reviewer(writer, &check, |reviewer| reviewer.revision(target))?;
                    match current {
                        Ok(current) => set_review(writer, target, action, revision, current)?,
                        Err(block) => {
                            blocked = Some(block);
                            return Err(StoreError::Abandoned);
                        }
                    }
                }
                None => command::apply(writer, command, &content, current_settings(writer)?)?,
            }
            self.derive(writer, &check, review.map(|(target, ..)| target), None)
        };
        let committed = if command.is_restore() {
            project.commit(expected, &kind, apply)
        } else {
            project.edit(expected, &kind, apply)
        };
        let element = command.element();
        match committed {
            Ok(committed) => Ok(outcome(committed)),
            Err(error) => Err(match blocked {
                Some(block) => PipelineError::Review { element, block },
                None => about(element, error),
            }),
        }
    }

    /// Deshace la edición `target`, que debe ser la siguiente de
    /// [`Self::next_edits`]; si no, devuelve [`StoreError::HistoryConflict`].
    /// Restaura solo los campos que cambió y el estado de las unidades que
    /// dejó por repetir. Una aprobación que se recupera vale únicamente si la
    /// revisión vigente es idéntica a la aprobada; mientras la escena esté
    /// obsoleta, espera.
    pub fn undo(
        &self,
        project: &mut Project,
        target: ProjectRevision,
        seen: &Revisions,
    ) -> Result<EditOutcome, PipelineError> {
        let (next, _) = project.next_edits()?;
        let (expected, check) = self.prepare_travel(project, next.undo, target, seen)?;
        let kind = CommandKind::new("edit.undo")?;
        let committed = project.undo(expected, &kind, target, |writer| {
            self.derive(writer, &check, None, Some(target))
        })?;
        Ok(outcome(committed))
    }

    /// Rehace la edición `target`, que debe ser la última deshecha, con las
    /// reglas de [`Self::undo`].
    pub fn redo(
        &self,
        project: &mut Project,
        target: ProjectRevision,
        seen: &Revisions,
    ) -> Result<EditOutcome, PipelineError> {
        let (next, _) = project.next_edits()?;
        let (expected, check) = self.prepare_travel(project, next.redo, target, seen)?;
        let kind = CommandKind::new("edit.redo")?;
        let committed = project.redo(expected, &kind, target, |writer| {
            self.derive(writer, &check, None, Some(target))
        })?;
        Ok(outcome(committed))
    }

    /// Siguiente comando que se puede deshacer y siguiente que se puede
    /// rehacer, y las revisiones con las que pedirlo.
    pub fn next_edits(&self, project: &Project) -> Result<(NextEdits, Revisions), PipelineError> {
        Ok(project.next_edits()?)
    }

    /// Los `limit` comandos más recientes que se pueden deshacer y rehacer,
    /// para mostrarlos.
    pub fn history(
        &self,
        project: &Project,
        limit: usize,
    ) -> Result<(EditorialHistory, Revisions), PipelineError> {
        Ok(project.editorial_history(limit)?)
    }

    /// Revisión vigente y estado de cada elemento, con las revisiones de la
    /// misma lectura. Tiene en cuenta los cambios que todavía no ha visto
    /// ninguna ejecución, como una versión nueva de la serie.
    pub fn review_states(
        &self,
        project: &Project,
        targets: &[ReviewTarget],
    ) -> Result<(Vec<ReviewState>, Revisions), PipelineError> {
        let (snapshot, stored) = view::read(project)?;
        let check = self.check_scenes(project, &snapshot.content, |planner| {
            scene_keys(planner, targets)
        })?;
        let states = UnitStates::new(stored, |output| !check.damaged.contains(output));
        let planner = Planner::new(&snapshot.content, &snapshot.series, self.config(), &states);
        let reviewer = Reviewer::new(&planner, &check.scenes);
        let states = targets
            .iter()
            .map(|target| reviewer.state(*target))
            .collect();
        Ok((states, snapshot.revisions.clone()))
    }

    // -- Escenas -----------------------------------------------------------

    fn no_scenes(&self) -> SceneCheck {
        SceneCheck {
            scenes: Scenes::new(self.registry().scene_reader()),
            damaged: BTreeSet::new(),
        }
    }

    /// Escenas guardadas de las que depende la revisión de `targets`. Las
    /// salidas de las demás unidades ya deben estar comprobadas en los estados
    /// de `planner`.
    pub(crate) fn read_scenes(
        &self,
        project: &Project,
        planner: &Planner<'_>,
        targets: &[ReviewTarget],
    ) -> Scenes {
        let reader = self.registry().scene_reader();
        let mut scenes = Scenes::new(reader);
        if let Some(reader) = reader {
            for key in scene_keys(planner, targets) {
                if let Some(unit) = planner.stored(&key) {
                    scenes.read_stored(reader, project, &key, unit);
                }
            }
        }
        scenes
    }

    /// Lee las escenas que elige `scenes` y comprueba los recursos de las
    /// unidades de las que dependen. Los del resto del capítulo no cambian su
    /// huella.
    ///
    /// La lectura no tiene que ser coherente con la transacción: dentro se
    /// comprueba que cada escena siga siendo la salida vigente de su unidad.
    fn check_scenes(
        &self,
        project: &Project,
        content: &ChapterContent,
        scenes: impl FnOnce(&Planner<'_>) -> BTreeSet<UnitKey>,
    ) -> Result<SceneCheck, PipelineError> {
        let mut check = self.no_scenes();
        let Some(reader) = self.registry().scene_reader() else {
            return Ok(check);
        };
        let series = project.applied_series()?;
        let states = UnitStates::new(project.unit_states()?, |_| true);
        let planner = Planner::new(content, &series, self.config(), &states);
        let keys = scenes(&planner);
        let mut pending: Vec<UnitKey> = Vec::new();
        for key in &keys {
            // Leer una escena ya comprueba sus recursos.
            if let Some(unit) = states.get(key) {
                check.scenes.read_stored(reader, project, key, unit);
            }
            pending.extend(planner.dependencies(key));
        }
        let mut visited: BTreeSet<UnitKey> = BTreeSet::new();
        let mut verified: BTreeSet<AssetKey> = BTreeSet::new();
        while let Some(key) = pending.pop() {
            if !visited.insert(key.clone()) {
                continue;
            }
            for output in states.get(&key).into_iter().flat_map(|unit| &unit.outputs) {
                let asset = AssetKey::from(*output);
                if verified.insert(asset) && project.assets().verify(asset, None).is_err() {
                    check.damaged.insert(*output);
                }
            }
            pending.extend(planner.dependencies(&key));
        }
        Ok(check)
    }

    /// Calcula con el estado de la transacción. Lee el capítulo entero: la
    /// vigencia de una escena depende de él. Un comando lo hace como mucho una
    /// vez, y solo si aprueba o recupera una aprobación.
    fn with_reviewer<T>(
        &self,
        writer: &ChapterWriter<'_>,
        check: &SceneCheck,
        compute: impl FnOnce(&Reviewer<'_>) -> T,
    ) -> Result<T, StoreError> {
        let content = writer.content()?;
        let series = writer.applied_series()?;
        let states = UnitStates::new(writer.units()?, |output| !check.damaged.contains(output));
        let planner = Planner::new(&content, &series, self.config(), &states);
        Ok(compute(&Reviewer::new(&planner, &check.scenes)))
    }

    // -- Efectos derivados -------------------------------------------------

    fn prepare_travel(
        &self,
        project: &Project,
        next: Option<HistoryEntry>,
        target: ProjectRevision,
        seen: &Revisions,
    ) -> Result<(Precondition, SceneCheck), PipelineError> {
        let next_revision = next.as_ref().map(|entry| entry.revision.get());
        let Some(entry) = next.filter(|entry| entry.revision == target) else {
            return Err(StoreError::HistoryConflict {
                target: target.get(),
                next: next_revision,
            }
            .into());
        };
        let expected = expect_seen(project, seen, &entry.scopes)?;
        let (content, _) = project.load()?;
        let check =
            self.check_scenes(project, &content, |_| page_scenes(&content, &entry.scopes))?;
        Ok((expected, check))
    }

    /// Efectos de lo que acaba de escribir un comando. `reviewed` es el
    /// elemento cuya revisión se acaba de comprobar.
    fn derive(
        &self,
        writer: &mut ChapterWriter<'_>,
        check: &SceneCheck,
        reviewed: Option<ReviewTarget>,
        since: Option<ProjectRevision>,
    ) -> Result<EditOutcome, StoreError> {
        let changes = writer.changes()?;
        let net = NetChanges::new(&changes);
        let settings = current_settings(writer)?;
        let mut withdrawn = settle(writer, &net, settings)?;
        reopen_producers(writer, &net, since)?;
        // Una revisión que vuelve solo vale si es la vigente. Si la escena
        // está obsoleta, espera a la siguiente.
        let mut restored = net.restored_reviews();
        restored.retain(|target| Some(*target) != reviewed);
        if !restored.is_empty() {
            let outdated =
                self.with_reviewer(writer, check, |reviewer| reviewer.outdated(restored))?;
            for target in outdated {
                withdraw(writer, target)?;
                withdrawn.push(target);
            }
        }
        let (activated, archived) = net.activity();
        Ok(EditOutcome {
            revision: writer.revision(),
            changed: true,
            activated,
            archived,
            withdrawn,
        })
    }
}

/// Ajustes y contexto del capítulo en el estado de la transacción.
fn current_settings(writer: &ChapterWriter<'_>) -> Result<Settings, StoreError> {
    let chapter = writer.chapter();
    let bible = writer.unit(StageKind::Bible, &UnitScope::Chapter(chapter.id))?;
    Ok(Settings::new(
        chapter,
        &writer.applied_series()?,
        bible.as_ref().map(unit_content),
    ))
}

/// Escenas de las que depende la revisión de `targets`.
fn scene_keys(planner: &Planner<'_>, targets: &[ReviewTarget]) -> BTreeSet<UnitKey> {
    scene_units(planner, targets)
        .into_iter()
        .flat_map(|(_, keys)| keys)
        .collect()
}

/// Escenas de las páginas de `scopes` y la sección de notas del capítulo.
fn page_scenes(content: &ChapterContent, scopes: &BTreeSet<RevisionScope>) -> BTreeSet<UnitKey> {
    scopes
        .iter()
        .filter_map(|scope| match scope {
            RevisionScope::Page(page) => Some(page_scene(*page)),
            RevisionScope::Chapter => None,
        })
        .chain([review::chapter_scene(content)])
        .collect()
}

fn outcome(committed: Committed<ProjectRevision, EditOutcome>) -> EditOutcome {
    EditOutcome {
        revision: committed.version,
        changed: committed.changed,
        ..committed.value
    }
}

/// Añade el elemento a los errores del almacén que no lo identifican, para
/// que la interfaz pueda señalarlo.
pub(crate) fn about(element: ElementRef, error: StoreError) -> PipelineError {
    match error {
        StoreError::Archived { .. }
        | StoreError::NotArchived { .. }
        | StoreError::NotFound { .. }
        | StoreError::Edit(_) => PipelineError::Element { element, error },
        other => PipelineError::Store(other),
    }
}

fn review_of(
    command: &EditorialCommand,
) -> Option<(ReviewTarget, ReviewAction, musubi_domain::Fingerprint)> {
    match command {
        EditorialCommand::ReviewRegion {
            region,
            action,
            revision,
        } => Some((ReviewTarget::Region(*region), *action, *revision)),
        EditorialCommand::ReviewNote {
            note,
            action,
            revision,
        } => Some((ReviewTarget::Note(*note), *action, *revision)),
        EditorialCommand::ConfirmNoLettering { page, revision } => {
            Some((ReviewTarget::Page(*page), ReviewAction::Approve, *revision))
        }
        _ => None,
    }
}

fn set_review(
    writer: &mut ChapterWriter<'_>,
    target: ReviewTarget,
    action: ReviewAction,
    seen: musubi_domain::Fingerprint,
    current: musubi_domain::Fingerprint,
) -> Result<(), StoreError> {
    match target {
        ReviewTarget::Region(id) => writer.update_region(id, |region| {
            Ok(match action {
                ReviewAction::Approve => region.approve(seen, current),
                ReviewAction::MarkReviewed => region.mark_reviewed(seen, current),
            }?)
        }),
        ReviewTarget::Note(id) => writer.update_note(id, |note| {
            Ok(match action {
                ReviewAction::Approve => note.approve(seen, current),
                ReviewAction::MarkReviewed => note.mark_reviewed(seen, current),
            }?)
        }),
        ReviewTarget::Page(id) => {
            writer.update_page(id, |page| Ok(page.confirm_no_lettering(seen, current)?))
        }
    }
}

// ---------------------------------------------------------------------------
// Alcances

/// Precondición con las revisiones que vio el editor de esos alcances.
fn expect_seen(
    project: &Project,
    seen: &Revisions,
    scopes: &BTreeSet<RevisionScope>,
) -> Result<Precondition, PipelineError> {
    let mut expected = Vec::with_capacity(scopes.len());
    for scope in scopes {
        let Some(revision) = seen.get(*scope) else {
            let current = project.revisions()?.get(*scope);
            return Err(StoreError::ScopeConflict {
                scope: *scope,
                expected: 0,
                current: current.map_or(0, ProjectRevision::get),
            }
            .into());
        };
        expected.push((*scope, revision));
    }
    Ok(Precondition::expected(expected))
}

/// Alcances cuya revisión debe estar vigente para aplicar un comando: las
/// páginas que toca y, si la huella que registra lee los idiomas o el contexto
/// del capítulo, también el capítulo.
fn command_scopes(
    project: &Project,
    content: &ChapterContent,
    command: &EditorialCommand,
) -> Result<BTreeSet<RevisionScope>, PipelineError> {
    let element = command.element();
    let mut pages: BTreeSet<PageId> = BTreeSet::new();
    match command {
        EditorialCommand::RestoreRegion(_)
        | EditorialCommand::RestorePanel(_)
        | EditorialCommand::RestorePatch(_) => {
            pages.insert(archived_page(project, content, element)?);
        }
        EditorialCommand::RestoreNote(id) => {
            let archived = project.archived_notes()?;
            let Some(note) = archived.iter().find(|note| note.value.id() == *id) else {
                let error = if content.notes.iter().any(|note| note.id() == *id) {
                    StoreError::NotArchived { entity: "la nota" }
                } else {
                    StoreError::NotFound { entity: "la nota" }
                };
                return Err(about(element, error));
            };
            for region in [
                note.value.origin_region_id(),
                note.value.anchor().value().region_id(),
            ] {
                // Su región se restaura antes.
                let page = region_page(content, region).ok_or(StoreError::InvalidReference(
                    ReferenceError::NoteRegionOutsideChapter { note: *id, region },
                ))?;
                pages.insert(page);
            }
        }
        _ => pages.extend(element_pages(project, content, element)?),
    }
    let mut with_notes = |region: RegionId| {
        for note in notes_of(content, region) {
            pages.extend(note_pages(content, note));
        }
    };
    match command {
        EditorialCommand::ArchiveRegion(region) => with_notes(*region),
        EditorialCommand::ResolveRegionConflict {
            region,
            resolution: ConflictResolution::AcceptDetections,
        } => {
            if let Some(page) = region_page(content, *region) {
                let (conflicts, _) = project.conflicts(page)?;
                conflicts
                    .regions
                    .iter()
                    .filter(|conflict| conflict.existing.contains(region))
                    .flat_map(|conflict| &conflict.existing)
                    .for_each(|region| with_notes(*region));
            }
        }
        EditorialCommand::EditNote {
            edit: NoteEdit::Anchor(FieldEdit::Set(anchor)),
            note,
        } => {
            let region = anchor.region_id();
            let page = region_page(content, region).ok_or(StoreError::InvalidReference(
                ReferenceError::NoteRegionOutsideChapter {
                    note: *note,
                    region,
                },
            ))?;
            pages.insert(page);
        }
        _ => {}
    }
    let reads_chapter = match command {
        EditorialCommand::EditRegion { edit, .. } => {
            matches!(edit, RegionEdit::SourceText(_) | RegionEdit::Translation(_))
        }
        EditorialCommand::ReviewRegion { .. } | EditorialCommand::ReviewNote { .. } => true,
        _ => false,
    };
    Ok(pages
        .into_iter()
        .map(RevisionScope::Page)
        .chain(reads_chapter.then_some(RevisionScope::Chapter))
        .collect())
}

fn region_page(content: &ChapterContent, id: RegionId) -> Option<PageId> {
    content
        .pages
        .iter()
        .find(|page| page.regions.iter().any(|region| region.id() == id))
        .map(|page| page.page.id())
}

fn note_pages(
    content: &ChapterContent,
    note: &musubi_domain::CulturalNote,
) -> impl Iterator<Item = PageId> {
    [note.origin_region_id(), note.anchor().value().region_id()]
        .into_iter()
        .filter_map(|region| region_page(content, region))
}

/// Páginas de un elemento activo.
fn element_pages(
    project: &Project,
    content: &ChapterContent,
    element: ElementRef,
) -> Result<Vec<PageId>, PipelineError> {
    let pages: Vec<PageId> = match element {
        ElementRef::Page(id) => content
            .pages
            .iter()
            .filter(|page| page.page.id() == id)
            .map(|page| page.page.id())
            .collect(),
        ElementRef::Panel(id) => content
            .pages
            .iter()
            .filter(|page| page.panels.iter().any(|panel| panel.id() == id))
            .map(|page| page.page.id())
            .collect(),
        ElementRef::Region(id) => region_page(content, id).into_iter().collect(),
        ElementRef::Note(id) => content
            .notes
            .iter()
            .filter(|note| note.id() == id)
            .flat_map(|note| note_pages(content, note))
            .collect(),
        ElementRef::Patch(id) => content
            .patches
            .iter()
            .filter(|patch| patch.id == id)
            .map(|patch| patch.page_id)
            .collect(),
    };
    if !pages.is_empty() {
        return Ok(pages);
    }
    let entity = entity_name(element);
    let archived = match element {
        ElementRef::Note(id) => project
            .archived_notes()?
            .iter()
            .any(|note| note.value.id() == id),
        ElementRef::Panel(_) | ElementRef::Region(_) | ElementRef::Patch(_) => {
            find_archived(project, content, element)?.is_some()
        }
        ElementRef::Page(_) => false,
    };
    Err(about(
        element,
        if archived {
            StoreError::Archived { entity }
        } else {
            StoreError::NotFound { entity }
        },
    ))
}

/// Página de una región, viñeta o parche archivados.
fn archived_page(
    project: &Project,
    content: &ChapterContent,
    element: ElementRef,
) -> Result<PageId, PipelineError> {
    if let Some(page) = find_archived(project, content, element)? {
        return Ok(page);
    }
    let entity = entity_name(element);
    // Si está activa, el error es otro.
    element_pages(project, content, element)?;
    Err(about(element, StoreError::NotArchived { entity }))
}

fn find_archived(
    project: &Project,
    content: &ChapterContent,
    element: ElementRef,
) -> Result<Option<PageId>, PipelineError> {
    if let ElementRef::Patch(id) = element {
        let archived = project.archived_patches()?;
        let found = archived.iter().find(|patch| patch.value.id == id);
        return Ok(found.map(|patch| patch.value.page_id));
    }
    for page in &content.pages {
        let page = page.page.id();
        let found = match element {
            ElementRef::Region(id) => project
                .archived_regions(page)?
                .0
                .iter()
                .any(|region| region.value.id() == id),
            ElementRef::Panel(id) => project
                .archived_panels(page)?
                .0
                .iter()
                .any(|panel| panel.value.id() == id),
            _ => false,
        };
        if found {
            return Ok(Some(page));
        }
    }
    Ok(None)
}

const fn entity_name(element: ElementRef) -> &'static str {
    match element {
        ElementRef::Page(_) => "la página",
        ElementRef::Panel(_) => "la viñeta",
        ElementRef::Region(_) => "la región",
        ElementRef::Note(_) => "la nota",
        ElementRef::Patch(_) => "el parche",
    }
}
