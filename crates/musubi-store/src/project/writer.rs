//! Escrituras de una confirmación del capítulo.

mod archive;
mod import;
mod restore;

use std::collections::BTreeSet;
use std::fmt;

use musubi_domain::{
    AssetRef, Chapter, ChapterContent, CleanPatch, CulturalNote, IdGenerator, Issue, NoteId, Page,
    PageContent, PageId, PageNote, Panel, PanelChanges, PanelConflictRecord, PanelDetection,
    PanelId, PanelPlan, PatchId, ReconcileError, ReconciliationConflict, RegionChanges,
    RegionConflictRecord, RegionDetection, RegionId, RegionPlan, StageKind, TextRegion, UnitResult,
    UnitScope, UnitState, order, reconcile_panels, reconcile_regions,
};
use rusqlite::{Connection, params};

use super::history::EditorialAction;
use super::read::{
    ArchivableTable, ConflictElement, NoteColumns, PatchColumns, Presence, RegionColumns,
    active_note_ids_on_page, active_notes_on_page, archived_state, corrupt, event_text,
    load_archived_note, load_archived_panel, load_archived_patch, load_archived_region,
    load_chapter_content, load_note, load_page, load_page_content, load_panel, load_patch,
    load_region, page_assets, page_notes, patch_assets, position_of, presence, read_applied_series,
    read_changes, read_conflicts, read_dismissed_panels, read_dismissed_regions, region_assets,
    region_page, registered_len,
};
use super::units::{insert_unit_change, read_units, write_unit};
use super::{
    EntityChange, EntityKind, PageConflicts, RequiredScopes, StoredUnit, UnitChange,
    decode_page_conflicts,
};
use crate::assets::{AssetKey, AssetStore, PublishedAsset};
use crate::codec;
use crate::error::{ConstraintKind, StoreError};
use crate::revision::{ProjectRevision, RevisionScope};
use crate::series::{SeriesSnapshot, position_sql};

/// Escrituras de una confirmación. Cada método registra el cambio en el
/// historial; las lecturas ven las escrituras previas de la misma
/// transacción.
///
/// Sin la revisión de partida de un alcance solo se admiten en él
/// creaciones, los `update_*` (que aplican el cambio sobre la entidad leída
/// en esta transacción), los `reconcile_*` (que calculan el plan sobre la
/// página leída en esta transacción), la confirmación de recursos y los
/// estados de unidad. Los `put_*` sobre entidades existentes, los `remove_*`, los
/// `archive_*`, los `restore_*` y `apply_*_plan` exigen la revisión de
/// partida de los alcances afectados ([`RevisionScope`]); `put_chapter` y
/// `adopt_series`, la del capítulo.
///
/// **Invariante de los `update_*` (§4.4, §5).** Con
/// [`crate::Precondition::CheckedByCaller`] o
/// [`crate::Precondition::Pipeline`] (modo pipeline, `pipeline = true`) el
/// cierre recibe la copia de la entidad leída dentro de la transacción, pero
/// solo puede proponer o retirar propuestas y cambiar campos automáticos o
/// derivados. Antes de escribir se compara el estado anterior y el posterior
/// con las reglas del dominio: si el cierre cambió una decisión humana
/// protegida o despejada, una revisión o aprobación, una secuencia manual, la
/// banda de notas humana, la identidad o la página/capítulo, devuelve
/// [`StoreError::UnguardedWrite`] y la transacción se revierte sin historial
/// ni revisión. Un valor humano liberado no es una decisión protegida y
/// admite propuestas. Con [`crate::Precondition::Expected`] (comandos
/// editoriales) el cierre sí puede aplicar acciones del editor.
///
/// **Alcances declarados.** Con [`crate::Precondition::Expected`] y
/// [`crate::Precondition::Pipeline`] el cierre solo puede escribir en los
/// alcances cuya revisión de partida se declaró; `touch` rechaza con
/// [`StoreError::UnguardedWrite`] cualquier otro, salvo una página nueva
/// creada en la misma confirmación. La comprobación precede a la escritura:
/// nada de un alcance no declarado llega a la transacción, aunque el cierre
/// ignore el error y la confirmación siga adelante. Con
/// [`crate::Precondition::CheckedByCaller`] no hay conjunto declarado: el
/// llamante asume la responsabilidad de los alcances que toca.
///
/// **Reconciliación en modo pipeline (§4.4).** [`Self::reconcile_regions`] y
/// [`Self::reconcile_panels`] pueden sustituir, archivar y tocar lo que exija
/// su plan, incluidas las páginas no declaradas de las notas automáticas que
/// se archivan con sus regiones. Es seguro porque el plan se calcula y se
/// aplica sobre el mismo estado, dentro de la transacción: no hay ninguna
/// edición posterior que pisar. El permiso termina con la llamada.
///
/// **Invariante de las creaciones (§4.4, §5).** En modo pipeline una entidad
/// nueva solo puede contener estado de propuesta automática
/// ([`TextRegion::is_pure_proposal`], [`Panel::is_pure_proposal`],
/// [`Page::is_pure_proposal`], [`CulturalNote::is_pure_proposal`]): sin
/// valores humanos ni liberados, sin descartes, sin revisión distinta de
/// `Pending`, sin secuencias manuales ni confirmación «sin rotulación», y sin
/// `Ignore` ni `Excluded`. Un [`CleanPatch`] es siempre una edición humana,
/// así que el pipeline no crea parches. Con
/// [`crate::Precondition::Expected`] la creación editorial sigue permitida.
///
/// **Efectos derivados (§4.4).** [`Self::derive_region`],
/// [`Self::derive_note`] y [`Self::derive_page`] retiran revisiones y marcan
/// campos obsoletos como consecuencia de otro cambio. Se admiten en
/// cualquier modo y no exigen declarar el alcance, porque un cambio puede
/// afectar a una nota de otra página. Rechazan cualquier otro cambio.
///
/// Cada escritura registra los alcances que cambia. Al confirmar, su
/// revisión pasa a ser la de la confirmación (§6.2).
pub struct ChapterWriter<'a> {
    connection: &'a Connection,
    assets: &'a AssetStore,
    revision: ProjectRevision,
    chapter: Chapter,
    /// Alcances cuya revisión de partida comprobó la confirmación. `Some` con
    /// [`crate::Precondition::Expected`] y
    /// [`crate::Precondition::Pipeline`]; `None` con
    /// [`crate::Precondition::CheckedByCaller`], donde no hay alcances
    /// declarados que restringir.
    guarded: Option<BTreeSet<RevisionScope>>,
    /// Modo pipeline: `true` con [`crate::Precondition::CheckedByCaller`] y
    /// [`crate::Precondition::Pipeline`], `false` con
    /// [`crate::Precondition::Expected`]. Activa las reglas de propuestas
    /// puras y el rechazo de sustituciones, borrados, archivados y planes.
    pipeline: bool,
    /// Páginas creadas en esta confirmación: no tenían revisión que
    /// declarar.
    created_pages: BTreeSet<PageId>,
    /// Alcances del plan de reconciliación que se está aplicando en modo
    /// pipeline. Solo es `Some` mientras dura [`Self::with_plan_scopes`].
    plan_scopes: Option<BTreeSet<RevisionScope>>,
    next_seq: i64,
    pub(super) writes: usize,
    /// Alcances cambiados por esta confirmación.
    pub(super) touched: BTreeSet<RevisionScope>,
    touched_notes: BTreeSet<NoteId>,
    touched_patches: BTreeSet<PatchId>,
    mode: Mode,
    /// Escrituras editoriales, sin efectos derivados, unidades ni recursos.
    pub(super) edits: usize,
    /// Se está escribiendo un efecto derivado ya comprobado.
    deriving: bool,
    /// Edición, deshacer o rehacer: los cambios de unidades se guardan en el
    /// historial.
    editorial: bool,
    lost: LostDetections,
    next_conflict_seq: i64,
    next_unit_seq: i64,
}

/// Páginas con detecciones pendientes de un conflicto que se descartaron sin
/// que nadie lo resolviera: se archivaron todos sus elementos o, si es de
/// regiones, alguno de ellos. Solo las recupera una detección nueva: hay que
/// dejar por repetir `detect` en `regions` y `panels_order` en `panels`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LostDetections {
    pub regions: BTreeSet<PageId>,
    pub panels: BTreeSet<PageId>,
}

/// Qué escrituras admite el historial editorial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Sin restricciones del historial.
    Open,
    /// [`crate::Project::edit`]: solo operaciones que se pueden deshacer.
    Undoable,
    /// Tras restaurar una edición: solo efectos derivados, unidades y
    /// recursos.
    DerivedOnly,
}

/// Resultado de resolver un conflicto de reconciliación.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedConflict<Id> {
    /// Elementos creados a partir de las detecciones aceptadas.
    pub created: Vec<Id>,
    /// Elementos del conflicto que se archivaron.
    pub archived: Vec<Id>,
    /// Notas archivadas con sus regiones.
    pub archived_notes: Vec<NoteId>,
}

impl fmt::Debug for ChapterWriter<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChapterWriter")
            .field("revision", &self.revision)
            .field("guarded", &self.guarded.as_ref().map(BTreeSet::len))
            .field("pipeline", &self.pipeline)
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
    before_presence: Presence,
    after_presence: Presence,
    assets: BTreeSet<AssetKey>,
}

impl<'a> Change<'a> {
    fn new(entity: EntityKind, id: &'a str, before: Option<String>, after: Option<String>) -> Self {
        Self {
            entity,
            id,
            before,
            after,
            before_position: None,
            after_position: None,
            before_presence: Presence::Active,
            after_presence: Presence::Active,
            assets: BTreeSet::new(),
        }
    }

    fn positions(mut self, before: Option<i64>, after: Option<i64>) -> Self {
        self.before_position = before;
        self.after_position = after;
        self
    }

    fn assets(mut self, assets: BTreeSet<AssetKey>) -> Self {
        self.assets = assets;
        self
    }
}

impl<'a> ChapterWriter<'a> {
    pub(super) fn new(
        connection: &'a Connection,
        assets: &'a AssetStore,
        revision: ProjectRevision,
        chapter: Chapter,
        guarded: Option<BTreeSet<RevisionScope>>,
        pipeline: bool,
    ) -> Self {
        Self {
            connection,
            assets,
            revision,
            chapter,
            guarded,
            pipeline,
            created_pages: BTreeSet::new(),
            plan_scopes: None,
            next_seq: 0,
            writes: 0,
            touched: BTreeSet::new(),
            touched_notes: BTreeSet::new(),
            touched_patches: BTreeSet::new(),
            mode: Mode::Open,
            edits: 0,
            deriving: false,
            editorial: false,
            lost: LostDetections::default(),
            next_conflict_seq: 0,
            next_unit_seq: 0,
        }
    }

    /// Revisión que se creará si la confirmación tiene cambios.
    pub const fn revision(&self) -> ProjectRevision {
        self.revision
    }

    pub const fn chapter(&self) -> &Chapter {
        &self.chapter
    }

    /// Exige que la confirmación no esté en modo pipeline y haya comprobado
    /// la revisión de todos los alcances indicados. Mientras se aplica un
    /// plan calculado en esta transacción, exige que sean alcances del plan.
    fn require_guard(
        &self,
        scopes: impl IntoIterator<Item = RevisionScope>,
    ) -> Result<(), StoreError> {
        let scopes: Vec<RevisionScope> = scopes.into_iter().collect();
        self.check_mode(&scopes)?;
        let allowed = match (&self.plan_scopes, &self.guarded) {
            (Some(plan), _) => plan,
            (None, Some(guarded)) if !self.pipeline => guarded,
            _ => return Err(StoreError::UnguardedWrite),
        };
        if scopes.iter().all(|scope| allowed.contains(scope)) {
            Ok(())
        } else {
            Err(StoreError::UnguardedWrite)
        }
    }

    /// Prepara un comando de la pila. Una edición queda limitada a operaciones
    /// que se pueden deshacer.
    pub(super) fn begin_action(&mut self, action: EditorialAction) {
        self.editorial = true;
        if action == EditorialAction::Edit {
            self.mode = Mode::Undoable;
        }
    }

    fn check_mode(&self, scopes: &[RevisionScope]) -> Result<(), StoreError> {
        match self.mode {
            Mode::Undoable if scopes.contains(&RevisionScope::Chapter) => {
                Err(StoreError::NotUndoable)
            }
            Mode::Open | Mode::Undoable => Ok(()),
            Mode::DerivedOnly => Err(StoreError::UnguardedWrite),
        }
    }

    /// Rechaza en una edición una operación que no se puede deshacer.
    fn reject_in_edit(&self) -> Result<(), StoreError> {
        match self.mode {
            Mode::Undoable => Err(StoreError::NotUndoable),
            Mode::DerivedOnly => Err(StoreError::UnguardedWrite),
            Mode::Open => Ok(()),
        }
    }

    /// Registra que la confirmación va a cambiar `scope`. Se llama **antes** de
    /// la primera escritura en ese alcance, para que un rechazo no deje nada
    /// escrito si el cierre ignora el error. Con alcances declarados
    /// ([`crate::Precondition::Expected`] y
    /// [`crate::Precondition::Pipeline`]) el alcance debe estar entre ellos,
    /// salvo una página creada en esta confirmación o exigida por el plan de
    /// reconciliación que se está aplicando; si no,
    /// [`StoreError::UnguardedWrite`]. Con
    /// [`crate::Precondition::CheckedByCaller`] no hay alcances declarados y
    /// rigen solo las reglas de cada escritura. En todos los casos el alcance
    /// queda registrado para actualizar su revisión al confirmar.
    fn touch(&mut self, scope: RevisionScope) -> Result<(), StoreError> {
        self.touch_all([scope])
    }

    /// El alcance se puede escribir según la condición de la confirmación: se
    /// declaró, es una página creada en ella o no hay alcances declarados.
    fn is_declared(&self, scope: RevisionScope) -> bool {
        self.guarded.as_ref().is_none_or(|guarded| {
            guarded.contains(&scope)
                || matches!(scope, RevisionScope::Page(page) if self.created_pages.contains(&page))
        })
    }

    fn touch_all(
        &mut self,
        scopes: impl IntoIterator<Item = RevisionScope>,
    ) -> Result<(), StoreError> {
        let scopes: Vec<RevisionScope> = scopes.into_iter().collect();
        if self.deriving {
            self.touched.extend(scopes);
            return Ok(());
        }
        self.check_mode(&scopes)?;
        let allowed = |scope: &RevisionScope| {
            let planned = self
                .plan_scopes
                .as_ref()
                .is_some_and(|plan| plan.contains(scope));
            planned || self.is_declared(*scope)
        };
        if !scopes.iter().all(allowed) {
            return Err(StoreError::UnguardedWrite);
        }
        self.touched.extend(scopes);
        self.edits += 1;
        Ok(())
    }

    /// En modo pipeline (`pipeline = true`:
    /// [`crate::Precondition::CheckedByCaller`] o
    /// [`crate::Precondition::Pipeline`]), rechaza un cierre de `update_*`
    /// que haya cambiado una decisión humana, una aprobación o un campo de
    /// solo editor. `preserved` es el resultado de comparar el estado anterior
    /// y el posterior con las reglas del dominio (§4.4).
    fn guard_protected_edit(&self, preserved: bool) -> Result<(), StoreError> {
        if self.pipeline && !preserved {
            Err(StoreError::UnguardedWrite)
        } else {
            Ok(())
        }
    }

    /// En modo pipeline (`pipeline = true`), rechaza una creación que no sea
    /// una propuesta pura: cualquier decisión humana, descarte, revisión o
    /// campo de solo editor debe llegar con [`crate::Precondition::Expected`]
    /// (§4.4, §5). `pure` es el resultado de
    /// [`TextRegion::is_pure_proposal`], [`Panel::is_pure_proposal`],
    /// [`Page::is_pure_proposal`], [`CulturalNote::is_pure_proposal`] o
    /// [`CleanPatch::is_pure_proposal`].
    fn guard_new_entity(&self, pure: bool) -> Result<(), StoreError> {
        if self.pipeline && !pure {
            Err(StoreError::UnguardedWrite)
        } else {
            Ok(())
        }
    }

    /// Alcances de una nota: las páginas de su región de origen y de su
    /// región de anclaje, activas o archivadas.
    fn note_scopes(&self, note: &CulturalNote) -> Result<BTreeSet<RevisionScope>, StoreError> {
        let mut scopes = BTreeSet::new();
        for region in [note.origin_region_id(), note.anchor().value().region_id()] {
            if let Some(page) = region_page(self.connection, region)? {
                scopes.insert(RevisionScope::Page(page));
            }
        }
        Ok(scopes)
    }

    /// Falla con [`StoreError::Archived`] si la entidad existe archivada.
    fn reject_archived(
        &self,
        table: ArchivableTable,
        id: &str,
        entity: &'static str,
    ) -> Result<(), StoreError> {
        match archived_state(self.connection, table, id)? {
            Some(Some(_)) => Err(StoreError::Archived { entity }),
            _ => Ok(()),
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

    /// Capítulo completo en el estado de esta transacción, sin validar.
    pub fn content(&self) -> Result<ChapterContent, StoreError> {
        load_chapter_content(self.connection)
    }

    /// Todas las unidades de trabajo en el estado de esta transacción.
    pub fn units(&self) -> Result<Vec<StoredUnit>, StoreError> {
        read_units(self.connection, None)
    }

    /// Detecciones pendientes que ha descartado esta confirmación. El
    /// pipeline debe dejar por repetir las unidades que las proponen. Se
    /// calcula igual al archivar, al deshacer una creación y al rehacer.
    pub const fn lost_detections(&self) -> &LostDetections {
        &self.lost
    }

    /// Regiones de la página que descartó el editor (§4.4).
    pub fn dismissed_regions(&self, page_id: PageId) -> Result<Vec<TextRegion>, StoreError> {
        read_dismissed_regions(self.connection, page_id)
    }

    /// Viñetas de la página que descartó el editor (§4.4).
    pub fn dismissed_panels(&self, page_id: PageId) -> Result<Vec<Panel>, StoreError> {
        read_dismissed_panels(self.connection, page_id)
    }

    /// Cambios de entidades escritos hasta ahora en esta confirmación, en
    /// orden. Tras deshacer o rehacer permite saber qué se restauró para
    /// calcular los efectos derivados.
    pub fn changes(&self) -> Result<Vec<EntityChange>, StoreError> {
        read_changes(self.connection, self.revision.to_sql()?)
    }

    pub fn applied_series(&self) -> Result<SeriesSnapshot, StoreError> {
        read_applied_series(self.connection)
    }

    /// Notas activas que originan o anclan una región de la página.
    pub fn notes_on_page(&self, page_id: PageId) -> Result<Vec<CulturalNote>, StoreError> {
        active_notes_on_page(self.connection, page_id)
    }

    /// Conflictos de reconciliación pendientes de la página.
    pub fn conflicts(&self, page_id: PageId) -> Result<PageConflicts, StoreError> {
        decode_page_conflicts(self.connection, page_id)
    }

    /// Estado, salidas y resultado de una unidad, con las escrituras previas
    /// de esta transacción. Permite releerla antes de cambiar su estado: por
    /// ejemplo, para no pisar un intento incierto (§5 «Reanudación»).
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
        self.require_guard([RevisionScope::Chapter])?;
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
        self.record(Change::new(
            EntityKind::Chapter,
            &id,
            Some(before),
            Some(after),
        ))?;
        self.touch(RevisionScope::Chapter)?;
        self.chapter = chapter.clone();
        Ok(())
    }

    /// Adopta otra versión de la serie con sus datos (§4.5). La
    /// invalidación que provoca (§5.1) la decide el pipeline.
    pub fn adopt_series(&mut self, snapshot: &SeriesSnapshot) -> Result<(), StoreError> {
        self.require_guard([RevisionScope::Chapter])?;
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
        self.record(Change::new(
            EntityKind::Series,
            &id,
            Some(before),
            Some(after),
        ))?;
        self.touch(RevisionScope::Chapter)?;
        Ok(())
    }

    // -- Páginas -------------------------------------------------------------

    /// Crea una página con sus viñetas y regiones en el orden que exigen las
    /// claves foráneas. Se admite con cualquier condición: no sustituye nada.
    ///
    /// La página recibe su propia plaza, ya confirmada, y su unidad `Ingest`.
    /// En un proyecto con una importación reservada devuelve
    /// [`StoreError::UnreservedPage`]: sus páginas solo se crean con
    /// [`Self::confirm_import`]. Lo mismo vale para [`Self::put_page`].
    ///
    /// En modo pipeline (`CheckedByCaller` o `Pipeline`) la página, sus
    /// viñetas y sus regiones deben ser propuestas puras; si alguna contiene
    /// decisiones humanas, descartes, revisión o campos de solo editor,
    /// devuelve [`StoreError::UnguardedWrite`] sin escribir nada.
    pub fn insert_page_content(&mut self, content: &PageContent) -> Result<(), StoreError> {
        self.reject_in_edit()?;
        let page_id = content.page.id();
        if self.page(page_id)?.is_some() {
            return Err(StoreError::Constraint {
                constraint: ConstraintKind::Unique,
            });
        }
        let pure = content.page.is_pure_proposal()
            && content.panels.iter().all(|panel| panel.is_pure_proposal())
            && content
                .regions
                .iter()
                .all(|region| region.is_pure_proposal());
        self.guard_new_entity(pure)?;
        self.created_pages.insert(page_id);
        // Un elemento de otra página se rechaza antes de crear esta.
        let pages: BTreeSet<PageId> = std::iter::once(page_id)
            .chain(content.panels.iter().map(Panel::page_id))
            .chain(content.regions.iter().map(TextRegion::page_id))
            .collect();
        self.touch_all(pages.into_iter().map(RevisionScope::Page))?;
        let data = codec::canonical(&codec::page(content.page.clone()));
        self.write_page_row(&content.page, &data, false)?;
        // El historial sigue el orden de dependencias: página, viñetas y
        // regiones. Las secuencias, que referencian regiones, se escriben al
        // final de la misma transacción.
        let id = page_id.to_string();
        self.record(
            Change::new(EntityKind::Page, &id, None, Some(data)).assets(page_assets(&content.page)),
        )?;
        for panel in &content.panels {
            self.put_panel(panel)?;
        }
        for region in &content.regions {
            self.put_region(region)?;
        }
        self.write_sequences(&content.page)?;
        self.put_imported_unit(&content.page)
    }

    /// Crea una página o, con revisión de partida, la sustituye, incluidas
    /// sus secuencias fijadas. En modo pipeline una página nueva debe ser una
    /// propuesta pura; sustituir una existente exige revisión de partida. El
    /// número es el de su plaza y no se puede cambiar
    /// ([`StoreError::UnreservedPage`]).
    pub fn put_page(&mut self, page: &Page) -> Result<(), StoreError> {
        let before = load_page(self.connection, page.id())?;
        match &before {
            Some(_) => self.require_guard([RevisionScope::Page(page.id())])?,
            None => self.guard_new_entity(page.is_pure_proposal())?,
        }
        self.write_page(page, before)
    }

    /// Modifica una página existente sobre su estado en esta transacción.
    ///
    /// Con [`crate::Precondition::CheckedByCaller`] o
    /// [`crate::Precondition::Pipeline`], el cierre no puede cambiar las
    /// secuencias manuales, la banda de notas humana o despejada, la
    /// confirmación «sin rotulación» ni la identidad o los metadatos de la
    /// página; si lo hace, devuelve [`StoreError::UnguardedWrite`] sin
    /// escribir.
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
        self.guard_protected_edit(before.preserves_human_decisions(&page))?;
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
        if before
            .as_ref()
            .is_none_or(|before| !before.same_metadata(page))
        {
            self.reject_in_edit()?;
        }
        match &before {
            None => {
                self.created_pages.insert(page.id());
            }
            Some(before) if before.number() != page.number() => {
                return Err(StoreError::UnreservedPage);
            }
            Some(_) => {}
        }
        self.touch(RevisionScope::Page(page.id()))?;
        self.write_page_row(page, &data, before.is_some())?;
        self.write_sequences(page)?;
        let mut assets = page_assets(page);
        if let Some(before) = &before {
            assets.extend(page_assets(before));
        }
        self.record(Change::new(EntityKind::Page, &id, before_data, Some(data)).assets(assets))?;
        if before.is_none() {
            self.put_imported_unit(page)?;
        }
        Ok(())
    }

    fn write_page_row(&self, page: &Page, data: &str, exists: bool) -> Result<(), StoreError> {
        let id = page.id().to_string();
        let source = page.source();
        let fingerprint = source.fingerprint.as_bytes().as_slice();
        let number = i64::from(page.number().get());
        // Una página nueva nace con la revisión de esta confirmación. La de
        // una existente se actualiza al confirmar, con la de cada alcance
        // cambiado.
        if exists {
            self.connection.execute(
                "UPDATE pages SET chapter_id = ?2, number = ?3, source_page = ?4, source_fp = ?5,
                                  data = ?6 WHERE id = ?1",
                params![
                    id,
                    page.chapter_id().to_string(),
                    number,
                    source.page_id.to_string(),
                    fingerprint,
                    data
                ],
            )?;
        } else {
            self.claim_slot(page)?;
            self.connection.execute(
                "INSERT INTO pages(id, chapter_id, number, source_page, source_fp, data, revision)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    id,
                    page.chapter_id().to_string(),
                    number,
                    source.page_id.to_string(),
                    fingerprint,
                    data,
                    self.revision.to_sql()?
                ],
            )?;
        }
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

    /// Crea una viñeta o, con revisión de partida, la sustituye. En modo
    /// pipeline una viñeta nueva debe ser una propuesta pura; sustituir una
    /// existente exige revisión de partida.
    pub fn put_panel(&mut self, panel: &Panel) -> Result<(), StoreError> {
        let id = panel.id().to_string();
        self.reject_archived(ArchivableTable::Panels, &id, "la viñeta")?;
        let before = load_panel(self.connection, &id)?;
        match &before {
            Some(before) => {
                self.require_guard([RevisionScope::Page(before.page_id())])?;
                // En modo pipeline solo se llega aquí con un plan de
                // reconciliación, que tampoco puede cambiar decisiones.
                self.guard_protected_edit(before.preserves_human_decisions(panel))?;
            }
            None => self.guard_new_entity(panel.is_pure_proposal())?,
        }
        self.write_panel(panel, before)
    }

    /// Modifica una viñeta existente sobre su estado en esta transacción.
    ///
    /// Con [`crate::Precondition::CheckedByCaller`] o
    /// [`crate::Precondition::Pipeline`], el cierre no puede cambiar una
    /// geometría humana protegida o liberada, la identidad ni la página; si lo
    /// hace, devuelve [`StoreError::UnguardedWrite`] sin escribir. El ordinal
    /// derivado puede cambiar.
    pub fn update_panel(
        &mut self,
        panel_id: PanelId,
        update: impl FnOnce(&mut Panel) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        self.reject_archived(ArchivableTable::Panels, &panel_id.to_string(), "la viñeta")?;
        let before = self.panel(panel_id)?.ok_or(StoreError::NotFound {
            entity: "la viñeta",
        })?;
        let mut panel = before.clone();
        update(&mut panel)?;
        self.guard_protected_edit(before.preserves_human_decisions(&panel))?;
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
        if before
            .as_ref()
            .is_some_and(|before| before.page_id() != panel.page_id())
        {
            return Err(StoreError::IdentityMismatch);
        }
        self.touch(RevisionScope::Page(panel.page_id()))?;
        let before_position = position_of(self.connection, EntityKind::Panel, &id)?;
        let after_position = match &before {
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
        self.record(
            Change::new(EntityKind::Panel, &id, before_data, Some(data))
                .positions(before_position, after_position),
        )
    }

    /// Borra una viñeta (exige revisión de partida). La base lo rechaza si
    /// una región o la secuencia de la página todavía la referencian.
    pub fn remove_panel(&mut self, panel_id: PanelId) -> Result<(), StoreError> {
        self.reject_in_edit()?;
        let id = panel_id.to_string();
        self.reject_archived(ArchivableTable::Panels, &id, "la viñeta")?;
        let before = load_panel(self.connection, &id)?.ok_or(StoreError::NotFound {
            entity: "la viñeta",
        })?;
        self.require_guard([RevisionScope::Page(before.page_id())])?;
        let position = position_of(self.connection, EntityKind::Panel, &id)?;
        self.connection
            .execute("DELETE FROM panels WHERE id = ?1", [&id])?;
        self.touch(RevisionScope::Page(before.page_id()))?;
        self.purge_panel_conflicts(before.page_id(), panel_id)?;
        self.record(
            Change::new(
                EntityKind::Panel,
                &id,
                Some(codec::canonical(&codec::panel(before))),
                None,
            )
            .positions(position, None),
        )
    }

    /// Archiva una viñeta con su ID, su posición y su historial (§4.4).
    /// Exige la revisión de su página. La validación rechaza la confirmación
    /// si una región activa o la secuencia de la página la siguen
    /// referenciando. No la descarta: una detección que coincida con ella
    /// creará otra. El comando del editor usa [`Self::discard_panel`].
    pub fn archive_panel(&mut self, panel_id: PanelId) -> Result<(), StoreError> {
        let id = panel_id.to_string();
        self.reject_archived(ArchivableTable::Panels, &id, "la viñeta")?;
        let panel = load_panel(self.connection, &id)?.ok_or(StoreError::NotFound {
            entity: "la viñeta",
        })?;
        let page = panel.page_id();
        self.require_guard([RevisionScope::Page(page)])?;
        let data = codec::canonical(&codec::panel(panel));
        self.set_presence(
            ArchivableTable::Panels,
            &id,
            data,
            BTreeSet::new(),
            Presence::Archived,
        )?;
        self.touch(RevisionScope::Page(page))?;
        self.purge_panel_conflicts(page, panel_id)
    }

    /// Restaura una viñeta archivada con su ID y su posición. No la añade a
    /// la secuencia manual (una viñeta de la secuencia nunca se archiva) y
    /// vuelve a derivar los ordinales de las viñetas de la página. Si estaba
    /// descartada, deja de absorber detecciones.
    pub fn restore_panel(&mut self, panel_id: PanelId) -> Result<(), StoreError> {
        let id = panel_id.to_string();
        let panel = load_archived_panel(self.connection, &id)?
            .ok_or_else(|| self.not_archived(ArchivableTable::Panels, &id, "la viñeta"))?;
        let page = panel.page_id();
        self.require_guard([RevisionScope::Page(page)])?;
        let data = codec::canonical(&codec::panel(panel));
        self.set_presence(
            ArchivableTable::Panels,
            &id,
            data,
            BTreeSet::new(),
            Presence::Active,
        )?;
        self.touch(RevisionScope::Page(page))?;
        self.renumber(page)
    }

    // -- Regiones ------------------------------------------------------------

    /// Crea una región o, con revisión de partida, la sustituye. En modo
    /// pipeline una región nueva debe ser una propuesta pura; sustituir una
    /// existente exige revisión de partida.
    pub fn put_region(&mut self, region: &TextRegion) -> Result<(), StoreError> {
        let id = region.id().to_string();
        self.reject_archived(ArchivableTable::Regions, &id, "la región")?;
        let before = load_region(self.connection, &id)?;
        match &before {
            Some(before) => {
                self.require_guard([RevisionScope::Page(before.page_id())])?;
                // En modo pipeline solo se llega aquí con un plan de
                // reconciliación, que tampoco puede cambiar decisiones.
                self.guard_protected_edit(before.preserves_human_decisions(region))?;
            }
            None => self.guard_new_entity(region.is_pure_proposal())?,
        }
        self.write_region(region, before)
    }

    /// Modifica una región existente sobre su estado en esta transacción. Es
    /// la vía del pipeline para proponer valores: las protecciones del
    /// dominio (§4.3) se aplican sobre el estado confirmado vigente.
    ///
    /// Con [`crate::Precondition::CheckedByCaller`] o
    /// [`crate::Precondition::Pipeline`], el cierre no puede cambiar ninguna
    /// decisión humana protegida o despejada, crear una decisión humana desde
    /// un campo automático, ni cambiar la revisión o aprobación, la identidad
    /// o la página; si lo hace, devuelve [`StoreError::UnguardedWrite`] sin
    /// escribir. `propose`, `retract_proposal` y los cambios de campos
    /// automáticos o derivados siguen permitidos.
    pub fn update_region(
        &mut self,
        region_id: RegionId,
        update: impl FnOnce(&mut TextRegion) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        self.reject_archived(
            ArchivableTable::Regions,
            &region_id.to_string(),
            "la región",
        )?;
        let before = self.region(region_id)?.ok_or(StoreError::NotFound {
            entity: "la región",
        })?;
        let mut region = before.clone();
        update(&mut region)?;
        self.guard_protected_edit(before.preserves_human_decisions(&region))?;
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
        if before
            .as_ref()
            .is_some_and(|before| before.page_id() != region.page_id())
        {
            return Err(StoreError::IdentityMismatch);
        }
        self.touch(RevisionScope::Page(region.page_id()))?;
        let columns = RegionColumns::of(region);
        let before_position = position_of(self.connection, EntityKind::Region, &id)?;
        let after_position = match &before {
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
        self.record(
            Change::new(EntityKind::Region, &id, before_data, Some(data))
                .positions(before_position, after_position)
                .assets(assets),
        )
    }

    /// Borra una región (exige revisión de partida). La base lo rechaza si
    /// una nota o la secuencia de la página todavía la referencian.
    pub fn remove_region(&mut self, region_id: RegionId) -> Result<(), StoreError> {
        self.reject_in_edit()?;
        let id = region_id.to_string();
        self.reject_archived(ArchivableTable::Regions, &id, "la región")?;
        let before = load_region(self.connection, &id)?.ok_or(StoreError::NotFound {
            entity: "la región",
        })?;
        self.require_guard([RevisionScope::Page(before.page_id())])?;
        let position = position_of(self.connection, EntityKind::Region, &id)?;
        self.connection
            .execute("DELETE FROM regions WHERE id = ?1", [&id])?;
        self.touch(RevisionScope::Page(before.page_id()))?;
        self.purge_region_conflicts(before.page_id(), region_id)?;
        let assets = region_assets(&before);
        self.record(
            Change::new(
                EntityKind::Region,
                &id,
                Some(codec::canonical(&codec::region(before))),
                None,
            )
            .positions(position, None)
            .assets(assets),
        )
    }

    /// Archiva una región con su ID, su posición, sus recursos y su
    /// historial, de modo que se pueda consultar y restaurar (§4.4). Exige
    /// la revisión de su página. La validación rechaza la confirmación si una
    /// nota activa o la secuencia de la página la siguen referenciando: las
    /// notas se archivan antes con [`Self::archive_note`].
    pub fn archive_region(&mut self, region_id: RegionId) -> Result<(), StoreError> {
        let id = region_id.to_string();
        self.reject_archived(ArchivableTable::Regions, &id, "la región")?;
        let region = load_region(self.connection, &id)?.ok_or(StoreError::NotFound {
            entity: "la región",
        })?;
        let page = region.page_id();
        self.require_guard([RevisionScope::Page(page)])?;
        let assets = region_assets(&region);
        let data = codec::canonical(&codec::region(region));
        self.set_presence(
            ArchivableTable::Regions,
            &id,
            data,
            assets,
            Presence::Archived,
        )?;
        self.touch(RevisionScope::Page(page))?;
        self.purge_region_conflicts(page, region_id)
    }

    /// Restaura una región archivada con su ID y su posición. No la añade a
    /// la secuencia manual de su página (una región de la secuencia está
    /// intervenida y nunca se archiva al reconciliar) y vuelve a derivar los
    /// ordinales de las regiones de la página. Si su `panel_id` apunta a una
    /// viñeta archivada, la validación rechaza la confirmación: la viñeta se
    /// restaura antes, en la misma confirmación o en otra. Si estaba
    /// descartada, deja de absorber detecciones.
    pub fn restore_region(&mut self, region_id: RegionId) -> Result<(), StoreError> {
        let id = region_id.to_string();
        let region = load_archived_region(self.connection, &id)?
            .ok_or_else(|| self.not_archived(ArchivableTable::Regions, &id, "la región"))?;
        let page = region.page_id();
        self.require_guard([RevisionScope::Page(page)])?;
        let assets = region_assets(&region);
        let data = codec::canonical(&codec::region(region));
        self.set_presence(
            ArchivableTable::Regions,
            &id,
            data,
            assets,
            Presence::Active,
        )?;
        self.touch(RevisionScope::Page(page))?;
        self.renumber(page)
    }

    // -- Notas ---------------------------------------------------------------

    /// Crea una nota o, con revisión de partida, la sustituye. En modo
    /// pipeline una nota nueva debe ser una propuesta pura; sustituir una
    /// existente exige revisión de partida.
    pub fn put_note(&mut self, note: &CulturalNote) -> Result<(), StoreError> {
        let id = note.id().to_string();
        self.reject_archived(ArchivableTable::Notes, &id, "la nota")?;
        let before = load_note(self.connection, &id)?;
        if let Some(before) = &before {
            let mut scopes = self.note_scopes(before)?;
            scopes.extend(self.note_scopes(note)?);
            self.require_guard(scopes)?;
        } else {
            self.guard_new_entity(note.is_pure_proposal())?;
        }
        self.write_note(note, before)
    }

    /// Modifica una nota existente sobre su estado en esta transacción.
    ///
    /// Con [`crate::Precondition::CheckedByCaller`] o
    /// [`crate::Precondition::Pipeline`], el cierre no puede cambiar ninguna
    /// decisión humana protegida o despejada, crear una decisión humana desde
    /// un campo automático, ni cambiar la revisión o aprobación, la identidad,
    /// el capítulo o la región de origen; si lo hace, devuelve
    /// [`StoreError::UnguardedWrite`] sin escribir.
    pub fn update_note(
        &mut self,
        note_id: NoteId,
        update: impl FnOnce(&mut CulturalNote) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        self.reject_archived(ArchivableTable::Notes, &note_id.to_string(), "la nota")?;
        let before = self
            .note(note_id)?
            .ok_or(StoreError::NotFound { entity: "la nota" })?;
        let mut note = before.clone();
        update(&mut note)?;
        self.guard_protected_edit(before.preserves_human_decisions(&note))?;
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
        if before.as_ref().is_some_and(|before| {
            before.origin_region_id() != note.origin_region_id()
                || before.chapter_id() != note.chapter_id()
        }) {
            self.reject_in_edit()?;
        }
        let columns = NoteColumns::of(note);
        let mut scopes = self.note_scopes(note)?;
        if let Some(before) = &before {
            scopes.extend(self.note_scopes(before)?);
        }
        self.touch_all(scopes)?;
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
        self.record(
            Change::new(EntityKind::Note, &id, before_data, Some(data))
                .positions(before_position, after_position),
        )?;
        self.touched_notes.insert(note.id());
        Ok(())
    }

    /// Borra una nota (exige revisión de partida).
    pub fn remove_note(&mut self, note_id: NoteId) -> Result<(), StoreError> {
        self.reject_in_edit()?;
        let id = note_id.to_string();
        self.reject_archived(ArchivableTable::Notes, &id, "la nota")?;
        let before =
            load_note(self.connection, &id)?.ok_or(StoreError::NotFound { entity: "la nota" })?;
        let scopes = self.note_scopes(&before)?;
        self.require_guard(scopes.iter().copied())?;
        let position = position_of(self.connection, EntityKind::Note, &id)?;
        self.connection
            .execute("DELETE FROM notes WHERE id = ?1", [&id])?;
        self.touch_all(scopes)?;
        self.record(
            Change::new(
                EntityKind::Note,
                &id,
                Some(codec::canonical(&codec::note(before))),
                None,
            )
            .positions(position, None),
        )
    }

    /// Archiva una nota con su ID, su posición y su historial. Exige la
    /// revisión de las páginas de su origen y de su anclaje.
    pub fn archive_note(&mut self, note_id: NoteId) -> Result<(), StoreError> {
        let id = note_id.to_string();
        self.reject_archived(ArchivableTable::Notes, &id, "la nota")?;
        let note =
            load_note(self.connection, &id)?.ok_or(StoreError::NotFound { entity: "la nota" })?;
        let scopes = self.note_scopes(&note)?;
        self.require_guard(scopes.iter().copied())?;
        let data = codec::canonical(&codec::note(note));
        self.set_presence(
            ArchivableTable::Notes,
            &id,
            data,
            BTreeSet::new(),
            Presence::Archived,
        )?;
        self.touch_all(scopes)?;
        Ok(())
    }

    /// Restaura una nota archivada. La validación exige que su origen y su
    /// anclaje sean regiones activas.
    pub fn restore_note(&mut self, note_id: NoteId) -> Result<(), StoreError> {
        let id = note_id.to_string();
        let note = load_archived_note(self.connection, &id)?
            .ok_or_else(|| self.not_archived(ArchivableTable::Notes, &id, "la nota"))?;
        let scopes = self.note_scopes(&note)?;
        self.require_guard(scopes.iter().copied())?;
        let data = codec::canonical(&codec::note(note));
        self.set_presence(
            ArchivableTable::Notes,
            &id,
            data,
            BTreeSet::new(),
            Presence::Active,
        )?;
        self.touch_all(scopes)?;
        self.touched_notes.insert(note_id);
        Ok(())
    }

    /// Error de una restauración: la entidad no existe o no está archivada.
    fn not_archived(&self, table: ArchivableTable, id: &str, entity: &'static str) -> StoreError {
        match archived_state(self.connection, table, id) {
            Ok(Some(None)) => StoreError::NotArchived { entity },
            Ok(_) => StoreError::NotFound { entity },
            Err(error) => error,
        }
    }

    /// Archiva, descarta o activa una entidad y registra el cambio. El estado
    /// de la entidad no cambia: el evento guarda el mismo estado con cada
    /// situación. Pasar de archivada a descartada, o al revés, conserva la
    /// confirmación que la archivó.
    fn set_presence(
        &mut self,
        table: ArchivableTable,
        id: &str,
        data: String,
        assets: BTreeSet<AssetKey>,
        after: Presence,
    ) -> Result<(), StoreError> {
        let entity = table.entity();
        let before = presence(self.connection, table, id)?.ok_or(corrupt(table.name()))?;
        let revision = after
            .is_archived()
            .then(|| self.revision.to_sql())
            .transpose()?;
        let archived_revision =
            "CASE WHEN ?2 IS NULL THEN NULL ELSE coalesce(archived_revision, ?2) END";
        if matches!(table, ArchivableTable::Regions | ArchivableTable::Panels) {
            self.connection.execute(
                &format!(
                    "UPDATE {} SET archived_revision = {archived_revision}, dismissed = ?3
                     WHERE id = ?1",
                    table.name()
                ),
                params![id, revision, after == Presence::Dismissed],
            )?;
        } else {
            self.connection.execute(
                &format!(
                    "UPDATE {} SET archived_revision = {archived_revision} WHERE id = ?1",
                    table.name()
                ),
                params![id, revision],
            )?;
        }
        let position = position_of(self.connection, entity, id)?;
        let mut change = Change::new(entity, id, Some(data.clone()), Some(data))
            .positions(position, position)
            .assets(assets);
        change.before_presence = before;
        change.after_presence = after;
        self.record(change)
    }

    // -- Parches -------------------------------------------------------------

    /// Crea un parche o, con revisión de partida, lo sustituye. Un parche
    /// nuevo se aplica después de los existentes: su orden es el de los
    /// comandos persistidos (§4.4).
    ///
    /// Un parche de limpieza es una edición humana: en modo pipeline ni
    /// siquiera la creación está permitida y devuelve
    /// [`StoreError::UnguardedWrite`]. Crear o sustituir un parche exige
    /// [`crate::Precondition::Expected`].
    pub fn put_patch(&mut self, patch: &CleanPatch) -> Result<(), StoreError> {
        self.reject_archived(ArchivableTable::Patches, &patch.id.to_string(), "el parche")?;
        let before = load_patch(self.connection, &patch.id.to_string())?;
        match &before {
            Some(before) => self.require_guard([RevisionScope::Page(before.page_id)])?,
            None => self.guard_new_entity(patch.is_pure_proposal())?,
        }
        self.write_patch(patch, before)
    }

    /// Modifica un parche existente sobre su estado en esta transacción. Todos
    /// sus campos son editoriales o de identidad (§4.4 «Limpieza»), así que
    /// con [`crate::Precondition::CheckedByCaller`] o
    /// [`crate::Precondition::Pipeline`] cualquier cambio devuelve
    /// [`StoreError::UnguardedWrite`] sin escribir.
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
        self.guard_protected_edit(before.preserves_human_decisions(&patch))?;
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
        if before
            .as_ref()
            .is_some_and(|before| before.page_id != patch.page_id)
        {
            return Err(StoreError::IdentityMismatch);
        }
        self.touch(RevisionScope::Page(patch.page_id))?;
        let columns = PatchColumns::of(patch);
        let before_position = position_of(self.connection, EntityKind::Patch, &id)?;
        let after_position = match &before {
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
        self.record(
            Change::new(EntityKind::Patch, &id, before_data, Some(data))
                .positions(before_position, after_position)
                .assets(assets),
        )?;
        self.touched_patches.insert(patch.id);
        Ok(())
    }

    /// Archiva un parche con su orden de aplicación y su historial: deja de
    /// aplicarse y se puede restaurar. Exige la revisión de su página.
    pub fn archive_patch(&mut self, patch_id: PatchId) -> Result<(), StoreError> {
        let id = patch_id.to_string();
        self.reject_archived(ArchivableTable::Patches, &id, "el parche")?;
        let patch = load_patch(self.connection, &id)?.ok_or(StoreError::NotFound {
            entity: "el parche",
        })?;
        self.require_guard([RevisionScope::Page(patch.page_id)])?;
        self.touch(RevisionScope::Page(patch.page_id))?;
        let data = codec::canonical(&codec::patch(&patch));
        let assets = patch_assets(&patch);
        self.set_presence(
            ArchivableTable::Patches,
            &id,
            data,
            assets,
            Presence::Archived,
        )
    }

    /// Restaura un parche archivado en su orden de aplicación original.
    pub fn restore_patch(&mut self, patch_id: PatchId) -> Result<(), StoreError> {
        let id = patch_id.to_string();
        let patch = load_archived_patch(self.connection, &id)?
            .ok_or_else(|| self.not_archived(ArchivableTable::Patches, &id, "el parche"))?;
        self.require_guard([RevisionScope::Page(patch.page_id)])?;
        self.touch(RevisionScope::Page(patch.page_id))?;
        let data = codec::canonical(&codec::patch(&patch));
        let assets = patch_assets(&patch);
        self.set_presence(
            ArchivableTable::Patches,
            &id,
            data,
            assets,
            Presence::Active,
        )?;
        self.touched_patches.insert(patch_id);
        Ok(())
    }

    /// Borra un parche (exige revisión de partida).
    pub fn remove_patch(&mut self, patch_id: PatchId) -> Result<(), StoreError> {
        self.reject_in_edit()?;
        let id = patch_id.to_string();
        self.reject_archived(ArchivableTable::Patches, &id, "el parche")?;
        let before = load_patch(self.connection, &id)?.ok_or(StoreError::NotFound {
            entity: "el parche",
        })?;
        self.require_guard([RevisionScope::Page(before.page_id)])?;
        let position = position_of(self.connection, EntityKind::Patch, &id)?;
        self.connection
            .execute("DELETE FROM patches WHERE id = ?1", [&id])?;
        self.touch(RevisionScope::Page(before.page_id))?;
        let assets = patch_assets(&before);
        self.record(
            Change::new(
                EntityKind::Patch,
                &id,
                Some(codec::canonical(&codec::patch(&before))),
                None,
            )
            .positions(position, None)
            .assets(assets),
        )
    }

    // -- Reconciliación ------------------------------------------------------

    /// Reconcilia las regiones de una página con unas detecciones (§4.4) y
    /// devuelve los cambios aplicados. Es la vía de la etapa `detect`.
    ///
    /// El contenido, las notas y los conflictos persistidos se leen en esta
    /// transacción, y el plan se calcula y se aplica sobre ellos. Por eso se
    /// admite en modo pipeline con todas las protecciones de §4.4: los campos
    /// humanos, los descartes, las aprobaciones y las secuencias no cambian,
    /// solo se archivan elementos sin intervención editorial y las fusiones,
    /// divisiones y desapariciones de trabajo humano quedan como conflicto.
    ///
    /// * `page_id` debe estar entre los alcances declarados, porque las
    ///   detecciones dependen de su imagen; si no,
    ///   [`StoreError::UnguardedWrite`].
    /// * En modo pipeline el plan puede archivar además notas automáticas
    ///   ancladas u originadas en otra página, y avanza su revisión sin que
    ///   se haya declarado. Un comando editorial
    ///   ([`crate::Precondition::Expected`]) debe declarar también esas
    ///   páginas.
    /// * Los IDs nuevos se piden a `ids`; las detecciones que siguen
    ///   pendientes conservan el suyo. Repetir las mismas detecciones no
    ///   cambia nada.
    /// * Las regiones que descartó el editor absorben las detecciones que
    ///   coinciden con ellas.
    /// * Una detección no válida devuelve [`StoreError::Reconcile`] sin
    ///   escribir.
    pub fn reconcile_regions(
        &mut self,
        page_id: PageId,
        detections: Vec<RegionDetection>,
        ids: &mut (impl IdGenerator + ?Sized),
    ) -> Result<RegionChanges, StoreError> {
        let content = self.content_to_reconcile(page_id)?;
        let notes = page_notes(self.connection, page_id)?;
        let conflicts = self.conflicts(page_id)?;
        let dismissed = self.dismissed_regions(page_id)?;
        let plan = reconcile_regions(
            &content,
            &dismissed,
            &notes,
            detections,
            &conflicts.regions,
            ids,
        )?;
        self.with_plan_scopes(plan.required_scopes(), |writer| {
            writer.write_region_plan(&plan, &content, &notes)
        })
    }

    /// Reconcilia las viñetas de una página con unas detecciones, con las
    /// mismas reglas y permisos que [`Self::reconcile_regions`]. Solo cambia
    /// la página indicada. Propone la viñeta de cada región que lo admite, o
    /// retira la automática que ya no corresponde, y deriva los ordinales de
    /// viñetas y regiones en la misma confirmación. Las viñetas que descartó
    /// el editor absorben las detecciones que coinciden con ellas.
    pub fn reconcile_panels(
        &mut self,
        page_id: PageId,
        detections: Vec<PanelDetection>,
        ids: &mut (impl IdGenerator + ?Sized),
    ) -> Result<PanelChanges, StoreError> {
        let content = self.content_to_reconcile(page_id)?;
        let conflicts = self.conflicts(page_id)?;
        let dismissed = self.dismissed_panels(page_id)?;
        let plan = reconcile_panels(&content, &dismissed, detections, &conflicts.panels, ids)?;
        self.with_plan_scopes(plan.required_scopes(), |writer| {
            writer.write_panel_plan(&plan, &content)
        })
    }

    /// Estado vigente de una página que se va a reconciliar. La página debe
    /// estar declarada.
    fn content_to_reconcile(&self, page_id: PageId) -> Result<PageContent, StoreError> {
        self.reject_in_edit()?;
        if !self.is_declared(RevisionScope::Page(page_id)) {
            return Err(StoreError::UnguardedWrite);
        }
        self.page_content(page_id)?.ok_or(StoreError::NotFound {
            entity: "la página",
        })
    }

    /// Ejecuta `apply`, que escribe un plan calculado en esta transacción. En
    /// modo pipeline le da permiso sobre los alcances del plan mientras dura;
    /// un comando editorial debe haberlos declarado.
    fn with_plan_scopes<T>(
        &mut self,
        scopes: BTreeSet<RevisionScope>,
        apply: impl FnOnce(&mut Self) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        if !self.pipeline {
            self.require_guard(scopes)?;
            return apply(self);
        }
        self.plan_scopes = Some(scopes);
        let result = apply(self);
        self.plan_scopes = None;
        result
    }

    /// Aplica un plan de reconciliación de regiones calculado fuera de la
    /// transacción (§4.4). Es una operación editorial: en modo pipeline
    /// devuelve [`StoreError::UnguardedWrite`] y hay que usar
    /// [`Self::reconcile_regions`]. Exige la revisión de todas las
    /// páginas de [`RequiredScopes::required_scopes`]: el plan se calculó
    /// sobre la lectura que fijan esas revisiones, así que el estado es el
    /// mismo y la aplicación no pisa ninguna edición posterior.
    ///
    /// Actualiza las regiones emparejadas o en conflicto, crea las nuevas,
    /// archiva primero las notas de las regiones archivadas y después las
    /// regiones, y sustituye los conflictos de regiones de la página.
    pub fn apply_region_plan(&mut self, plan: &RegionPlan) -> Result<RegionChanges, StoreError> {
        let page = plan.page_id();
        self.reject_in_edit()?;
        self.require_guard(plan.required_scopes())?;
        let content = self.page_content(page)?.ok_or(StoreError::NotFound {
            entity: "la página",
        })?;
        let notes = page_notes(self.connection, page)?;
        self.write_region_plan(plan, &content, &notes)
    }

    fn write_region_plan(
        &mut self,
        plan: &RegionPlan,
        content: &PageContent,
        notes: &[PageNote],
    ) -> Result<RegionChanges, StoreError> {
        let page = plan.page_id();
        let changes = plan.apply(content, notes)?;
        for note in &changes.archived_notes {
            self.archive_note(*note)?;
        }
        for region in changes.updated.iter().chain(&changes.created) {
            self.put_region(region)?;
        }
        for region in &changes.archived {
            self.archive_region(*region)?;
        }
        self.write_region_conflicts(page, &changes.conflicts)?;
        // Las propuestas anteriores las sustituyen las detecciones del plan.
        self.lost.regions.remove(&page);
        Ok(changes)
    }

    /// Aplica un plan de reconciliación de viñetas calculado fuera de la
    /// transacción. Como [`Self::apply_region_plan`], es una operación
    /// editorial; el pipeline usa [`Self::reconcile_panels`].
    pub fn apply_panel_plan(&mut self, plan: &PanelPlan) -> Result<PanelChanges, StoreError> {
        let page = plan.page_id();
        self.reject_in_edit()?;
        self.require_guard(plan.required_scopes())?;
        let content = self.page_content(page)?.ok_or(StoreError::NotFound {
            entity: "la página",
        })?;
        self.write_panel_plan(plan, &content)
    }

    fn write_panel_plan(
        &mut self,
        plan: &PanelPlan,
        content: &PageContent,
    ) -> Result<PanelChanges, StoreError> {
        let page = plan.page_id();
        let changes = plan.apply(content)?;
        // Las regiones pueden pasar a una viñeta nueva o dejar una archivada.
        for panel in changes.updated.iter().chain(&changes.created) {
            self.put_panel(panel)?;
        }
        for region in &changes.updated_regions {
            self.put_region(region)?;
        }
        for panel in &changes.archived {
            self.archive_panel(*panel)?;
        }
        self.write_panel_conflicts(page, &changes.conflicts)?;
        self.lost.panels.remove(&page);
        Ok(changes)
    }

    fn write_region_conflicts(
        &mut self,
        page: PageId,
        conflicts: &[RegionConflictRecord],
    ) -> Result<(), StoreError> {
        for conflict in conflicts {
            for region in &conflict.existing {
                if self
                    .region(*region)?
                    .is_none_or(|region| region.page_id() != page)
                {
                    return Err(ReconcileError::StalePlan.into());
                }
            }
        }
        let data =
            (!conflicts.is_empty()).then(|| codec::canonical(&codec::region_conflicts(conflicts)));
        self.write_conflicts(page, ConflictElement::Region, data, false)
    }

    fn write_panel_conflicts(
        &mut self,
        page: PageId,
        conflicts: &[PanelConflictRecord],
    ) -> Result<(), StoreError> {
        for conflict in conflicts {
            for panel in &conflict.existing {
                if self
                    .panel(*panel)?
                    .is_none_or(|panel| panel.page_id() != page)
                {
                    return Err(ReconcileError::StalePlan.into());
                }
            }
        }
        let data =
            (!conflicts.is_empty()).then(|| codec::canonical(&codec::panel_conflicts(conflicts)));
        self.write_conflicts(page, ConflictElement::Panel, data, false)
    }

    /// Retira una región archivada o borrada de los conflictos de su página.
    /// Un conflicto sin elementos conservados desaparece con sus propuestas, y
    /// en uno que conserva otras puede haber propuestas que ya no choquen con
    /// ellas. Repetir la detección es la única forma de recuperarlas y nadie
    /// la repite por sí solo mientras su unidad siga vigente, así que la página
    /// queda anotada en [`Self::lost_detections`].
    fn purge_region_conflicts(&mut self, page: PageId, region: RegionId) -> Result<(), StoreError> {
        let mut conflicts = self.conflicts(page)?.regions;
        let lost = conflicts
            .iter()
            .any(|conflict| conflict.existing.contains(&region) && !conflict.proposals.is_empty());
        if purge(&mut conflicts, region).is_none() {
            return Ok(());
        }
        let data =
            (!conflicts.is_empty()).then(|| codec::canonical(&codec::region_conflicts(&conflicts)));
        if lost {
            self.lost.regions.insert(page);
        }
        self.write_conflicts(page, ConflictElement::Region, data, lost)
    }

    /// Como [`Self::purge_region_conflicts`], con las viñetas. Solo se anota la
    /// página si el conflicto desaparece.
    fn purge_panel_conflicts(&mut self, page: PageId, panel: PanelId) -> Result<(), StoreError> {
        let mut conflicts = self.conflicts(page)?.panels;
        let Some(lost) = purge(&mut conflicts, panel) else {
            return Ok(());
        };
        let data =
            (!conflicts.is_empty()).then(|| codec::canonical(&codec::panel_conflicts(&conflicts)));
        if lost {
            self.lost.panels.insert(page);
        }
        self.write_conflicts(page, ConflictElement::Panel, data, lost)
    }

    /// Vuelve a derivar los ordinales de las regiones y viñetas activas de la
    /// página y guarda las que cambian. Lo necesita una edición que cambia
    /// una secuencia manual, una geometría o la viñeta de una región, o que
    /// crea o archiva un elemento.
    /// Exige la revisión de la página.
    pub fn renumber(&mut self, page: PageId) -> Result<(), StoreError> {
        let Some(mut content) = self.page_content(page)? else {
            return Err(StoreError::NotFound {
                entity: "la página",
            });
        };
        let original = content.clone();
        order::renumber(&mut content);
        for (region, before) in content.regions.iter().zip(&original.regions) {
            if region != before {
                self.put_region(region)?;
            }
        }
        for (panel, before) in content.panels.iter().zip(&original.panels) {
            if panel != before {
                self.put_panel(panel)?;
            }
        }
        Ok(())
    }

    /// Sustituye el registro de conflictos de la página; `next` es `None`
    /// cuando no quedan conflictos y se retira el registro. En un comando
    /// editorial guarda también el cambio en el historial, con `lost` si
    /// descartó propuestas sin resolver.
    fn write_conflicts(
        &mut self,
        page: PageId,
        element: ConflictElement,
        next: Option<String>,
        lost: bool,
    ) -> Result<(), StoreError> {
        let current = read_conflicts(self.connection, page, element)?;
        if current == next {
            return Ok(());
        }
        self.touch(RevisionScope::Page(page))?;
        let id = page.to_string();
        if !self.pipeline {
            self.connection.execute(
                "INSERT INTO conflict_events(revision, seq, page_id, element, before, after,
                                             proposals_lost)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    self.revision.to_sql()?,
                    self.next_conflict_seq,
                    id,
                    element.name(),
                    current,
                    next,
                    lost
                ],
            )?;
            self.next_conflict_seq += 1;
        }
        match next {
            Some(data) => self.connection.execute(
                "INSERT INTO reconciliation_conflicts(page_id, element, revision, data)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(page_id, element) DO UPDATE SET
                    revision = excluded.revision, data = excluded.data",
                params![id, element.name(), self.revision.to_sql()?, data],
            )?,
            None => self.connection.execute(
                "DELETE FROM reconciliation_conflicts WHERE page_id = ?1 AND element = ?2",
                params![id, element.name()],
            )?,
        };
        self.writes += 1;
        Ok(())
    }

    /// Una región activa tiene la incidencia `RegionConflict` si y solo si
    /// figura en un conflicto registrado de su página. La incidencia se
    /// guarda con la región, también archivada, y puede quedar desfasada al
    /// archivar, restaurar, deshacer o rehacer: se deriva de nuevo en cada
    /// página que cambia la confirmación.
    pub(super) fn sync_conflict_issues(&mut self) -> Result<(), StoreError> {
        for scope in self.touched.clone() {
            if let RevisionScope::Page(page) = scope {
                self.sync_page_conflict_issues(page)?;
            }
        }
        Ok(())
    }

    fn sync_page_conflict_issues(&mut self, page: PageId) -> Result<(), StoreError> {
        let affected: BTreeSet<RegionId> = self
            .conflicts(page)?
            .regions
            .into_iter()
            .flat_map(|conflict| conflict.existing)
            .collect();
        let content = self.page_content(page)?.ok_or(StoreError::NotFound {
            entity: "la página",
        })?;
        for before in content.regions {
            let expected = affected.contains(&before.id());
            if before.issues().contains(&Issue::RegionConflict) == expected {
                continue;
            }
            let mut region = before.clone();
            if expected {
                region.issues_mut().insert(Issue::RegionConflict);
            } else {
                region.issues_mut().remove(&Issue::RegionConflict);
            }
            self.write_derived(true, |writer| writer.write_region(&region, Some(before)))?;
        }
        Ok(())
    }

    /// Los conflictos persistidos de la página solo referencian elementos
    /// activos de ella.
    fn check_conflicts(&self, page: PageId) -> Result<(), StoreError> {
        let conflicts = self.conflicts(page)?;
        for conflict in &conflicts.regions {
            for region in &conflict.existing {
                if self
                    .region(*region)?
                    .is_none_or(|region| region.page_id() != page)
                {
                    return Err(StoreError::CorruptRecord {
                        record: "reconciliation",
                    });
                }
            }
        }
        for conflict in &conflicts.panels {
            for panel in &conflict.existing {
                if self
                    .panel(*panel)?
                    .is_none_or(|panel| panel.page_id() != page)
                {
                    return Err(StoreError::CorruptRecord {
                        record: "reconciliation",
                    });
                }
            }
        }
        Ok(())
    }

    // -- Efectos derivados -------------------------------------------------

    /// Aplica a una región los efectos derivados de otro cambio (§4.4):
    /// retirar su revisión y poner o quitar `StaleTranslation` y
    /// `StaleHumanField`. Se admite en cualquier modo, sin declarar el
    /// alcance, y avanza la revisión de su página. Si `derive` cambia
    /// cualquier otra cosa devuelve [`StoreError::UnguardedWrite`] sin
    /// escribir. No cuenta como edición.
    pub fn derive_region(
        &mut self,
        region_id: RegionId,
        derive: impl FnOnce(&mut TextRegion) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let before = self.region(region_id)?.ok_or(StoreError::NotFound {
            entity: "la región",
        })?;
        let mut region = before.clone();
        derive(&mut region)?;
        self.write_derived(before.allows_derived_change(&region), |writer| {
            writer.write_region(&region, Some(before))
        })
    }

    /// Retira la revisión de una nota con las reglas de
    /// [`Self::derive_region`]. Avanza la revisión de las páginas de su
    /// origen y de su anclaje.
    pub fn derive_note(
        &mut self,
        note_id: NoteId,
        derive: impl FnOnce(&mut CulturalNote) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let before = self
            .note(note_id)?
            .ok_or(StoreError::NotFound { entity: "la nota" })?;
        let mut note = before.clone();
        derive(&mut note)?;
        self.write_derived(before.allows_derived_change(&note), |writer| {
            writer.write_note(&note, Some(before))
        })
    }

    /// Retira la confirmación «sin rotulación» de una página con las reglas
    /// de [`Self::derive_region`].
    pub fn derive_page(
        &mut self,
        page_id: PageId,
        derive: impl FnOnce(&mut Page) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let before = self.page(page_id)?.ok_or(StoreError::NotFound {
            entity: "la página",
        })?;
        let mut page = before.clone();
        derive(&mut page)?;
        self.write_derived(before.allows_derived_change(&page), |writer| {
            writer.write_page(&page, Some(before))
        })
    }

    fn write_derived(
        &mut self,
        allowed: bool,
        write: impl FnOnce(&mut Self) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        if !allowed {
            return Err(StoreError::UnguardedWrite);
        }
        self.deriving = true;
        let result = write(self);
        self.deriving = false;
        result
    }

    // -- Unidades de trabajo -----------------------------------------------

    /// Guarda el estado de una unidad, su huella de entradas, los recursos
    /// que produjo y su resultado propio. Los recursos deben estar
    /// confirmados. Sustituye todo lo anterior: para conservar las salidas y
    /// el resultado de una unidad que pasa a `Stale` o que vuelve a `Current`
    /// hay que pasar los que devuelve [`Self::unit`].
    ///
    /// Las unidades `Ingest` reflejan su plaza y solo las escriben
    /// [`Self::confirm_import`], [`Self::fail_import`] y la creación de una
    /// página; aquí devuelven [`StoreError::UnguardedWrite`].
    pub fn put_unit_state(
        &mut self,
        state: &UnitState,
        outputs: &[AssetRef],
        result: UnitResult,
    ) -> Result<(), StoreError> {
        if state.stage == StageKind::Ingest {
            return Err(StoreError::UnguardedWrite);
        }
        let existing = self.unit(state.stage, &state.scope)?;
        if existing.as_ref().is_some_and(|existing| {
            existing.state == *state && existing.outputs == outputs && existing.result == result
        }) {
            return Ok(());
        }
        let after = StoredUnit {
            state: state.clone(),
            outputs: outputs.to_vec(),
            result,
            revision: self.revision,
        };
        self.replace_unit(UnitChange {
            stage: state.stage,
            scope: state.scope.clone(),
            before: existing,
            after: Some(after),
        })
    }

    /// Escribe `change.after` y, en un comando editorial, guarda el cambio en
    /// el historial para poder deshacerlo.
    fn replace_unit(&mut self, change: UnitChange) -> Result<(), StoreError> {
        write_unit(
            self.connection,
            change.stage,
            &change.scope,
            change.after.as_ref(),
        )?;
        if self.editorial {
            insert_unit_change(self.connection, self.revision, self.next_unit_seq, &change)?;
            self.next_unit_seq += 1;
        }
        self.writes += 1;
        Ok(())
    }

    // -- Historial y validación -------------------------------------------

    fn record(&mut self, change: Change<'_>) -> Result<(), StoreError> {
        let before = change.before.map(|state| {
            event_text(
                change.entity,
                &state,
                change.before_position,
                change.before_presence,
            )
        });
        let after = change.after.map(|state| {
            event_text(
                change.entity,
                &state,
                change.after_position,
                change.after_presence,
            )
        });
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
        self.record(Change::new(
            EntityKind::Chapter,
            &id,
            None,
            Some(chapter.to_owned()),
        ))?;
        self.record(Change::new(
            EntityKind::Series,
            series_id,
            None,
            Some(series.to_owned()),
        ))
    }

    /// Valida con el dominio las páginas, notas y parches afectados, las
    /// notas activas que referencian regiones de esas páginas y las páginas
    /// de las regiones que usan esas notas. Así una nota activa nunca queda
    /// apuntando a una región archivada.
    pub(super) fn validate(&self) -> Result<(), StoreError> {
        let mut pages: BTreeSet<PageId> = self
            .touched
            .iter()
            .filter_map(|scope| match scope {
                RevisionScope::Page(page) => Some(*page),
                RevisionScope::Chapter => None,
            })
            .collect();
        if pages.is_empty() && self.touched_notes.is_empty() && self.touched_patches.is_empty() {
            return Ok(());
        }
        let mut note_ids = self.touched_notes.clone();
        for page in &pages {
            note_ids.extend(active_note_ids_on_page(self.connection, *page)?);
            self.check_conflicts(*page)?;
        }
        let mut notes = Vec::new();
        for id in &note_ids {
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

/// Retira `id` de los conflictos y descarta los que se quedan sin elementos.
/// Devuelve `None` si no cambió nada y, si no, si alguno de los descartados
/// tenía detecciones pendientes.
fn purge<Id: Copy + Ord, D>(
    conflicts: &mut Vec<ReconciliationConflict<Id, D>>,
    id: Id,
) -> Option<bool> {
    let mut changed = false;
    for conflict in conflicts.iter_mut() {
        let len = conflict.existing.len();
        conflict.existing.retain(|existing| *existing != id);
        changed |= conflict.existing.len() != len;
    }
    let lost = conflicts
        .iter()
        .any(|conflict| conflict.existing.is_empty() && !conflict.proposals.is_empty());
    conflicts.retain(|conflict| !conflict.existing.is_empty());
    changed.then_some(lost)
}
