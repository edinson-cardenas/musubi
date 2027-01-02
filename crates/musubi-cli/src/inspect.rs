//! `musubi inspect`: resumen de un proyecto (§6.8). No muestra texto
//! editorial.

use std::fmt::Display;
use std::path::PathBuf;

use clap::ArgMatches;
use musubi_pipeline::{
    CheckDepth, ElementRef, Overview, PageFailure, PageSummary, ProjectSummary, QueueItem,
    QueueTarget, ReviewTarget, UnsupportedVariant, open_project, stage_name,
};

use crate::Session;
use crate::error::{CommandError, Exit};
use crate::labels::{self, count};

/// Elementos de la cola que se muestran en el resumen del capítulo.
const QUEUE_PREVIEW: usize = 10;

pub(crate) fn inspect(
    matches: &ArgMatches,
    session: &mut Session<'_>,
) -> Result<Exit, CommandError> {
    let path = matches
        .get_one::<PathBuf>("project")
        .cloned()
        .unwrap_or_default();
    let (path, _) = session.check_location("El proyecto", &path)?;
    let project = open_project(&path)?;
    let summary = session.orchestrator.summary(&project, CheckDepth::Full)?;
    match matches.get_one::<u32>("page") {
        Some(number) => {
            let page = summary.page(*number)?;
            writeln!(session.out, "Página {number} de {}", summary.pages.len())?;
            writeln!(session.out, "ID: {}", page.id)?;
            if !page.imported {
                show_missing_page(session, page)?;
                return Ok(Exit::Success);
            }
            if let Some(image) = &page.source_image {
                writeln!(session.out, "Imagen: {image}")?;
            }
            for notice in labels::notices(page.notices) {
                writeln!(session.out, "Aviso: {notice}")?;
            }
            show_overview(session, &page.overview)?;
            let queue: Vec<_> = summary
                .queue
                .iter()
                .filter(|item| item.page == *number)
                .collect();
            show_queue(session, &queue, queue.len())?;
        }
        None => show_chapter(session, &summary)?,
    }
    Ok(Exit::Success)
}

fn show_chapter(session: &mut Session<'_>, summary: &ProjectSummary) -> Result<(), CommandError> {
    writeln!(
        session.out,
        "Capítulo de {}, de {} a {}",
        count(summary.pages.len(), "página", "páginas"),
        summary.source_language.tag(),
        summary.target_language.tag()
    )?;
    if summary.pages.is_empty() {
        writeln!(
            session.out,
            "La importación no terminó. Repite run con --input, --lang y --target."
        )?;
        return Ok(());
    }
    let missing = summary.pages.iter().filter(|page| !page.imported).count();
    if missing > 0 {
        writeln!(
            session.out,
            "La importación no terminó: {} {missing} de {}. Repite run con --input, --lang y \
             --target.",
            if missing == 1 { "falta" } else { "faltan" },
            count(summary.pages.len(), "página", "páginas")
        )?;
    }
    show_overview(session, &summary.chapter)?;
    let queue: Vec<_> = summary.queue.iter().collect();
    show_queue(session, &queue, QUEUE_PREVIEW)?;
    writeln!(session.out, "Páginas:")?;
    for page in &summary.pages {
        if !page.imported {
            let reason = missing_reason(page);
            writeln!(session.out, "  {}: sin importar, {reason}", page.number)?;
            continue;
        }
        let overview = &page.overview;
        let units: usize = overview
            .stages
            .values()
            .flat_map(|states| states.values())
            .sum();
        let done: usize = overview
            .stages
            .values()
            .flatten()
            .filter(|(state, _)| state.is_reusable())
            .map(|(_, amount)| amount)
            .sum();
        let queued = summary.queue.iter().filter(|item| item.page == page.number);
        writeln!(
            session.out,
            "  {}: {}, {done} de {} al día, {} en la cola{}",
            page.number,
            elements(overview),
            count(units, "unidad", "unidades"),
            queued.count(),
            labels::notices(page.notices)
                .iter()
                .map(|notice| format!("; {notice}"))
                .collect::<String>()
        )?;
    }
    Ok(())
}

/// Página que no existe todavía: solo se sabe cómo fue su importación.
fn show_missing_page(session: &mut Session<'_>, page: &PageSummary) -> Result<(), CommandError> {
    show_stages(session, &page.overview)?;
    writeln!(session.out, "Sin importar: {}", missing_reason(page))?;
    if let Some(failure) = page.import_failure {
        writeln!(session.out, "{}", labels::page_failure(failure).1)?;
        // El proyecto no guarda de qué clase de entrada salió. Una imagen
        // animada o CMYK solo puede ser un archivo suelto.
        if !matches!(
            failure,
            PageFailure::Unsupported(UnsupportedVariant::Animated | UnsupportedVariant::Cmyk)
        ) {
            let advice = labels::pdf_page_advice(failure);
            writeln!(session.out, "Si es de un PDF: {advice}")?;
        }
    }
    writeln!(
        session.out,
        "Repite run con --input, --lang y --target para importarla."
    )?;
    Ok(())
}

fn missing_reason(page: &PageSummary) -> String {
    page.import_failure.map_or_else(
        || "la importación se interrumpió antes de llegar a ella".to_owned(),
        |failure| failure.to_string(),
    )
}

fn elements(overview: &Overview) -> String {
    [
        count(overview.regions, "región", "regiones"),
        count(overview.panels, "viñeta", "viñetas"),
        count(overview.notes, "nota", "notas"),
    ]
    .join(", ")
}

fn show_stages(session: &mut Session<'_>, overview: &Overview) -> Result<(), CommandError> {
    writeln!(session.out, "Etapas:")?;
    for (stage, states) in &overview.stages {
        let states: Vec<String> = states
            .iter()
            .map(|(state, amount)| {
                let (one, many) = labels::plan_state(*state);
                count(*amount, one, many)
            })
            .collect();
        let stage = stage_name(*stage);
        writeln!(session.out, "  {stage}: {}", states.join(", "))?;
    }
    Ok(())
}

fn show_overview(session: &mut Session<'_>, overview: &Overview) -> Result<(), CommandError> {
    writeln!(session.out, "Contenido: {}", elements(overview))?;
    show_stages(session, overview)?;
    let issues = overview
        .issues
        .iter()
        .map(|(issue, amount)| (labels::issue(*issue), amount));
    writeln!(
        session.out,
        "Incidencias: {}",
        join_named(issues, "ninguna")
    )?;
    if overview.regions > 0 {
        writeln!(
            session.out,
            "Listas para limpiar: {} de {}",
            overview.cleanable,
            count(overview.regions, "región", "regiones")
        )?;
    }
    let conflicts = match overview.conflicts {
        0 => "ninguno".to_owned(),
        amount => format!("{amount} por resolver"),
    };
    writeln!(session.out, "Conflictos: {conflicts}")?;
    let review = overview
        .review
        .iter()
        .map(|(status, amount)| (labels::review(*status), amount));
    writeln!(
        session.out,
        "Revisión: {}",
        join_named(review, "nada que revisar")
    )?;
    if overview.assets.is_empty() {
        writeln!(session.out, "Recursos: completos")?;
        return Ok(());
    }
    writeln!(session.out, "Recursos con problemas:")?;
    for asset in &overview.assets {
        let page = asset
            .page
            .map_or_else(|| "sin página".to_owned(), |page| format!("página {page}"));
        writeln!(
            session.out,
            "  {page}: un recurso {}, {}",
            labels::asset_problem(asset.kind),
            if asset.in_use {
                "y el proyecto lo necesita"
            } else {
                "pero solo lo usa el historial"
            }
        )?;
    }
    Ok(())
}

fn show_queue(
    session: &mut Session<'_>,
    queue: &[&QueueItem],
    limit: usize,
) -> Result<(), CommandError> {
    if queue.is_empty() {
        writeln!(session.out, "Cola de revisión: vacía")?;
        return Ok(());
    }
    writeln!(session.out, "Cola de revisión:")?;
    for item in queue.iter().take(limit) {
        let position = item.position.unwrap_or_default();
        let element = match item.target {
            QueueTarget::Review(ReviewTarget::Region(_)) => format!("región {position}"),
            QueueTarget::Review(ReviewTarget::Note(_)) => format!("nota de la región {position}"),
            QueueTarget::Review(ReviewTarget::Page(_)) => "sin regiones que rotular".to_owned(),
            QueueTarget::Conflict(ElementRef::Panel(_)) => format!("viñeta {position}"),
            QueueTarget::Conflict(_) => format!("región descartada {position}"),
            QueueTarget::Decision(_) => format!("viñeta {position}"),
            QueueTarget::Patch(_) => "parche de otra imagen".to_owned(),
        };
        let mut details = match (item.target, item.status) {
            (_, Some(status)) => vec![labels::review(status)],
            (QueueTarget::Conflict(_), None) => vec!["conflicto por resolver"],
            // La incidencia ya dice qué espera.
            (_, None) => Vec::new(),
        };
        details.extend(item.issues.iter().map(|issue| labels::issue(*issue)));
        writeln!(
            session.out,
            "  página {}, {element}: {}",
            item.page,
            details.join(", ")
        )?;
    }
    if let Some(rest) = queue.len().checked_sub(limit).filter(|rest| *rest > 0) {
        writeln!(
            session.out,
            "  y {rest} más; usa --page para ver los de una página"
        )?;
    }
    Ok(())
}

/// «lectura dudosa (2), el texto no cabe (1)», o `none` si no hay ninguno.
fn join_named<'a>(counters: impl Iterator<Item = (&'a str, impl Display)>, none: &str) -> String {
    let counters: Vec<String> = counters
        .map(|(label, amount)| format!("{label} ({amount})"))
        .collect();
    if counters.is_empty() {
        none.to_owned()
    } else {
        counters.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use musubi_pipeline::{
        CancellationToken, EffectiveReview, Issue, Orchestrator, PageId, PanelId, PatchId,
        PipelineConfig, RegionId, SystemIdGenerator,
    };

    use super::*;
    use crate::Locations;

    #[test]
    fn the_queue_says_what_each_element_is_waiting_for() {
        let ids = &mut SystemIdGenerator::new().unwrap();
        let region = RegionId::generate(ids);
        let item = |target, position, status, issues| QueueItem {
            target,
            page: 2,
            position,
            status,
            issues,
            blocks_publication: true,
        };
        let queue = [
            item(
                QueueTarget::Review(ReviewTarget::Region(region)),
                Some(3),
                Some(EffectiveReview::Approved),
                vec![Issue::RegionConflict],
            ),
            item(
                QueueTarget::Conflict(ElementRef::Panel(PanelId::generate(ids))),
                Some(1),
                None,
                Vec::new(),
            ),
            item(
                QueueTarget::Conflict(ElementRef::Region(region)),
                Some(4),
                None,
                Vec::new(),
            ),
            item(
                QueueTarget::Decision(PanelId::generate(ids)),
                Some(2),
                None,
                vec![Issue::StaleHumanField],
            ),
            item(
                QueueTarget::Review(ReviewTarget::Page(PageId::generate(ids))),
                None,
                Some(EffectiveReview::Pending),
                Vec::new(),
            ),
            item(
                QueueTarget::Patch(PatchId::generate(ids)),
                None,
                None,
                vec![Issue::StaleHumanField],
            ),
        ];
        let mut out = Vec::new();
        let mut session = Session {
            orchestrator: Orchestrator::new(PipelineConfig::default()),
            labels: &|_| Vec::new(),
            cancel: CancellationToken::new(),
            locations: Locations::new(Vec::new(), |path| Ok(path.to_owned())),
            temporary: std::env::temp_dir(),
            out: &mut out,
            err: &mut Vec::new(),
        };
        let queue: Vec<&QueueItem> = queue.iter().collect();
        show_queue(&mut session, &queue, 6).unwrap();
        show_queue(&mut session, &queue, 5).unwrap();
        let shown = String::from_utf8(out).unwrap();
        let (complete, limited) = shown.split_at(shown.rfind("Cola de revisión:").unwrap());
        assert_eq!(
            complete,
            "Cola de revisión:\n  \
             página 2, región 3: aprobado, conflicto de región\n  \
             página 2, viñeta 1: conflicto por resolver\n  \
             página 2, región descartada 4: conflicto por resolver\n  \
             página 2, viñeta 2: decisión del editor por confirmar\n  \
             página 2, sin regiones que rotular: pendiente\n  \
             página 2, parche de otra imagen: decisión del editor por confirmar\n"
        );
        assert!(limited.ends_with("  y 1 más; usa --page para ver los de una página\n"));
    }
}
