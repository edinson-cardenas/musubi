# Validación del Sprint 3

## S3.1 Adaptador de inferencia y artefactos de visión

**Estado.** Verificada.

Verificación del 2026-12-29 en Windows x64 (Intel Core i5-13420H, 24 GB, Intel UHD Graphics) con Rust 1.100.0 y ONNX Runtime 1.31.0. El SHA-256 del lockfile probado es `0460eb59a254a4b22dba243346f8012974addac4497642b4004d5e533e07e83a`. Implementaron `vision-ingest` (adaptador) y `pipeline-cli` (bibliotecas en ZIP). El coordinador eligió los artefactos y calculó los valores conocidos.

**Artefactos.** Revisiones, huellas y licencias están en [el manifiesto](../../models/manifest.toml). La comparación de pesos y los programas que la hacen están en `target/s3-1/evidencia/`.

| Recurso | Origen | Comprobación |
|---------|--------|--------------|
| Detector (168 MB), configuración y procesador | `ogkalu/comic-text-and-bubble-detector`, revisión `16e8a622` | Los pesos del ONNX son los de `model.safetensors` de la misma revisión. En las convoluciones que la exportación fusiona, la diferencia máxima es 2,4e-7 |
| Codificador del OCR (343 MB) | `onnx-community/manga-ocr-base-ONNX`, revisión `f9023406` | Sus 198 tensores de pesos son idénticos a los de `kha-white/manga-ocr-base`, revisión `aa6573bd`. Otra conversión independiente (`hironow/manga-ocr-base-ONNX`) declara la misma huella |
| Atención cruzada (9 MB) y paso del descodificador (108 MB) | `salasebas/manga-ocr-kv-cache-onnx`, revisión `53b3013c` | Sus 63 tensores de pesos son idénticos a los de `aa6573bd` |
| Vocabulario, configuración y procesador del OCR | `kha-white/manga-ocr-base`, revisión `aa6573bd` | Original |
| ONNX Runtime para CPU (15 MB) | Paquete de Python de Microsoft, el mismo de S0.4 | Compilación `402979a` |

**Licencias.** Consultadas el 2026-12-29 en las fichas de cada revisión.

| Recurso | Declara | Modelo del que parte |
|---------|---------|----------------------|
| Detector | Apache-2.0 | `PekingU/rtdetr_v2_r50vd`, Apache-2.0 |
| Codificador del OCR | Apache-2.0, en la exportación y en el original | `facebook/deit-base-patch16-224`, de la familia DeiT, Apache-2.0 |
| Descodificador y vocabulario del OCR | Apache-2.0, en la exportación y en el original | `cl-tohoku/bert-base-japanese-char-v2`, **CC BY-SA**: 3.0 en el texto de la ficha y en el README de la versión 2.0 de su repositorio, 4.0 en los metadatos de la ficha. El vocabulario es el mismo archivo |
| ONNX Runtime | MIT, con avisos de terceros dentro del paquete | |

El usuario admitió el OCR el 2026-12-29 con las dos licencias y la atribución en el manifiesto, y sin distribuir los pesos con Musubi (§8 del contexto). `init-models` muestra ese texto antes de descargar. Si un instalador los incluye, hay que volver a revisarlo.

**Criterios técnicos del coordinador.**
- **Descodificador con caché.** El habitual repite en cada paso todos los símbolos anteriores. Con los mismos textos, de 7 a 21 caracteres, el que conserva la caché tardó entre 3 y 5 veces menos y dio los mismos símbolos.
- **Precisión completa.** No se usan las versiones de 8 bits hasta poder medir su efecto en S3.6.
- **Huellas en el programa.** Como con PDFium, la biblioteca y los modelos se comparan con la huella que lleva `musubi-vision`, no con la del manifiesto. Una prueba comprueba que son las mismas.
- **Valores conocidos.** `scripts/reference-models.py` los calcula con los pesos originales de PyTorch, sin usar los ONNX. Comprueba la huella de esos pesos, y al repetirlo el JSON sale idéntico.
- **Imágenes de prueba.** Son dibujos propios hechos con Noto Sans JP 2.004 (OFL 1.1, SHA-256 `c2f3b4d463500a2ddcd3849cded1fceeb9fd6d1c32e6cbecd568453ba50fc68f`). No salen de ninguna obra.

**El detector no es idéntico a su versión de `transformers`.** Tiene los mismos pesos, pero su codificación de posición recorre la página por filas y la de `transformers`, por columnas. En la página de prueba mueve las cajas hasta 2 píxeles y cambia la puntuación hasta 0,03. Con ese orden corregido en PyTorch, las salidas coinciden. Los valores conocidos incluyen la corrección. No se sabe con cuál de los dos órdenes se entrenó; S3.6 mide el resultado con páginas reales.

**Diseño.**
- **Biblioteca.** Se carga solo desde un disco local y si su huella es la fijada, y busca sus dependencias solo en `System32`. Las bibliotecas aceleradas, que S7.4 fijará, tienen una entrada `unsafe` aparte.
- **Hilos.** Un único grupo para todo el proceso, con el límite que indica quien lo crea y sin espera activa. Pedir después otro límite es un error. Con límites de 1, 2, 4 y 8 y los cuatro modelos abiertos, el proceso tuvo 4, 5, 7 y 11 hilos. `tests/threads.rs` vigila que el grupo sea único.
- **Registro.** ONNX Runtime escribe rutas en el suyo, así que se descarta entero, diga lo que diga `ORT_LOG`. Lo comprueba `tests/logs.rs`.
- **Modelos.** Cada uno se abre una vez, con el archivo bloqueado mientras se comprueba, y reutiliza su sesión. Antes de ejecutar se contrastan nombres, tipos y dimensiones con el contrato del programa, y en cada ejecución, las entradas y las salidas.
- **Aceleración.** Cada modelo informa del proveedor pedido, el efectivo, la causa del cambio y los nodos asignados a cada uno. Al abrir con un acelerador se comprueba el caso conocido. Si el acelerador no abre, no recibe nodos, no reproduce el caso o falla al ejecutar, el modelo pasa a CPU y repite la ejecución.
- **Diagnósticos.** Se distinguen recurso ausente, huella distinta, no legible, contrato incompatible y entrada incorrecta. Una entrada incorrecta, como un token desconocido o más de 512 posiciones, no llega al motor ni cuenta como fallo del acelerador. Los mensajes nombran el recurso y no muestran rutas.

**Tensores.** Están documentados en `comic_detector.rs` y `manga_ocr.rs`. El detector recibe `orig_target_sizes` como ancho y alto; lo comprueba una prueba con un tamaño no cuadrado.

**Criterio de cierre.**
- La ruta CPU carga y ejecuta los artefactos verificados: los cuatro modelos cumplen su contrato y su caso conocido, y la cadena del OCR lee «今日はいい天気ですね» en la imagen de prueba. La diferencia máxima con PyTorch es de 9e-5 píxeles en las cajas y 6e-6 en el OCR.
- Un recurso ausente, con otra huella o con un contrato distinto da un diagnóstico propio: `src/tests/files.rs`.

**Comprobaciones.** Terminan con código 0. Sus salidas están en `target/s3-1/comprobaciones-final/`.

| Orden | Resultado |
|-------|-----------|
| `cargo fmt --all -- --check` | Sin cambios |
| `cargo clippy --locked --workspace --all-targets -- -D warnings`, y sin Desktop con `--all-features` | Sin avisos |
| `cargo test --locked --workspace --exclude musubi-vision` | 1047 pruebas correctas y 12 omitidas |
| `cargo test --locked -p musubi-vision`, y con `--all-features` | 39 y 38 pruebas correctas |
| `cargo doc --locked -p musubi-vision --no-deps`, con `-D warnings` | Sin avisos |
| `cargo-deny --locked check` | Avisos de seguridad, licencias y orígenes correctos |
| `cargo metadata --locked --format-version 1 --no-deps` | Cumple §3.1: `musubi-vision` no depende de otros crates y ninguno de `crates/` depende de Tauri |
| `init-models --verify` | Todos los recursos verificados |

`scripts/test-s0-inference.ps1` no se ejecutó en este equipo, que no tiene PowerShell 7. Sus dos órdenes se probaron por separado y la CI ejecuta el script completo.

**Medidas** en CPU, con la orden de [docs/desarrollo.md](../desarrollo.md#inferencia-de-prueba-en-cpu) y `--threads 2` o `4`. Mediana de cinco ejecuciones; abrir incluye comprobar la huella. Se tomaron antes de las correcciones de la revisión y no se conservó la salida.

| Modelo | Abrir | 2 hilos | 4 hilos |
|--------|-------|---------|---------|
| Detector | 1 s | 800 ms | 495 ms |
| Codificador | 0,65 s | 165 ms | 101 ms |
| Atención cruzada | 0,02 s | 6 ms | 4 ms |
| Cuatro pasos del descodificador y una atención cruzada | 0,2 s | 24 ms | 20 ms |

El pico de memoria con los cuatro abiertos y en uso fue de 673 MiB. Los tiempos varían entre rondas: con 4 hilos y el código final, el detector tardó 581 ms y el codificador 117 ms, y en otra ronda anterior el detector llegó a 1,3 s. La causa no se comprobó.

**DirectML.** Con la biblioteca experimental de S0.4 y la Intel UHD, los cuatro modelos se ejecutaron en DirectML, con una parte de los nodos en CPU, y reprodujeron su caso conocido. El detector tardó 354 ms y el codificador 109 ms. El descodificador tardó el doble que en CPU. La primera apertura del detector tardó 17 s.

**Errores introducidos a propósito.** Las pruebas detectan los 36 de `musubi-vision` y los 14 del extractor de bibliotecas. No se conservaron las salidas. Resumen:
- **Entradas y contrato:** normalización, escala, caché sin encadenar, tensores declarados o ejecutados sin comprobar, lote vacío, token y posición sin límite.
- **Archivos:** huella sin comprobar en modelos y biblioteca, huella cambiada, archivo sin bloquear y rutas en los mensajes.
- **Proveedor:** acelerador sin nodos, caso conocido ignorado, sesión sin cerrar o recreada, proveedor sin actualizar y causa perdida.
- **Proceso:** otro límite de hilos o biblioteca ignorados, grupo de hilos sin límite o por modelo y registro sin silenciar.
- **ZIP:** nombres repetidos, enlaces, cifrado, método, CRC, tamaño declarado, límite exacto, firma y ruta de la entrada.

**Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy` aprueban. En la primera ronda, `security-privacy` no aprobó por la licencia del OCR. Las otras tres pidieron, entre otras cosas, que una entrada incorrecta no desactivara el acelerador, silenciar el registro de ONNX Runtime y pruebas del contrato con un ONNX real, del límite de hilos y de los fallos dobles. Todo se corrigió, salvo lo que figura en «Pendiente».

**Pendiente.**
- S3.2 y S3.5: conectar los modelos al pipeline, decidir cuántos hilos usa cada uno según los límites de S1.4 y registrar el proveedor activo por modelo.
- S3.6: medir con páginas reales el efecto del orden de la codificación de posición y las versiones de 8 bits.
- S7.4: ONNX Runtime necesita Microsoft Visual C++ Redistributable x64, que puede no estar instalado. Fijar la biblioteca de DirectML y decidir qué modelos la usan. Incluir los textos de las licencias y los avisos de ONNX Runtime y de los modelos, y revisar la de los pesos del OCR antes de incluirlos en un instalador.
- La imagen de prueba está dibujada con una fuente y no dice nada de la calidad del OCR ni del detector en páginas reales.
- S3.2: comprobar el orden de los canales con una página en color. La imagen de prueba es gris y no distingue RGB de BGR.
- Ninguna prueba comprueba que las dependencias de ONNX Runtime se busquen solo en `System32`.
- CUDA no se ha probado por falta de hardware. El fallo de un acelerador a mitad de una ejecución solo se ha probado con un motor simulado.
- Entre resolver la ruta de un archivo y bloquearlo queda un instante en el que se podría redirigir su carpeta. Hace falta permiso de escritura en las carpetas de Musubi. Cerrarlo exige `unsafe` o una dependencia nueva, también en `musubi-ingest`, y está documentado en `resource.rs`.
- Fuera de Windows no hay biblioteca fijada y el archivo no queda bloqueado mientras se comprueba.
