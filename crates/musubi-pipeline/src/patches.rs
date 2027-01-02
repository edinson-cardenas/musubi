//! Parches del editor sobre el arte limpio (§4.3, §4.4, §6.4).
//!
//! Se crean con [`EditorialCommand::CreatePatch`], a partir de una máscara y una pintura ya
//! publicadas, o con [`Orchestrator::fill_zone`], que rellena lo que marca el editor como lo
//! haría la limpieza. Los dos son el mismo comando, que se puede deshacer. Los aplica la
//! etapa `clean` la próxima vez que se ejecute.

use std::num::NonZeroUsize;

use musubi_domain::{
    AssetRef, AssetRole, ElementRef, MaskBitmap, MaskQuality, MaskRef, PageContent, PageId,
    PatchAction, StageKind, UnitScope,
};
use musubi_store::{
    Project, ProjectRevision, PublishedAsset, RevisionScope, Revisions, StoreError,
};

use crate::cancel::CancellationToken;
use crate::clean::{FilledZone, encode, fill_zone, read_paint};
use crate::editorial::{EditOutcome, EditedMask, EditedPatch, EditorialCommand, about};
use crate::error::{PatchFailure, PipelineError};
use crate::fingerprint::Planner;
use crate::images::PageImages;
use crate::mask::encode_mask;
use crate::orchestrator::Orchestrator;
use crate::region_input::read_mask_ref;
use crate::run::planned_cleaning;
use crate::stages::{StageError, StageInput};
use crate::unit::{UnitKey, UnitStates};
use crate::view;

/// Resultado de [`Orchestrator::fill_zone`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FillOutcome {
    pub edit: EditOutcome,
    /// Parte de la zona está protegida y se ha dejado como estaba.
    pub is_clipped: bool,
}

/// Referencia de la máscara de un parche.
pub(crate) fn patch_mask(mask: &EditedMask) -> MaskRef {
    MaskRef {
        asset: reference(&mask.asset, AssetRole::PatchMask),
        extent: mask.extent,
        quality: MaskQuality::Usable,
    }
}

pub(crate) fn patch_action(edit: &EditedPatch) -> PatchAction {
    match edit {
        EditedPatch::Restore => PatchAction::Restore,
        EditedPatch::Paint(asset) => PatchAction::Paint(reference(asset, AssetRole::PatchPaint)),
    }
}

fn reference(asset: &PublishedAsset, role: AssetRole) -> AssetRef {
    AssetRef {
        page_id: asset.page_id(),
        role,
        fingerprint: asset.fingerprint(),
    }
}

fn missing_page(page: PageId) -> PipelineError {
    let entity = "la página";
    about(ElementRef::Page(page), StoreError::NotFound { entity })
}

impl Orchestrator {
    /// Rellena lo que marca `zone` en una página, por ejemplo un defecto del escaneo, una
    /// marca de agua o un sello, y lo guarda como un parche que pinta (§6.4). No busca esas
    /// marcas: solo cambia lo que se le indica, y nunca una zona protegida.
    ///
    /// Usa el relleno de la limpieza, así que un fondo plano o un degradado no necesitan
    /// modelo. `seen` son las revisiones de la lectura sobre la que decidió el editor, como
    /// en [`Self::edit`]; si la página cambia durante el relleno, no guarda nada.
    ///
    /// Bloquea mientras rellena. Desde código asíncrono debe llamarse en `spawn_blocking`.
    pub fn fill_zone(
        &self,
        project: &mut Project,
        page: PageId,
        zone: &MaskBitmap,
        seen: &Revisions,
        cancel: &CancellationToken,
    ) -> Result<FillOutcome, PipelineError> {
        let _span = tracing::debug_span!("pipeline.fill_zone", page = %page).entered();
        // `edit` lo vuelve a comprobar. Aquí evita un relleno que no se podría guardar.
        let scope = RevisionScope::Page(page);
        let Some(current) = project.revisions()?.get(scope) else {
            return Err(missing_page(page));
        };
        if seen.get(scope) != Some(current) {
            return Err(StoreError::ScopeConflict {
                scope,
                expected: seen.get(scope).map_or(0, ProjectRevision::get),
                current: current.get(),
            }
            .into());
        }
        let inpainter = self
            .registry()
            .inpainter()
            .ok_or(PatchFailure::from(StageError::ModelUnavailable))?;
        let FilledZone {
            area,
            paint,
            is_clipped,
        } = self.with_page(project, page, cancel, |input, page| {
            fill_zone(input, page, inpainter, zone)
        })?;
        let extent = area.extent();
        let mask = encode_mask(&area)
            .map_err(StageError::Adapter)
            .map_err(PatchFailure::from)?;
        let paint = encode(paint).map_err(PatchFailure::from)?;
        let assets = project.assets();
        let command = EditorialCommand::CreatePatch {
            page,
            mask: EditedMask {
                asset: assets.publish(page, &mask)?,
                extent,
            },
            patch: EditedPatch::Paint(assets.publish(page, &paint)?),
        };
        if cancel.is_cancelled() {
            return Err(PipelineError::Cancelled);
        }
        let edit = self.edit(project, &command, seen)?;
        Ok(FillOutcome { edit, is_clipped })
    }

    /// Comprueba que `clean` podrá aplicar un parche a la imagen vigente. Si no, su página
    /// fallaría en cada ejecución hasta que se archivara.
    pub(crate) fn check_patch(
        &self,
        project: &Project,
        page: PageId,
        mask: &MaskRef,
        action: &PatchAction,
    ) -> Result<(), PipelineError> {
        self.with_page(project, page, &CancellationToken::new(), |input, page| {
            let size = page.page.dimensions().work();
            let bits = read_mask_ref(input, mask, size).map_err(|_| PatchFailure::InvalidMask)?;
            if bits.count_set() == 0 {
                return Err(PatchFailure::EmptyZone);
            }
            let PatchAction::Paint(asset) = action else {
                return Ok(());
            };
            let paint = read_paint(input, asset, mask.extent, size)
                .map_err(|_| PatchFailure::InvalidPaint)?;
            let image = input.page_image(page.page.id())?;
            if paint.format() == image.format() {
                Ok(())
            } else {
                Err(PatchFailure::InvalidPaint)
            }
        })
    }

    /// Ejecuta `work` con lo mismo que recibiría `clean` en esa página.
    fn with_page<T>(
        &self,
        project: &Project,
        page: PageId,
        cancel: &CancellationToken,
        work: impl FnOnce(&StageInput<'_>, &PageContent) -> Result<T, PatchFailure>,
    ) -> Result<T, PipelineError> {
        let (snapshot, stored) = view::read(project)?;
        let content = &snapshot.content;
        let found = content
            .pages
            .iter()
            .find(|found| found.page.id() == page)
            .ok_or_else(|| missing_page(page))?;
        let states = UnitStates::new(stored, |_| true);
        let planner = Planner::new(content, &snapshot.series, self.config(), &states);
        let unit = UnitKey::new(StageKind::Clean, UnitScope::Page(page));
        let input_key = planner.input_key(&unit).ok_or(PipelineError::NoPages)?;
        let images = PageImages::new(project.asset_reader()?, NonZeroUsize::MIN);
        let input = StageInput {
            unit: &unit,
            input_key,
            chapter: content,
            conflicts: &snapshot.conflicts,
            series: &snapshot.series,
            config: self.config(),
            dependencies: &[],
            cancel,
            authorization: None,
            cleaning: &planned_cleaning(&planner, &unit),
            images: &images,
        };
        Ok(work(&input, found)?)
    }
}
