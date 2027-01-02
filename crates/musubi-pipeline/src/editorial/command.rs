//! Comandos del editor y su aplicación en una transacción (§4.3, §4.4).

use musubi_domain::reconcile::ConflictResolution;
use musubi_domain::{
    AssetRef, AssetRole, BackgroundTreatment, ChapterContent, CharacterId, CleanPatch,
    CulturalNote, EditorialField, EditorialText, ElementRef, Fingerprint, MaskExtent, MaskQuality,
    MaskRef, NoteAnchor, NoteBandPosition, NoteDestination, NoteDisposition, NoteId, PageContent,
    PageId, Panel, PanelId, PatchId, Point, RegionGeometry, RegionId, RegionKind, Register,
    TextRegion, Tracked,
};
use musubi_store::{ChapterWriter, PublishedAsset, StoreError, SystemIdGenerator};

use super::inputs::{
    NoteSite, RegionSite, Settings, field_tag, note_inputs, panel_inputs, region_inputs,
};
use crate::patches::{patch_action, patch_mask};

/// Acción sobre un campo obligatorio.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldEdit<T> {
    /// Fija el valor como decisión del editor.
    Set(T),
    /// Confirma o adopta el valor visible con las entradas actuales.
    Confirm,
    /// Vuelve a admitir propuestas. Un valor humano sigue visible hasta que
    /// una lo reemplace.
    Reactivate,
}

/// Acción sobre un campo opcional.
#[derive(Debug, Clone, PartialEq)]
pub enum OptionalFieldEdit<T> {
    Set(T),
    /// Registra que el editor no quiere ningún valor.
    Clear,
    /// Confirma el valor o el descarte visible con las entradas actuales.
    Confirm,
    Reactivate,
}

/// Máscara que pinta el editor, ya publicada con
/// [`musubi_store::AssetStore::publish`]. El comando la registra.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditedMask {
    pub asset: PublishedAsset,
    pub extent: MaskExtent,
}

/// Qué hace un parche nuevo en los píxeles de su máscara (§4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditedPatch {
    /// Devuelve los de la imagen original.
    Restore,
    /// Pone los de un PNG de 8 bits, ya publicado, del tamaño de lo que cubre la máscara y
    /// en gris o RGB, como la imagen de la página.
    Paint(PublishedAsset),
}

#[derive(Debug, Clone, PartialEq)]
pub enum RegionEdit {
    Geometry(FieldEdit<RegionGeometry>),
    Kind(FieldEdit<RegionKind>),
    Background(OptionalFieldEdit<BackgroundTreatment>),
    Panel(OptionalFieldEdit<PanelId>),
    TextMask(OptionalFieldEdit<EditedMask>),
    BubbleMask(OptionalFieldEdit<EditedMask>),
    SourceText(OptionalFieldEdit<EditorialText>),
    Translation(OptionalFieldEdit<EditorialText>),
    Speaker(OptionalFieldEdit<CharacterId>),
    Register(OptionalFieldEdit<Register>),
    SfxAnchor(OptionalFieldEdit<Point>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum NoteEdit {
    Term(FieldEdit<EditorialText>),
    Explanation(FieldEdit<EditorialText>),
    Anchor(FieldEdit<NoteAnchor>),
    Disposition(FieldEdit<NoteDisposition>),
    Destination(OptionalFieldEdit<NoteDestination>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum PageEdit {
    /// Orden relativo de las regiones que fija el editor. Vacío lo retira.
    RegionSequence(Vec<RegionId>),
    PanelSequence(Vec<PanelId>),
    NoteBand(OptionalFieldEdit<NoteBandPosition>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewAction {
    /// Marca el elemento como revisado, sin aprobarlo.
    MarkReviewed,
    Approve,
}

/// Comando del editor. Los ajustes del capítulo no están aquí.
#[derive(Debug, Clone, PartialEq)]
pub enum EditorialCommand {
    EditRegion {
        region: RegionId,
        edit: RegionEdit,
    },
    /// Geometría de una viñeta.
    EditPanel {
        panel: PanelId,
        geometry: FieldEdit<RegionGeometry>,
    },
    EditPage {
        page: PageId,
        edit: PageEdit,
    },
    EditNote {
        note: NoteId,
        edit: NoteEdit,
    },
    CreateRegion {
        page: PageId,
        geometry: RegionGeometry,
        kind: RegionKind,
    },
    CreatePanel {
        page: PageId,
        geometry: RegionGeometry,
    },
    /// Añade un parche al arte limpio de la página, después de los que ya tiene. Falla con
    /// [`crate::PipelineError::Patch`] si `clean` no podría aplicarlo.
    CreatePatch {
        page: PageId,
        mask: EditedMask,
        patch: EditedPatch,
    },
    /// Confirma que un parche de otra imagen sirve para la que tiene ahora la página.
    ConfirmPatch(PatchId),
    /// Deja de aplicar un parche. Conserva su puesto en el orden.
    ArchivePatch(PatchId),
    /// Archiva una región con las notas que origina o ancla y la quita de la
    /// secuencia manual. Si su página ya se ha detectado, queda descartada:
    /// absorbe las detecciones que coinciden con ella hasta que se restaure.
    /// No queda descartada si el detector la había dividido: aparecen los
    /// textos que encontró dentro al repetir la detección.
    ArchiveRegion(RegionId),
    /// Descarta una viñeta. Sus regiones quedan sin viñeta y se vuelven a
    /// asociar al repetir `panels_order`. Absorbe las detecciones que
    /// coinciden con ella hasta que se restaure.
    ArchivePanel(PanelId),
    /// Restaura un elemento archivado. Se registra en el historial del
    /// proyecto, pero **no entra en la pila de deshacer** (§4.4): es la salida
    /// cuando deshacer se detiene porque el pipeline archivó el elemento. Se
    /// revierte archivándolo de nuevo.
    RestoreRegion(RegionId),
    RestorePanel(PanelId),
    RestoreNote(NoteId),
    RestorePatch(PatchId),
    /// Resuelve el conflicto de reconciliación al que pertenece la región.
    ResolveRegionConflict {
        region: RegionId,
        resolution: ConflictResolution,
    },
    ResolvePanelConflict {
        panel: PanelId,
        resolution: ConflictResolution,
    },
    /// Revisa o aprueba una región. `revision` es la que vio el editor
    /// ([`crate::Orchestrator::review_states`]).
    ReviewRegion {
        region: RegionId,
        action: ReviewAction,
        revision: Fingerprint,
    },
    ReviewNote {
        note: NoteId,
        action: ReviewAction,
        revision: Fingerprint,
    },
    /// Confirma que una página se publica sin rotulación.
    ConfirmNoLettering {
        page: PageId,
        revision: Fingerprint,
    },
}

impl<T> FieldEdit<T> {
    fn verb(&self) -> &'static str {
        match self {
            Self::Set(_) => "set",
            Self::Confirm => "confirm",
            Self::Reactivate => "reactivate",
        }
    }
}

impl<T> OptionalFieldEdit<T> {
    fn verb(&self) -> &'static str {
        match self {
            Self::Set(_) => "set",
            Self::Clear => "clear",
            Self::Confirm => "confirm",
            Self::Reactivate => "reactivate",
        }
    }
}

impl RegionEdit {
    fn parts(&self) -> (EditorialField, &'static str) {
        match self {
            Self::Geometry(edit) => (EditorialField::Geometry, edit.verb()),
            Self::Kind(edit) => (EditorialField::Kind, edit.verb()),
            Self::Background(edit) => (EditorialField::Background, edit.verb()),
            Self::Panel(edit) => (EditorialField::Panel, edit.verb()),
            Self::TextMask(edit) => (EditorialField::TextMask, edit.verb()),
            Self::BubbleMask(edit) => (EditorialField::BubbleMask, edit.verb()),
            Self::SourceText(edit) => (EditorialField::SourceText, edit.verb()),
            Self::Translation(edit) => (EditorialField::Translation, edit.verb()),
            Self::Speaker(edit) => (EditorialField::Speaker, edit.verb()),
            Self::Register(edit) => (EditorialField::Register, edit.verb()),
            Self::SfxAnchor(edit) => (EditorialField::SfxAnchor, edit.verb()),
        }
    }
}

impl NoteEdit {
    fn parts(&self) -> (EditorialField, &'static str) {
        match self {
            Self::Term(edit) => (EditorialField::Term, edit.verb()),
            Self::Explanation(edit) => (EditorialField::Explanation, edit.verb()),
            Self::Anchor(edit) => (EditorialField::Anchor, edit.verb()),
            Self::Disposition(edit) => (EditorialField::Disposition, edit.verb()),
            Self::Destination(edit) => (EditorialField::Destination, edit.verb()),
        }
    }
}

impl PageEdit {
    fn parts(&self) -> (EditorialField, &'static str) {
        match self {
            Self::RegionSequence(_) => (EditorialField::RegionSequence, "set"),
            Self::PanelSequence(_) => (EditorialField::PanelSequence, "set"),
            Self::NoteBand(edit) => (EditorialField::NoteBand, edit.verb()),
        }
    }
}

const fn resolution_name(resolution: ConflictResolution) -> &'static str {
    match resolution {
        ConflictResolution::KeepExisting => "keep",
        ConflictResolution::AcceptDetections => "accept",
    }
}

const fn review_name(action: ReviewAction) -> &'static str {
    match action {
        ReviewAction::MarkReviewed => "mark_reviewed",
        ReviewAction::Approve => "approve",
    }
}

impl EditorialCommand {
    /// Nombre técnico con el que se guarda en el historial, por ejemplo
    /// `edit.region.translation.set`.
    pub fn name(&self) -> String {
        let field = |element: &str, (field, verb): (EditorialField, &str)| {
            format!("edit.{element}.{}.{verb}", field_tag(field))
        };
        match self {
            Self::EditRegion { edit, .. } => field("region", edit.parts()),
            Self::EditPanel { geometry, .. } => {
                field("panel", (EditorialField::Geometry, geometry.verb()))
            }
            Self::EditPage { edit, .. } => field("page", edit.parts()),
            Self::EditNote { edit, .. } => field("note", edit.parts()),
            Self::CreateRegion { .. } => "edit.region.create".to_owned(),
            Self::CreatePanel { .. } => "edit.panel.create".to_owned(),
            Self::CreatePatch { .. } => "edit.patch.create".to_owned(),
            Self::ConfirmPatch(_) => "edit.patch.confirm".to_owned(),
            Self::ArchivePatch(_) => "edit.patch.archive".to_owned(),
            Self::ArchiveRegion(_) => "edit.region.archive".to_owned(),
            Self::ArchivePanel(_) => "edit.panel.archive".to_owned(),
            Self::RestoreRegion(_) => "edit.region.restore".to_owned(),
            Self::RestorePanel(_) => "edit.panel.restore".to_owned(),
            Self::RestoreNote(_) => "edit.note.restore".to_owned(),
            Self::RestorePatch(_) => "edit.patch.restore".to_owned(),
            Self::ResolveRegionConflict { resolution, .. } => {
                format!("edit.region.conflict.{}", resolution_name(*resolution))
            }
            Self::ResolvePanelConflict { resolution, .. } => {
                format!("edit.panel.conflict.{}", resolution_name(*resolution))
            }
            Self::ReviewRegion { action, .. } => format!("review.region.{}", review_name(*action)),
            Self::ReviewNote { action, .. } => format!("review.note.{}", review_name(*action)),
            Self::ConfirmNoLettering { .. } => "review.page.no_lettering".to_owned(),
        }
    }

    /// Elemento sobre el que actúa.
    pub fn element(&self) -> ElementRef {
        match self {
            Self::EditRegion { region, .. }
            | Self::ArchiveRegion(region)
            | Self::RestoreRegion(region)
            | Self::ResolveRegionConflict { region, .. }
            | Self::ReviewRegion { region, .. } => ElementRef::Region(*region),
            Self::EditPanel { panel, .. }
            | Self::ArchivePanel(panel)
            | Self::RestorePanel(panel)
            | Self::ResolvePanelConflict { panel, .. } => ElementRef::Panel(*panel),
            Self::EditPage { page, .. }
            | Self::CreateRegion { page, .. }
            | Self::CreatePanel { page, .. }
            | Self::CreatePatch { page, .. }
            | Self::ConfirmNoLettering { page, .. } => ElementRef::Page(*page),
            Self::EditNote { note, .. }
            | Self::RestoreNote(note)
            | Self::ReviewNote { note, .. } => ElementRef::Note(*note),
            Self::ConfirmPatch(patch) | Self::ArchivePatch(patch) | Self::RestorePatch(patch) => {
                ElementRef::Patch(*patch)
            }
        }
    }

    pub(crate) const fn is_restore(&self) -> bool {
        matches!(
            self,
            Self::RestoreRegion(_)
                | Self::RestorePanel(_)
                | Self::RestoreNote(_)
                | Self::RestorePatch(_)
        )
    }
}

// ---------------------------------------------------------------------------
// Aplicación

/// Aplica la acción a un campo obligatorio y registra las entradas vigentes,
/// que calcula `inputs` con el valor ya aplicado.
macro_rules! edit_field {
    ($entity:ident, $editor:ident, $edit:expr, $inputs:expr) => {
        match $edit {
            FieldEdit::Reactivate => {
                let _ = $entity.$editor().reenable_proposals();
            }
            edit => {
                if let FieldEdit::Set(value) = edit {
                    $entity.$editor().set_by_human(value, None);
                }
                let inputs = $inputs(&*$entity);
                $entity.$editor().confirm_by_human(inputs);
            }
        }
    };
}

/// Como `edit_field`, para un campo opcional.
macro_rules! edit_optional {
    ($entity:ident, $editor:ident, $edit:expr, $inputs:expr) => {
        match $edit {
            OptionalFieldEdit::Reactivate => {
                let _ = $entity.$editor().reenable_proposals();
            }
            edit => {
                match edit {
                    OptionalFieldEdit::Set(value) => $entity.$editor().set_by_human(value, None),
                    OptionalFieldEdit::Clear => $entity.$editor().clear_by_human(None),
                    OptionalFieldEdit::Confirm | OptionalFieldEdit::Reactivate => {}
                }
                let inputs = $inputs(&*$entity);
                $entity.$editor().confirm_by_human(inputs)?;
            }
        }
    };
}

/// Aplica un comando que no es de revisión. `content` se leyó antes de la
/// transacción: solo valen las páginas de los alcances del comando, cuya
/// revisión ya se ha comprobado, y sus notas.
pub(crate) fn apply(
    writer: &mut ChapterWriter<'_>,
    command: &EditorialCommand,
    content: &ChapterContent,
    settings: Settings,
) -> Result<(), StoreError> {
    match command {
        EditorialCommand::EditRegion { region, edit } => {
            edit_region(writer, *region, edit, content, settings)
        }
        EditorialCommand::EditPanel { panel, geometry } => {
            let page = writer
                .panel(*panel)?
                .map(|panel| panel.page_id())
                .and_then(|id| content.pages.iter().find(|page| page.page.id() == id))
                .ok_or(StoreError::NotFound {
                    entity: "la viñeta",
                })?;
            writer.update_panel(*panel, |panel| {
                edit_field!(panel, geometry_mut, geometry.clone(), |_: &Panel| {
                    panel_inputs(&page.page, EditorialField::Geometry)
                });
                Ok(())
            })?;
            writer.renumber(page.page.id())
        }
        EditorialCommand::EditPage { page, edit } => {
            writer.update_page(*page, |page| {
                match edit {
                    PageEdit::RegionSequence(sequence) => {
                        page.set_region_sequence_by_human(sequence.clone());
                    }
                    PageEdit::PanelSequence(sequence) => {
                        page.set_panel_sequence_by_human(sequence.clone());
                    }
                    PageEdit::NoteBand(edit) => {
                        edit_optional!(page, note_band_mut, edit.clone(), |_| None);
                    }
                }
                Ok(())
            })?;
            writer.renumber(*page)
        }
        EditorialCommand::EditNote { note, edit } => edit_note(writer, *note, edit, content),
        EditorialCommand::CreateRegion {
            page,
            geometry,
            kind,
        } => {
            let site = page_content(content, *page)?;
            let panels: Vec<&Panel> = site.panels.iter().collect();
            let mut region = TextRegion::new(
                RegionId::generate(&mut SystemIdGenerator::new()?),
                *page,
                Tracked::human(geometry.clone(), None),
                Tracked::human(*kind, None),
                0,
            )?;
            let inputs = |region: &TextRegion, field| {
                let site = RegionSite {
                    page: &site.page,
                    panels: &panels,
                    region,
                };
                region_inputs(settings, site, field)
            };
            let geometry_inputs = inputs(&region, EditorialField::Geometry);
            region.geometry_mut().confirm_by_human(geometry_inputs);
            let kind_inputs = inputs(&region, EditorialField::Kind);
            region.kind_mut().confirm_by_human(kind_inputs);
            writer.put_region(&region)?;
            writer.renumber(*page)
        }
        EditorialCommand::CreatePanel { page, geometry } => {
            let site = page_content(content, *page)?;
            let inputs = panel_inputs(&site.page, EditorialField::Geometry);
            writer.put_panel(&Panel::new(
                PanelId::generate(&mut SystemIdGenerator::new()?),
                *page,
                Tracked::human(geometry.clone(), inputs),
                0,
            ))?;
            writer.renumber(*page)
        }
        EditorialCommand::CreatePatch { page, mask, patch } => {
            let page = page_content(content, *page)?;
            writer.confirm_asset(&mask.asset)?;
            if let EditedPatch::Paint(asset) = patch {
                writer.confirm_asset(asset)?;
            }
            writer.put_patch(&CleanPatch {
                id: PatchId::generate(&mut SystemIdGenerator::new()?),
                page_id: page.page.id(),
                source_hash: page.page.source().fingerprint,
                mask: patch_mask(mask),
                action: patch_action(patch),
            })
        }
        EditorialCommand::ConfirmPatch(id) => {
            let patch = writer.patch(*id)?.ok_or(StoreError::NotFound {
                entity: "el parche",
            })?;
            let source = page_content(content, patch.page_id)?.page.source();
            writer.update_patch(*id, |patch| {
                patch.source_hash = source.fingerprint;
                Ok(())
            })
        }
        EditorialCommand::ArchivePatch(patch) => writer.archive_patch(*patch),
        EditorialCommand::RestorePatch(patch) => writer.restore_patch(*patch),
        EditorialCommand::ArchiveRegion(region) => writer.discard_region(*region).map(drop),
        EditorialCommand::ArchivePanel(panel) => writer.discard_panel(*panel),
        EditorialCommand::RestoreRegion(region) => writer.restore_region(*region),
        EditorialCommand::RestorePanel(panel) => writer.restore_panel(*panel),
        EditorialCommand::RestoreNote(note) => writer.restore_note(*note),
        EditorialCommand::ResolveRegionConflict { region, resolution } => writer
            .resolve_region_conflict(*region, *resolution, &mut SystemIdGenerator::new()?)
            .map(drop),
        EditorialCommand::ResolvePanelConflict { panel, resolution } => writer
            .resolve_panel_conflict(*panel, *resolution, &mut SystemIdGenerator::new()?)
            .map(drop),
        // Las aplica quien calcula la revisión vigente.
        EditorialCommand::ReviewRegion { .. }
        | EditorialCommand::ReviewNote { .. }
        | EditorialCommand::ConfirmNoLettering { .. } => Ok(()),
    }
}

fn page_content(content: &ChapterContent, id: PageId) -> Result<&PageContent, StoreError> {
    content
        .pages
        .iter()
        .find(|page| page.page.id() == id)
        .ok_or(StoreError::NotFound {
            entity: "la página",
        })
}

/// Registra la máscara y construye su referencia. Una máscara del editor
/// habilita la limpieza por su procedencia (§6.4).
fn mask_edit(
    writer: &mut ChapterWriter<'_>,
    edit: &OptionalFieldEdit<EditedMask>,
    role: AssetRole,
) -> Result<OptionalFieldEdit<MaskRef>, StoreError> {
    Ok(match edit {
        OptionalFieldEdit::Set(mask) => {
            writer.confirm_asset(&mask.asset)?;
            OptionalFieldEdit::Set(MaskRef {
                asset: AssetRef {
                    page_id: mask.asset.page_id(),
                    role,
                    fingerprint: mask.asset.fingerprint(),
                },
                extent: mask.extent,
                quality: MaskQuality::Usable,
            })
        }
        OptionalFieldEdit::Clear => OptionalFieldEdit::Clear,
        OptionalFieldEdit::Confirm => OptionalFieldEdit::Confirm,
        OptionalFieldEdit::Reactivate => OptionalFieldEdit::Reactivate,
    })
}

fn edit_region(
    writer: &mut ChapterWriter<'_>,
    id: RegionId,
    edit: &RegionEdit,
    content: &ChapterContent,
    settings: Settings,
) -> Result<(), StoreError> {
    let page = content
        .pages
        .iter()
        .find(|page| page.regions.iter().any(|region| region.id() == id))
        .ok_or(StoreError::NotFound {
            entity: "la región",
        })?;
    let panels: Vec<&Panel> = page.panels.iter().collect();
    let (field, _) = edit.parts();
    let inputs = |region: &TextRegion| {
        let site = RegionSite {
            page: &page.page,
            panels: &panels,
            region,
        };
        region_inputs(settings, site, field)
    };
    let mask = match edit {
        RegionEdit::TextMask(edit) => Some(mask_edit(writer, edit, AssetRole::TextMask)?),
        RegionEdit::BubbleMask(edit) => Some(mask_edit(writer, edit, AssetRole::BubbleMask)?),
        _ => None,
    };
    writer.update_region(id, |region| {
        match edit {
            RegionEdit::Geometry(edit) => {
                edit_field!(region, geometry_mut, edit.clone(), inputs);
            }
            RegionEdit::Kind(edit) => edit_field!(region, kind_mut, edit.clone(), inputs),
            RegionEdit::Background(edit) => {
                edit_optional!(region, background_mut, edit.clone(), inputs);
            }
            RegionEdit::Panel(edit) => edit_optional!(region, panel_id_mut, edit.clone(), inputs),
            RegionEdit::TextMask(_) => {
                if let Some(edit) = mask {
                    edit_optional!(region, text_mask_mut, edit, inputs);
                }
            }
            RegionEdit::BubbleMask(_) => {
                if let Some(edit) = mask {
                    edit_optional!(region, bubble_mask_mut, edit, inputs);
                }
            }
            RegionEdit::SourceText(edit) => {
                edit_optional!(region, source_text_mut, edit.clone(), inputs);
            }
            RegionEdit::Translation(edit) => {
                edit_optional!(region, translation_mut, edit.clone(), inputs);
            }
            RegionEdit::Speaker(edit) => edit_optional!(region, speaker_mut, edit.clone(), inputs),
            RegionEdit::Register(edit) => {
                edit_optional!(region, register_mut, edit.clone(), inputs);
            }
            RegionEdit::SfxAnchor(edit) => {
                edit_optional!(region, sfx_anchor_mut, edit.clone(), inputs);
            }
        }
        Ok(())
    })?;
    // La viñeta que fija o despeja el editor decide dónde se lee la región.
    if matches!(field, EditorialField::Geometry | EditorialField::Panel) {
        writer.renumber(page.page.id())?;
    }
    Ok(())
}

fn edit_note(
    writer: &mut ChapterWriter<'_>,
    id: NoteId,
    edit: &NoteEdit,
    content: &ChapterContent,
) -> Result<(), StoreError> {
    let (field, _) = edit.parts();
    let inputs = |note: &CulturalNote| {
        let site: NoteSite<'_> = super::inputs::note_site(content, note);
        note_inputs(site, field)
    };
    writer.update_note(id, |note| {
        match edit {
            NoteEdit::Term(edit) => edit_field!(note, term_mut, edit.clone(), inputs),
            NoteEdit::Explanation(edit) => {
                edit_field!(note, explanation_mut, edit.clone(), inputs);
            }
            NoteEdit::Anchor(edit) => edit_field!(note, anchor_mut, edit.clone(), inputs),
            NoteEdit::Disposition(edit) => {
                edit_field!(note, disposition_mut, edit.clone(), inputs);
            }
            NoteEdit::Destination(edit) => {
                edit_optional!(note, destination_override_mut, edit.clone(), inputs);
            }
        }
        Ok(())
    })
}

/// Notas activas que origina o ancla una región.
pub(crate) fn notes_of(
    content: &ChapterContent,
    region: RegionId,
) -> impl Iterator<Item = &CulturalNote> {
    content.notes.iter().filter(move |note| {
        note.origin_region_id() == region || note.anchor().value().region_id() == region
    })
}
