//! Carga diferida y registro del proveedor.

use std::cell::RefCell;
use std::fs;
use std::io;
use std::num::NonZeroU16;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex, Once, mpsc};
use std::thread;
use std::time::Duration;

use musubi_domain::geometry::{PixelSize, Rect};
use musubi_domain::id::{PageId, RegionId, SequentialIdGenerator};
use musubi_domain::image::{ImageView, PixelFormat};
use musubi_domain::stages::vision::{DetectInput, Detector, TextMaskInput, VisionError};

use super::{RUNTIME, THREADS, installed};
use crate::detector::DetectionSettings;
use crate::identity;
use crate::lazy::Lazy;
use crate::{
    ComicTextDetector, InferenceConfig, LoadError, ModelError, Provider, RuntimeError,
    default_threads,
};

pub(super) fn ids() -> (PageId, RegionId) {
    let mut ids = SequentialIdGenerator::new(0);
    (PageId::generate(&mut ids), RegionId::generate(&mut ids))
}

/// Página gris de 8 × 8 con un cuadrado negro.
fn with_page<T>(run: impl FnOnce(ImageView<'_>) -> T) -> T {
    let ink = |i: usize| (2..6).contains(&(i % 8)) && (2..5).contains(&(i / 8));
    let data: Vec<u8> = (0..64).map(|i| if ink(i) { 0 } else { 255 }).collect();
    let size = PixelSize::new(8, 8).unwrap();
    run(ImageView::new(size, PixelFormat::Gray8, &data).unwrap())
}

fn detect(detector: &ComicTextDetector) -> Result<usize, VisionError> {
    let page_id = ids().0;
    with_page(|image| detector.detect(&DetectInput { page_id, image }))
        .map(|output| output.detections.len())
}

fn detector(library: &Path, model: &Path) -> ComicTextDetector {
    let config = InferenceConfig {
        library: library.to_owned(),
        threads: THREADS,
        provider: Provider::Cpu,
    };
    ComicTextDetector::new(config, model.to_owned(), DetectionSettings::default())
}

#[test]
fn the_first_detection_loads_the_model() {
    let detector = detector(&installed("onnxruntime.dll"), &installed("comic-detector"));
    assert!(detector.providers().is_none() && !detector.is_loaded());
    detect(&detector).unwrap();
    assert!(detector.is_loaded());
    assert_eq!(detector.providers().unwrap().active, Provider::Cpu);
    assert!(detector.load_error().is_none());
}

#[test]
fn the_text_mask_does_not_load_the_model() {
    let nowhere = Path::new("no existe");
    let detector = detector(nowhere, nowhere);
    let (page_id, region_id) = ids();
    let mask = with_page(|image| {
        detector.text_mask(&TextMaskInput {
            page_id,
            region_id,
            image,
            bbox: Rect::new(0.0, 0.0, 8.0, 8.0).unwrap(),
        })
    });
    assert_eq!(mask.unwrap().unwrap().mask.count_set(), 12);
    assert!(detector.load_error().is_none() && detector.providers().is_none());
    assert!(!detector.is_loaded());
}

/// Instalar el archivo después no cambia nada: no se vuelve a leer.
#[test]
fn a_failed_load_is_kept_with_its_cause() {
    let folder = tempfile::tempdir().unwrap();
    let model = folder.path().join("carpeta-privada-model");
    let detector = detector(&installed("onnxruntime.dll"), &model);
    assert!(detector.load_error().is_none());
    assert!(matches!(
        detect(&detector),
        Err(VisionError::ModelUnavailable)
    ));
    fs::copy(installed("comic-detector"), &model).unwrap();
    assert!(matches!(
        detect(&detector),
        Err(VisionError::ModelUnavailable)
    ));
    assert!(!detector.is_loaded());
    let error = detector.load_error().unwrap();
    assert!(matches!(
        error,
        LoadError::Model(ModelError::Missing {
            id: "comic-detector"
        })
    ));
    assert!(detector.providers().is_none());
    assert!(!format!("{error} {error:?}").contains("privada"));

    let detector = self::detector(&folder.path().join("privada.dll"), &model);
    assert!(matches!(
        detect(&detector),
        Err(VisionError::ModelUnavailable)
    ));
    let error = detector.load_error().unwrap();
    assert!(matches!(error, LoadError::Runtime(RuntimeError::Missing)));
    assert!(!format!("{error} {error:?}").contains("privada"));
}

#[test]
fn several_threads_load_only_once() {
    for fails in [false, true] {
        let loads = Arc::new(AtomicUsize::new(0));
        let count = loads.clone();
        let lazy = Lazy::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(50));
            if fails {
                Err(RuntimeError::Missing.into())
            } else {
                Ok(7)
            }
        });
        assert!(lazy.loaded().is_none());
        let start = Barrier::new(4);
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    start.wait();
                    for _ in 0..3 {
                        assert_eq!(lazy.get().is_err(), fails);
                    }
                });
            }
        });
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        assert_eq!(lazy.loaded().unwrap().is_err(), fails);
    }
}

/// Consultar la causa mientras otro hilo carga no espera a que termine. Todas las
/// esperas tienen plazo: si la consulta se bloquea, la carga acaba sola y la prueba
/// falla en vez de colgarse.
#[test]
fn asking_for_the_cause_does_not_wait_for_the_load() {
    const DEADLINE: Duration = Duration::from_secs(10);
    let (started, loading) = mpsc::channel();
    let (release, finish) = mpsc::channel::<()>();
    let finish = Mutex::new(finish);
    let lazy = Lazy::new(move || {
        started.send(()).unwrap();
        // Agotar el plazo también la termina.
        let _ = finish.lock().unwrap().recv_timeout(DEADLINE);
        Ok(())
    });
    let (is_loading, was_pending) = thread::scope(|scope| {
        scope.spawn(|| lazy.get().is_ok());
        let is_loading = loading.recv_timeout(DEADLINE).is_ok();
        let was_pending = lazy.loaded().is_none();
        // Falla si la carga ya ha acabado, y entonces no hay nada que liberar.
        let _ = release.send(());
        (is_loading, was_pending)
    });
    assert!(is_loading && was_pending);
    assert!(lazy.loaded().unwrap().is_ok());
}

#[test]
fn the_configuration_does_not_show_the_path() {
    let config = InferenceConfig::new("C:/privada/onnxruntime.dll".into());
    assert_eq!(config.provider, Provider::Cpu);
    assert_eq!(config.threads, default_threads());
    assert!(!format!("{config:?}").contains("privada"));
}

#[test]
fn default_threads_leave_room_for_the_rest() {
    let logical = thread::available_parallelism().unwrap().get();
    let threads = usize::from(default_threads().get());
    assert!(threads <= logical.div_ceil(2), "{threads} de {logical}");
}

thread_local! {
    static LOG: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

struct ThreadLog;

impl io::Write for ThreadLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        LOG.with_borrow_mut(|log| log.extend_from_slice(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Registros que escribe `run` en este hilo. El suscriptor es el mismo para todo
/// el proceso: uno por prueba pierde registros si otra crea el suyo a la vez.
pub(super) fn captured(run: impl FnOnce()) -> String {
    static SUBSCRIBER: Once = Once::new();
    SUBSCRIBER.call_once(|| {
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .with_writer(|| ThreadLog)
            .init();
    });
    LOG.take();
    run();
    String::from_utf8(LOG.take()).unwrap()
}

#[test]
fn opening_a_model_logs_its_provider_without_paths() {
    let path = installed(identity::IDENTITY.id);
    let folder = path.parent().unwrap().to_str().unwrap().to_owned();
    let log = captured(|| {
        identity::open(&RUNTIME, &path, Provider::Cpu).unwrap();
    });
    assert!(log.contains("INFO"), "{log}");
    assert!(log.contains("model=\"s0-inference-identity\""), "{log}");
    assert!(log.contains("requested=cpu active=cpu"), "{log}");
    assert!(
        !log.contains(&folder) && !log.contains("downloads"),
        "{log}"
    );
}

#[test]
fn a_failed_load_is_logged_once_without_paths() {
    let folder = tempfile::tempdir().unwrap();
    let missing = folder.path().join("privada");
    let detector = detector(&missing, &missing);
    let log = captured(|| {
        for _ in 0..3 {
            detect(&detector).unwrap_err();
        }
    });
    assert_eq!(
        log.matches("no se pudo cargar un modelo").count(),
        1,
        "{log}"
    );
    // La CLI ya avisa al usuario.
    assert!(log.contains("INFO") && !log.contains("WARN"), "{log}");
    assert!(!log.contains("privada"), "{log}");
}

#[test]
fn threads_must_match_the_process() {
    let config = InferenceConfig {
        library: installed("onnxruntime.dll"),
        threads: NonZeroU16::new(RUNTIME.threads().get() + 1).unwrap(),
        provider: Provider::Cpu,
    };
    let model = installed("comic-detector");
    let detector = ComicTextDetector::new(config, model, DetectionSettings::default());
    assert!(matches!(
        detect(&detector),
        Err(VisionError::ModelUnavailable)
    ));
    assert!(matches!(
        detector.load_error(),
        Some(LoadError::Runtime(RuntimeError::ThreadLimitConflict { .. }))
    ));
}
