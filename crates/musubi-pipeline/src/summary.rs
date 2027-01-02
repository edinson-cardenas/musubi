//! Resumen de un proyecto para `inspect` y Desktop (§5 «Cola de revisión»,
//! §6.8). Solo lee, y no contiene texto editorial ni rutas.

use std::collections::{BTreeMap, BTreeSet};

use musubi_domain::stages::ingest::{PageFailure, PageNotices};
use musubi_domain::{
    ChapterContent, CleanPatch, CulturalNote, ElementRef, Issue, NoteDisposition, PageContent,
    PageId, Panel, PanelId, PatchApplicability, PatchId, SourceLanguage, StageKind, TargetLanguage,
    TextRegion, Tracked, UnitScope,
};
use musubi_store::{
    AssetKey, AssetProblemKind, AssetReport, CheckDepth, ImportSlot, ImportState, PageConflicts,
    Project,
};

use crate::editorial::inputs::{Settings, note_site, stale_note_fields, stale_panel_fields};
use crate::editorial::review::{Reviewer, has_publishable_regions, is_publishable};
use crate::editorial::{EffectiveReview, ReviewState, ReviewTarget};
use crate::error::PipelineError;
use crate::fingerprint::{Planner, STAGE_ORDER};
use crate::issues::region_issues;
use crate::orchestrator::Orchestrator;
use crate::run::unit_pages;
use crate::unit::{PlanState, UnitKey, UnitPlan, UnitStates};
use crate::view::{self, ChapterSnapshot};

/// Contadores de una página o del capítulo entero.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overview {
    /// Regiones y viñetas activas.
    pub regions: usize,
    pub panels: usize,
    /// Regiones que ya se pueden limpiar: su tipo lo permite sin dudas, sus máscaras
    /// son aptas y todo está vigente (§5, §6.4).
    pub cleanable: usize,
    /// Notas activas. Cada una cuenta en la página de su anclaje.
    pub notes: usize,
    /// Unidades de cada etapa por su estado frente a las entradas actuales,
    /// que puede no ser el guardado. Las que abarcan todo el capítulo solo
    /// cuentan en él.
    pub stages: BTreeMap<StageKind, BTreeMap<PlanState, usize>>,
    /// Incidencias de regiones y notas, y viñetas y parches con una decisión del
    /// editor por confirmar.
    pub issues: BTreeMap<Issue, usize>,
    /// Conflictos de reconciliación por resolver.
    pub conflicts: usize,
    /// Elementos que se revisan, por estado.
    pub review: BTreeMap<EffectiveReview, usize>,
    pub assets: Vec<AssetIssue>,
}

/// Recurso que falta o está dañado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssetIssue {
    /// Número de su página. `None` si ya no está en el capítulo.
    pub page: Option<u32>,
    pub kind: AssetProblemKind,
    /// Lo usa el estado vigente. Si no, solo hace falta para el historial.
    pub in_use: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageSummary {
    pub id: PageId,
    pub number: u32,
    /// La página existe. Si no, solo tiene la unidad `Ingest`, fallida o
    /// pendiente, y hay que repetir la importación.
    pub imported: bool,
    /// Por qué falló su último intento de importación.
    pub import_failure: Option<PageFailure>,
    /// En qué cambió al importarla respecto del original (§6.3).
    pub notices: PageNotices,
    /// Ruta relativa al proyecto de la imagen de trabajo, si la página está
    /// importada (`pages/<PageId>/assets/<sha256>`).
    pub source_image: Option<String>,
    pub overview: Overview,
}

/// Lo que espera al editor en la cola.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum QueueTarget {
    /// Elemento que se revisa y se aprueba.
    Review(ReviewTarget),
    /// Viñeta o región descartada con un conflicto de reconciliación. No se
    /// aprueba: el conflicto se resuelve con su comando. Si afecta a varias,
    /// es la primera en orden de lectura.
    Conflict(ElementRef),
    /// Viñeta cuya geometría fijó el editor y quedó obsoleta (§4.4). No se
    /// aprueba: se confirma o se cambia con su comando.
    Decision(PanelId),
    /// Parche de otra imagen, que no se aplica (§4.4). No se aprueba: se confirma o se
    /// archiva con su comando.
    Patch(PatchId),
}

/// Elemento sin aprobar, o aprobado con algo que todavía impide publicar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueItem {
    pub target: QueueTarget,
    pub page: u32,
    /// Posición de lectura, desde 1, de la región, de la que lleva la nota o
    /// de la viñeta. `None` si es la página o un parche.
    pub position: Option<u32>,
    /// `None` si no se aprueba ([`QueueTarget::Conflict`],
    /// [`QueueTarget::Decision`] y [`QueueTarget::Patch`]).
    pub status: Option<EffectiveReview>,
    pub issues: Vec<Issue>,
    /// Es un conflicto o alguna de sus incidencias impide publicar (§6.6).
    pub blocks_publication: bool,
}

/// Estado de un proyecto en una lectura.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSummary {
    pub source_language: SourceLanguage,
    pub target_language: TargetLanguage,
    pub chapter: Overview,
    /// En orden de página, también las que faltan por importar.
    pub pages: Vec<PageSummary>,
    /// Lo que falta para publicar: regiones, notas incluidas y páginas sin
    /// rotulación por aprobar, las aprobadas con una incidencia que lo sigue
    /// impidiendo, los conflictos, las decisiones obsoletas de viñeta y los
    /// parches de otra imagen.
    /// Primero lo que tiene incidencias que impiden publicar y, dentro de cada
    /// grupo, en orden de lectura.
    pub queue: Vec<QueueItem>,
}

impl ProjectSummary {
    pub fn page(&self, number: u32) -> Result<&PageSummary, PipelineError> {
        self.pages
            .iter()
            .find(|page| page.number == number)
            .ok_or(PipelineError::UnknownPage {
                page: number,
                pages: self.pages.len(),
            })
    }
}

impl Orchestrator {
    /// Resume un proyecto abierto sin ejecutar ninguna etapa ni guardar nada.
    ///
    /// * Con [`CheckDepth::Full`] recalcula la huella de todos los recursos.
    /// * [`CheckDepth::Quick`] solo mira que existan y su tamaño: un recurso
    ///   dañado que lo conserva cuenta como válido, y su unidad, como vigente.
    ///   Las escenas se comprueban siempre, porque hay que leerlas.
    ///
    /// Bloquea mientras lee SQLite y los archivos. Desde código asíncrono
    /// debe llamarse en `spawn_blocking`.
    pub fn summary(
        &self,
        project: &Project,
        depth: CheckDepth,
    ) -> Result<ProjectSummary, PipelineError> {
        // Las plazas, primero: si otra importación confirma una página entre
        // las dos lecturas, manda la página.
        let slots = project.import_slots()?;
        let (snapshot, stored) = view::read(project)?;
        let content = &snapshot.content;
        let _span =
            tracing::debug_span!("pipeline.summary", chapter = %content.chapter.id).entered();
        // Después de leer los estados: así incluye todas sus salidas. Es la
        // única comprobación de los recursos; el plan y las revisiones usan su
        // resultado.
        let assets = project.check_assets(depth)?;
        let damaged: BTreeSet<AssetKey> = assets
            .problems
            .iter()
            .map(|problem| problem.asset)
            .collect();
        let states = UnitStates::new(stored, |output| !damaged.contains(&AssetKey::from(*output)));
        let planner = Planner::new(content, &snapshot.series, self.config(), &states);
        let plan: Vec<UnitPlan> = STAGE_ORDER
            .into_iter()
            .flat_map(|stage| planner.units(stage))
            .filter_map(|key| planner.plan(&key))
            .collect();
        let targets = review_targets(content);
        let scenes = self.read_scenes(project, &planner, &targets);
        let reviewer = Reviewer::new(&planner, &scenes);
        let reviews: Vec<ReviewState> = targets
            .into_iter()
            .map(|target| reviewer.state(target))
            .collect();
        Ok(summarize(
            &snapshot,
            &imports(content, &slots, &states),
            &planner,
            &plan,
            &reviews,
            &assets,
        ))
    }
}

/// Importación de una página de la entrada.
struct PageImport {
    page: PageId,
    number: u32,
    imported: bool,
    failure: Option<PageFailure>,
    notices: PageNotices,
    /// Estado de su unidad `Ingest`.
    state: PlanState,
}

fn imports(content: &ChapterContent, slots: &[ImportSlot], states: &UnitStates) -> Vec<PageImport> {
    let existing: BTreeSet<PageId> = content.pages.iter().map(|page| page.page.id()).collect();
    slots
        .iter()
        .map(|slot| {
            let page = slot.page_id;
            let unit = UnitKey::new(StageKind::Ingest, UnitScope::Page(page));
            let (state, failure) = match slot.state {
                _ if existing.contains(&page) && states.is_damaged(&unit) => {
                    (PlanState::MissingOutputs, None)
                }
                _ if existing.contains(&page) => (PlanState::Current, None),
                ImportState::Failed(failure) => (PlanState::Failed, Some(failure)),
                ImportState::Pending | ImportState::Confirmed { .. } => (PlanState::Pending, None),
            };
            PageImport {
                page,
                number: slot.number.get(),
                imported: existing.contains(&page),
                failure,
                notices: match slot.state {
                    ImportState::Confirmed { notices, .. } => notices,
                    _ => PageNotices::default(),
                },
                state,
            }
        })
        .collect()
}

/// Lo que hay que aprobar para publicar el capítulo.
fn review_targets(content: &ChapterContent) -> Vec<ReviewTarget> {
    let pages = content.pages.iter().flat_map(|page| {
        let regions = page
            .regions
            .iter()
            .filter(|region| is_publishable(region))
            .map(|region| ReviewTarget::Region(region.id()));
        let empty = (!has_publishable_regions(page)).then(|| ReviewTarget::Page(page.page.id()));
        regions.chain(empty)
    });
    let notes = content
        .notes
        .iter()
        .filter(|note| *note.disposition().value() == NoteDisposition::Included)
        .map(|note| ReviewTarget::Note(note.id()));
    pages.chain(notes).collect()
}

/// Página y región en las que se lee un elemento.
struct Site<'a> {
    page: &'a PageContent,
    region: Option<&'a TextRegion>,
    note: Option<&'a CulturalNote>,
}

fn site<'a>(content: &'a ChapterContent, target: ReviewTarget) -> Option<Site<'a>> {
    let region_site = |id| {
        content.pages.iter().find_map(|page| {
            let region = page.regions.iter().find(|region| region.id() == id)?;
            Some(Site {
                page,
                region: Some(region),
                note: None,
            })
        })
    };
    match target {
        ReviewTarget::Region(id) => region_site(id),
        ReviewTarget::Note(id) => {
            let note = content.notes.iter().find(|note| note.id() == id)?;
            Some(Site {
                note: Some(note),
                ..region_site(note.anchor().value().region_id())?
            })
        }
        ReviewTarget::Page(id) => {
            let page = content.pages.iter().find(|page| page.page.id() == id)?;
            Some(Site {
                page,
                region: None,
                note: None,
            })
        }
    }
}

/// Incidencias de una nota. No las guarda: su obsolescencia se calcula.
fn note_issues(content: &ChapterContent, settings: Settings, note: &CulturalNote) -> Vec<Issue> {
    let stale = stale_note_fields(settings, note_site(content, note));
    let has_stale = |human| stale.iter().any(|field| field.human == human);
    [
        (note.overflow(), Issue::Overflow),
        (note.collision(), Issue::LayoutCollision),
        // Un texto automático de la nota sigue la regla de la traducción.
        (has_stale(false), Issue::StaleTranslation),
        (has_stale(true), Issue::StaleHumanField),
    ]
    .into_iter()
    .filter_map(|(present, issue)| present.then_some(issue))
    .collect()
}

/// Viñetas de una página con una decisión del editor obsoleta.
fn stale_panels(page: &PageContent) -> impl Iterator<Item = &Panel> {
    page.panels.iter().filter(|panel| {
        stale_panel_fields(&page.page, panel)
            .iter()
            .any(|field| field.human)
    })
}

/// Parches de una página que se definieron sobre otra imagen.
fn stale_patches<'a>(
    content: &'a ChapterContent,
    page: &PageContent,
) -> impl Iterator<Item = &'a CleanPatch> {
    let (id, source) = (page.page.id(), page.page.source().fingerprint);
    content.patches.iter().filter(move |patch| {
        patch.page_id == id && patch.applicability(source) == PatchApplicability::NeedsReview
    })
}

/// Contadores del capítulo y de cada página, que se rellenan a la vez.
struct Counters {
    chapter: Overview,
    pages: BTreeMap<PageId, PageSummary>,
}

impl Counters {
    /// Cuenta algo en el capítulo y en las páginas indicadas.
    fn add(&mut self, pages: &[PageId], count: impl Fn(&mut Overview)) {
        count(&mut self.chapter);
        for page in pages {
            if let Some(summary) = self.pages.get_mut(page) {
                count(&mut summary.overview);
            }
        }
    }
}

fn summarize(
    snapshot: &ChapterSnapshot,
    imports: &[PageImport],
    planner: &Planner<'_>,
    plan: &[UnitPlan],
    reviews: &[ReviewState],
    assets: &AssetReport,
) -> ProjectSummary {
    let content = &snapshot.content;
    let settings = planner.settings();
    let source_images: BTreeMap<PageId, String> = content
        .pages
        .iter()
        .map(|page| {
            let id = page.page.id();
            (
                id,
                crate::page_image::page_image_relative_path(id, page.page.source().fingerprint),
            )
        })
        .collect();
    let mut counters = Counters {
        chapter: Overview::default(),
        pages: imports
            .iter()
            .map(|import| {
                let summary = PageSummary {
                    id: import.page,
                    number: import.number,
                    imported: import.imported,
                    import_failure: import.failure,
                    notices: import.notices,
                    source_image: source_images.get(&import.page).cloned(),
                    overview: Overview::default(),
                };
                (import.page, summary)
            })
            .collect(),
    };
    for import in imports {
        counters.add(&[import.page], |overview| {
            let states = overview.stages.entry(StageKind::Ingest).or_default();
            *states.entry(import.state).or_default() += 1;
        });
    }
    for page in &content.pages {
        let conflicts = snapshot
            .conflicts
            .get(&page.page.id())
            .map_or(0, count_conflicts);
        let cleanable = page
            .regions
            .iter()
            .filter(|region| planner.can_clean(region.id()))
            .count();
        counters.add(&[page.page.id()], |overview| {
            overview.regions += page.regions.len();
            overview.panels += page.panels.len();
            overview.cleanable += cleanable;
            overview.conflicts += conflicts;
            let regions = page
                .regions
                .iter()
                .flat_map(|region| region_issues(planner, region));
            let panels = stale_panels(page).map(|_| Issue::StaleHumanField);
            let patches = stale_patches(content, page).map(|_| Issue::StaleHumanField);
            for issue in regions.chain(panels).chain(patches) {
                *overview.issues.entry(issue).or_default() += 1;
            }
        });
    }
    for note in &content.notes {
        let page: Vec<PageId> = site(content, ReviewTarget::Note(note.id()))
            .map(|site| site.page.page.id())
            .into_iter()
            .collect();
        let issues = note_issues(content, settings, note);
        counters.add(&page, |overview| {
            overview.notes += 1;
            for issue in &issues {
                *overview.issues.entry(*issue).or_default() += 1;
            }
        });
    }
    for entry in plan {
        let key = &entry.unit.key;
        let pages = match key.scope {
            UnitScope::Chapter(_) => Vec::new(),
            _ => unit_pages(key, content),
        };
        counters.add(&pages, |overview| {
            let states = overview.stages.entry(key.stage).or_default();
            *states.entry(entry.state).or_default() += 1;
        });
    }
    let mut queue = Vec::new();
    for review in reviews {
        let Some(site) = site(content, review.target) else {
            continue;
        };
        counters.add(&[site.page.page.id()], |overview| {
            *overview.review.entry(review.status).or_default() += 1;
        });
        let issues = match (site.note, site.region) {
            (Some(note), _) => note_issues(content, settings, note),
            (None, Some(region)) => region_issues(planner, region).into_iter().collect(),
            (None, None) => Vec::new(),
        };
        let item = queue_item(review, &site, issues);
        if review.status != EffectiveReview::Approved || item.blocks_publication {
            queue.push(item);
        }
    }
    for page in &content.pages {
        queue.extend(stale_panels(page).map(|panel| QueueItem {
            target: QueueTarget::Decision(panel.id()),
            page: page.page.number().get(),
            position: Some(panel.reading_order() + 1),
            status: None,
            issues: vec![Issue::StaleHumanField],
            blocks_publication: true,
        }));
        queue.extend(stale_patches(content, page).map(|patch| QueueItem {
            target: QueueTarget::Patch(patch.id),
            page: page.page.number().get(),
            position: None,
            status: None,
            issues: vec![Issue::StaleHumanField],
            blocks_publication: true,
        }));
        if let Some(conflicts) = snapshot.conflicts.get(&page.page.id()) {
            queue.extend(conflict_items(page, conflicts));
        }
    }
    queue.sort_by_key(|item| {
        (
            !item.blocks_publication,
            item.page,
            item.position,
            item.target,
        )
    });
    for problem in &assets.problems {
        let page = problem.asset.page_id;
        let issue = AssetIssue {
            page: counters.pages.get(&page).map(|summary| summary.number),
            kind: problem.kind,
            in_use: problem.in_use,
        };
        counters.add(&[page], |overview| overview.assets.push(issue));
    }
    counters.chapter.assets.sort_by_key(|issue| issue.page);
    let mut pages: Vec<PageSummary> = counters.pages.into_values().collect();
    pages.sort_by_key(|page| page.number);
    let chapter = &content.chapter;
    ProjectSummary {
        source_language: chapter.source_language,
        target_language: snapshot
            .series
            .series()
            .style
            .for_chapter(&chapter.style)
            .target,
        chapter: counters.chapter,
        pages,
        queue,
    }
}

fn count_conflicts(conflicts: &PageConflicts) -> usize {
    conflicts.regions.len() + conflicts.panels.len()
}

fn has_translation(region: &TextRegion) -> bool {
    let translation = region.translation().value();
    translation.is_some_and(|text| !text.as_str().trim().is_empty())
}

/// La incidencia impide publicar (§4.4, §6.6). `approved` indica que el
/// elemento está aprobado para su revisión vigente. `region` es la que se
/// revisa, o la que lleva la nota.
///
/// Lo que ya resolvió el editor se deduce de los campos: la incidencia guardada
/// solo la retira la etapa que la puso.
fn blocks_publication(issue: Issue, approved: bool, region: Option<&TextRegion>) -> bool {
    match issue {
        // Orientativas: se evalúan al revisar.
        Issue::Flag(_) => false,
        // Aprobar la acepta.
        Issue::StaleTranslation => !approved,
        // Aprobar confirma la lectura si el editor pudo juzgarla por su
        // traducción o decidió dejarla vacía. Si no la hay, tiene que confirmar
        // o corregir el texto fuente.
        Issue::LowOcrConfidence => region.is_none_or(|region| {
            let read = region.source_text().tracked();
            let judged = has_translation(region) || region.translation().is_cleared_by_human();
            !(read.is_some_and(Tracked::is_protected) || approved && judged)
        }),
        // La duda conserva los píxeles (§5): aprobar no la resuelve.
        Issue::LowKindConfidence => region.is_none_or(|region| !region.kind().is_protected()),
        // Sin texto no hay nada que se pueda aceptar, salvo que el editor
        // quiera el globo vacío.
        Issue::TranslationFailed => {
            !approved
                || region.is_none_or(|region| {
                    !has_translation(region) && !region.translation().is_cleared_by_human()
                })
        }
        Issue::MissingBubbleMask
        | Issue::MissingTextMask
        | Issue::ProtectedArtOverlap
        | Issue::InpaintFailed
        | Issue::NoSfxAnchor
        | Issue::Overflow
        | Issue::MissingGlyph
        | Issue::LayoutCollision
        | Issue::StaleHumanField
        | Issue::RegionConflict
        | Issue::NoteConflict => true,
    }
}

/// Conflictos que no aparecen con ningún elemento por aprobar: los de viñeta y
/// los que solo afectan a regiones descartadas.
fn conflict_items(page: &PageContent, conflicts: &PageConflicts) -> Vec<QueueItem> {
    let panels = conflicts.panels.iter().filter_map(|conflict| {
        let panels = page.panels.iter();
        panels
            .filter(|panel| conflict.existing.contains(&panel.id()))
            .map(|panel| (panel.reading_order(), ElementRef::Panel(panel.id())))
            .min()
    });
    let regions = conflicts.regions.iter().filter_map(|conflict| {
        let affected = page
            .regions
            .iter()
            .filter(|region| conflict.existing.contains(&region.id()));
        if affected.clone().any(is_publishable) {
            return None;
        }
        affected
            .map(|region| (region.reading_order(), ElementRef::Region(region.id())))
            .min()
    });
    panels
        .chain(regions)
        .map(|(order, element)| QueueItem {
            target: QueueTarget::Conflict(element),
            page: page.page.number().get(),
            position: Some(order + 1),
            status: None,
            issues: Vec::new(),
            blocks_publication: true,
        })
        .collect()
}

fn queue_item(review: &ReviewState, site: &Site<'_>, issues: Vec<Issue>) -> QueueItem {
    let approved = review.status == EffectiveReview::Approved;
    QueueItem {
        target: QueueTarget::Review(review.target),
        page: site.page.page.number().get(),
        position: site.region.map(|region| region.reading_order() + 1),
        status: Some(review.status),
        blocks_publication: issues
            .iter()
            .any(|issue| blocks_publication(*issue, approved, site.region)),
        issues,
    }
}
