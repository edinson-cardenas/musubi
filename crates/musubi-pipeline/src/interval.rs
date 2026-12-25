//! Intervalo de etapas de una ejecución y sus entradas previas (§5, §6.8).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use musubi_domain::{ChapterContent, StageKind, UnitScope};

use crate::error::OptionsError;
use crate::fingerprint::Planner;
use crate::orchestrator::RunOptions;
use crate::run::unit_pages;
use crate::stages::{StageRegistry, stage_name};
use crate::unit::UnitKey;

/// Unidades de una etapa anterior sin un resultado vigente.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingStage {
    pub stage: StageKind,
    pub units: usize,
    /// Números de las páginas afectadas, en orden.
    pub pages: Vec<u32>,
}

/// Entradas que faltan para empezar en una etapa, por etapa y en su orden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingInputs {
    pub from: StageKind,
    pub missing: Vec<MissingStage>,
}

impl fmt::Display for MissingInputs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "no se puede empezar en {}: faltan resultados vigentes de ",
            stage_name(self.from)
        )?;
        for (index, missing) in self.missing.iter().enumerate() {
            if index > 0 {
                f.write_str("; ")?;
            }
            let pages: Vec<String> = missing.pages.iter().map(u32::to_string).collect();
            write!(
                f,
                "{} ({} {}, {} {})",
                stage_name(missing.stage),
                missing.units,
                if missing.units == 1 {
                    "unidad"
                } else {
                    "unidades"
                },
                if pages.len() == 1 {
                    "página"
                } else {
                    "páginas"
                },
                pages.join(", ")
            )?;
        }
        Ok(())
    }
}

/// Comprueba las opciones que no dependen del proyecto.
pub(crate) fn check_options(
    options: &RunOptions,
    registry: &StageRegistry,
) -> Result<(), OptionsError> {
    if options.local_only && options.authorization.is_some() {
        return Err(OptionsError::AuthorizedLocalRun);
    }
    if let (Some(from), Some(until)) = (options.from, options.until)
        && from > until
    {
        return Err(OptionsError::InvertedInterval { from, until });
    }
    // `Ingest` nunca tiene ejecutor: la importación ya hizo su trabajo.
    let limits = options.from.into_iter().chain(options.until);
    for stage in limits.filter(|stage| *stage != StageKind::Ingest) {
        if stage == StageKind::Export {
            return Err(OptionsError::ExportStage);
        }
        if registry.driver(stage).is_none() {
            return Err(OptionsError::UnavailableStage { stage });
        }
        if stage.is_remote() {
            if options.local_only {
                return Err(OptionsError::RemoteStageInLocalRun { stage });
            }
            if options.authorization.is_none() {
                return Err(OptionsError::UnauthorizedStage { stage });
            }
        }
    }
    Ok(())
}

/// Unidades que `key` necesita vigentes y no lo están. Es la regla que impide
/// despachar una unidad y la que comprueba `from`.
pub(crate) fn unmet_requirements(
    planner: &Planner<'_>,
    registry: &StageRegistry,
    key: &UnitKey,
) -> impl Iterator<Item = UnitKey> {
    planner
        .requirements(key)
        .into_iter()
        .filter(|required| {
            (required.strict || registry.driver(required.key.stage).is_some())
                && !planner.state(&required.key).is_reusable()
        })
        .map(|required| required.key)
}

/// Entradas que le faltan a la etapa `from` y que esta ejecución no va a
/// producir.
pub(crate) fn missing_inputs(
    planner: &Planner<'_>,
    registry: &StageRegistry,
    from: StageKind,
) -> Option<MissingInputs> {
    let content = planner.content();
    let mut missing: BTreeSet<UnitKey> = planner
        .units(from)
        .iter()
        .flat_map(|key| unmet_requirements(planner, registry, key))
        .filter(|required| required.stage < from)
        .collect();
    if from > StageKind::Detect {
        missing.extend(undetected_pages(planner, registry, content));
    }
    let mut stages: BTreeMap<StageKind, (usize, BTreeSet<u32>)> = BTreeMap::new();
    for key in &missing {
        let (units, pages) = stages.entry(key.stage).or_default();
        *units += 1;
        pages.extend(page_numbers(key, content));
    }
    (!stages.is_empty()).then(|| MissingInputs {
        from,
        missing: stages
            .into_iter()
            .map(|(stage, (units, pages))| MissingStage {
                stage,
                units,
                pages: pages.into_iter().collect(),
            })
            .collect(),
    })
}

/// Páginas sin detección vigente. Pueden tener regiones que todavía no
/// existen, así que ninguna unidad posterior las echa en falta.
fn undetected_pages(
    planner: &Planner<'_>,
    registry: &StageRegistry,
    content: &ChapterContent,
) -> impl Iterator<Item = UnitKey> {
    let can_detect = registry.driver(StageKind::Detect).is_some();
    content
        .pages
        .iter()
        .filter(move |page| can_detect || page.regions.is_empty())
        .map(|page| UnitKey::new(StageKind::Detect, UnitScope::Page(page.page.id())))
        .filter(|key| !planner.state(key).is_reusable())
}

/// Números de las páginas que abarca una unidad.
pub(crate) fn page_numbers(key: &UnitKey, content: &ChapterContent) -> Vec<u32> {
    let ids = unit_pages(key, content);
    content
        .pages
        .iter()
        .filter(|page| ids.contains(&page.page.id()))
        .map(|page| page.page.number().get())
        .collect()
}
