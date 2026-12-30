//! Lectura coherente del capítulo que usan el plan y la ejecución (§5).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use musubi_domain::{ChapterContent, PageId, StageKind, UnitScope};
use musubi_store::{
    Committed, PageConflicts, Project, ProjectRevision, RevisionScope, Revisions, SeriesSnapshot,
    StoredUnit,
};

use crate::PipelineError;
use crate::config::PipelineConfig;
use crate::editorial::inputs::{Settings, unit_content};
use crate::fingerprint::Planner;
use crate::unit::{OutputChecks, UnitKey, UnitStates};

/// Lecturas consecutivas que se intentan antes de renunciar.
const READ_ATTEMPTS: usize = 8;

/// Estados de unidad guardados en una confirmación.
pub(crate) type CommittedUnits = Committed<ProjectRevision, Vec<StoredUnit>>;

/// Qué escribió una confirmación propia.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wrote {
    /// Solo estados de unidad.
    States,
    /// El resultado de una unidad, cuyas salidas se acaban de publicar.
    /// `only_pages` indica que no tocó notas, parches ni el capítulo.
    Unit { only_pages: bool },
}

/// Contenido del capítulo en una misma revisión. Lo comparten los
/// trabajadores.
#[derive(Clone)]
pub(crate) struct ChapterSnapshot {
    pub(crate) content: ChapterContent,
    pub(crate) conflicts: BTreeMap<PageId, PageConflicts>,
    pub(crate) series: SeriesSnapshot,
    /// Revisiones de la lectura.
    pub(crate) revisions: Revisions,
}

/// Contenido y estados de unidad del capítulo, con la revisión del proyecto
/// hasta la que están al día.
pub(crate) struct ChapterView {
    pub(crate) snapshot: Arc<ChapterSnapshot>,
    pub(crate) states: UnitStates,
    checks: OutputChecks,
    synced: ProjectRevision,
    /// Desde la lectura, una confirmación propia cambió algo que
    /// [`Self::reread_pages`] no puede incorporar. Hasta la siguiente lectura
    /// completa no se da por al día ninguna página.
    outdated: bool,
}

impl ChapterView {
    pub(crate) fn load(project: &Project) -> Result<Self, PipelineError> {
        let mut checks = OutputChecks::default();
        let (snapshot, stored) = read(project)?;
        let synced = snapshot.revisions.commit();
        Ok(Self {
            snapshot: Arc::new(snapshot),
            states: verified_states(stored, &mut checks, project),
            checks,
            synced,
            outdated: false,
        })
    }

    pub(crate) fn planner<'a>(&'a self, config: &'a PipelineConfig) -> Planner<'a> {
        Planner::new(
            &self.snapshot.content,
            &self.snapshot.series,
            config,
            &self.states,
        )
    }

    /// Ajustes y contexto de los que dependen los campos y las revisiones.
    pub(crate) fn settings(&self) -> Settings {
        let ChapterSnapshot {
            content, series, ..
        } = &*self.snapshot;
        let bible = UnitKey::new(StageKind::Bible, UnitScope::Chapter(content.chapter.id));
        let bible = self.states.get(&bible).map(unit_content);
        Settings::new(&content.chapter, series, bible)
    }

    /// Pone la vista al día. No vuelve a leer el contenido si no cambió
    /// ningún alcance.
    pub(crate) fn refresh(&mut self, project: &Project) -> Result<(), PipelineError> {
        let revisions = project.revisions()?;
        if revisions.scopes() == self.snapshot.revisions.scopes() {
            if revisions.commit() == self.synced {
                return Ok(());
            }
            let stored = project.unit_states()?;
            if project.revision()? == revisions.commit() {
                self.states = verified_states(stored, &mut self.checks, project);
                self.synced = revisions.commit();
                return Ok(());
            }
        }
        let (snapshot, stored) = read(project)?;
        self.synced = snapshot.revisions.commit();
        self.outdated = false;
        self.snapshot = Arc::new(snapshot);
        self.states = verified_states(stored, &mut self.checks, project);
        Ok(())
    }

    /// Revisión del proyecto a la que corresponden los estados.
    pub(crate) fn synced(&self) -> ProjectRevision {
        self.synced
    }

    /// Alcances que cambiaron desde la lectura del contenido, o `None` si
    /// otra conexión confirmó algo y también los estados están atrasados.
    pub(crate) fn changed_scopes(
        &self,
        project: &Project,
    ) -> Result<Option<BTreeSet<RevisionScope>>, PipelineError> {
        let current = project.revisions()?;
        Ok((current.commit() == self.synced).then(|| self.changes_in(&current)))
    }

    /// Alcances de `current` que no son los del contenido leído.
    fn changes_in(&self, current: &Revisions) -> BTreeSet<RevisionScope> {
        let known = self.snapshot.revisions.scopes();
        current
            .scopes()
            .iter()
            .filter(|(scope, revision)| known.get(scope) != Some(revision))
            .map(|(scope, _)| *scope)
            .chain(
                known
                    .keys()
                    .filter(|scope| current.get(**scope).is_none())
                    .copied(),
            )
            .collect()
    }

    /// Incorpora al contenido las páginas que cambió la última confirmación de
    /// esta ejecución, ya anotada con [`Self::confirmed`], y devuelve sus
    /// alcances. Evita leer el capítulo entero tras cada unidad.
    ///
    /// Si alguna confirmación propia tocó desde la lectura notas, parches o el
    /// capítulo, o si otra conexión confirmó algo entre medias, no incorpora
    /// nada: los alcances siguen en [`Self::changed_scopes`] hasta la siguiente
    /// actualización.
    pub(crate) fn reread_pages(
        &mut self,
        project: &Project,
    ) -> Result<BTreeSet<RevisionScope>, PipelineError> {
        let current = project.revisions()?;
        let changed = self.changes_in(&current);
        if current.commit() != self.synced || changed.is_empty() {
            return Ok(BTreeSet::new());
        }
        let ids: Option<Vec<PageId>> = changed
            .iter()
            .map(|scope| match scope {
                RevisionScope::Page(id) => Some(*id),
                RevisionScope::Chapter => None,
            })
            .collect();
        let Some(ids) = ids.filter(|_| !self.outdated) else {
            return Ok(BTreeSet::new());
        };
        let mut pages = Vec::with_capacity(ids.len());
        for id in ids {
            pages.push((project.page(id)?.0, project.conflicts(id)?.0));
        }
        // El contador global solo avanza: nadie confirmó nada durante la
        // lectura.
        if project.revision()? != self.synced {
            return Ok(BTreeSet::new());
        }
        let snapshot = Arc::make_mut(&mut self.snapshot);
        for (page, conflicts) in pages {
            let id = page.page.id();
            snapshot.conflicts.insert(id, conflicts);
            for known in &mut snapshot.content.pages {
                if known.page.id() == id {
                    known.clone_from(&page);
                }
            }
        }
        snapshot.revisions = current;
        Ok(changed)
    }

    /// Incorpora los estados que acaba de confirmar esta ejecución. Todas sus
    /// confirmaciones pasan por aquí. Si no publicó sus salidas, conservan el
    /// daño que tuvieran. Si otra conexión confirmó algo entre medias, la vista
    /// queda atrasada y la siguiente actualización vuelve a leer los estados.
    ///
    /// Una confirmación que no cambió nada no avanza la revisión, pero sus
    /// salidas pueden haberse vuelto a publicar.
    pub(crate) fn confirmed(&mut self, committed: CommittedUnits, wrote: Wrote) {
        self.outdated |= wrote == Wrote::Unit { only_pages: false };
        let Committed {
            version,
            changed,
            value: units,
        } = committed;
        if version.get() != self.synced.get() + u64::from(changed) {
            return;
        }
        for unit in units {
            let key = UnitKey::new(unit.state.stage, unit.state.scope.clone());
            let damaged = wrote == Wrote::States && self.states.is_damaged(&key);
            self.states.insert(unit, damaged);
        }
        self.synced = version;
    }
}

/// Estados que usan el plan y la ejecución. Sin los de `Ingest`, que no se
/// planifican: comprobar su salida leería la imagen de origen de cada página.
fn verified_states(
    mut stored: Vec<StoredUnit>,
    checks: &mut OutputChecks,
    project: &Project,
) -> UnitStates {
    stored.retain(|unit| unit.state.stage != StageKind::Ingest);
    UnitStates::new(stored, |output| checks.is_valid(project.assets(), output))
}

/// Lee el contenido, la serie aplicada, los conflictos y los estados de las
/// unidades en una misma revisión. Si otra confirmación se intercala, repite
/// la lectura.
pub(crate) fn read(project: &Project) -> Result<(ChapterSnapshot, Vec<StoredUnit>), PipelineError> {
    for _ in 0..READ_ATTEMPTS {
        let (content, revisions) = project.load()?;
        let series = project.applied_series()?;
        let mut conflicts = BTreeMap::new();
        for page in &content.pages {
            let (page_conflicts, _) = project.conflicts(page.page.id())?;
            conflicts.insert(page.page.id(), page_conflicts);
        }
        let stored = project.unit_states()?;
        // El contador global solo avanza: si no cambió, todas las lecturas
        // vieron la misma revisión.
        if project.revision()? == revisions.commit() {
            let snapshot = ChapterSnapshot {
                content,
                conflicts,
                series,
                revisions,
            };
            return Ok((snapshot, stored));
        }
    }
    Err(PipelineError::UnstableSnapshot)
}

#[cfg(test)]
mod tests {
    use musubi_domain::{SourceLanguage, TargetLanguage};

    use super::*;
    use crate::{CancellationToken, ImportRequest, Orchestrator};

    /// El plan solo consulta las etapas de `STAGE_ORDER`, así que tener aquí las
    /// unidades `Ingest` no cambiaría ningún resultado. Pero comprobar su salida
    /// leería y resumiría todas las imágenes de origen al abrir el capítulo.
    #[test]
    fn loading_the_chapter_does_not_read_the_source_images() {
        let folder = tempfile::tempdir().unwrap();
        let input = folder.path().join("entrada");
        std::fs::create_dir(&input).unwrap();
        image::GrayImage::new(8, 8)
            .save(input.join("1.png"))
            .unwrap();
        let request = ImportRequest {
            project: folder.path().join("cap01.musubi"),
            input,
            series: None,
            source_language: SourceLanguage::Japanese,
            target_language: TargetLanguage::LatinAmericanSpanish,
            from: None,
        };
        let project = Orchestrator::new(PipelineConfig::default())
            .import_project(&request, &CancellationToken::new(), || {})
            .unwrap()
            .project;
        let [stored] = &project.unit_states().unwrap()[..] else {
            panic!("solo hay una página")
        };
        let source = stored.outputs[0];
        let mut view = ChapterView::load(&project).unwrap();
        view.refresh(&project).unwrap();
        assert!(!view.checks.has_read(&source));
        // Lo que se comprueba sí queda anotado.
        assert!(view.checks.is_valid(project.assets(), &source));
        assert!(view.checks.has_read(&source));
    }
}
