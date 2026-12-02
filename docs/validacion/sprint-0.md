# Validación del Sprint 0

| Tarea | Estado | Resultado o siguiente comprobación |
|-------|--------|------------------------------------|
| S0.1 | Verificada en Windows | Workspace, estructura y CLI inicial. Línea base aprobada localmente y en GitHub Actions |
| S0.2 | Verificada en Windows | Instalación HTTPS, SHA-256, verificación local y conservación del artefacto anterior. [CI](https://github.com/edinson-cardenas/musubi/actions/runs/46899986264) aprobada |
| S0.3 | Verificada en Windows | PDF sintético de dos páginas en orden natural, propuestas extraíbles y marca visible |
| S0.4 | Verificada en Windows | Inferencia CPU comprobada; variantes GPU y límites registrados |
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

## S0.3 Recorrido sintético de CLI a PDF

Verificación del 2026-12-02 en Windows x64 con Rust 1.100.0. El SHA-256 del lockfile probado es `717AC3BC9788FF6CB1D3D2E5463C3456A284B685906DEFA6B3B3DDBD5492A2F2`.

| Comprobación | Resultado |
|--------------|-----------|
| Integración de la CLI | `cargo test --locked -p musubi-cli --test s0_draft` aprobó tres pruebas. El montaje inyecta propuestas locales en el punto de entrada compartido con el binario. El proceso real exporta arte y marca, y rechaza la ausencia de cualquiera de los indicadores `--local-only` y `--draft` antes de crear archivos |
| PDF y orden | El PDF abrió con pypdf. Las páginas contienen `2.png` y `10.png` en ese orden, con una propuesta distinta y extraíble en cada una. El nombre, el título y el asunto contienen `BORRADOR` |
| Revisión visual | Poppler renderizó las dos páginas. Las propuestas y la marca de borrador son legibles en ambas |
| Línea base | Formato, compilación, Clippy y `cargo-deny` aprobados. `cargo test --locked --offline --workspace` aprobó 18 pruebas |
| Evidencia de CI | El workflow publica `s0-draft-BORRADOR.pdf` y `s0-draft-evidence.json` bajo el artefacto `s0-draft` |

La composición usa Helvetica con WinAnsi en un adaptador provisional. S0.5 evaluará las opciones para la escena y el PDF. Las excepciones para `BSD-3-Clause` y `Unicode-3.0` de las dependencias del renderizador quedan fijadas por paquete y versión en [deny.toml](../../deny.toml).

## S0.4 Inferencia CPU y variantes Windows

Verificación del 2026-12-02 en Windows 11 IoT Enterprise LTSC x64, compilación 26100, con Rust 1.100.0 (`0ef1bc386`) y `ort` 2.0.0-rc.15. La biblioteca CPU informa ONNX Runtime 1.31.0, compilación `402979a`. El modelo Identity procede del recurso Apache-2.0 y SHA-256 registrados en [el manifiesto](../../models/manifest.toml).

| Comprobación | Resultado |
|--------------|-----------|
| CPU | `./scripts/test-s0-inference.ps1` ejecutó el modelo con forma `[1, 1, 2, 2]` y devolvió exactamente `[-2.0, 0.5, 3.0, 8.0]`. La descarga del runtime se verifica con SHA-256 antes de extraerla |
| CUDA ausente | Al solicitar CUDA con el runtime CPU, el informe identifica que el proveedor no está incluido y registra CPU como proveedor activo con la misma salida. La ejecución con GPU NVIDIA queda pendiente de hardware y bibliotecas compatibles |
| Comprobaciones | Formato, compilación, Clippy con todas las features y `cargo-deny` aprobados. Las 23 pruebas del workspace pasaron sin conexión. El script de CI comprueba CPU y la causa del respaldo al solicitar CUDA con el runtime CPU |
| DirectML | En Intel UHD Graphics con controlador `32.0.101.7092`, se cargó una biblioteca experimental 1.31 construida localmente desde el paquete de `ort-sys` para DirectML. ONNX Runtime asignó Identity a CPU, por lo que la sesión con respaldo CPU interno deshabilitado falló y el adaptador reintentó explícitamente en CPU con resultado correcto. Una segunda prueba con un grafo sintético `Neg → Neg`, la misma forma y los mismos valores se ejecutó con DirectML activo y respaldo CPU interno deshabilitado |
| Distribución | La combinación de CPU queda probada para este entorno. El paquete CPU de ensayo procede del wheel oficial de Microsoft, que incluye licencia y avisos. La biblioteca DirectML compilada localmente sirve para el experimento y requiere validar empaquetado y licencias antes de distribuirla. CUDA requiere validar dispositivo, controlador y bibliotecas nativas en S7.4 |

El grafo complementario se generó localmente a partir de Identity y tiene SHA-256 `2D52B633EC6C529FD6416276D513FF8AAFE4BF9A8DCAE9627AAA7E4E58446F6C`. Su runtime experimental se enlazó desde el paquete DirectML fijado por `ort-sys` 2.0.0-rc.15, con SHA-256 `F99AAEF23F12986ABB05924C944D8433521263AD756B462DF762A5A982C98405`. La DLL resultante tiene SHA-256 `B3FF07B2A725F63B16881236DEE00C8ADE8A951700CC696FA56B84086FDFE161`. La prueba complementaria acredita los dos nodos del grafo en ese proveedor, sin establecer compatibilidad para los modelos de producción.

El runtime se carga desde una ruta explícita de confianza. En Windows, las dependencias de la carga inicial se buscan en el directorio de la biblioteca y en `System32`. La telemetría de ONNX Runtime está desactivada. La ruta CPU constituye la base de la CI. Los requisitos publicados para CUDA se mantienen en [la documentación de ONNX Runtime](https://onnxruntime.ai/docs/execution-providers/CUDA-ExecutionProvider.html).

La siguiente tarea planificada es [S0.5, escena, PDF y segmentación preliminar](../../plan-de-trabajo.md#s05-escena-pdf-y-segmentación-preliminar).
