//! Cuántas veces se decodifica cada página al detectar un capítulo (§5, §6.3).
//!
//! Se cuentan los tramos `pipeline.page_image` con un suscriptor para todo el
//! proceso, así que las pruebas y las mediciones de este binario se turnan.

mod support;

use musubi_domain::stages::vision::{
    DetectInput, DetectOutput, Detection, DetectionClass, Detector, MaskProposal, TextMaskInput,
    VisionError,
};
use musubi_domain::{MaskBitmap, PixelPoint, PixelRect};
use musubi_pipeline::DetectStage;
use support::*;

static DECODED: AtomicUsize = AtomicUsize::new(0);
/// La tiene quien usa el contador.
static TURN: Mutex<()> = Mutex::new(());

struct CountDecodings;

impl tracing::Subscriber for CountDecodings {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.name() == "pipeline.page_image"
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        DECODED.fetch_add(1, Ordering::SeqCst);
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

/// Detecta un capítulo nuevo y devuelve las páginas decodificadas y el tiempo.
fn detect(pages: usize, regions: u32, size: [u32; 2], limits: [usize; 2]) -> (usize, Duration) {
    let _turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = tracing::subscriber::set_global_default(CountDecodings);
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
