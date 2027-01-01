//! Memoria que reserva `clean` con una página que declara un tamaño falso (§5, §6.4).

#[path = "support/memory.rs"]
mod memory;
mod support;

use std::sync::atomic::Ordering::Relaxed;

use memory::{CURRENT, PEAK};
use musubi_domain::stages::vision::{
    ClassifyInput, InpaintInput, InpaintOutput, Inpainter, KindProposal, RegionClassifier,
    VisionError,
};
use musubi_domain::{PixelPoint, PixelRect};
use musubi_pipeline::{ClassifyStage, CleanStage, EffectiveClassificationStage};
use support::*;

/// Lo que declara la página: con un byte por píxel serían 400 MB.
const DECLARED: u32 = 20_000;

/// El tipo es del editor, y la unidad falla antes de llamar al relleno.
struct Unused;

impl RegionClassifier for Unused {
    fn classify(&self, _: &ClassifyInput<'_>) -> Result<KindProposal, VisionError> {
        panic!("no se clasifica nada");
    }
}

impl Inpainter for Unused {
    fn inpaint(&self, _: &InpaintInput<'_>) -> Result<InpaintOutput, VisionError> {
        panic!("no se rellena nada");
    }
}

/// Un proyecto ajeno puede declarar cualquier tamaño con máscaras de un píxel.
#[test]
fn a_false_page_size_reserves_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("entrada");
    std::fs::create_dir(&input).unwrap();
    std::fs::write(input.join("1.png"), png(40, 40, 90)).unwrap();
    let request = ImportRequest {
        project: directory.path().join("cap01.musubi"),
        input,
        series: None,
        source_language: SourceLanguage::Japanese,
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    };
    let imported = import_project(&request, &CancellationToken::new());
    let mut project = imported.unwrap().project;
    let page = project.load().unwrap().0.pages.remove(0).page;
    let page_id = page.id();

    let pixel = PixelSize::new(1, 1).unwrap();
    let asset = project.assets().publish(page_id, &one_pixel()).unwrap();
    let mask = |role| MaskRef {
        extent: MaskExtent::Crop(PixelRect::new(PixelPoint { x: 5, y: 5 }, pixel).unwrap()),
        ..mask_ref(&asset, role, MaskQuality::Usable)
    };
    let mut ids = SequentialIdGenerator::new(1);
    let regions = [RegionKind::DialogueBubble, RegionKind::SfxFloating].map(|kind| {
        let geometry = RegionGeometry::from_bbox(rect(4.0, 4.0, 4.0, 4.0));
        let mut region = TextRegion::new(
            RegionId::generate(&mut ids),
            page_id,
            Tracked::human(geometry, None),
            Tracked::human(kind, None),
            0,
        )
        .unwrap();
        let (text, bubble) = (mask(AssetRole::TextMask), mask(AssetRole::BubbleMask));
        region.text_mask_mut().set_by_human(text, None);
        region.bubble_mask_mut().set_by_human(bubble, None);
        region
    });
    let mut parts = page.into_parts();
    let size = PixelSize::new(DECLARED, DECLARED).unwrap();
    parts.dimensions = PageDimensions::new(size, parts.dimensions.physical());
    edit_from_another_opening(&request.project, |writer| {
        writer.put_page(&Page::from_persisted(parts))?;
        writer.confirm_asset(&asset)?;
        regions
            .iter()
            .try_for_each(|region| writer.put_region(region))
    });

    confirm_decisions(&project, &request.project);

    let mut orchestrator = Orchestrator::new(PipelineConfig::default());
    orchestrator
        .register(ClassifyStage::new(Arc::new(Unused)))
        .register(EffectiveClassificationStage)
        .register(CleanStage::new(Arc::new(Unused)));
    let start = CURRENT.load(Relaxed);
    PEAK.store(start, Relaxed);
    let report = orchestrator
        .run_blocking(&mut project, &RunOptions::default(), None)
        .unwrap();
    let peak = PEAK.load(Relaxed) - start;
    let unit = unit_key(StageKind::Clean, UnitScope::Page(page_id));
    assert_eq!(report.outcome_for(&unit), Some(UnitOutcome::Failed));
    assert!(peak < 32 << 20, "reservó {peak} bytes");
}

/// Anota en cada decisión del editor las entradas que tenía: sin ellas está obsoleta.
fn confirm_decisions(project: &Project, root: &Path) {
    let content = project.load().unwrap().0;
    let series = project.applied_series().unwrap();
    edit_from_another_opening(root, |writer| {
        for region in &content.pages[0].regions {
            let inputs = |field| {
                let element = ElementRef::Region(region.id());
                decision_inputs(&content, &series, element, field)
            };
            writer.update_region(region.id(), |region| {
                region
                    .kind_mut()
                    .confirm_by_human(inputs(EditorialField::Kind));
                let text = inputs(EditorialField::TextMask);
                region.text_mask_mut().confirm_by_human(text).unwrap();
                let bubble = inputs(EditorialField::BubbleMask);
                region.bubble_mask_mut().confirm_by_human(bubble).unwrap();
                Ok(())
            })?;
        }
        Ok(())
    });
}

/// PNG de 1 bit de un píxel marcado.
fn one_pixel() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::One);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[0x80]).unwrap();
    writer.finish().unwrap();
    bytes
}
