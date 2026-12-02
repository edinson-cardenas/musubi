# Validación del Sprint 0

| Tarea | Estado | Resultado o siguiente comprobación |
|-------|--------|------------------------------------|
| S0.1 | Verificada en Windows | Workspace, estructura y CLI inicial. Línea base aprobada localmente y workflow preparado |
| S0.2 | Pendiente | Manifiesto e instalación de modelos |
| S0.3 | Pendiente | Recorrido sintético de CLI a PDF borrador |
| S0.4 | Pendiente | Prueba de inferencia CPU y variantes Windows |
| S0.5 | Pendiente | Comparación de escena, PDF y segmentación |
| S0.6 | Pendiente | Revisión de los patrones de Koharu |

## S0.1 Workspace y CI de Windows

Verificación del 2026-12-01 sobre el árbol inicial de trabajo, con host `x86_64-pc-windows-msvc`, Rust 1.100.0 (`0ef1bc386`), Visual Studio 2022 Build Tools y SDK de Windows instalado. El SHA-256 del lockfile probado es `5FF70E41377F744DA27D0DC6FFD6431EEA44BD84062FA7846B65EE7ED42DB077`.

| Comprobación | Resultado |
|--------------|-----------|
| `rustc -Vv` | Rust 1.100.0. Rustup selecciona la versión fijada por `rust-toolchain.toml` |
| `cargo fmt --all -- --check` | Aprobada |
| `cargo check --locked --workspace` | Aprobada para el miembro inicial `musubi-cli` |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | Aprobada |
| `cargo test --locked --workspace` | Dos pruebas de integración aprobadas. Ayuda y versión sin proyecto, y rechazo de una opción desconocida |
| `cargo deny --locked check` | Avisos de seguridad, dependencias prohibidas, licencias y orígenes aprobados con `cargo-deny` 0.22.2 |
| Arranque de `musubi` con trazas activadas | Ayuda en stdout y evento de arranque en stderr |
| Workflow de GitHub Actions | YAML comprobado localmente. La primera ejecución alojada queda pendiente cuando exista un remoto |

Se activó solo `musubi-cli` en Cargo y se reservaron las carpetas restantes. Las trazas iniciales usan la API de `tracing` con `std`. El atributo de instrumentación queda fuera de esta base porque la CLI aún solo emite un evento de arranque.

La siguiente tarea planificada es [S0.2, manifiesto e instalación de modelos](../../plan-de-trabajo.md#s02-manifiesto-e-instalación-de-modelos). [Comandos locales](../desarrollo.md#comprobaciones-locales).
