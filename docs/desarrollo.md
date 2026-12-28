# Desarrollo de Musubi

El workspace compila el binario `musubi` desde `crates/musubi-cli`. Rust 1.100.0 es el toolchain validado para la prueba de inferencia en Windows de S0.4. [Especificación](../contexto.md#3-arquitectura-del-monorepo-cargo-workspace) y [plan de trabajo](../plan-de-trabajo.md#sprint-0).

| Ruta | Uso |
|------|-----|
| `crates/musubi-cli` | Entrada de la CLI. Comandos `init-models`, `run` e `inspect` |
| `crates/musubi-domain` y `crates/musubi-pipeline` | Dominio puro y orquestación compartida |
| `crates/musubi-store`, `musubi-ingest`, `musubi-vision`, `musubi-agents` y `musubi-typeset` | Persistencia y adaptadores de procesamiento |
| `apps/musubi-desktop` | Editor de escritorio |
| `models/`, `prompts/schemas/` y `fonts/` | Manifiestos, prompts y recursos versionados |
| `.github/workflows/` y `docs/validacion/` | Comprobaciones y evidencia por sprint |

Las carpetas reservadas se incorporan a `workspace.members` cuando la tarea del plan crea su crate. Los pesos descargados van en `models/downloads/`. Los capítulos reales se usan desde una ubicación local externa al repositorio.

## Flujo de ramas y pull requests

`main` contiene la versión integrada. Cada tarea parte de la última revisión de `origin/main` y se desarrolla en una rama corta. Los agentes usan el prefijo `codex/`; quienes trabajen manualmente pueden usar `feature/`, `fix/`, `docs/` o `chore/`. Incluye el identificador de tarea y una descripción breve cuando corresponda, por ejemplo `codex/s0-5-evaluar-pdf`.

```powershell
git switch main
git pull --ff-only origin main
git switch -c codex/s0-5-evaluar-pdf
# Realizar y verificar los cambios, crear commits y subir la rama.
git push -u origin codex/s0-5-evaluar-pdf
gh pr create --base main --head codex/s0-5-evaluar-pdf
```

El pull request explica el objetivo, los cambios, las pruebas ejecutadas y los resultados o límites pendientes. La CI se ejecuta al abrir o actualizar un pull request hacia `main` y después de integrar en `main`. La integración requiere la comprobación `rust` aprobada y la resolución de las conversaciones. La protección se aplica también a administradores y bloquea los pushes directos, el borrado y los pushes forzados a `main`. Si la rama queda desactualizada, actualízala con los cambios de `main` y espera la nueva validación antes de integrar.

Los revisores del repositorio realizan las revisiones indicadas en [CLAUDE.md](../CLAUDE.md). Actualmente GitHub no exige aprobaciones de otra cuenta para permitir el trabajo individual. Cuando haya revisores disponibles, el administrador puede exigir al menos una aprobación independiente en la protección de `main`. Utiliza squash merge para integrar una tarea en un commit. GitHub elimina automáticamente la rama remota tras la integración. Las ramas de trabajo se publican sin archivos generados ni recursos locales ignorados.

## Entorno de Windows

Usar Windows x64 con PowerShell, Git, Rustup, Visual Studio Build Tools con las herramientas C++ MSVC x64 y un SDK de Windows. Desde la raíz del repositorio, `rustc -Vv` comprueba que Rustup seleccione el toolchain de `rust-toolchain.toml` y que el host sea `x86_64-pc-windows-msvc`.

```powershell
rustc -Vv
cargo run --locked -p musubi-cli -- --help
cargo run --locked -p musubi-cli -- --version
```

Si el enlazador MSVC no está disponible, comprobar la instalación de los componentes C++ y del SDK y repetir desde una consola de desarrollo x64 de Visual Studio.

## Modelos y bibliotecas locales

Ejecutar desde la raíz de Musubi. Hace falta antes de importar un PDF y antes de `cargo test`, porque las pruebas de lectura de PDF usan PDFium.

```powershell
cargo run --locked -p musubi-cli -- init-models
cargo run --locked -p musubi-cli -- init-models --verify
```

El instalador lee [models/manifest.toml](../models/manifest.toml) y escribe los artefactos en `models/downloads/<id>`. Si el archivo local coincide con el SHA-256 del manifiesto, lo reutiliza. Una descarga se activa solo después de verificar su huella. Los recursos y temporales descargados quedan fuera del repositorio.

`--verify` comprueba los archivos locales sin descargar ni crear directorios. Un archivo requerido ausente o cualquier archivo alterado hace fallar la comprobación. Si solo faltan recursos opcionales, informa las ausencias y termina con éxito. El manifiesto contiene el artefacto mínimo para la prueba ONNX en CPU de S0.4 y PDFium.

PDFium lee los PDF. `init-models` descarga su versión fijada para Windows x64, conserva en `models/downloads/pdfium-win-x64` el archivo comprimido original, que incluye las licencias, y deja la biblioteca en `models/downloads/pdfium.dll`. `run` la busca ahí, desde la carpeta de trabajo, y solo la carga si está en un disco del equipo, no en una unidad de red, y su SHA-256 es el que lleva fijado `musubi-ingest`. Para cambiar de versión hay que actualizar a la vez el manifiesto, esa huella y la versión de la API en `pdfium-render`. Las pruebas usan otra copia si `MUSUBI_PDFIUM` indica su ruta absoluta.

## Inferencia de prueba en CPU

En Windows x64 con PowerShell 7.4 o posterior, ejecutar desde la raíz del repositorio.

```powershell
./scripts/test-s0-inference.ps1
```

El script prepara el modelo verificado por `init-models`, descarga el paquete CPU de ONNX Runtime 1.31.0, comprueba su SHA-256 y ejecuta el ejemplo con una biblioteca nativa temporal. La salida muestra la versión del runtime, el proveedor activo, la forma y los valores del tensor. El paquete y sus avisos se usan durante la prueba y el directorio temporal se elimina al terminar.

El ejemplo `onnx_smoke` también acepta `--runtime`, `--model` y `--provider cpu|directml|cuda`. La ruta de runtime debe señalar una biblioteca de confianza y los proveedores acelerados requieren su feature de Cargo y los binarios correspondientes. Una vez cargado el runtime, si el proveedor solicitado falla, el informe indica la causa y la ejecución de respaldo en CPU. La evidencia y las limitaciones de cada variante están en [la validación del Sprint 0](validacion/sprint-0.md#s04-inferencia-cpu-y-variantes-windows).

## Proyectos desde la CLI

`run` crea un proyecto desde un archivo PDF o desde una carpeta de PNG, JPG, JPEG o WEBP en orden natural, o reanuda uno que ya existe. Repetir la misma orden continúa donde se quedó. Los números de los nombres se comparan por su valor. Las extensiones `.jfif` y `.jpe` cuentan como JPG. La carpeta se rechaza si contiene enlaces a imágenes o formatos conocidos no admitidos (TIFF, GIF, BMP, APNG, AVIF, HEIC, HEIF, JXL o JPEG 2000).

```powershell
cargo run --locked -p musubi-cli -- run --project cap01.musubi --input ruta/a/imagenes --lang ja --target es-419 --local-only
cargo run --locked -p musubi-cli -- run --project cap01.musubi --local-only --draft --out cap01.pdf
cargo run --locked -p musubi-cli -- inspect cap01.musubi --page 1
```

- La carpeta del proyecto debe terminar en `.musubi`: `.gitignore` excluye esas carpetas, las bases `.sqlite` y los PDF de borrador para que el contenido de un capítulo no llegue al repositorio.
- `--series <archivo>` indica la serie del capítulo, que pueden compartir varios. Solo se usa junto con `--input`. Sin esa opción se usa `cap01.series.sqlite`, junto al proyecto. Si ese archivo ya existe, se reutiliza y la CLI avisa.
- Una página que no se puede importar no detiene las demás. La orden termina con el código 1 e indica el archivo y el motivo. Para reintentarla, sustituye solo ese archivo y repite la orden. Mientras falte alguna, el capítulo se puede inspeccionar, pero no procesar ni exportar.
- Una página de PDF que es una sola imagen se extrae con su resolución original. Si no se puede extraer, como una plantilla de tinta o un escaneo con margen, se convierte a la suya o a 300 DPI, lo que sea mayor, siempre que la imagen ocupe al menos la mitad de la página. Las demás se convierten en imagen a 300 DPI. Si una no cabe en 128 MiB a su resolución, se usa la mayor posible y la CLI avisa. No se detecta si a una imagen CCITT o JBIG2 le faltan datos, ni en algunos casos poco comunes de color, ni si una imagen está dañada por dentro sin perder apenas datos, ni si están dañadas las imágenes de máscaras, patrones y fuentes: revisa esas páginas. Las anotaciones no se importan, también con aviso.
- Para reintentar una página de un PDF, repite la orden con otra copia del archivo. Las páginas ya importadas se comparan con las guardadas y ninguna puede haber cambiado. Un PDF con contraseña de apertura se rechaza.
- No se puede cancelar a mitad de una página de PDF: Ctrl+C espera a que termine y un segundo Ctrl+C cierra el proceso. Un PDF malicioso puede tardar muchísimo en una sola página, o agotar la memoria y cerrar Musubi sin indicar qué página es, y volverá a ocurrir al repetir la orden. Lo ya importado se conserva.
- La cantidad de páginas se fija al empezar a importar. Para prescindir de una o importar otra cantidad, crea otro proyecto.
- `--from` y `--until` limitan las etapas que se pueden ejecutar, incluida `ingest`. No repiten lo que está vigente.
- `--report <archivo>` guarda un informe JSON con estados y contadores, sin rutas ni contenido del capítulo.
- `--report` y `--out` sustituyen un archivo existente, salvo que sea una entrada, la serie, un archivo interno del proyecto fuera de `exports`, una base de SQLite, un PDF o una imagen (PNG, JPG o WEBP) que no guardó Musubi, o un archivo que no se pueda leer. Un borrador anterior sí se sustituye.
- Ctrl+C guarda lo confirmado y termina con el código 130. Un error de uso termina con 2 y un fallo de la ejecución, con 1.
- El proyecto y la serie deben estar en un disco local. Una ruta de red (`\\servidor\...`) se rechaza sin consultar el servidor y una carpeta de OneDrive produce un aviso. Una unidad de red con letra también se rechaza, pero para reconocerla hay que resolverla y eso puede consultar el servidor. `--input`, `--out` y `--report` sí admiten rutas de red.

El binario aún no incluye ejecutores de detección, OCR ni las demás etapas, que llegan a partir del Sprint 3. Hasta entonces importa las páginas y exporta el arte original. El PDF lleva `BORRADOR` en el nombre, los metadatos y cada página.

Las pruebas de integración usan etapas sintéticas. La primera orden comprueba el borrador y la segunda termina un proceso a mitad del OCR y lo reanuda con la misma orden.

```powershell
cargo test --locked -p musubi-cli --test s0_draft
cargo test --locked -p musubi-cli --test run -- --exact a_killed_process_is_resumed_with_the_same_command
```

Para conservar el resultado sintético de la primera, define `MUSUBI_S0_DRAFT_ARTIFACT_DIR` con una ruta de salida. La CI publica el PDF y su informe JSON como artefacto `s0-draft`.

## Comprobaciones locales

```powershell
cargo fmt --all -- --check
cargo check --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

Instalar la versión de `cargo-deny` que usa la CI y ejecutar la comprobación desde la raíz. La instalación de ejemplo queda dentro de `target/`.

```powershell
cargo install --locked --version 0.22.2 --root target/musubi-tools cargo-deny
& .\target\musubi-tools\bin\cargo-deny.exe --locked check
```

La comprobación usa `deny.toml` y el lockfile compartido. La CI de GitHub ejecuta la misma línea base en Windows. [Flujo de CI](../.github/workflows/ci.yml) y [registro del Sprint 0](validacion/sprint-0.md).

## Errores y trazas

En las librerías usar errores tipados con `thiserror`. En los binarios usar `anyhow` para añadir el contexto de la operación. La CLI escribe las trazas de `tracing` en stderr y admite `RUST_LOG`. Al implementar el pipeline, asociar los eventos a IDs de ejecución, capítulo, página y etapa según corresponda. Las trazas operativas se limitan a IDs, estados, medidas y diagnósticos sin contenido editorial ni secretos.
