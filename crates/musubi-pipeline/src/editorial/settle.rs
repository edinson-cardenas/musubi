//! Efectos derivados de un cambio, en su misma transacción (§4.4, §5.1).
//!
//! Se aplican igual tras un comando del editor, al deshacer o rehacer y al
//! confirmar una unidad:
//!
//! * Se ponen y se quitan `StaleHumanField` y `StaleTranslation`.
//! * Un elemento revisado cuyas entradas editoriales cambiaron vuelve a
//!   `Pending`. Los demás conservan su aprobación hasta que haya una escena
//!   vigente con la que compararla.
//! * Una página «sin rotulación» que gana una región publicable pierde su
//!   confirmación.
//!
//! Solo se leen las páginas que tocó el cambio. Una confirmación que no
//! escribe en ninguna entidad no lee nada.

use std::collections::{BTreeMap, BTreeSet};

use musubi_domain::{
    ChapterContent, CulturalNote, EditorialField, ElementRef, Issue, NoteId, PageId, Panel,
    RegionId, ReviewStatus, StageKind, TextRegion, UnitScope, UnitStatus,
};
use musubi_store::{
    ChapterWriter, EntityChange, EntitySnapshot, ProjectRevision, StoreError, StoredUnit,
};

use super::inputs::{
    FieldMark, NoteSite, RegionSite, Settings, StaleField, note_fields, note_site, panel_fields,
    region_fields, stale_note_fields, stale_region_fields,
};
use super::review::{
    ReviewTarget, has_publishable_regions, has_stale_proposal, note_entries, region_entries,
    withdraw,
};
use crate::unit::UnitKey;

/// Estado de una entidad en un extremo de la confirmación.
#[derive(Clone, Copy)]
struct Side<'a> {
    snapshot: Option<&'a EntitySnapshot>,
    active: bool,
}

/// Cambio neto de cada entidad, aunque se escribiera varias veces.
pub(crate) struct NetChanges<'a>(BTreeMap<ElementRef, (Side<'a>, Side<'a>)>);

impl<'a> NetChanges<'a> {
    pub(crate) fn new(changes: &'a [EntityChange]) -> Self {
        let mut net: BTreeMap<ElementRef, (Side<'a>, Side<'a>)> = BTreeMap::new();
        for change in changes {
            let side = |snapshot: &'a Option<EntitySnapshot>, archived: bool| Side {
                snapshot: snapshot.as_ref(),
                active: snapshot.is_some() && !archived,
            };
            let before = side(&change.before, change.before_archived);
            let after = side(&change.after, change.after_archived);
            let Some(element) = before.snapshot.or(after.snapshot).and_then(element_of) else {
                continue;
            };
            net.entry(element)
                .and_modify(|entry| entry.1 = after)
                .or_insert((before, after));
        }
        Self(net)
    }

    fn touches_region(&self, id: RegionId) -> bool {
        self.0.contains_key(&ElementRef::Region(id))
    }

    /// Región antes del cambio. `now` es su estado actual, que vale si no
    /// cambió. `None` si es nueva.
    fn region_before<'b>(&'b self, now: &'b TextRegion) -> Option<&'b TextRegion> {
        match self.0.get(&ElementRef::Region(now.id())) {
            None => Some(now),
            Some((before, _)) => match before.snapshot? {
                EntitySnapshot::Region(region) => Some(region),
                _ => None,
            },
        }
    }

    /// Como [`Self::region_before`], para una nota.
    fn note_before<'b>(&'b self, now: &'b CulturalNote) -> Option<&'b CulturalNote> {
        match self.0.get(&ElementRef::Note(now.id())) {
            None => Some(now),
            Some((before, _)) => match before.snapshot? {
                EntitySnapshot::Note(note) => Some(note),
                _ => None,
            },
        }
    }

    /// Notas que cambiaron y siguen activas.
    fn notes(&self) -> impl Iterator<Item = NoteId> {
        self.0
            .iter()
            .filter_map(|(element, (_, after))| match element {
                ElementRef::Note(id) if after.active => Some(*id),
                _ => None,
            })
    }

    /// Páginas de las regiones, viñetas y páginas que cambiaron.
    fn pages(&self) -> BTreeSet<PageId> {
        self.0
            .values()
            .flat_map(|(before, after)| [before.snapshot, after.snapshot])
            .flatten()
            .filter_map(|snapshot| match snapshot {
                EntitySnapshot::Page(page) => Some(page.id()),
                EntitySnapshot::Panel(panel) => Some(panel.page_id()),
                EntitySnapshot::Region(region) => Some(region.page_id()),
                _ => None,
            })
            .collect()
    }

    /// Viñetas activas de una página antes del cambio, o `None` si no cambió
    /// ninguna. `now` son las actuales.
    fn panels_before<'b>(&'b self, page: PageId, now: &[&'b Panel]) -> Option<Vec<&'b Panel>> {
        let mut changed = false;
        let mut panels: Vec<&'b Panel> = now
            .iter()
            .copied()
            .filter(|panel| !self.0.contains_key(&ElementRef::Panel(panel.id())))
            .collect();
        for (before, after) in self.0.values() {
            if let Some(EntitySnapshot::Panel(panel)) = before.snapshot.or(after.snapshot)
                && panel.page_id() == page
            {
                changed = true;
                panels.extend(before.active.then_some(panel));
            }
        }
        changed.then_some(panels)
    }

    /// Elementos creados o restaurados, y elementos archivados.
    pub(crate) fn activity(&self) -> (Vec<ElementRef>, Vec<ElementRef>) {
        let moved = |active: bool| {
            self.0
                .iter()
                .filter(|(_, (before, after))| {
                    before.active != after.active && after.active == active
                })
                .map(|(element, _)| *element)
                .collect()
        };
        (moved(true), moved(false))
    }

    /// Elementos que recuperan una revisión guardada: al deshacer o al volver
    /// del archivo.
    pub(crate) fn restored_reviews(&self) -> Vec<ReviewTarget> {
        self.0
            .values()
            .filter(|(_, after)| after.active)
            .filter_map(|(before, after)| {
                let (target, now) = review_of(after.snapshot?)?;
                let previous = before
                    .snapshot
                    .and_then(review_of)
                    .map(|(_, status)| status)
                    .unwrap_or_default();
                (now != ReviewStatus::Pending && (now != previous || !before.active))
                    .then_some(target)
            })
            .collect()
    }

    /// Páginas en las que una viñeta automática se archivó o vuelve a estar activa,
    /// también si la propuso un conflicto. Una del editor ya entra en la huella de
    /// `panels_order`.
    fn pages_with_other_panels(&self) -> BTreeSet<PageId> {
        self.0
            .values()
            .filter(|(before, after)| before.active != after.active)
            .filter_map(|(before, after)| {
                let active = if after.active { after } else { before };
                match active.snapshot? {
                    EntitySnapshot::Panel(panel) if !panel.geometry().is_protected() => {
                        Some(panel.page_id())
                    }
                    _ => None,
                }
            })
            .collect()
    }

    /// Campos que dejaron de estar protegidos y vuelven a admitir propuestas,
    /// con su estado actual.
    fn reopened_fields(&self) -> Vec<(ElementRef, FieldMark)> {
        let mut reopened = Vec::new();
        for (element, (before, after)) in &self.0 {
            let (Some(before), Some(after)) = (before.snapshot, after.snapshot) else {
                continue;
            };
            reopened.extend(
                field_marks(before)
                    .into_iter()
                    .zip(field_marks(after))
                    .filter(|(before, after)| before.protected && !after.protected)
                    .map(|(_, after)| (*element, after)),
            );
        }
        reopened
    }
}

fn element_of(snapshot: &EntitySnapshot) -> Option<ElementRef> {
    Some(match snapshot {
        EntitySnapshot::Page(page) => ElementRef::Page(page.id()),
        EntitySnapshot::Panel(panel) => ElementRef::Panel(panel.id()),
        EntitySnapshot::Region(region) => ElementRef::Region(region.id()),
        EntitySnapshot::Note(note) => ElementRef::Note(note.id()),
        EntitySnapshot::Patch(patch) => ElementRef::Patch(patch.id),
        EntitySnapshot::Chapter(_) | EntitySnapshot::Series(_) => return None,
    })
}

fn review_of(snapshot: &EntitySnapshot) -> Option<(ReviewTarget, ReviewStatus)> {
    match snapshot {
        EntitySnapshot::Region(region) => {
            Some((ReviewTarget::Region(region.id()), region.review().status()))
        }
        EntitySnapshot::Note(note) => Some((ReviewTarget::Note(note.id()), note.review().status())),
        EntitySnapshot::Page(page) => {
            let status = page
                .no_lettering()
                .map_or(ReviewStatus::Pending, |revision| ReviewStatus::Approved {
                    revision,
                });
            Some((ReviewTarget::Page(page.id()), status))
        }
        _ => None,
    }
}

fn field_marks(snapshot: &EntitySnapshot) -> Vec<FieldMark> {
    match snapshot {
        EntitySnapshot::Region(region) => region_fields(region).to_vec(),
        EntitySnapshot::Panel(panel) => panel_fields(panel).to_vec(),
        EntitySnapshot::Note(note) => note_fields(note).to_vec(),
        // La banda de una página no la propone ninguna etapa.
        _ => Vec::new(),
    }
}

/// Aplica los efectos derivados de lo escrito hasta ahora en la confirmación.
/// Devuelve los elementos cuya revisión se retiró.
pub(crate) fn settle(
    writer: &mut ChapterWriter<'_>,
    net: &NetChanges<'_>,
    settings: Settings,
) -> Result<Vec<ReviewTarget>, StoreError> {
    let mut withdrawn = Vec::new();
    let mut notes: BTreeSet<NoteId> = net.notes().collect();
    for page in net.pages() {
        let Some(content) = writer.page_content(page)? else {
            continue;
        };
        let panels: Vec<&Panel> = content.panels.iter().collect();
        let panels_before = net.panels_before(page, &panels);
        for region in &content.regions {
            // La viñeta de una región también depende de las demás viñetas.
            if panels_before.is_none() && !net.touches_region(region.id()) {
                continue;
            }
            let site = RegionSite {
                page: &content.page,
                panels: &panels,
                region,
            };
            mark_stale(writer, region, &stale_region_fields(settings, site))?;
            // Una revisión que puso este mismo cambio ya se comprobó, o se
            // compara con la escena al deshacer.
            let changed = region.review().status() != ReviewStatus::Pending
                && net.region_before(region).is_some_and(|before| {
                    let before_site = RegionSite {
                        page: &content.page,
                        panels: panels_before.as_deref().unwrap_or(&panels),
                        region: before,
                    };
                    before.review() == region.review()
                        && region_entries(settings, before_site) != region_entries(settings, site)
                });
            if changed {
                withdrawn.push(ReviewTarget::Region(region.id()));
            }
        }
        if content.page.no_lettering().is_some() && has_publishable_regions(&content) {
            withdrawn.push(ReviewTarget::Page(page));
        }
        notes.extend(
            writer
                .notes_on_page(page)?
                .iter()
                .filter(|note| {
                    net.touches_region(note.origin_region_id())
                        || net.touches_region(note.anchor().value().region_id())
                })
                .map(CulturalNote::id),
        );
    }
    for id in notes {
        let Some(note) = writer.note(id)? else {
            continue;
        };
        if note.review().status() == ReviewStatus::Pending {
            continue;
        }
        let Some(before) = net.note_before(&note) else {
            continue;
        };
        if before.review() != note.review() {
            continue;
        }
        let origin = writer.region(note.origin_region_id())?;
        let anchor = writer.region(note.anchor().value().region_id())?;
        let anchor_before = writer.region(before.anchor().value().region_id())?;
        let now = NoteSite {
            note: &note,
            origin: origin.as_ref(),
            anchor: anchor.as_ref(),
        };
        let previous = NoteSite {
            note: before,
            origin: origin.as_ref().and_then(|region| net.region_before(region)),
            anchor: anchor_before
                .as_ref()
                .and_then(|region| net.region_before(region)),
        };
        if note_entries(settings, previous) != note_entries(settings, now) {
            withdrawn.push(ReviewTarget::Note(id));
        }
    }
    for target in &withdrawn {
        withdraw(writer, *target)?;
    }
    Ok(withdrawn)
}

/// Lo que hay que poner al día cuando cambia el contexto de las traducciones.
pub(crate) struct Outdated<'a> {
    /// Regiones con sus campos obsoletos, para actualizar sus incidencias.
    regions: Vec<(&'a TextRegion, Vec<StaleField>)>,
    notes: Vec<NoteId>,
}

impl Outdated<'_> {
    pub(crate) fn is_empty(&self) -> bool {
        self.regions.is_empty() && self.notes.is_empty()
    }
}

/// Regiones cuyas incidencias de obsolescencia no están al día. Con
/// `new_context`, si acaba de cambiar el contexto de las traducciones, también
/// las regiones y las notas revisadas que tienen un texto automático obsoleto,
/// aunque el editor lo aceptara así: lo aceptó para el contexto anterior
/// (§4.4).
pub(crate) fn outdated_marks(
    content: &ChapterContent,
    settings: Settings,
    new_context: bool,
) -> Outdated<'_> {
    let mut regions = Vec::new();
    for page in &content.pages {
        let panels: Vec<&Panel> = page.panels.iter().collect();
        for region in &page.regions {
            let site = RegionSite {
                page: &page.page,
                panels: &panels,
                region,
            };
            let stale = stale_region_fields(settings, site);
            let accepted =
                region.review().status() != ReviewStatus::Pending && has_stale_proposal(&stale);
            if has_other_marks(region, &stale) || (new_context && accepted) {
                regions.push((region, stale));
            }
        }
    }
    let notes = content
        .notes
        .iter()
        .filter(|note| new_context && note.review().status() != ReviewStatus::Pending)
        .filter(|note| has_stale_proposal(&stale_note_fields(settings, note_site(content, note))))
        .map(CulturalNote::id)
        .collect();
    Outdated { regions, notes }
}

/// Pone al día las marcas de todo el capítulo y retira las revisiones de lo
/// que devuelve [`outdated_marks`]: una revisión se guarda con las marcas al
/// día, así que cambió la vigencia de sus entradas. Hace falta cuando cambia
/// el contexto de las traducciones (§4.4), que leen todas las regiones. No
/// cambia ninguna huella salvo la de `export`: no da trabajo a ninguna etapa.
pub(crate) fn settle_marks(
    writer: &mut ChapterWriter<'_>,
    outdated: &Outdated<'_>,
) -> Result<(), StoreError> {
    for (region, stale) in &outdated.regions {
        mark_stale(writer, region, stale)?;
        if region.review().status() != ReviewStatus::Pending {
            withdraw(writer, ReviewTarget::Region(region.id()))?;
        }
    }
    for note in &outdated.notes {
        withdraw(writer, ReviewTarget::Note(*note))?;
    }
    Ok(())
}

/// Incidencias de obsolescencia que corresponden a una región.
fn stale_issues(stale: &[StaleField]) -> [(Issue, bool); 2] {
    [
        (
            Issue::StaleHumanField,
            stale.iter().any(|field| field.human),
        ),
        (
            Issue::StaleTranslation,
            stale.iter().any(|field| !field.human),
        ),
    ]
}

/// Las incidencias guardadas no corresponden a los campos obsoletos.
pub(crate) fn has_other_marks(region: &TextRegion, stale: &[StaleField]) -> bool {
    stale_issues(stale)
        .iter()
        .any(|(issue, present)| region.issues().contains(issue) != *present)
}

fn mark_stale(
    writer: &mut ChapterWriter<'_>,
    region: &TextRegion,
    stale: &[StaleField],
) -> Result<(), StoreError> {
    if !has_other_marks(region, stale) {
        return Ok(());
    }
    writer.derive_region(region.id(), |region| {
        for (issue, present) in stale_issues(stale) {
            if present {
                region.issues_mut().insert(issue);
            } else {
                region.issues_mut().remove(&issue);
            }
        }
        Ok(())
    })
}

// ---------------------------------------------------------------------------
// Unidades que vuelven a proponer un campo

/// Deja por repetir las unidades que producen los campos que vuelven a admitir
/// propuestas (§4.4). Una local queda `Pending`. Una remota queda obsoleta de
/// forma permanente, sin huella de entradas: solo un relanzamiento explícito
/// la envía (§5.1).
///
/// Al deshacer o rehacer, `since` es la edición original. Una unidad que se
/// confirmó antes conserva lo que propuso en el campo; una posterior propuso
/// algo que el campo protegido rechazó, y hay que repetirla. Una remota no se
/// deja obsoleta si el campo recupera un valor que propuso ella: repetirla
/// tiene coste, y ese valor ya se marca si cambiaron sus entradas.
///
/// Al deshacer, el almacén ya repuso las unidades que cambió el comando: no
/// se vuelven a invalidar, porque su confirmación es anterior a él.
///
/// También se repite la detección de una página cuyo conflicto pendiente se
/// descartó sin resolver: es lo único que recupera sus propuestas. Y se repite
/// el orden de una página que pierde o recupera una viñeta automática: cualquier
/// región, aunque no fuera suya, puede pasar a otra. Al deshacer solo hace falta si
/// se ordenó después de la edición original.
pub(crate) fn reopen_producers(
    writer: &mut ChapterWriter<'_>,
    net: &NetChanges<'_>,
    since: Option<ProjectRevision>,
) -> Result<(), StoreError> {
    let fields = net.reopened_fields();
    let lost = writer.lost_detections();
    let reordered = net.pages_with_other_panels();
    let repeated: BTreeSet<UnitKey> = [
        (StageKind::Detect, &lost.regions),
        (StageKind::PanelsOrder, &lost.panels),
    ]
    .into_iter()
    .flat_map(|(stage, pages)| {
        pages
            .iter()
            .map(move |page| UnitKey::new(stage, UnitScope::Page(*page)))
    })
    .collect();
    if fields.is_empty() && repeated.is_empty() && reordered.is_empty() {
        return Ok(());
    }
    let units = writer.units()?;
    let mut producers: BTreeSet<UnitKey> = reordered
        .into_iter()
        .map(|page| UnitKey::new(StageKind::PanelsOrder, UnitScope::Page(page)))
        .collect();
    for (element, mark) in fields {
        let key = producer(writer, &units, element, mark.field)?;
        producers.extend(key.filter(|key| !(key.stage.is_remote() && mark.proposed)));
    }
    for unit in &units {
        let key = UnitKey::new(unit.state.stage, unit.state.scope.clone());
        let rejected =
            || producers.contains(&key) && since.is_none_or(|since| unit.revision > since);
        if !repeated.contains(&key) && !rejected() {
            continue;
        }
        let status = if !key.stage.is_remote() {
            UnitStatus::Pending
        } else {
            match unit.state.status {
                UnitStatus::Current | UnitStatus::Stale => UnitStatus::Stale,
                UnitStatus::Skipped => UnitStatus::Skipped,
                // Sin un resultado no hay nada que dejar obsoleto. Un intento
                // incierto sigue siéndolo.
                UnitStatus::Pending | UnitStatus::Failed | UnitStatus::Uncertain => continue,
            }
        };
        writer.put_unit_state(&key.state(status, None), &unit.outputs, unit.result)?;
    }
    Ok(())
}

/// Unidad que propone un campo, si alguna lo hace (§5).
fn producer(
    writer: &ChapterWriter<'_>,
    units: &[StoredUnit],
    element: ElementRef,
    field: EditorialField,
) -> Result<Option<UnitKey>, StoreError> {
    let (page, scope) = match element {
        ElementRef::Region(id) => {
            let region = writer.region(id)?;
            (region.map(|region| region.page_id()), UnitScope::Region(id))
        }
        ElementRef::Panel(id) => {
            let page = writer.panel(id)?.map(|panel| panel.page_id());
            return Ok(page.map(|page| UnitKey::new(StageKind::PanelsOrder, UnitScope::Page(page))));
        }
        ElementRef::Note(id) => {
            let Some(note) = writer.note(id)? else {
                return Ok(None);
            };
            let origin = writer.region(note.origin_region_id())?;
            (
                origin.map(|region| region.page_id()),
                UnitScope::Chapter(note.chapter_id()),
            )
        }
        ElementRef::Page(_) | ElementRef::Patch(_) => return Ok(None),
    };
    let Some(page) = page else {
        return Ok(None);
    };
    let batch = || {
        units
            .iter()
            .find(|unit| {
                unit.state.stage == StageKind::Translate
                    && matches!(&unit.state.scope, UnitScope::Batch(pages) if pages.contains(&page))
            })
            .map(|unit| UnitKey::new(StageKind::Translate, unit.state.scope.clone()))
    };
    let stage = match field {
        EditorialField::Geometry => {
            return Ok(Some(UnitKey::new(StageKind::Detect, UnitScope::Page(page))));
        }
        EditorialField::Panel => {
            return Ok(Some(UnitKey::new(
                StageKind::PanelsOrder,
                UnitScope::Page(page),
            )));
        }
        EditorialField::SfxAnchor => {
            return Ok(Some(UnitKey::new(
                StageKind::SfxAnchor,
                UnitScope::Page(page),
            )));
        }
        EditorialField::Translation
        | EditorialField::Speaker
        | EditorialField::Register
        | EditorialField::Term
        | EditorialField::Explanation => return Ok(batch()),
        EditorialField::TextMask => StageKind::Detect,
        EditorialField::BubbleMask => StageKind::BubbleSeg,
        EditorialField::Kind | EditorialField::Background => StageKind::Classify,
        EditorialField::SourceText => StageKind::Ocr,
        EditorialField::Anchor | EditorialField::Disposition => StageKind::ResolveNotes,
        _ => return Ok(None),
    };
    Ok(Some(UnitKey::new(stage, scope)))
}
