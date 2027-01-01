//! Las pruebas con modelos reales leen `models/downloads` y comparten la
//! biblioteca, los hilos y los modelos abiertos, que son únicos por proceso.

mod bubble;
mod classify;
mod clean;
mod constants;
mod detections;
mod detector;
mod engine;
mod english;
mod files;
mod group;
mod inpaint;
mod known;
mod lama_manga;
mod lazy;
mod models;
mod ocr;
mod outline;
mod panels;
mod resize;
mod simple;
mod strokes;
mod tensors;
mod text_mask;
mod window;

use std::fmt::Display;
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::LazyLock;

use crate::{Model, Provider, Runtime, comic_detector, manga_ocr, paddle_ocr};

const THREADS: NonZeroU16 = NonZeroU16::new(4).unwrap();

/// Falla con el mensaje para el usuario, que dice cómo reponer el recurso.
fn ready<T, E: Display>(result: Result<T, E>) -> T {
    result.unwrap_or_else(|error| panic!("{error}"))
}

/// Ruta de un recurso instalado.
fn installed(name: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../models/downloads")
        .join(name);
    assert!(
        path.is_file(),
        "falta {name}: ejecuta `musubi init-models` en la raíz del repositorio"
    );
    path
}

static RUNTIME: LazyLock<Runtime> =
    LazyLock::new(|| ready(Runtime::load(&installed("onnxruntime.dll"), THREADS)));

static DETECTOR: LazyLock<Model> = LazyLock::new(|| {
    let path = installed("comic-detector");
    ready(comic_detector::open(&RUNTIME, &path, Provider::Cpu))
});

static ENCODER: LazyLock<Model> = LazyLock::new(|| {
    let path = installed("manga-ocr-encoder");
    ready(manga_ocr::open_encoder(&RUNTIME, &path, Provider::Cpu))
});

static CROSS_KV: LazyLock<Model> = LazyLock::new(|| {
    let path = installed("manga-ocr-cross-kv");
    ready(manga_ocr::open_cross_kv(&RUNTIME, &path, Provider::Cpu))
});

static DECODER_STEP: LazyLock<Model> = LazyLock::new(|| {
    let path = installed("manga-ocr-decoder-step");
    ready(manga_ocr::open_decoder_step(
        &RUNTIME,
        &path,
        Provider::Cpu,
        &CROSS_KV,
    ))
});

static LINE_DETECTOR: LazyLock<Model> = LazyLock::new(|| {
    let path = installed(paddle_ocr::LINE_DETECTOR.id);
    ready(paddle_ocr::open_line_detector(
        &RUNTIME,
        &path,
        Provider::Cpu,
    ))
});

static RECOGNIZER: LazyLock<Model> = LazyLock::new(|| {
    let path = installed(paddle_ocr::RECOGNIZER.id);
    ready(paddle_ocr::open_recognizer(&RUNTIME, &path, Provider::Cpu))
});
