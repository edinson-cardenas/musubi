//! Memoria máxima que reserva una importación (§3.2, §5).
//!
//! Mide las reservas reales con un asignador que las cuenta. Es una sola prueba
//! porque el contador es de todo el proceso. El único código `unsafe` es este
//! asignador, que delega en el del sistema.

mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::fs;
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use musubi_domain::stages::ingest::{
    IngestError, IngestRequest, IngestedPage, Ingestor, OpenedSource, SourcePage,
};
use musubi_domain::{Fingerprint, SourceLanguage, TargetLanguage};
use musubi_pipeline::{
    CancellationToken, ConcurrencyLimits, ImportOutcome, ImportRequest, LocalIngestor,
    Orchestrator, PipelineConfig,
};
use support::Rendezvous;
use support::pdf::{FakePdf, Sheet};

struct Counting;

static CURRENT: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grow(bytes: usize) {
    PEAK.fetch_max(CURRENT.fetch_add(bytes, Relaxed) + bytes, Relaxed);
}

// SAFETY: cada llamada se delega sin cambios en `System`, que cumple el
// contrato; los contadores son atómicos y no reservan memoria.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grow(layout.size());
        // SAFETY: quien llama cumple el contrato de `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        grow(layout.size());
        // SAFETY: quien llama cumple el contrato de `alloc_zeroed`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        CURRENT.fetch_sub(layout.size(), Relaxed);
        // SAFETY: `pointer` procede de `System` con este mismo `layout`.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // Mientras copia conviven el búfer antiguo y el nuevo.
        grow(size);
        CURRENT.fetch_sub(layout.size(), Relaxed);
        // SAFETY: `pointer` procede de `System` con este mismo `layout`.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const WIDTH: u32 = 600;
const HEIGHT: u32 = 800;
/// Una página decodificada en RGB.
const IMAGE: usize = WIDTH as usize * HEIGHT as usize * 3;

/// Retiene cada página leída hasta que se han leído tantas como hilos.
struct Together(Arc<Rendezvous>);

struct TogetherSource(Arc<Rendezvous>, Box<dyn OpenedSource>);

impl Ingestor for Together {
    fn open(
        &self,
        request: &IngestRequest,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn OpenedSource>, IngestError> {
        let folder = LocalIngestor::default().open(request, cancelled)?;
        Ok(Box::new(TogetherSource(Arc::clone(&self.0), folder)))
    }
}

impl OpenedSource for TogetherSource {
    fn pages(&self) -> &[SourcePage] {
        self.1.pages()
    }

    fn document_fingerprint(&self) -> Option<Fingerprint> {
        self.1.document_fingerprint()
    }

    fn load(&self, page: &SourcePage) -> Result<IngestedPage, IngestError> {
        let loaded = self.1.load(page);
        assert!(self.0.arrive(Duration::from_secs(30)));
        loaded
    }
}

/// Máximo reservado al importar `pages` páginas con `limit` en vuelo.
fn peak(pages: usize, limit: usize) -> usize {
    let folder = tempfile::tempdir().unwrap();
    let input = folder.path().join("entrada");
    fs::create_dir(&input).unwrap();
    // Ruido: el PNG ocupa casi lo mismo que la imagen, el peor caso.
    let mut seed = 1_u32;
    let image = RgbImage::from_fn(WIDTH, HEIGHT, |_, _| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let [_, bytes @ ..] = seed.to_be_bytes();
        Rgb(bytes)
    });
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image)
        .write_to(&mut bytes, ImageFormat::Png)
        .unwrap();
    let bytes = bytes.into_inner();
    for number in 1..=pages {
        fs::write(input.join(format!("{number}.png")), &bytes).unwrap();
    }
    drop(bytes);
    let request = ImportRequest {
        project: folder.path().join("cap.musubi"),
        input,
        series: None,
        source_language: SourceLanguage::Japanese,
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    };
    let limits = ConcurrencyLimits::new(limit, 8).unwrap();
    let mut orchestrator = Orchestrator::new(PipelineConfig::new(limits));
    orchestrator.register_ingestor(Arc::new(Together(Rendezvous::new(limit))));

    let start = CURRENT.load(Relaxed);
    PEAK.store(start, Relaxed);
    let imported = orchestrator
        .import_project(&request, &CancellationToken::new(), || {})
        .unwrap();
    assert!(imported.failed.is_empty());
    let slots = imported.project.import_slots().unwrap();
    assert_eq!(slots.len(), pages);
    PEAK.load(Relaxed) - start
}

/// Máximo reservado al comparar un proyecto de `pages` páginas con otra copia
/// de su PDF, con varios hilos disponibles.
fn peak_of_a_comparison(pages: usize) -> usize {
    let folder = tempfile::tempdir().unwrap();
    let request = ImportRequest {
        project: folder.path().join("cap.musubi"),
        input: folder.path().join("cap.pdf"),
        series: None,
        source_language: SourceLanguage::Japanese,
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    };
    let limits = ConcurrencyLimits::new(4, 8).unwrap();
    let mut orchestrator = Orchestrator::new(PipelineConfig::new(limits));
    let pdf = FakePdf::default();
    orchestrator.register_ingestor(Arc::new(pdf.clone()));
    let sheet = Sheet {
        width: WIDTH,
        height: HEIGHT,
        color: true,
        ..Sheet::numbered(1)
    };
    let import = |mark| {
        pdf.save(&request.input, mark, Ok(vec![sheet; pages]));
        orchestrator
            .import_project(&request, &CancellationToken::new(), || {})
            .unwrap()
            .outcome
    };
    assert_eq!(import("original"), ImportOutcome::Created);
    let start = CURRENT.load(Relaxed);
    PEAK.store(start, Relaxed);
    assert_eq!(import("copia"), ImportOutcome::Resumed);
    PEAK.load(Relaxed) - start
}

/// La memoria depende de las páginas en vuelo y no de las que tiene la entrada.
#[test]
fn memory_is_bounded_by_the_pages_in_flight() {
    let one = peak(1, 1);
    assert!(one > IMAGE, "el contador no ve la imagen: {one}");
    let margin = IMAGE / 4;
    let many = peak(6, 1);
    assert!(many <= one + margin, "una a una: {many} frente a {one}");
    let three = peak(6, 3);
    assert!(three > 3 * IMAGE, "no hubo tres a la vez: {three}");
    assert!(
        three <= 3 * one + margin,
        "de tres en tres: {three} frente a {one}"
    );

    // Comparar otra copia de un PDF tampoco retiene más de una página, ni una
    // segunda imagen con lo guardado. Lo demás son búferes del decodificador.
    let compared = peak_of_a_comparison(6);
    assert!(compared > IMAGE, "no se leyó ninguna página: {compared}");
    assert!(
        compared < IMAGE + IMAGE / 2,
        "más de una imagen a la vez: {compared}"
    );
    println!("al comparar seis: {compared}");
    println!("una: {one}; seis de una en una: {many}; de tres en tres: {three}");
}
