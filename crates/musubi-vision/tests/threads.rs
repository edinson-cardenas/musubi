//! Todos los modelos comparten un grupo de hilos con el límite pedido (§3.2).
//!
//! Es la única prueba de este binario: cuenta los hilos del proceso.

#![cfg(windows)]

mod common;

use std::num::NonZeroU16;
use std::process::{self, Command};
use std::thread;

use common::installed;
use musubi_vision::{Provider, Runtime, identity, manga_ocr};

/// Hilos que el sistema puede crear o terminar por su cuenta durante la prueba.
const SYSTEM_THREADS: usize = 12;

/// Sesiones de Identity, además de las dos de OCR.
const SMALL_SESSIONS: usize = 16;

fn process_threads() -> usize {
    let query = format!("(Get-Process -Id {}).Threads.Count", process::id());
    let output = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &query])
        .output()
        .unwrap();
    let count = String::from_utf8_lossy(&output.stdout);
    match count.trim().parse() {
        Ok(count) if output.status.success() => count,
        _ => panic!(
            "powershell no contó los hilos ({}): {count}{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ),
    }
}

#[test]
fn models_share_one_bounded_thread_pool() {
    // Sin límite, ONNX Runtime crea en cada grupo un hilo por núcleo, contando
    // el que llama. Con este límite, un grupo por sesión en lugar del común
    // queda por debajo del mínimo. Si se suman al común, basta un hilo más por
    // sesión, el caso de dos núcleos, para superar el máximo.
    let processors = thread::available_parallelism().unwrap().get();
    let sessions = SMALL_SESSIONS + 2;
    let limit = sessions * processors + 2 * SYSTEM_THREADS;
    let threads = NonZeroU16::new(limit.try_into().unwrap()).unwrap();

    // El hilo que ejecuta el modelo cuenta en el límite.
    let expected = process_threads() + limit - 1;
    let expected = expected - SYSTEM_THREADS..=expected + SYSTEM_THREADS;
    let check = |moment: &str| {
        let found = process_threads();
        assert!(
            expected.contains(&found),
            "{moment}: {found} hilos y se esperaban {expected:?}"
        );
    };

    let runtime = Runtime::load(&installed("onnxruntime.dll"), threads)
        .unwrap_or_else(|error| panic!("{error}"));
    let cpu = Provider::Cpu;
    let path = installed("s0-inference-identity");
    let small: Vec<_> = (0..SMALL_SESSIONS)
        .map(|_| identity::open(&runtime, &path, cpu).unwrap())
        .collect();
    let cross = manga_ocr::open_cross_kv(&runtime, &installed("manga-ocr-cross-kv"), cpu).unwrap();
    let path = installed("manga-ocr-decoder-step");
    let step = manga_ocr::open_decoder_step(&runtime, &path, cpu, &cross).unwrap();
    check("al abrir");

    for model in &small {
        identity::check(model).unwrap();
    }
    manga_ocr::check_decoder_step(&step, &cross).unwrap();
    check("al ejecutar");
}
