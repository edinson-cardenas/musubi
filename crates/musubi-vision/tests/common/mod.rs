//! Recursos instalados que usan las pruebas en proceso propio.

use std::path::PathBuf;

pub fn installed(name: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../models/downloads")
        .join(name);
    assert!(
        path.is_file(),
        "falta {name}: ejecuta `musubi init-models` en la raíz del repositorio"
    );
    path
}
