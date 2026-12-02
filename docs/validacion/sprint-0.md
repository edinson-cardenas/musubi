# Validación del Sprint 0

| Tarea | Estado | Resultado o siguiente comprobación |
|-------|--------|------------------------------------|
| S0.1 | Verificada en Windows | Workspace, estructura y CLI inicial. Línea base aprobada localmente y en GitHub Actions |
| S0.2 | Verificada en Windows | Instalación HTTPS, SHA-256, verificación local y conservación del artefacto anterior |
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
| Workflow de GitHub Actions | Primera ejecución de Windows aprobada en [GitHub Actions](https://github.com/edinson-cardenas/musubi/actions/runs/46778242463) |

Se activó solo `musubi-cli` en Cargo y se reservaron las carpetas restantes. Las trazas iniciales usan la API de `tracing` con `std`. El atributo de instrumentación queda fuera de esta base porque la CLI aún solo emite un evento de arranque.

[Comandos locales](../desarrollo.md#comprobaciones-locales).

## S0.2 Manifiesto e instalación de modelos

Verificación del 2026-12-02 en Windows x64 con Rust 1.100.0. El SHA-256 del lockfile probado es `AFCE63E58AC629C62C292186742550CEF0E22413488DFFEDF31E4709778FAC3A`.

| Comprobación | Resultado |
|--------------|-----------|
| Manifiesto y procedencia | El modelo sintético de 115 bytes coincide con el recurso y la licencia Apache-2.0 de la revisión inmutable declarada en [el manifiesto](../../models/manifest.toml) |
| CLI con el recurso real | `--verify` marcó la ausencia requerida sin crear directorios. La instalación mostró la licencia y activó el archivo tras validar SHA-256. La verificación posterior pasó y la reinstalación reutilizó el archivo intacto |
| Pruebas automatizadas | 12 pruebas aprobadas con `cargo test --locked --offline --workspace`. Cubren estados locales, cero solicitudes en verificación, rechazo de junctions en Windows, hash incorrecto y transferencia interrumpida sin activar bytes parciales. Los casos de descarga usan un origen simulado |
| Línea base | Formato, compilación, Clippy, metadatos del workspace y `cargo-deny` aprobados. El auditor informa dos versiones transitivas de `syn` |

Las excepciones de licencia están limitadas a dos paquetes y versiones en [deny.toml](../../deny.toml). Las revisiones de conformidad, Rust, QA y seguridad se aplicaron con los perfiles del repositorio. El presupuesto total de tamaño y duración de descarga queda como mejora al integrar modelos de producción.

La siguiente tarea planificada es [S0.3, recorrido sintético de CLI a PDF](../../plan-de-trabajo.md#s03-recorrido-sintético-de-cli-a-pdf).
