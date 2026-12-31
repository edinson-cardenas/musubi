//! Cuántas veces se decodifica cada página al detectar un capítulo y se resumen sus
//! cajas al segmentarlo (§5, §6.3).
//!
//! Se cuentan los tramos de cada trabajo con un suscriptor para todo el
//! proceso, así que las pruebas y las mediciones de este binario se turnan.

mod support;

use musubi_domain::stages::vision::{
    BubbleSegmentInput, BubbleSegmenter, ClassifyInput, DetectInput, DetectOutput, Detection,
    DetectionClass, Detector, KindProposal, MaskProposal, RegionClassifier, TextMaskInput,
    VisionError,
};
use musubi_domain::{MaskBitmap, PixelPoint, PixelRect};
use musubi_pipeline::{BubbleSegStage, ClassifyStage, DetectStage, EffectiveClassificationStage};
use support::*;

static DECODED: AtomicUsize = AtomicUsize::new(0);
/// Veces que se resumieron las cajas de una página.
static BOXES_HASHED: AtomicUsize = AtomicUsize::new(0);
/// Veces que se decodificaron las detecciones de una página.
static DETECTIONS_READ: AtomicUsize = AtomicUsize::new(0);
/// La tiene quien usa los contadores.
static TURN: Mutex<()> = Mutex::new(());

struct CountWork;

fn counter(span: &str) -> Option<&'static AtomicUsize> {
    match span {
        "pipeline.page_image" => Some(&DECODED),
        "pipeline.text_boxes" => Some(&BOXES_HASHED),
        "pipeline.detections" => Some(&DETECTIONS_READ),
        _ => None,
    }
}

impl tracing::Subscriber for CountWork {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        counter(metadata.name()).is_some()
    }

    fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        if let Some(counter) = counter(span.metadata().name()) {
            counter.fetch_add(1, Ordering::SeqCst);
        }
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, _: &tracing::Event<'_>) {}

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

/// Encuentra los mismos textos en cada página, en filas de tres.
struct Grid(u32);

impl Detector for Grid {
    fn detect(&self, _: &DetectInput<'_>) -> Result<DetectOutput, VisionError> {
        let detections = (0..self.0)
            .map(|index| Detection {
                bbox: rect(
                    (index % 3 * 60 + 5) as f32,
                    (index / 3 * 50 + 5) as f32,
                    40.0,
                    30.0,
                ),
                class: DetectionClass::TextBubble,
                confidence: Confidence::new(0.9).unwrap(),
                is_class_doubtful: false,
            })
            .collect();
        Ok(DetectOutput { detections })
    }

    fn text_mask(&self, input: &TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        let page = input.image.size();
        let origin = PixelPoint {
            x: input.bbox.x() as u32,
            y: input.bbox.y() as u32,
        };
        let area = PixelRect::new(origin, PixelSize::new(40, 30).unwrap()).unwrap();
        let bits = (0..1200).map(|index| index % 7 == 0).collect();
        Ok(Some(MaskProposal {
            mask: MaskBitmap::new(MaskExtent::Crop(area), page, bits).unwrap(),
            quality: MaskQuality::Usable,
            confidence: None,
        }))
    }
}

impl BubbleSegmenter for Grid {
    fn segment(&self, input: &BubbleSegmentInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        assert_eq!(input.other_text_boxes.len(), self.0 as usize - 1);
        Ok(None)
    }
}

impl RegionClassifier for Grid {
    fn classify(&self, input: &ClassifyInput<'_>) -> Result<KindProposal, VisionError> {
        assert!(input.detected.is_some());
        Ok(KindProposal {
            kind: RegionKind::DialogueBubble,
            confidence: Confidence::new(0.5).unwrap(),
            has_cleaning_doubt: false,
        })
    }
}

/// Detecta un capítulo nuevo y devuelve las páginas decodificadas y el tiempo.
fn detect(pages: usize, regions: u32, size: [u32; 2], limits: [usize; 2]) -> (usize, Duration) {
    let _turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = tracing::subscriber::set_global_default(CountWork);
    let folder = tempfile::tempdir().unwrap();
    let input = folder.path().join("entrada");
    std::fs::create_dir(&input).unwrap();
    for page in 0..pages {
        // Con ruido, como un escaneo: el PNG se comprime poco.
        let image = image::RgbImage::from_fn(size[0], size[1], |x, y| {
            let noise = (x + y * size[0] + page as u32).wrapping_mul(0x9E37_79B9) >> 27;
            image::Rgb([200 + noise as u8, 180 + noise as u8, 190 - noise as u8])
        });
        image.save(input.join(format!("{page}.png"))).unwrap();
    }
    let request = ImportRequest {
        project: folder.path().join("cap01.musubi"),
        input,
        series: None,
        source_language: SourceLanguage::Japanese,
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    };
    let mut project = import_project(&request, &CancellationToken::new())
        .unwrap()
        .project;
    let [pages_in_flight, cpu_tasks] = limits;
    let mut orchestrator = Orchestrator::new(PipelineConfig::new(
        ConcurrencyLimits::new(pages_in_flight, cpu_tasks).unwrap(),
    ));
    orchestrator.register(DetectStage::new(Arc::new(Grid(regions))));
    DECODED.store(0, Ordering::SeqCst);
    let start = Instant::now();
    let report = orchestrator
        .run_blocking(&mut project, &RunOptions::default(), None)
        .unwrap();
    let elapsed = start.elapsed();
    let regions = regions as usize;
    assert_eq!(report.executed, pages * (regions + 1), "{report:?}");
    for page in project.load().unwrap().0.pages {
        assert_eq!(page.regions.len(), regions);
        for region in page.regions {
            assert!(region.text_mask().value().is_some());
        }
    }
    (DECODED.load(Ordering::SeqCst), elapsed)
}

/// Las máscaras de una página se terminan antes de soltar su imagen.
#[test]
fn a_page_is_decoded_once_to_detect_it_and_its_masks() {
    for limits in [[1, 1], [2, 2], [2, 4]] {
        let (decoded, _) = detect(6, 5, [200, 300], limits);
        assert_eq!(decoded, 6, "{limits:?}");
    }
}

/// Todas las etapas de región en una página con muchas. Devuelve las veces que se
/// resumieron sus cajas y lo que tardó cada etapa.
fn process_page(regions: u32) -> (usize, [Duration; 4]) {
    let _turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = tracing::subscriber::set_global_default(CountWork);
    let folder = tempfile::tempdir().unwrap();
    let input = folder.path().join("entrada");
    std::fs::create_dir(&input).unwrap();
    std::fs::write(
        input.join("1.png"),
        png(200, 50 * regions.div_ceil(3) + 5, 200),
    )
    .unwrap();
    let request = ImportRequest {
        project: folder.path().join("cap01.musubi"),
        input,
        series: None,
        source_language: SourceLanguage::Japanese,
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    };
    let mut project = import_project(&request, &CancellationToken::new())
        .unwrap()
        .project;
    let vision = Arc::new(Grid(regions));
    let mut orchestrator =
        Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()));
    orchestrator
        .register(DetectStage::new(vision.clone()))
        .register(BubbleSegStage::new(vision.clone()))
        .register(ClassifyStage::new(vision))
        .register(EffectiveClassificationStage);
    BOXES_HASHED.store(0, Ordering::SeqCst);
    DECODED.store(0, Ordering::SeqCst);
    DETECTIONS_READ.store(0, Ordering::SeqCst);
    let mut executed = 0;
    let elapsed = [
        StageKind::Detect,
        StageKind::BubbleSeg,
        StageKind::Classify,
        StageKind::EffectiveClassification,
    ]
    .map(|stage| {
        let start = Instant::now();
        let options = RunOptions::default().between(None, Some(stage));
        let report = orchestrator.run_blocking(&mut project, &options, None);
        executed += report.unwrap().executed;
        start.elapsed()
    });
    assert_eq!(executed, 1 + 4 * regions as usize);
    // Una vez por cada etapa que lee la imagen.
    assert_eq!(DECODED.load(Ordering::SeqCst), 3);
    // Una vez en `bubble_seg` y otra en `classify`, que son ejecuciones distintas.
    assert_eq!(DETECTIONS_READ.load(Ordering::SeqCst), 2);
    (BOXES_HASHED.load(Ordering::SeqCst), elapsed)
}

/// Tras confirmar cada globo o cada tipo se vuelve a planificar su página. El plan no
/// puede recorrer todas las cajas por cada región, o una página con miles no
/// terminaría.
#[test]
fn the_boxes_of_a_page_are_hashed_once_per_plan() {
    const REGIONS: usize = 60;
    let (hashed, _) = process_page(REGIONS as u32);
    // Un plan por confirmación, y los de empezar y terminar cada etapa.
    assert!((1..2 * REGIONS + 20).contains(&hashed), "{hashed}");
}

/// Lo que cuesta una página con muchas regiones, sin contar los adaptadores.
#[test]
#[ignore = "medición manual"]
fn measure_a_page_with_many_regions() {
    for regions in [60, 120, 240] {
        let (_, elapsed) = process_page(regions);
        println!("{regions} regiones: {elapsed:.2?} por etapa");
    }
}

#[test]
#[ignore = "medición manual"]
fn measure_the_detection_of_a_large_chapter() {
    for limits in [[1, 1], [2, 2]] {
        let (decoded, elapsed) = detect(25, 15, [1764, 2508], limits);
        println!("{limits:?}: {decoded} decodificaciones, {elapsed:.2?}");
    }
}

/// Lo que cuesta planificar en un capítulo con muchas regiones.
#[test]
#[ignore = "medición manual"]
fn measure_the_planning_of_a_long_chapter() {
    for limits in [[1, 1], [2, 2]] {
        for pages in [50, 100, 200] {
            let (decoded, elapsed) = detect(pages, 20, [200, 400], limits);
            println!("{limits:?}, {pages} páginas: {decoded} decodificaciones, {elapsed:.2?}");
        }
    }
}
