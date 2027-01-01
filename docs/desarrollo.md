# Desarrollo de Musubi

El workspace compila el binario `musubi` desde `crates/musubi-cli`. Rust 1.100.0 es el toolchain validado para la prueba de inferencia en Windows de S0.4. [Especificación](../contexto.md#3-arquitectura-del-monorepo-cargo-workspace) y [plan de trabajo](../plan-de-trabajo.md#sprint-0).

| Ruta | Uso |
|------|-----|
| `crates/musubi-cli` | Entrada de la CLI. Comandos `init-models`, `run`, `inspect`, `export-annotations` y `bench` |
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

## Versiones

Musubi usa [Versionado Semántico 2.0.0](https://semver.org/lang/es/) (decisión del usuario del 2026-12-30): `MAYOR.MENOR.PARCHE`, por ejemplo `0.1.2`. El programa y todos los crates comparten número.

En 0.x, el estándar permite que todo cambie entre versiones. Musubi sigue esta convención, que es la habitual. «Compatible» se refiere a las órdenes de la CLI y a poder abrir los proyectos ya creados.

| Cambio | Mientras sea 0.x | Ejemplo |
|--------|------------------|---------|
| Solo correcciones | Sube el parche | 0.1.0 → 0.1.1 |
| Funciones nuevas, o algo que deja de ser compatible | Sube el menor y el parche vuelve a 0 | 0.1.2 → 0.2.0 |

- **Etapa:** Musubi es una pre-alfa y se queda en 0.x, que en el estándar significa desarrollo inicial. La interfaz añade «pre-alfa» al número. La etapa y el paso a 1.0.0 los decide el usuario.
- **Un solo sitio:** el número se cambia en `[workspace.package]` de `Cargo.toml`. De ahí lo toman la CLI (`musubi --version`) y la aplicación, que lo muestra en el Inicio. No se repite en `package.json` ni en `tauri.conf.json`, y una prueba lo comprueba.
- **Historial:** cada pull request que cambie lo que hace el programa lo explica en [CHANGELOG.md](../CHANGELOG.md), en la versión sin publicar. La documentación y los cambios internos no se anotan.
- **Otros números:** los esquemas de la base, los formatos y los modelos llevan su propia versión. No cambian con la del programa.

Para publicar una versión, cuando el usuario lo pida:

1. En una rama, poner en el historial la fecha de esa versión.
2. Integrarla en `main` con su pull request.
3. Etiquetar ese commit con `v` y el número, por ejemplo `v0.1.0`. Una versión publicada no se cambia: lo siguiente va en otra.
4. En el primer cambio posterior, subir el número en `Cargo.toml`, ejecutar `cargo check` para actualizar `Cargo.lock` y abrir su apartado en el historial. Si antes de publicarla llega un cambio mayor, el número se ajusta: de 0.1.1 a 0.2.0.

## Entorno de Windows

Usar Windows x64 con PowerShell, Git, Rustup, Visual Studio Build Tools con las herramientas C++ MSVC x64 y un SDK de Windows. Desde la raíz del repositorio, `rustc -Vv` comprueba que Rustup seleccione el toolchain de `rust-toolchain.toml` y que el host sea `x86_64-pc-windows-msvc`.

```powershell
rustc -Vv
cargo run --locked -p musubi-cli -- --help
cargo run --locked -p musubi-cli -- --version
```

Si el enlazador MSVC no está disponible, comprobar la instalación de los componentes C++ y del SDK y repetir desde una consola de desarrollo x64 de Visual Studio.

Musubi no se ha compilado todavía en Linux. Además de lo que pide Tauri, harán falta las cabeceras de OpenSSL (`openssl-devel` en Fedora) para el instalador de modelos.

## Modelos y bibliotecas locales

Ejecutar desde la raíz de Musubi. Hace falta antes de importar un PDF, para detectar textos y antes de `cargo test`, porque las pruebas usan PDFium, ONNX Runtime y los modelos. La primera vez descarga unos 880 MB. La aplicación también los puede [instalar](#detectar-los-globos).

```powershell
cargo run --locked -p musubi-cli -- init-models
cargo run --locked -p musubi-cli -- init-models --verify
```

El instalador, que está en `musubi-pipeline` y comparten la CLI y Desktop, lee [models/manifest.toml](../models/manifest.toml) y escribe los artefactos en `models/downloads/<id>`. Si el archivo local coincide con el SHA-256 del manifiesto, lo reutiliza. Primero comprueba todos los recursos y después descarga los que falten o estén alterados. Cada uno se activa solo después de verificar su huella. Los recursos y temporales descargados quedan fuera del repositorio.

`--verify` comprueba los archivos locales sin descargar ni crear directorios. Un archivo requerido ausente o cualquier archivo alterado hace fallar la comprobación. Si solo faltan recursos opcionales, informa las ausencias y termina con éxito. Hoy el manifiesto solo trae bibliotecas para Windows x64: en otra plataforma las dos órdenes lo dicen y terminan con éxito, sin instalar ni comprobar los modelos. El manifiesto contiene el detector de globos y textos, el OCR japonés con su vocabulario y sus configuraciones, el OCR inglés con su detector de líneas y su lista de caracteres, el modelo de relleno, el modelo mínimo de la prueba de S0.4, PDFium y ONNX Runtime.

PDFium lee los PDF. `init-models` descarga su versión fijada para Windows x64, conserva en `models/downloads/pdfium-win-x64` el archivo comprimido original, que incluye las licencias, y deja la biblioteca en `models/downloads/pdfium.dll`. `run` la busca ahí, desde la carpeta de trabajo, y solo la carga si está en un disco del equipo, no en una unidad de red, y su SHA-256 es el que lleva fijado `musubi-ingest`. Para cambiar de versión hay que actualizar a la vez el manifiesto, esa huella y la versión de la API en `pdfium-render`. Las pruebas usan otra copia si `MUSUBI_PDFIUM` indica su ruta absoluta.

ONNX Runtime ejecuta los modelos. Se instala del mismo modo: el paquete original, un ZIP con la licencia y los avisos, queda en `models/downloads/onnxruntime-win-x64` y la biblioteca en `models/downloads/onnxruntime.dll`. `musubi-vision` lleva fijadas las huellas de la biblioteca y de cada modelo, y una prueba comprueba que son las del manifiesto. Para cambiar un modelo hay que actualizar las dos y sus valores conocidos.

Los valores conocidos del detector y del OCR japonés, en `crates/musubi-vision/src/known/reference.json`, se calculan con los pesos originales de PyTorch, sin usar los archivos ONNX, para que sirvan de comprobación. Solo hay que repetirlo al cambiar de modelo. El script calcula también, en `ocr_crops`, los valores de `src/tests/ocr.rs`. Indica los archivos que necesita y sus dependencias de Python.

```powershell
uv run scripts/reference-models.py <detector> <manga-ocr> crates/musubi-vision/src/known
```

Los del OCR inglés se calculan con los mismos ONNX instalados, desde Python y con el preproceso escrito aparte. Detectan un archivo o un preproceso distintos, pero no un error en la exportación de PaddleOCR ni la diferencia entre la versión de ONNX Runtime del script y la de Musubi:

```powershell
uv run scripts/reference-paddle-ocr.py models/downloads crates/musubi-vision/src/known/lines.png
```

Los del modelo de relleno, con el mismo límite, en `lama_manga`:

```powershell
uv run scripts/reference-lama-manga.py models/downloads crates/musubi-vision/src/known/page.png
```

La CI no comprueba cómo quedan las tramas y los dibujos con varias ventanas, por su tiempo. Al cambiar el relleno, su modelo u ONNX Runtime, ejecútalo a mano:

```powershell
cargo test --locked -p musubi-vision --lib -- --ignored lama_manga
```

## Inferencia de prueba en CPU

En Windows x64 con PowerShell 7.4 o posterior, ejecutar desde la raíz del repositorio.

```powershell
./scripts/test-s0-inference.ps1
```

El script instala con `init-models` el modelo y ONNX Runtime 1.31.0 para CPU y ejecuta el ejemplo. La salida muestra la versión del runtime, el proveedor activo, la forma y los valores del tensor.

El ejemplo `onnx_smoke` también acepta `--runtime`, `--model` y `--provider cpu|directml|cuda`. La biblioteca tiene que ser la instalada por `init-models`. Otra, como la de un acelerador, se carga con `--unpinned`, que no comprueba su huella: usarlo solo con bibliotecas de confianza. Los proveedores acelerados requieren su feature de Cargo y los binarios correspondientes. Una vez cargado el runtime, si el proveedor solicitado falla, el informe indica la causa y la ejecución de respaldo en CPU. `vision_models` abre los modelos del detector, del OCR y del relleno, comprueba sus valores conocidos y mide los tiempos:

```powershell
cargo run --release --locked -p musubi-vision --example vision_models -- --runtime models/downloads/onnxruntime.dll --threads 4
```

La evidencia y las limitaciones de cada variante están en [la validación del Sprint 0](validacion/sprint-0.md#s04-inferencia-cpu-y-variantes-windows).

## Proyectos desde la CLI

`run` crea un proyecto desde un archivo PDF o desde una carpeta de PNG, JPG, JPEG o WEBP en orden natural, o reanuda uno que ya existe. Repetir la misma orden continúa donde se quedó. Los números de los nombres se comparan por su valor. Las extensiones `.jfif` y `.jpe` cuentan como JPG. La carpeta se rechaza si contiene enlaces a imágenes o formatos conocidos no admitidos (TIFF, GIF, BMP, APNG, AVIF, HEIC, HEIF, JXL o JPEG 2000).

```powershell
cargo run --locked -p musubi-cli -- run --project cap01.musubi --input ruta/a/imagenes --lang ja --target es-419 --local-only
cargo run --locked -p musubi-cli -- run --project cap01.musubi --local-only --draft --out cap01.pdf
cargo run --locked -p musubi-cli -- inspect cap01.musubi --page 1
cargo run --locked -p musubi-cli -- export-annotations cap01.musubi --out <dir> --alias cap-01 --split calibration
```

- La carpeta del proyecto debe terminar en `.musubi`: `.gitignore` excluye esas carpetas, las bases `.sqlite` y los PDF de borrador para que el contenido de un capítulo no llegue al repositorio.
- `--series <archivo>` indica la serie del capítulo, que pueden compartir varios. Solo se usa junto con `--input`. Sin esa opción se usa `cap01.series.sqlite`, junto al proyecto. Si ese archivo ya existe, se reutiliza y la CLI avisa.
- Una imagen de carpeta que no declara su resolución, o que declara 72 DPI en los dos ejes, se importa a 300 DPI. Muchos programas y páginas web escriben 72 por defecto. Solo cambia el tamaño físico de la página, no sus píxeles.
- Una página que no se puede importar no detiene las demás. La orden termina con el código 1 e indica el archivo y el motivo. Para reintentarla, sustituye solo ese archivo y repite la orden. Mientras falte alguna, el capítulo se puede inspeccionar, pero no procesar ni exportar.
- Una página de PDF que es una sola imagen se extrae con su resolución original. Si no se puede extraer, como una plantilla de tinta o un escaneo con margen, se convierte a la suya o a 300 DPI, lo que sea mayor, siempre que la imagen ocupe al menos la mitad de la página. Las demás se convierten en imagen a 300 DPI. Si una no cabe en 128 MiB a su resolución, se usa la mayor posible y la CLI avisa. No se detecta si a una imagen CCITT o JBIG2 le faltan datos, ni en algunos casos poco comunes de color, ni si una imagen está dañada por dentro sin perder apenas datos, ni si están dañadas las imágenes de máscaras, patrones y fuentes: revisa esas páginas. Las anotaciones no se importan, también con aviso.
- Para reintentar una página de un PDF, repite la orden con otra copia del archivo. Las páginas ya importadas se comparan con las guardadas y ninguna puede haber cambiado. Un PDF con contraseña de apertura se rechaza.
- No se puede cancelar a mitad de una página de PDF: Ctrl+C espera a que termine y un segundo Ctrl+C cierra el proceso. Un PDF malicioso puede tardar muchísimo en una sola página, o agotar la memoria y cerrar Musubi sin indicar qué página es, y volverá a ocurrir al repetir la orden. Lo ya importado se conserva.
- `export-annotations` guarda las anotaciones como capítulo de referencia. `--out` no puede estar en un repositorio de Git ni en un proyecto. El formato está en [docs/anotacion.md](anotacion.md).
- `bench` mide las etapas locales con uno o varios capítulos de referencia. Se explica en [docs/anotacion.md](anotacion.md#medir).
- La cantidad de páginas se fija al empezar a importar. Para prescindir de una o importar otra cantidad, crea otro proyecto.
- `--from` y `--until` limitan las etapas que se pueden ejecutar, incluida `ingest`. No repiten lo que está vigente.
- `detect` usa ONNX Runtime y el modelo `comic-detector` de `models/downloads`, desde la carpeta de trabajo, y solo los carga si queda alguna página por detectar. Si faltan, `run` importa y exporta igual, explica cómo instalarlos y termina con 0, o con 1 si `--from` o `--until` piden un intervalo que incluye la etapa. Un archivo dañado o que no carga termina con 1.
- `ocr` lee los textos en japonés con los modelos `manga-ocr-*` y los que están en inglés con los `paddle-ocr-*`. Solo se cargan los del idioma del capítulo, con las mismas reglas que el de `detect`. No lee los textos que escribió o confirmó el editor ni las regiones descartadas. En un capítulo en coreano los textos quedan pendientes y la CLI lo explica: termina con 0, o con 1 si se pide un intervalo que incluye la etapa. El resumen e `inspect` marcan como lectura dudosa las onomatopeyas con poca confianza y aquellas cuyo texto borró o liberó el editor. No avisan de un carácter cambiado por otro parecido ni de una caja que incluye texto vecino, así que hay que revisar los textos.
- `clean` borra el texto de los globos y de los recuadros, y guarda el resultado aparte, dentro del proyecto. El original no cambia. Los fondos lisos y los degradados se rellenan sin ningún modelo. Las tramas y el dibujo usan `lama-manga`, que tarda unos 4 s por texto en CPU, más la carga de la primera vez, o más si el texto es muy grande. Si falta, solo se quedan sin limpiar las páginas que lo necesitan, y la CLI dice cuántas son, con las mismas reglas que el de `detect`. Si el relleno de un texto falla, se conservan sus píxeles y la incidencia «no se pudo rellenar el fondo» lo indica. Repetir la orden no lo reintenta: cambia antes su caja, su tipo o su máscara. Un texto que ocupa más de 16 Mpx se trata igual que un relleno que falla. Las onomatopeyas, los textos sueltos y los dudosos no se tocan. Todavía no se puede ver el arte limpio en la aplicación ni en el borrador.
- Una imagen con un lado de más de 65 536 px no se importa: divídela en varias. En un proyecto anterior a ese límite, `detect` indica esas páginas y la orden termina con 1. Una caja de más de 16 Mpx, o con un lado de más de 65 536 px, se queda sin máscara y su texto no se limpia. El resumen e `inspect` cuentan como incidencias los textos que habría que limpiar y no tienen una máscara apta, del globo o del propio texto.
- Ctrl+C no interrumpe la carga del modelo, las páginas que se están detectando, el texto que se está leyendo ni el fondo que se está rellenando: espera a que terminen y descarta su resultado. Suelen ser unos segundos, hasta unos quince minutos en el mayor relleno que se admite, pero una página preparada a propósito puede tardar más.
- `RUST_LOG=info` muestra el proveedor con el que se ejecuta cada modelo.
- `--report <archivo>` guarda un informe JSON con estados y contadores, sin rutas ni contenido del capítulo.
- `--report` y `--out` sustituyen un archivo existente, salvo que sea una entrada, la serie, un archivo interno del proyecto fuera de `exports`, una base de SQLite, un PDF o una imagen (PNG, JPG o WEBP) que no guardó Musubi, o un archivo que no se pueda leer. Un borrador anterior sí se sustituye.
- Ctrl+C guarda lo confirmado y termina con el código 130. Un error de uso termina con 2 y un fallo de la ejecución, con 1.
- El proyecto y la serie deben estar en un disco local. Una ruta de red (`\\servidor\...`) se rechaza sin consultar el servidor y una carpeta de OneDrive produce un aviso. Una unidad de red con letra también se rechaza, pero para reconocerla hay que resolverla y eso puede consultar el servidor. `--input`, `--out` y `--report` sí admiten rutas de red.

El binario detecta globos, textos y viñetas, calcula las máscaras, propone el tipo y el orden de lectura, lee los textos en japonés y en inglés y borra los de los globos. Las demás etapas llegan durante el Sprint 4 y los siguientes. Mientras tanto, el borrador lleva el arte original. El PDF lleva `BORRADOR` en el nombre, los metadatos y cada página.

Las pruebas de integración usan etapas sintéticas. La primera orden comprueba el borrador y la segunda termina un proceso a mitad del OCR y lo reanuda con la misma orden.

```powershell
cargo test --locked -p musubi-cli --test s0_draft
cargo test --locked -p musubi-cli --test run -- --exact a_killed_process_is_resumed_with_the_same_command
```

Para conservar el resultado sintético de la primera, define `MUSUBI_S0_DRAFT_ARTIFACT_DIR` con una ruta de salida. La CI publica el PDF y su informe JSON como artefacto `s0-draft`.

## Anotar páginas en Desktop

La aplicación crea proyectos con una carpeta de imágenes, abre los que ya existen y marca regiones, viñetas y textos. También detecta los globos, los textos y las viñetas, y lee los textos en japonés o en inglés, y puede instalar los modelos que hacen falta. Los PDF se importan desde la consola. Traducir y aprobar todavía no se puede. Hace falta WebView2, que Windows 11 ya incluye, y Node 24. Las órdenes de desarrollo están en el [README de la aplicación](../apps/musubi-desktop/README.md).

```powershell
cd apps/musubi-desktop
npm ci --ignore-scripts
npm run tauri -- dev
```

### Crear un proyecto

1. Pulsa «Nuevo proyecto» (`Ctrl+N`) y elige la carpeta con las imágenes PNG, JPG o WEBP del capítulo. Tienen que ordenarse bien por su nombre. La carpeta puede estar en una red.
2. Revisa el nombre, el idioma original, la variante de español y dónde se guarda. Tiene que ser un disco de este equipo. Los idiomas no se pueden cambiar después.
3. Pulsa «Crear el proyecto». Las imágenes se copian dentro de él. Junto a la carpeta `.musubi` se guarda su serie, `.series.sqlite`, con el mismo nombre. Para usar la serie de otro capítulo, crea el proyecto desde la consola con `--series`.

Un PDF se importa desde la consola, con `--input`.

En Páginas, un clic o las flechas eligen una página, y doble clic o Intro la abren en Globos. Los pasos de arriba llevan de una pantalla a la otra.

### Detectar los globos

En Páginas, con todas las páginas importadas, pulsa «Detectar globos». Hace lo mismo que `musubi run`, salvo limpiar: busca los globos, los textos y las viñetas de todo el capítulo, propone su tipo y su orden y lee los textos, en japonés o en inglés.

- No lo uses en un capítulo que vaya a servir de [referencia](anotacion.md): se anota sin partir de lo detectado.
- El tiempo depende del equipo y de los textos ([medida](validacion/sprint-3.md#detectar-desde-desktop)). El equipo no debe suspenderse mientras tanto: la aplicación todavía no lo evita.
- «Cancelar» conserva lo que ya esté hecho. Al detectar otra vez se sigue desde ahí.
- Lo que marques o corrijas a mano se conserva aunque se vuelva a detectar. Lo que borres no vuelve al detectar otra vez, ni con otro modelo que marque lo mismo. Para recuperarlo, deshaz el borrado o márcalo de nuevo. Un texto borrado sí puede aparecer si su página aún no se había detectado, si le cambiaste mucho la caja antes de borrarlo o si lo borraste con una versión anterior de Musubi. En ese caso, bórralo otra vez.
- Si borras una caja en la que el detector había encontrado varios textos, esos textos aparecen al detectar otra vez.
- Si el detector no coincide con lo que habías marcado o corregido, no cambia lo que marcaste y te [pregunta](#decidir-lo-que-no-coincide).
- La aplicación todavía no señala las lecturas dudosas. Las muestra `musubi inspect`.
- Necesita los [modelos](#modelos-y-bibliotecas-locales). Si faltan, la aplicación lo dice y los instala con «Instalar los modelos», que antes comprueba lo que hay y enseña cuánto se descarga y con qué licencias. Un modelo dañado se repone igual. Si la red deja de contestar, cancelar puede tardar hasta 30 segundos. Se puede cancelar: lo que se descargó entero se conserva, pero un archivo a medias vuelve a empezar, y el mayor pasa de 300 MB. Los busca en la carpeta `models` que esté junto al programa o, si el programa está en la carpeta `target` del repositorio, en la del repositorio. Si compilas en otro sitio, copia `models` junto al programa.

### Decidir lo que no coincide

Las páginas con algo por decidir lo dicen debajo de su miniatura. En Globos, la lista «Por decidir» del panel derecho dice qué encontró el detector en cada caso. Al elegir uno, su propuesta se ve en ámbar, con línea de puntos y un «?».

- **Dejar lo mío** conserva lo que tenías y olvida la propuesta. Si la página se vuelve a detectar, por ejemplo con otro modelo, puede volver a preguntarse.
- **Usar lo detectado** quita lo que tenías, con su texto, y pone las cajas propuestas. Para leerlas, detecta otra vez.
- Si el detector no encontró lo que habías marcado, las opciones son **Dejarla** y **Quitarla**.

Lo que quites así puede volver si otro modelo lo encuentra.

Todo se puede deshacer con `Ctrl+Z`.

### Anotar una página

1. Pulsa «Abrir un proyecto» y elige la carpeta que termina en `.musubi`. La próxima vez aparecerá en la lista del Inicio. Quitarlo de ahí no borra el proyecto. Una página que no se pudo importar aparece entre las miniaturas con su motivo. La flecha de arriba a la izquierda vuelve al Inicio.
2. Marca las viñetas con `K` y ordénalas en el panel derecho.
3. Marca cada texto con una caja (`M`) ajustada a los caracteres, no al globo. Si está inclinado o curvado, usa un contorno punto a punto (`P`). El contorno se cierra en el primer punto o con Intro, y `Retroceso` quita el último. Si hay una región elegida sin contorno, `P` se lo añade.
4. Elige el tipo con las teclas `1` a `6`: diálogo, pensamiento, narración, onomatopeya, texto de fondo o descartada. Sin nada elegido, fijan el tipo de las regiones nuevas.
5. Pulsa Intro y escribe el texto original. Se guarda al salir del campo o con Ctrl+Intro. «No tiene texto» registra que falta a propósito, que no es lo mismo que dejarlo sin escribir.
6. Comprueba el orden de lectura. Los números de la página son los de la lista, y una línea roja los une. La lista se reordena arrastrando o con el teclado.

Encima de la página se elige qué se ve: cajas, orden y viñetas. Lo oculto no se puede pulsar en la página, pero sigue en el panel derecho. `F` oculta los paneles y deja todo el ancho a la página.

Con `V` se eligen, mueven y redimensionan los elementos. En un contorno se arrastran los puntos, se añade uno desde el centro de un lado y se quita con `Supr`. Para dibujarlo de nuevo, «Quitar contorno» lo deja en su caja. `RePág` y `AvPág` cambian de página. `H` o la barra espaciadora desplazan la página, Ctrl y la rueda cambian el zoom, `Ctrl+0` la ajusta y `Ctrl+1` la muestra al 100 %.

### Guardar y recuperar

- Cada cambio se guarda solo. «Guardado» aparece cuando la base de datos lo ha confirmado. No hace falta guardar antes de cerrar.
- `Ctrl+Z` y `Ctrl+Mayús+Z` deshacen y rehacen, también después de cerrar y volver a abrir el proyecto. Quitar un elemento se puede deshacer.
- Si otro programa cambió la página, aparece «Sin guardar». La página se actualiza y el cambio pendiente se conserva: se puede guardar encima, copiar si es un texto, o descartar.
- Si Musubi se cierra de golpe, se pierden los cambios que no habían llegado a «Guardado», el texto que se estaba escribiendo y el contorno sin cerrar.
- Si una página no se pudo importar porque su archivo está dañado, sustituye solo ese archivo y pulsa «Completar la importación» en Páginas. Pide otra vez la carpeta de las imágenes, porque el proyecto no guarda dónde está. Si la importación se interrumpió, basta con completarla. Un proyecto creado con un PDF se completa repitiendo la orden `run` con la que se creó.
- Para tener una copia de seguridad, cierra Musubi y copia juntas la carpeta `.musubi` y su archivo `.series.sqlite`.

### Máscaras de texto y de globos

El anotador no pinta máscaras. Se preparan con otro programa sobre la imagen exacta que usa Musubi, y «Copiar ruta de la imagen», el icono que está abajo a la derecha junto al ID de la página, dice cuál es. Los pasos y el formato están en [docs/anotacion.md](anotacion.md#máscaras).

## Comprobaciones locales

```powershell
cargo fmt --all -- --check
cargo check --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

En `apps/musubi-desktop`, comprobar la interfaz. `generate:types` no debe dejar cambios en `src/generated/types.ts`.

```powershell
npm ci --ignore-scripts
npm run generate:types
npm run typecheck
npm test
npm run tauri -- build --debug --no-bundle
cargo build --locked -p musubi-cli
npm run test:e2e
```

`test:e2e` abre la aplicación con un proyecto sintético, anota una página, la cierra y comprueba que al reabrirla no cambió nada. Mueve ventanas en pantalla durante un minuto y sustituye lo que haya en el portapapeles. Lo que genera queda en `target/e2e`, que se vacía al empezar.

Para añadir una dependencia de npm, fijar su versión exacta y comprobar su licencia y las de sus dependencias en `package-lock.json`.

Instalar la versión de `cargo-deny` que usa la CI y ejecutar la comprobación desde la raíz. La instalación de ejemplo queda dentro de `target/`.

```powershell
cargo install --locked --version 0.22.2 --root target/musubi-tools cargo-deny
& .\target\musubi-tools\bin\cargo-deny.exe --locked check
```

La comprobación usa `deny.toml` y el lockfile compartido. La CI de GitHub ejecuta la misma línea base en Windows, repartida en los trabajos `crates`, `pruebas`, `dependencias` y `escritorio`. `pruebas` va en dos partes simultáneas: `musubi-pipeline` y el resto de los crates. El trabajo `rust`, que exige la protección de `main`, se aprueba solo si se aprueban todos. [Flujo de CI](../.github/workflows/ci.yml) y [registro del Sprint 0](validacion/sprint-0.md).

## Errores y trazas

En las librerías usar errores tipados con `thiserror`. En los binarios usar `anyhow` para añadir el contexto de la operación. La CLI y Desktop escriben las trazas de `tracing` en stderr y admiten `RUST_LOG`. Al implementar el pipeline, asociar los eventos a IDs de ejecución, capítulo, página y etapa según corresponda. Las trazas operativas se limitan a IDs, estados, medidas y diagnósticos sin contenido editorial ni secretos.
