# Validación del Sprint 0

| Tarea | Estado | Resultado o siguiente comprobación |
|-------|--------|------------------------------------|
| S0.1 | Verificada en Windows | Workspace, estructura y CLI inicial. Línea base aprobada localmente y en GitHub Actions |
| S0.2 | Verificada en Windows | Instalación HTTPS, SHA-256, verificación local y conservación del artefacto anterior. [CI](https://github.com/edinson-cardenas/musubi/actions/runs/46899986264) aprobada |
| S0.3 | Verificada en Windows | PDF sintético de dos páginas en orden natural, propuestas extraíbles y marca visible |
| S0.4 | Verificada en Windows | Inferencia CPU comprobada; variantes GPU y límites registrados |
| S0.5 | Pendiente | Comparación de escena, PDF y segmentación |
| S0.6 | Verificada | Koharu 0.103.1 queda como referencia de diseño. No se incorpora código ni crates |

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

## S0.6 Revisión de Koharu

Revisión del 2026-12-04 de Koharu 0.103.1. La etiqueta es ligera y apunta al commit `ec64191331064ba3cb76e31dac7c725086eb496d`, que fija la revisión analizada. Se leyeron por la API de GitHub, sin clonar, compilar ni ejecutar, los manifiestos del workspace y de los crates y los README de `koharu-scene`, `koharu-renderer` y `koharu-psd`. También se leyeron la exportación de `koharu-desktop` (`src/commands/export.rs`), el catálogo de fuentes y la apertura de GPU del renderer y el cliente de Hugging Face de `koharu-runtime`. Lo que se describe del comportamiento procede de esa lectura, no de una ejecución.

El workspace declara `MIT OR Apache-2.0` y los cuatro crates heredan esa licencia con `license.workspace`. La raíz incluye `LICENSE-MIT` y `LICENSE-APACHE` y el árbol no tiene ningún `NOTICE`. Con `publish = false`, los crates no están en crates.io y solo podrían usarse por git, por ruta local o copiando su código.

**Recomendación.** Musubi no incorpora código ni crates de Koharu.

- **Se adoptan** los patrones de la última tabla, como diseño que cada dueño reimplementa dentro del contrato y sin copiar código.
- **Quedan como referencia** `koharu-scene` para el modelo de capas, `koharu-renderer` para el corte de líneas en globos irregulares y `koharu-psd` para la exportación por capas posterior al MVP.
- **No se adoptan** los crates, el ajuste `shrink` y `best`, la descarga de fuentes durante el layout ni el PDF rasterizado.

Si una tarea posterior copia código, debe cumplir estas condiciones:

- Usar este commit o repetir la revisión para el que use.
- Comprobar la licencia de cada archivo copiado: el campo `license` del crate, las cabeceras y el código o los recursos de terceros que incluya.
- Conservar la línea de copyright y el aviso `MIT OR Apache-2.0`, y marcar los archivos modificados.
- Pasar la revisión de seguridad y licencias.

Dónde se conserva la atribución, en la cabecera del archivo o en un aviso de terceros distribuido con los binarios, sigue pendiente de decidir con el usuario, igual que en S0.5.

| Componente | Koharu 0.103.1 | Contrato de Musubi | Decisión |
|------------|----------------|--------------------|----------|
| `koharu-scene` | Árbol de capas con viñetas, globos y bloques. Cada bloque reúne el texto fuente, la traducción, la máscara y la limpieza. Gana la última escritura, sea del modelo o del editor. El proyecto es un solo archivo que incluye los píxeles. Las máscaras son de 8 bits y se guardan en teselas de 64×64. El historial guarda los 20 últimos pasos y se pierde al cerrar el proyecto | §4.4 impide que una etapa sobrescriba un valor `Human`. §4.2 y §4.5 guardan imágenes y máscaras de 1 bit fuera de SQLite, y §3 deja SQLite en `store`. §6.2 y §6.9 persisten deshacer y rehacer entre sesiones en `project_events`. §3.2 reserva `tokio` a `agents`, `pipeline` y Desktop | Referencia. No sustituye a `musubi-domain` ni a `musubi-store` |
| `koharu-renderer` | Compone con HarfRust, skrifa y fontique y rasteriza con `vello_gpu`. Su README indica que necesita GPU para dibujar, y `src/gpu.rs` abre un adaptador `wgpu` primario o GL. `src/fonts/catalog.rs` descarga caras del dataset `mayocream/fonts` de Hugging Face, fijado en un commit, mientras compone el texto | §1.2 exige una ruta de compilación en CPU en todo `crates/*`. §6.6 compone con `cosmic-text` y usa solo fuentes autorizadas. §6.8 limita `--local-only` al trabajo local. §8 exige que cada recurso tenga revisión, SHA-256 y una licencia que permita redistribuir e incrustar antes de activarlo. §1.2 y §6.5 dejan las credenciales en `musubi-agents`, con su propio `keyring` | Referencia para el ajuste. No se usa |
| Ajuste `shrink` y `best` | Reduce hasta la mitad del tamaño fijado. `best` sigue reduciendo hasta que el texto cabe | §6.6, punto 5: nunca baja de `min_pt` en silencio y registra `Overflow` | No se adopta |
| `koharu-canvas` | Canvas nativo con `vello_cpu`, `vello_gpu` y `wgpu` | §6.9: Tauri con React y react-konva sobre la escena del backend | No aplica |
| `koharu-psd` | Exporta cada bloque como un grupo PSD. La limpieza es una capa de píxeles con la máscara del bloque, el texto fuente es una capa de texto oculta y la traducción, una capa de texto. Usa `photocraft-psd` por git | §6.6: la exportación PSD y TIFF queda para una fase posterior | Referencia para esa fase |
| PDF de `koharu-desktop` | Usa krilla con `raster-images` y escribe cada página como una sola imagen, sin texto | §6.6 exige texto vectorial buscable con fuentes incrustadas. S0.5 lo comprueba en su PR, pendiente de integrar | No se adopta |

El dataset de fuentes no sirve como origen de `fonts/` salvo que cada cara entre en el manifiesto con su revisión, su SHA-256 y una licencia que permita redistribuirla e incrustarla. `koharu-runtime` y `koharu-config` quedan fuera de cualquier reutilización. Traen peticiones de red y gestión de secretos (`keyring` y `age`) ajenas al contrato. No se comprobó si el cliente de Hugging Face toma un token del entorno.

**Coste de reutilizar.** Las cifras proceden del `Cargo.lock` de Koharu en ese commit, con SHA-256 `2a4d577ca28edbccb77fe433d857a70f069931a7762442221f6a305fa08d14f5`, formato 4 y 1309 paquetes. Cada cifra cuenta el propio crate y es una cota superior del cierre tal como Koharu lo resuelve en su workspace, porque el lockfile no separa features, plataformas ni dependencias de desarrollo. Musubi resolvería sus propias versiones. Ningún cierre incluye paquetes `tauri*`, `cosmic-text` ni krilla.

| Crate | Paquetes | Dependencias que arrastra |
|-------|----------|---------------------------|
| `koharu-scene` | 329 | Según su manifiesto y el del workspace, `tokio` con `full`, `rusqlite` con `bundled` y la versión exacta `specta =2.0.0-rc.28`, además de `imbl`, `json-patch` y `schemars`. Esa versión exacta de una prerrelease impide convivir con otra rc de `specta` 2, que `tauri-specta` podría pedir (§6.9) |
| `koharu-renderer` | 816 | `koharu-runtime`, con `reqwest`, `hf-hub` y los `-sys` de llama.cpp, LibTorch y difusión. El `build.rs` de `koharu-llama-sys`, el único que se leyó, genera enlaces con `koharu-bindgen`, que usa bindgen y requiere libclang al compilar. También `koharu-config`, con `keyring` y `age`, `wgpu` parcheado por git, `vello_gpu`, `jieba-rs` y `pyvi` por git, con licencia MIT |
| `koharu-canvas` | 906 | Lo del renderer más `vello_cpu` e `imageproc` parcheado |
| `koharu-psd` | 818 | Lo del renderer más `photocraft-psd` por git. GitHub lo declara Apache-2.0 y su `Cargo.toml`, `MIT OR Apache-2.0`. Queda fuera de la fase PSD hasta resolver la discrepancia con el `LICENSE` de la revisión que se fije |

El `[patch.crates-io]` del workspace sustituye `wgpu`, `imageproc`, Tauri, winit y `cef-dll-sys` por forks propios. Cargo solo aplica esos parches en el workspace raíz. Una dependencia desde Musubi se resolvería contra crates.io, o fallaría al resolver o compilar, salvo que Musubi replicara los parches y revisara la licencia de cada fork.

**Patrones adoptados.** Se reimplementan sin copiar código. Cada dueño los contrasta con el contrato en su tarea.

| Patrón | Origen en Koharu | Aplicación en Musubi | Dueño y tarea |
|--------|------------------|----------------------|---------------|
| El arte original se conserva intacto y la limpieza de cada región queda bajo su máscara. Al ocultarla o borrarla vuelve a verse el original | README de `koharu-scene`, apartados «Blocks» y «Rationale» | §4.4, limpieza y `CleanPatch` con `Restore` | `vision-ingest`, S4.3; `domain-store`, `pipeline-cli` y `vision-ingest`, S4.4 |
| En un globo irregular se prueba cada número de líneas que admite su altura y gana la partición de menor coste que cabe. Las líneas se centran en un eje común y el corte se calcula sobre el texto completo | README de `koharu-renderer`, §2, marco `path` y corte | §6.6, puntos 2 y 3 | `typeset-export`, S6.2 |
| El contorno se dibuja bajo todos los rellenos para no tapar letras vecinas | README de `koharu-renderer`, §2, `strokes` | §6.6, etiquetas SFX | `typeset-export`, S6.3 |
| La sustitución de fuentes no separa grafemas y lista los caracteres sin fuente. En Musubi solo usa fuentes locales autorizadas, sin descargas ni red al componer | README de `koharu-renderer`, §3, `graphemes` | §6.6, fuentes y `MissingGlyph` | `typeset-export`, S6.1 |
| Cada edición es atómica y lleva su etiqueta y las páginas y capas que toca, para redibujar solo eso. Un proyecto mal formado no se abre y queda intacto | README de `koharu-scene`, §5 | §4.5, §6.2 y §6.9, `project_events` y migraciones | `domain-store`, S1.2 y S1.5; `desktop-ui`, S7.2 |
| Fotograma inmutable de la página con caché por capa según sus dependencias | README de `koharu-renderer`, §1 | §6.6, exportar la misma instantánea aprobada | `typeset-export`, S6.4 y S6.5 |
| PNG en gris cuando todos los píxeles son grises | `koharu-desktop`, `src/commands/export.rs`, función `opaque` | §6.6, perfil `print` gris si el original es gris, y PNG por página | `typeset-export`, S6.5 y S6.6 |
| Correspondencia de bloques con capas PSD | README de `koharu-psd` | Exportación por capas de la fase posterior | `typeset-export`, fuera del MVP |

**Reproducción.** [dependencias.py](../../experiments/s0-6-koharu/dependencias.py) obtiene el lockfile con `gh`, comprueba que la etiqueta apunta al commit fijado y que el lockfile tiene el SHA-256 registrado, y escribe la salida en UTF-8. Desde la raíz, con Python 3.11 o posterior y `gh` autenticado, la orden es `python -I experiments/s0-6-koharu/dependencias.py experiments/s0-6-koharu/dependencias.txt`. No usa tuberías del shell. Se ejecutó en Git Bash y en Windows PowerShell 5.1; solo se conserva la salida de Git Bash. La salida queda versionada en [dependencias.txt](../../experiments/s0-6-koharu/dependencias.txt) e incluye el SHA-256 del script que la generó, porque se ejecutó sobre la base de la rama, `af4a072`, antes de versionar el script. La rama no toca Rust, manifiestos ni CI.

**Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy` revisaron la primera versión y sus hallazgos se corrigieron. En la segunda ronda, los cuatro aprobaron. Sus observaciones menores se aplicaron después: la búsqueda de paquetes `tauri*`, el SHA-256 del script en la salida, los errores legibles de `gh` y tres precisiones de redacción. Quedan dos cuestiones abiertas: si con un código `MIT OR Apache-2.0` copiado se conservan los dos textos de licencia, y cuándo reimplementar tras leer código cuenta como incorporarlo. Se decidirán con el usuario si una tarea llega a copiar código.

La siguiente tarea planificada es [S1.2, bases SQLite y recursos inmutables](../../plan-de-trabajo.md#s12-bases-sqlite-y-recursos-inmutables). El Sprint 0 se cierra al integrar también S0.5.
