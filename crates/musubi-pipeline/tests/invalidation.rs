//! Tabla de invalidación de §5.1, fila por fila.
//!
//! Cada caso parte de un capítulo con todas las etapas vigentes, aplica un
//! cambio y vuelve a ejecutar sin consentimiento remoto. El conjunto afectado
//! son las unidades locales que se ejecutan, las remotas que quedan obsoletas
//! y `export` si cambia lo que publicaría. Los conjuntos esperados se deducen
//! de la tabla y de lo que lee cada etapa según §5 y §6.4–§6.6, no de la
//! implementación.
//!
//! Dos consecuencias se repiten en varias filas. Si cambia el guion, la biblia
//! queda obsoleta y la clasificación efectiva, que es local, se recalcula con
//! esa biblia marcada como no vigente; sus consumidores solo cambian si el tipo
//! resultante es otro. Si un
//! lote queda obsoleto, se vuelven a resolver las notas.

mod support;

use StageKind::*;
use musubi_domain::Polygon;
use musubi_domain::stages::translation::GlossaryEntry;
use musubi_domain::style::FontSizeRange;
use musubi_pipeline::DetectionSettings;
use support::chain::*;
use support::*;

const P1: usize = 0;
const P2: usize = 1;

fn text(value: &str) -> EditorialText {
    EditorialText::new(value)
}

/// Conjunto esperado, con los atajos que usan las filas.
struct Expected<'a> {
    chain: &'a ChainProject,
    keys: BTreeSet<UnitKey>,
}

impl<'a> Expected<'a> {
    fn new(chain: &'a ChainProject) -> Self {
        Self {
            chain,
            keys: BTreeSet::new(),
        }
    }

    fn regions(mut self, stage: StageKind, regions: &[RegionId]) -> Self {
        for region in regions {
            self.keys
                .insert(unit_key(stage, UnitScope::Region(*region)));
        }
        self
    }

    fn page(mut self, stage: StageKind, page: usize) -> Self {
        self.keys
            .insert(unit_key(stage, UnitScope::Page(self.chain.pages[page])));
        self
    }

    fn pages(self, stage: StageKind) -> Self {
        self.page(stage, P1).page(stage, P2)
    }

    fn chapter(mut self, stage: StageKind) -> Self {
        self.keys
            .insert(unit_key(stage, UnitScope::Chapter(self.chain.chapter)));
        self
    }

    /// Un lote y la resolución de notas, que lee su traducción.
    fn batch(mut self, page: usize) -> Self {
        self.keys.insert(unit_key(
            Translate,
            UnitScope::Batch(vec![self.chain.pages[page]]),
        ));
        self.chapter(ResolveNotes)
    }

    /// Cambio del prefijo del capítulo: la biblia, todos los lotes y los
    /// consumidores directos de la biblia.
    fn prefix(self) -> Self {
        let all = all_regions(self.chain);
        self.chapter(Bible)
            .batch(P1)
            .batch(P2)
            .regions(EffectiveClassification, &all)
    }

    fn export(self) -> Self {
        self.chapter(Export)
    }
}

fn all_regions(chain: &ChainProject) -> [RegionId; 4] {
    [
        chain.bubble(P1),
        chain.label(P1),
        chain.bubble(P2),
        chain.label(P2),
    ]
}

fn export_key(chain: &ChainProject) -> Fingerprint {
    fingerprint_of(&chain.plan(), Export, UnitScope::Chapter(chain.chapter))
}

/// Unidades afectadas por `change`. Comprueba además que cada una se ejecuta
/// una sola vez y que la siguiente ejecución no repite nada.
fn affected(chain: &mut ChainProject, change: impl FnOnce(&mut ChainProject)) -> BTreeSet<UnitKey> {
    let export = export_key(chain);
    change(chain);
    chain.log.take();
    chain.run(&RunOptions::default());
    let executed = chain.log.take();
    let mut affected: BTreeSet<UnitKey> = executed.iter().cloned().collect();
    assert_eq!(affected.len(), executed.len(), "una unidad se repitió");
    for entry in chain.plan() {
        if entry.unit.key.stage.is_remote() && !entry.state.is_reusable() {
            assert_eq!(entry.state, PlanState::Stale);
            affected.insert(entry.unit.key);
        }
    }
    if export_key(chain) != export {
        affected.insert(unit_key(Export, UnitScope::Chapter(chain.chapter)));
    }
    chain.run(&RunOptions::default());
    assert_eq!(chain.log.take(), [], "la segunda ejecución repitió trabajo");
    affected
}

/// Comprueba un caso sobre un capítulo recién completado.
fn check(
    name: &str,
    change: impl FnOnce(&mut ChainProject),
    expected: impl FnOnce(Expected<'_>) -> Expected<'_>,
) {
    check_from(ChainProject::completed(), name, change, expected);
}

fn check_from(
    mut chain: ChainProject,
    name: &str,
    change: impl FnOnce(&mut ChainProject),
    expected: impl FnOnce(Expected<'_>) -> Expected<'_>,
) {
    let actual = affected(&mut chain, change);
    let expected = expected(Expected::new(&chain)).keys;
    let extra: Vec<_> = actual.difference(&expected).collect();
    let missing: Vec<_> = expected.difference(&actual).collect();
    assert!(
        extra.is_empty() && missing.is_empty(),
        "{name}\nsobran: {extra:#?}\nfaltan: {missing:#?}"
    );
}

fn edit_style(chain: &mut ChainProject, change: impl FnOnce(&mut StyleGuide)) {
    adopt_series(&mut chain.project, &chain.series_path, |writer| {
        let mut style = writer.current()?.series().style.clone();
        change(&mut style);
        writer.set_style(&style)
    });
}

fn edit_chapter(chain: &mut ChainProject, change: impl FnOnce(&mut Chapter)) {
    chain.edit(|writer| {
        let mut chapter = writer.chapter().clone();
        change(&mut chapter);
        writer.put_chapter(&chapter)
    });
}

fn edit_note(chain: &mut ChainProject, page: usize, change: impl FnOnce(&mut CulturalNote)) {
    let note = chain.note(page);
    chain.edit(|writer| {
        writer.update_note(note, |note| {
            change(note);
            Ok(())
        })
    });
}

fn edit_page(chain: &mut ChainProject, page: usize, change: impl FnOnce(&mut Page)) {
    let page = chain.pages[page];
    chain.edit(|writer| {
        writer.update_page(page, |page| {
            change(page);
            Ok(())
        })
    });
}

/// Publica un recurso de la página para usarlo en un comando del editor.
fn publish(chain: &mut ChainProject, page: usize, bytes: &[u8]) -> PublishedAsset {
    let page = chain.pages[page];
    let asset = chain.project.assets().publish(page, bytes).unwrap();
    chain.edit(|writer| writer.confirm_asset(&asset));
    asset
}

fn replace_page(
    chain: &mut ChainProject,
    page: usize,
    change: impl FnOnce(&mut musubi_domain::PageParts),
) {
    let mut parts = chain.page(page).page.into_parts();
    change(&mut parts);
    let page = Page::from_persisted(parts);
    chain.edit(|writer| writer.put_page(&page));
}

fn replace_source(chain: &mut ChainProject) {
    let source = publish(chain, P1, b"otra imagen");
    replace_page(chain, P1, |parts| {
        parts.source.fingerprint = source.fingerprint();
    });
}

/// Todo lo que lee los píxeles o las coordenadas de la página 1.
fn local_work_of_page_1(set: Expected<'_>) -> Expected<'_> {
    let regions = [set.chain.bubble(P1), set.chain.label(P1)];
    set.page(Detect, P1)
        .regions(Detect, &regions)
        .regions(BubbleSeg, &regions)
        .page(PanelsOrder, P1)
        .regions(Classify, &regions)
        .regions(Ocr, &regions)
        .page(Clean, P1)
        .regions(Budget, &regions)
        .page(SfxAnchor, P1)
        .page(Typeset, P1)
        .export()
}

// -- Imagen de origen o coordenadas de página -------------------------------

#[test]
fn row_source_image_or_page_coordinates() {
    check("imagen de origen", replace_source, local_work_of_page_1);
    check(
        "dimensiones de la página",
        |chain| {
            replace_page(chain, P1, |parts| {
                parts.dimensions = PageDimensions::new(
                    PixelSize::new(1100, 1600).unwrap(),
                    PhysicalSize::new(515.9, 728.5).unwrap(),
                );
            });
        },
        local_work_of_page_1,
    );
}

#[test]
fn row_source_image_with_remote_images() {
    let mut config = remote_config(ConcurrencyLimits::new(2, 2).unwrap());
    config.set_remote_images(true);
    let mut chain = ChainProject::with_pages(2, config);
    chain.run(&chain.authorized());
    check_from(chain, "imagen enviada", replace_source, |set| {
        local_work_of_page_1(set).prefix()
    });
}

// -- Geometría de una región -----------------------------------------------

/// La máscara de globo de las otras regiones de la página también lee la
/// caja, porque separa los globos unidos con ella (§6.4).
fn geometry_of_bubble_1(set: Expected<'_>) -> Expected<'_> {
    let bubble = set.chain.bubble(P1);
    let label = set.chain.label(P1);
    set.regions(Detect, &[bubble])
        .regions(BubbleSeg, &[bubble, label])
        .page(PanelsOrder, P1)
        .regions(Classify, &[bubble])
        .regions(Ocr, &[bubble])
        .page(Clean, P1)
        .regions(Budget, &[bubble])
        .page(SfxAnchor, P1)
        .page(Typeset, P1)
        .export()
}

fn resize_bubble_1(chain: &mut ChainProject, x: f32, width: f32) {
    let bubble = chain.bubble(P1);
    chain.edit_region(bubble, |region| {
        region.geometry_mut().set_by_human(
            RegionGeometry::from_bbox(rect(x, 100.0, width, 150.0)),
            None,
        );
    });
}

#[test]
fn row_region_geometry() {
    // La caja movida admite los mismos caracteres: el lote sigue vigente
    // (decisión del 2026-12-22).
    check(
        "caja movida",
        |chain| resize_bubble_1(chain, 120.0, 200.0),
        geometry_of_bubble_1,
    );
    check(
        "caja ampliada, con otro max_chars",
        |chain| resize_bubble_1(chain, 100.0, 400.0),
        |set| geometry_of_bubble_1(set).batch(P1),
    );
    // Las máscaras de texto y de globo y la clasificación solo leen la caja.
    check(
        "contorno dibujado en la misma caja",
        |chain| {
            let bubble = chain.bubble(P1);
            chain.edit_region(bubble, |region| {
                let bbox = region.geometry().value().bbox();
                let corners = [
                    (bbox.x(), bbox.y()),
                    (bbox.right(), bbox.y()),
                    (bbox.x(), bbox.bottom()),
                ];
                let points = corners.map(|(x, y)| Point::new(x, y).unwrap());
                let polygon = Polygon::new(points.to_vec()).unwrap();
                let geometry = RegionGeometry::new(bbox, Some(polygon)).unwrap();
                region.geometry_mut().set_by_human(geometry, None);
            });
        },
        |set| {
            let [bubble, label] = [set.chain.bubble(P1), set.chain.label(P1)];
            let mut set = geometry_of_bubble_1(set);
            for (stage, region) in [
                (Detect, bubble),
                (BubbleSeg, bubble),
                (BubbleSeg, label),
                (Classify, bubble),
            ] {
                assert!(set.keys.remove(&unit_key(stage, UnitScope::Region(region))));
            }
            set
        },
    );
}

// -- Máscara de texto o de globo -------------------------------------------

fn set_mask(chain: &mut ChainProject, role: AssetRole) {
    let bubble = chain.bubble(P1);
    set_mask_of(chain, bubble, role);
}

/// Máscara del editor en una región de la página 1.
fn set_mask_of(chain: &mut ChainProject, region: RegionId, role: AssetRole) {
    let asset = publish(chain, P1, format!("máscara del editor {role:?}").as_bytes());
    let mask = mask_ref(&asset, role, MaskQuality::Usable);
    chain.edit_region(region, |region| {
        if role == AssetRole::TextMask {
            region.text_mask_mut().set_by_human(mask, None);
        } else {
            region.bubble_mask_mut().set_by_human(mask, None);
        }
    });
}

fn bubble_mask_of_bubble_1(set: Expected<'_>) -> Expected<'_> {
    let bubble = set.chain.bubble(P1);
    set.regions(Classify, &[bubble])
        .page(Clean, P1)
        .regions(Budget, &[bubble])
        .page(SfxAnchor, P1)
        .page(Typeset, P1)
        .export()
}

#[test]
fn row_masks() {
    check(
        "máscara de globo",
        |chain| set_mask(chain, AssetRole::BubbleMask),
        |set| {
            let bubble = set.chain.bubble(P1);
            // Su cálculo pasa a omitirse.
            bubble_mask_of_bubble_1(set).regions(BubbleSeg, &[bubble])
        },
    );
    check(
        "máscara de texto",
        |chain| set_mask(chain, AssetRole::TextMask),
        |set| {
            let bubble = set.chain.bubble(P1);
            // Su cálculo pasa a omitirse.
            bubble_mask_of_bubble_1(set)
                .regions(Detect, &[bubble])
                .regions(BubbleSeg, &[bubble])
        },
    );
    // Mientras se omite, mover la caja no la vuelve a calcular.
    let mut chain = ChainProject::completed();
    set_mask(&mut chain, AssetRole::TextMask);
    chain.run(&RunOptions::default());
    check_from(
        chain,
        "caja movida con la máscara de texto del editor",
        |chain| resize_bubble_1(chain, 120.0, 200.0),
        |set| {
            let bubble = set.chain.bubble(P1);
            let mut set = geometry_of_bubble_1(set);
            assert!(
                set.keys
                    .remove(&unit_key(Detect, UnitScope::Region(bubble)))
            );
            set
        },
    );
    // Una máscara provisional no permite limpiar por sí sola, y eso puede
    // dejar pendiente un tipo dudoso (§5). Al confirmarla el editor sí
    // (§6.4), aunque sus píxeles no cambien.
    let provisional = |chain: &mut ChainProject| {
        let asset = publish(chain, P1, b"elipse");
        let bubble = chain.bubble(P1);
        chain.edit_region(bubble, |region| {
            let _ = region.bubble_mask_mut().propose(Proposal::new(
                mask_ref(&asset, AssetRole::BubbleMask, MaskQuality::Provisional),
                AutomaticProvenance::Heuristic,
            ));
        });
    };
    check("máscara de globo provisional", provisional, |set| {
        let bubble = set.chain.bubble(P1);
        bubble_mask_of_bubble_1(set).regions(EffectiveClassification, &[bubble])
    });
    let mut chain = ChainProject::completed();
    provisional(&mut chain);
    chain.run(&RunOptions::default());
    check_from(
        chain,
        "máscara provisional confirmada",
        |chain| {
            let bubble = chain.bubble(P1);
            chain.edit_region(bubble, |region| {
                region.bubble_mask_mut().confirm_by_human(None).unwrap();
            });
        },
        |set| {
            let bubble = set.chain.bubble(P1);
            // Limpiarla cambia la base de arte de la escena. La clasificación se fía
            // más de una máscara apta.
            set.regions(BubbleSeg, &[bubble])
                .regions(Classify, &[bubble])
                .regions(EffectiveClassification, &[bubble])
                .page(Clean, P1)
                .regions(Budget, &[bubble])
                .page(Typeset, P1)
                .export()
        },
    );
    // Sin una máscara de texto apta también se conservan los píxeles (§6.4).
    // Confirmarla permite limpiar, pero no cambia el contorno del globo: ni el
    // presupuesto ni los obstáculos dependen de ello.
    let mut chain = ChainProject::completed();
    let asset = publish(&mut chain, P1, b"texto dudoso");
    let bubble = chain.bubble(P1);
    chain.edit_region(bubble, |region| {
        let _ = region.text_mask_mut().propose(Proposal::new(
            mask_ref(&asset, AssetRole::TextMask, MaskQuality::Provisional),
            AutomaticProvenance::Heuristic,
        ));
    });
    chain.run(&RunOptions::default());
    check_from(
        chain,
        "máscara de texto provisional confirmada",
        |chain| {
            chain.edit_region(bubble, |region| {
                region.text_mask_mut().confirm_by_human(None).unwrap();
            });
        },
        |set| {
            set.regions(Detect, &[bubble])
                .regions(EffectiveClassification, &[bubble])
                .page(Clean, P1)
                .page(Typeset, P1)
                .export()
        },
    );
    // Una etiqueta no se limpia, pero su máscara delimita dónde se compone.
    check(
        "máscara de globo de un SFX",
        |chain| {
            let label = chain.label(P1);
            set_mask_of(chain, label, AssetRole::BubbleMask);
        },
        |set| {
            let label = set.chain.label(P1);
            set.regions(BubbleSeg, &[label])
                .regions(Classify, &[label])
                .page(Clean, P1)
                .regions(Budget, &[label])
                .page(SfxAnchor, P1)
                .page(Typeset, P1)
                .export()
        },
    );
}

// -- Orden, viñeta o texto fuente ------------------------------------------

#[test]
fn row_reading_order() {
    check(
        "secuencia de regiones del editor",
        |chain| {
            let sequence = vec![chain.label(P1), chain.bubble(P1)];
            edit_page(chain, P1, |page| {
                page.set_region_sequence_by_human(sequence)
            });
        },
        |set| {
            set.page(PanelsOrder, P1)
                .prefix()
                .page(SfxAnchor, P1)
                .export()
        },
    );
    // Una secuencia que confirma el orden vigente no cambia el guion.
    check(
        "secuencia de regiones sin cambio de orden",
        |chain| {
            let sequence = vec![chain.bubble(P1), chain.label(P1)];
            edit_page(chain, P1, |page| {
                page.set_region_sequence_by_human(sequence)
            });
        },
        |set| set.page(PanelsOrder, P1).export(),
    );
    check(
        "secuencia de viñetas del editor",
        |chain| {
            let sequence = vec![chain.page(P1).panels[0].id()];
            edit_page(chain, P1, |page| page.set_panel_sequence_by_human(sequence));
        },
        |set| set.page(PanelsOrder, P1).export(),
    );
}

/// Dos viñetas en una página: su orden forma parte del guion, que lleva el
/// ordinal de la viñeta de cada región (A.2).
#[test]
fn row_panel_order() {
    let two_panels = || {
        let mut config = remote_config(ConcurrencyLimits::new(2, 2).unwrap());
        config.set_stage_setting(PanelsOrder, "viñetas", "2");
        let mut chain = ChainProject::with_pages(2, config);
        chain.run(&chain.authorized());
        let mut panels = chain.page(P1).panels;
        panels.sort_by_key(|panel| panel.reading_order());
        let ids: Vec<PanelId> = panels.iter().map(|panel| panel.id()).collect();
        assert_eq!(ids.len(), 2);
        (chain, ids)
    };
    let set_panels = |chain: &mut ChainProject, sequence: Vec<PanelId>| {
        edit_page(chain, P1, |page| page.set_panel_sequence_by_human(sequence));
    };

    let (chain, ids) = two_panels();
    let inverted = vec![ids[1], ids[0]];
    check_from(
        chain,
        "viñetas invertidas",
        |chain| set_panels(chain, inverted),
        |set| {
            set.page(PanelsOrder, P1)
                .prefix()
                .page(SfxAnchor, P1)
                .export()
        },
    );

    // Si el editor fijó el orden de las regiones, solo cambia el ordinal de
    // sus viñetas.
    let (mut chain, ids) = two_panels();
    let inverted = vec![ids[1], ids[0]];
    let regions = vec![chain.bubble(P1), chain.label(P1)];
    edit_page(&mut chain, P1, |page| {
        page.set_region_sequence_by_human(regions)
    });
    chain.run(&RunOptions::default());
    check_from(
        chain,
        "viñetas invertidas con las regiones fijas",
        |chain| set_panels(chain, inverted),
        |set| set.page(PanelsOrder, P1).prefix().export(),
    );

    let (chain, ids) = two_panels();
    check_from(
        chain,
        "secuencia de viñetas sin cambio de orden",
        |chain| set_panels(chain, ids),
        |set| set.page(PanelsOrder, P1).export(),
    );
}

#[test]
fn row_panel() {
    check(
        "región sin viñeta",
        |chain| {
            let label = chain.label(P1);
            chain.edit_region(label, |region| {
                region.panel_id_mut().clear_by_human(None);
            });
        },
        |set| {
            set.page(PanelsOrder, P1)
                .prefix()
                .page(SfxAnchor, P1)
                .export()
        },
    );
    // La viñeta limita dónde cabe una etiqueta (§6.6), pero el guion solo
    // lleva su ordinal.
    check(
        "geometría de una viñeta",
        |chain| {
            let panel = chain.page(P1).panels[0].id();
            chain.edit(|writer| {
                writer.update_panel(panel, |panel| {
                    panel.geometry_mut().set_by_human(
                        RegionGeometry::from_bbox(rect(0.0, 0.0, 990.0, 1490.0)),
                        None,
                    );
                    Ok(())
                })
            });
        },
        |set| set.page(PanelsOrder, P1).page(SfxAnchor, P1).export(),
    );
}

#[test]
fn row_source_text() {
    check(
        "texto fuente",
        |chain| {
            let bubble = chain.bubble(P1);
            chain.edit_region(bubble, |region| {
                region.source_text_mut().set_by_human(text("otro"), None);
            });
        },
        // El OCR deja de leer la región.
        |set| {
            let bubble = set.chain.bubble(P1);
            set.regions(Ocr, &[bubble]).prefix().export()
        },
    );
    // El prefijo marca como pendiente una lectura dudosa de SFX (§6.5): al
    // OCR le basta cambiar la confianza, y al editor, confirmar la lectura.
    let doubtful = |chain: &mut ChainProject| {
        let label = chain.label(P1);
        chain.edit_region(label, |region| {
            let reading = region.source_text().value().unwrap().clone();
            let proposal = Proposal::new(reading, AutomaticProvenance::Model)
                .with_confidence(Confidence::new(0.1).unwrap());
            let _ = region.source_text_mut().propose(proposal);
        });
    };
    check("lectura dudosa de un SFX", doubtful, |set| {
        set.prefix().export()
    });
    let mut chain = ChainProject::completed();
    doubtful(&mut chain);
    chain.run(&chain.authorized().relaunch_stale());
    check_from(
        chain,
        "lectura dudosa confirmada",
        |chain| {
            let label = chain.label(P1);
            chain.edit_region(label, |region| {
                region.source_text_mut().confirm_by_human(None).unwrap();
            });
        },
        |set| {
            let label = set.chain.label(P1);
            set.regions(Ocr, &[label]).prefix().export()
        },
    );
    check(
        "idioma de origen",
        |chain| {
            edit_chapter(chain, |chapter| {
                chapter.source_language = SourceLanguage::English;
            });
        },
        |set| {
            let all = all_regions(set.chain);
            set.regions(Ocr, &all).prefix().export()
        },
    );
}

// -- Tipo efectivo, tratamiento de fondo o max_chars -------------------------

#[test]
fn row_region_kind() {
    check(
        "tipo corregido por el editor",
        |chain| {
            let label = chain.label(P1);
            chain.edit_region(label, |region| {
                region
                    .kind_mut()
                    .set_by_human(RegionKind::NarrationBox, None);
            });
        },
        |set| {
            let label = set.chain.label(P1);
            // Su cálculo pasa a omitirse.
            set.regions(Classify, &[label])
                .prefix()
                .page(Clean, P1)
                .regions(Budget, &[label])
                .page(SfxAnchor, P1)
                .page(Typeset, P1)
                .export()
        },
    );
}

/// Descartar una región omite además su máscara de texto, y recuperarla la
/// calcula. Cambiar entre otros dos tipos no la toca.
#[test]
fn row_ignored_region() {
    /// La clasificación solo cambia la primera vez que decide el editor.
    fn first_kind(set: Expected<'_>) -> Expected<'_> {
        let label = set.chain.label(P1);
        kind(set).regions(Classify, &[label])
    }
    fn kind(set: Expected<'_>) -> Expected<'_> {
        let label = set.chain.label(P1);
        set.regions(Detect, &[label])
            .regions(BubbleSeg, &[label])
            .regions(Ocr, &[label])
            .prefix()
            .page(Clean, P1)
            .regions(Budget, &[label])
            .page(SfxAnchor, P1)
            .page(Typeset, P1)
            .export()
    }
    let set_kind = |chain: &mut ChainProject, kind| {
        let label = chain.label(P1);
        chain.edit_region(label, |region| region.kind_mut().set_by_human(kind, None));
    };
    check(
        "región descartada",
        |chain| set_kind(chain, RegionKind::Ignore),
        first_kind,
    );
    let mut chain = ChainProject::completed();
    set_kind(&mut chain, RegionKind::Ignore);
    chain.run(&chain.authorized().relaunch_stale());
    check_from(
        chain,
        "región recuperada",
        |chain| set_kind(chain, RegionKind::SfxFloating),
        kind,
    );
}

/// La versión de las cajas y la de la máscara son independientes. Con las mismas
/// máscaras, la segunda no llega a las etapas siguientes.
#[test]
fn row_detection_versions() {
    // Si encuentra lo mismo, no se repite nada más: ni los globos, ni los tipos, que
    // la detección no cambia en una región que ya existe (§4.4).
    check(
        "versión de la detección",
        |chain| {
            chain
                .config
                .set_version(StageVersion::new(Detect, "otra", "", "", ""));
        },
        |set| set.pages(Detect),
    );
    check(
        "ajustes de la detección",
        |chain| {
            chain.config.set_detection(DetectionSettings {
                min_confidence: Confidence::new(0.5).unwrap(),
            });
        },
        |set| set.pages(Detect),
    );
    check(
        "versión de la máscara de texto",
        |chain| {
            chain.config.set_text_mask_version(OTHER_TEXT_MASK);
        },
        |set| {
            let all = all_regions(set.chain);
            set.regions(Detect, &all)
        },
    );
}

#[test]
fn row_effective_kind() {
    // Lo mismo que con un tipo corregido, sin tocar el prefijo: solo se
    // invalidan los lotes por su entrada variable.
    check(
        "otra clasificación efectiva",
        |chain| {
            chain
                .config
                .set_stage_setting(EffectiveClassification, "sugerencia", "NarrationBox");
        },
        |set| {
            let all = all_regions(set.chain);
            set.regions(EffectiveClassification, &all)
                .pages(Clean)
                .regions(Budget, &all)
                .batch(P1)
                .batch(P2)
                .pages(SfxAnchor)
                .pages(Typeset)
                .export()
        },
    );
    // `classify` propone otro tipo con la misma duda para un globo.
    check(
        "otro tipo automático",
        |chain| {
            chain
                .config
                .set_stage_setting(Classify, "tipo", "NarrationBox");
        },
        |set| {
            let (all, bubble) = (all_regions(set.chain), set.chain.bubble(P1));
            set.regions(Classify, &all)
                .prefix()
                .page(Clean, P1)
                .regions(Budget, &[bubble])
                .page(SfxAnchor, P1)
                .page(Typeset, P1)
                .export()
        },
    );
    // Y el mismo tipo con otra duda: solo la lee `clean`. Si el arte sale igual, nadie
    // más.
    let with_fixed_art = || {
        let mut config = remote_config(ConcurrencyLimits::new(2, 2).unwrap());
        config.set_stage_setting(Clean, FIXED_ART, "sí");
        let mut chain = ChainProject::with_pages(2, config);
        chain.run(&chain.authorized());
        chain
    };
    for (chain, changes_art) in [(ChainProject::completed(), true), (with_fixed_art(), false)] {
        check_from(
            chain,
            "otra duda sobre la limpieza",
            |chain| {
                chain.config.set_stage_setting(Classify, "duda", "sí");
            },
            |set| {
                let (all, bubble) = (all_regions(set.chain), set.chain.bubble(P1));
                let set = set
                    .regions(Classify, &all)
                    .regions(EffectiveClassification, &[bubble])
                    .page(Clean, P1);
                if changes_art {
                    set.page(Typeset, P1).export()
                } else {
                    set
                }
            },
        );
    }
    // Recalcularla con el mismo resultado no llega a nadie.
    check(
        "clasificación efectiva con el mismo resultado",
        |chain| {
            chain.config.set_version(StageVersion::new(
                EffectiveClassification,
                "otra",
                "",
                "",
                "",
            ));
        },
        |set| {
            let all = all_regions(set.chain);
            set.regions(EffectiveClassification, &all)
        },
    );
}

#[test]
fn row_background_treatment() {
    check(
        "tratamiento del texto de fondo",
        |chain| {
            let label = chain.label(P2);
            chain.edit_region(label, |region| {
                region
                    .background_mut()
                    .set_by_human(BackgroundTreatment::Note, None);
            });
        },
        |set| set.prefix().page(SfxAnchor, P2).page(Typeset, P2).export(),
    );
}

// -- Biblia, glosario, idioma de destino o guía lingüística ------------------

#[test]
fn row_glossary_target_and_linguistic_guide() {
    check(
        "glosario aplicado",
        |chain| {
            adopt_series(&mut chain.project, &chain.series_path, |writer| {
                writer.set_glossary(&[GlossaryEntry {
                    source: text("源"),
                    target: text("fuente"),
                }])
            });
        },
        |set| set.prefix().export(),
    );
    check(
        "idioma de destino del capítulo",
        |chain| {
            edit_chapter(chain, |chapter| {
                chapter.style.target = Some(TargetLanguage::EuropeanSpanish);
            });
        },
        |set| set.prefix().export(),
    );
    check(
        "guía lingüística",
        |chain| edit_style(chain, |style| style.honorifics.preserve = false),
        |set| set.prefix().export(),
    );
    // El nombre de la serie no lo lee ninguna pasada; solo la exportación.
    check(
        "nombre de la serie",
        |chain| {
            adopt_series(&mut chain.project, &chain.series_path, |writer| {
                writer.set_name("Otro nombre")
            });
        },
        |set| set.export(),
    );
}

#[test]
fn row_bible_result() {
    // Otra biblia cambia los dos lotes; si no sugiere otro tipo, el trabajo
    // local de limpieza y medida sigue vigente.
    let mut chain = ChainProject::completed();
    let bubble = chain.bubble(P1);
    chain.edit_region(bubble, |region| {
        region.source_text_mut().set_by_human(text("otro"), None);
    });
    chain.log.take();
    chain.run(&chain.authorized().relaunch_stale());
    let executed = chain.log.take();
    // La traducción del globo editado es otra: cambia su escena.
    let expected = Expected::new(&chain)
        .regions(Ocr, &[bubble])
        .prefix()
        .page(Typeset, P1)
        .keys;
    assert_eq!(executed.len(), expected.len(), "una unidad se repitió");
    assert_eq!(executed.into_iter().collect::<BTreeSet<_>>(), expected);
}

// -- Traducción, ancla manual o zona ocupada -------------------------------

#[test]
fn row_translation() {
    let translate = |region: &mut TextRegion| {
        region
            .translation_mut()
            .set_by_human(text("otra traducción"), None);
    };
    // El texto de un globo no cambia lo que miden las etiquetas.
    check(
        "traducción de un globo",
        |chain| {
            let bubble = chain.bubble(P1);
            chain.edit_region(bubble, translate);
        },
        |set| set.chapter(ResolveNotes).page(Typeset, P1).export(),
    );
    check(
        "traducción de un SFX",
        |chain| {
            let label = chain.label(P1);
            chain.edit_region(label, translate);
        },
        |set| {
            set.chapter(ResolveNotes)
                .page(SfxAnchor, P1)
                .page(Typeset, P1)
                .export()
        },
    );
}

#[test]
fn row_manual_anchor() {
    fn label_scene(set: Expected<'_>) -> Expected<'_> {
        set.page(SfxAnchor, P1).page(Typeset, P1).export()
    }
    check(
        "ancla manual",
        |chain| {
            let label = chain.label(P1);
            chain.edit_region(label, |region| {
                region
                    .sfx_anchor_mut()
                    .set_by_human(Point::new(500.0, 900.0).unwrap(), None);
            });
        },
        label_scene,
    );
    check(
        "ancla descartada",
        |chain| {
            let label = chain.label(P1);
            chain.edit_region(label, |region| region.sfx_anchor_mut().clear_by_human(None));
        },
        label_scene,
    );
}

// -- Notas -----------------------------------------------------------------

fn edit_explanation(note: &mut CulturalNote) {
    note.explanation_mut()
        .set_by_human(text("N. del T.: otra explicación"), None);
}

fn exclude(note: &mut CulturalNote) {
    note.disposition_mut()
        .set_by_human(NoteDisposition::Excluded, None);
}

#[test]
fn row_notes_on_the_page() {
    fn page_notes(set: Expected<'_>) -> Expected<'_> {
        set.chapter(ResolveNotes).page(Typeset, P1).export()
    }
    check(
        "contenido de una nota",
        |chain| edit_note(chain, P1, edit_explanation),
        page_notes,
    );
    // El término sirve para agrupar y anclar (§2.5), no se presenta.
    check(
        "término de una nota",
        |chain| {
            edit_note(chain, P1, |note| {
                note.term_mut().set_by_human(text("otro término"), None);
            });
        },
        |set| set.chapter(ResolveNotes).export(),
    );
    check(
        "nota excluida",
        |chain| edit_note(chain, P1, exclude),
        page_notes,
    );
    check(
        "ancla de una nota",
        |chain| {
            let bubble = chain.bubble(P1);
            let translation = chain
                .page(P1)
                .regions
                .into_iter()
                .find(|region| region.id() == bubble)
                .unwrap();
            let Some(NoteAnchor::Text { text_hash, .. }) = anchor(&translation) else {
                panic!("el globo tiene una nota anclada a su traducción");
            };
            edit_note(chain, P1, |note| {
                note.anchor_mut().set_by_human(
                    NoteAnchor::Text {
                        region_id: bubble,
                        text_hash,
                        byte_range: 0..4,
                    },
                    None,
                );
            });
        },
        page_notes,
    );
    // Aprobar sin cambiar la presentación solo afecta a la exportación.
    check(
        "nota aprobada",
        |chain| edit_note(chain, P1, |note| note.approve(hash(1), hash(1)).unwrap()),
        |set| set.export(),
    );
}

/// Capítulo cuya única nota incluida es la del texto de fondo de la página 2,
/// presentada en `destination`. Así, al mover su región, solo su ordinal
/// delata el cambio.
fn with_only_a_background_note(destination: NoteDestination) -> ChainProject {
    let mut chain = ChainProject::completed();
    let label = chain.label(P2);
    chain.edit_region(label, |region| {
        region
            .background_mut()
            .set_by_human(BackgroundTreatment::Note, None);
    });
    let chapter = chain.chapter;
    chain.edit(|writer| {
        let note = CulturalNote::new(
            NoteId::generate(&mut SequentialIdGenerator::new(1_799_000_000_000)),
            chapter,
            label,
            Tracked::human(text("letrero"), None),
            Tracked::human(text("N. del T.: letrero"), None),
            Tracked::human(NoteAnchor::Background { region_id: label }, None),
            Tracked::human(NoteDisposition::Included, None),
        )?;
        writer.put_note(&note)
    });
    edit_note(&mut chain, P1, exclude);
    edit_note(&mut chain, P2, exclude);
    edit_style(&mut chain, |style| style.notes.destination = destination);
    chain.run(&chain.authorized().relaunch_stale());
    chain
}

fn invert_regions_of_page_2(chain: &mut ChainProject) {
    let sequence = vec![chain.label(P2), chain.bubble(P2)];
    edit_page(chain, P2, |page| {
        page.set_region_sequence_by_human(sequence)
    });
}

/// La banda identifica una nota de fondo por página y región (§2.5): si cambia
/// el orden de su región, cambia la banda.
#[test]
fn row_background_note_in_the_band() {
    check_from(
        with_only_a_background_note(NoteDestination::Page),
        "orden de una región con nota de fondo",
        invert_regions_of_page_2,
        |set| {
            set.page(PanelsOrder, P2)
                .prefix()
                .page(SfxAnchor, P2)
                .page(Typeset, P2)
                .export()
        },
    );
}

/// Al final del capítulo, la identifica la sección. En su página no hay banda
/// ni llamada que cambien (§2.5).
#[test]
fn row_background_note_at_the_end_of_the_chapter() {
    check_from(
        with_only_a_background_note(NoteDestination::ChapterEnd),
        "orden de una región con nota de fondo al final",
        invert_regions_of_page_2,
        |set| {
            set.page(PanelsOrder, P2)
                .prefix()
                .page(SfxAnchor, P2)
                .chapter(Typeset)
                .export()
        },
    );
}

#[test]
fn row_note_band_and_destination() {
    check(
        "posición de la banda",
        |chain| {
            edit_page(chain, P1, |page| {
                page.note_band_mut()
                    .set_by_human(NoteBandPosition::Top, None);
            });
        },
        |set| set.page(Typeset, P1).export(),
    );
    check(
        "destino propio de una nota",
        |chain| {
            edit_note(chain, P2, |note| {
                note.destination_override_mut()
                    .set_by_human(NoteDestination::ChapterEnd, None);
            });
        },
        |set| set.page(Typeset, P2).chapter(Typeset).export(),
    );
    // El destino no lo leen las pasadas remotas.
    check(
        "modo de notas de la guía",
        |chain| {
            edit_style(chain, |style| {
                style.notes.destination = NoteDestination::ChapterEnd;
            });
        },
        |set| set.pages(Typeset).chapter(Typeset).export(),
    );
}

#[test]
fn row_notes_at_the_end_of_the_chapter() {
    let chapter_end = || {
        let mut chain = ChainProject::completed();
        edit_style(&mut chain, |style| {
            style.notes.destination = NoteDestination::ChapterEnd;
        });
        chain.run(&RunOptions::default());
        chain
    };
    // El texto solo está en la sección final; la llamada no cambia.
    check_from(
        chapter_end(),
        "contenido de una nota del final",
        |chain| edit_note(chain, P1, edit_explanation),
        |set| set.chapter(ResolveNotes).chapter(Typeset).export(),
    );
    // Quitar la primera nota renumera la llamada de la página siguiente.
    check_from(
        chapter_end(),
        "nota del final excluida",
        |chain| edit_note(chain, P1, exclude),
        |set| {
            set.chapter(ResolveNotes)
                .pages(Typeset)
                .chapter(Typeset)
                .export()
        },
    );
    // Quitar la última no renumera ninguna otra.
    check_from(
        chapter_end(),
        "última nota del final excluida",
        |chain| edit_note(chain, P2, exclude),
        |set| {
            set.chapter(ResolveNotes)
                .page(Typeset, P2)
                .chapter(Typeset)
                .export()
        },
    );
}

#[test]
fn the_chapter_section_exists_only_with_included_chapter_notes() {
    let section = |chain: &ChainProject| {
        let key = unit_key(Typeset, UnitScope::Chapter(chain.chapter));
        chain.plan().iter().any(|entry| entry.unit.key == key)
    };
    let mut chain = ChainProject::completed();
    assert!(!section(&chain));
    edit_style(&mut chain, |style| {
        style.notes.destination = NoteDestination::ChapterEnd;
    });
    assert!(section(&chain));
    edit_note(&mut chain, P1, exclude);
    assert!(section(&chain));
    edit_note(&mut chain, P2, exclude);
    assert!(!section(&chain), "no queda ninguna nota incluida");
}

// -- Fuente, tamaño o guía tipográfica --------------------------------------

#[test]
fn row_typography() {
    fn layout(set: Expected<'_>) -> Expected<'_> {
        let all = all_regions(set.chain);
        set.regions(Budget, &all)
            .pages(SfxAnchor)
            .pages(Typeset)
            .export()
    }
    check(
        "fuente",
        |chain| {
            chain.config.set_typography(TypographyConfig {
                font: Some(FontSpec {
                    family: "Prueba".to_owned(),
                    fingerprint: hash(77),
                    face_index: 0,
                }),
                ..TypographyConfig::default()
            });
        },
        layout,
    );
    check(
        "guía tipográfica",
        |chain| {
            edit_style(chain, |style| {
                style.typography.font_size = Some(FontSizeRange::new(8.0, 20.0).unwrap());
            });
        },
        layout,
    );
    // El tamaño cambia el max_chars de los globos, uno por lote.
    check(
        "tamaño, con otro max_chars",
        |chain| {
            chain.config.set_typography(TypographyConfig {
                max_size_milli_pt: Some(20_000),
                ..TypographyConfig::default()
            });
        },
        |set| layout(set).batch(P1).batch(P2),
    );
}

// -- Parche de limpieza ----------------------------------------------------

fn add_patch(chain: &mut ChainProject) -> CleanPatch {
    let mask = publish(chain, P1, b"parche");
    let patch = CleanPatch {
        id: PatchId::generate(&mut SequentialIdGenerator::new(1_764_549_000_000)),
        page_id: chain.pages[P1],
        source_hash: chain.page(P1).page.source().fingerprint,
        mask: mask_ref(&mask, AssetRole::PatchMask, MaskQuality::Usable),
        action: PatchAction::Restore,
    };
    chain.edit(|writer| writer.put_patch(&patch));
    patch
}

#[test]
fn row_clean_patch() {
    fn art(set: Expected<'_>) -> Expected<'_> {
        set.page(Clean, P1).page(Typeset, P1).export()
    }
    let patched = || {
        let mut chain = ChainProject::completed();
        let patch = add_patch(&mut chain);
        chain.run(&RunOptions::default());
        (chain, patch)
    };
    check(
        "parche nuevo",
        |chain| {
            add_patch(chain);
        },
        art,
    );
    let (chain, patch) = patched();
    check_from(
        chain,
        "acción de un parche",
        |chain| {
            let paint = publish(chain, P1, b"pintura");
            chain.edit(|writer| {
                writer.update_patch(patch.id, |patch| {
                    patch.action = PatchAction::Paint(AssetRef {
                        page_id: paint.page_id(),
                        role: AssetRole::PatchPaint,
                        fingerprint: paint.fingerprint(),
                    });
                    Ok(())
                })
            });
        },
        art,
    );
    let (chain, patch) = patched();
    check_from(
        chain,
        "máscara de un parche",
        |chain| {
            let mask = publish(chain, P1, b"otra zona");
            chain.edit(|writer| {
                writer.update_patch(patch.id, |patch| {
                    patch.mask = mask_ref(&mask, AssetRole::PatchMask, MaskQuality::Usable);
                    Ok(())
                })
            });
        },
        art,
    );
    let (chain, patch) = patched();
    check_from(
        chain,
        "imagen de un parche",
        |chain| {
            chain.edit(|writer| {
                writer.update_patch(patch.id, |patch| {
                    patch.source_hash = hash(200);
                    Ok(())
                })
            });
        },
        art,
    );
    let (chain, patch) = patched();
    check_from(
        chain,
        "parche retirado",
        |chain| chain.edit(|writer| writer.remove_patch(patch.id)),
        art,
    );
}
