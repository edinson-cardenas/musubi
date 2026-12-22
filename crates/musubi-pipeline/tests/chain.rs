//! Cadena completa de etapas con dobles que escriben sus resultados.

mod support;

use support::chain::*;
use support::*;

#[test]
fn a_second_run_of_the_whole_chain_calls_nothing() {
    let mut chain = ChainProject::imported();
    let report = chain.run(&chain.authorized());
    let executed = chain.log.take();
    assert_eq!(report.executed, executed.len(), "{report:?}");
    assert_eq!(report.executed, report.units.len(), "{report:?}");
    // Dos páginas con dos regiones: 2 + 4 detecciones, 4 globos, 2 órdenes, 4
    // clasificaciones, 4 OCR, 1 biblia, 4 tipos efectivos, 2 limpiezas, 4
    // presupuestos, 2 lotes, 1 resolución de notas, 2 anclajes y 2 escenas.
    assert_eq!(executed.len(), 38);
    // La traducción marcó lecturas como dudosas: el guion no lo lee, o la
    // biblia y los lotes recién pagados quedarían obsoletos.
    let page = chain.page(0);
    let issue = musubi_domain::Issue::LowOcrConfidence;
    assert!(
        page.regions
            .iter()
            .any(|region| region.issues().contains(&issue))
    );

    let report = chain.run(&chain.authorized());
    assert_eq!(chain.log.take(), []);
    assert_eq!(report.reused, 38, "{report:?}");
    assert!(
        chain
            .plan()
            .iter()
            .filter(|entry| entry.unit.key.stage != StageKind::Export)
            .all(|entry| entry.state == PlanState::Current)
    );
}

/// Coste de orquestar un capítulo de 40 páginas con 10 regiones cada una. Los
/// dobles no calculan nada: el tiempo es del plan, SQLite y los archivos.
///
/// `cargo test --release -p musubi-pipeline --test chain -- --ignored --nocapture`
#[test]
#[ignore = "medición manual"]
fn measure_a_large_chapter() {
    let mut config = remote_config(ConcurrencyLimits::new(2, 2).unwrap());
    config.set_stage_setting(StageKind::Detect, "globos", "8");
    let mut chain = ChainProject::with_pages(40, config);

    let start = Instant::now();
    let report = chain.run(&chain.authorized());
    let first = start.elapsed();
    let units = chain.log.take().len();
    assert_eq!(report.executed, units);

    let start = Instant::now();
    chain.run(&chain.authorized());
    let second = start.elapsed();
    assert_eq!(chain.log.take(), []);

    let start = Instant::now();
    let plan = chain.plan();
    let planning = start.elapsed();
    println!(
        "unidades: {units}; primera ejecución: {first:?}; sin cambios: {second:?}; \
         plan de {} unidades: {planning:?}",
        plan.len()
    );
}
