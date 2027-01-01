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

## S3.2 Detección y máscaras de texto

**Estado.** Verificada. D7 sigue abierta: ninguna página de prueba es real.

**Diseño.**
- El detector devuelve cajas en coordenadas de la página, recortadas a ella, con confianza mínima de 0,3 y sin duplicados con IoU de 0,5 o más entre textos.
- `text_bubble` entra como `DialogueBubble` y `text_free` como `SfxFloating`, que no se limpia, hasta que S3.4 clasifique. Las cajas `bubble` no son regiones.
- Todas las cajas se guardan en un recurso `detections` de la unidad de página, para S3.3, S3.4 y S3.6. La migración 6 de `project.sqlite` admite ese rol.
- La máscara de cada región es una unidad aparte, con su propia versión: mover una caja solo repite su máscara. Se omite si la región es `Ignore` o la máscara es una decisión humana.
- Si no hay una máscara utilizable se retira la automática. `MissingTextMask` llega en [S3.3](#s33-segmentación-de-globos).
- El modelo se carga en la primera detección, con la mitad de los hilos lógicos y 4 como máximo. Sin modelo, la unidad no queda como fallida.
- Límites del adaptador: un lado de más de 65 536 px es un error de esa página, y una caja de más de 16 Mpx, o con un lado de más de 65 536 px, se queda sin máscara. La memoria del redimensionado depende de la salida y no del alto de la página. Son límites técnicos; la ingesta siguió aceptando esas páginas hasta S3.4.
- El borde del globo o de la viñeta que corta la caja se quita de la máscara si está separado del texto. Si no se distingue con seguridad, se conserva y la máscara es `Provisional`.
- Cada página se decodifica normalmente una vez: sus unidades se terminan antes de soltar su imagen. Se repite si una detección nueva mueve cajas o si hay que releer el capítulo.
- El proveedor activo se registra al abrir el modelo y si pasa a CPU. Lo comprueba `musubi-cli/tests/detect.rs`. S3.5 lo comprueba también para el OCR.

**Imagen de prueba.** `color.png` (SHA-256 `53976fcc05a9f777e562e231643812ccea36c7aa549cec437d66b76c027449c3`) es un dibujo propio hecho con la misma fuente que las de S3.1. No sale de ninguna obra.

**Evidencia** (2026-12-29, Intel Core i5-13420H, páginas dibujadas; ninguna es real).
- Página en color de 440×760 frente a PyTorch: diferencia máxima de 0,015 píxeles y 1,1e-4 de confianza. Con los canales al revés, la prueba falla. Resuelve el pendiente de S3.1.
- Diez páginas de 1764×2508 con el binario `release`: entre 7,5 y 15,2 s y 356 MiB. Con la CPU al 100 % por otros programas, hasta 26,8 s. Con el binario final, 11,7 s, 69 regiones y 79 unidades. Repetir la orden no carga el modelo y tardó menos de 0,1 s, o 0,7 s con el equipo ocupado.
- Máscara sobre fondo liso: cobertura mínima de 0,991 y precisión mínima de 0,973. Sobre trama sin borde blanco, la precisión baja a 0,408 y la máscara es siempre `Provisional`.
- Capítulo de 25 páginas con 15 regiones cada una y un detector simulado: de 400 decodificaciones a 25.
- Memoria: `detect` con una página de 1×65 536 pasa de 40,9 a 5,1 MiB sin contar ONNX Runtime. La máscara de una caja de 16 Mpx llega a 351 MiB en el peor dibujo probado.
- Errores introducidos a propósito que las pruebas detectan: un peso de color cambiado en una milésima, el umbral del texto aplicado al contorno del globo, la tinta medida sobre toda la caja, y dar por leído un capítulo cuyas notas han cambiado.
- Código final: 1221 pruebas del workspace correctas, 0 fallos y 14 omitidas, y 94 de la interfaz. Formato, Clippy, documentación y Cargo Deny 0.22.2 correctos. El grafo de `cargo metadata --locked` cumple §3.1.
- `Cargo.lock` no añade paquetes. Su SHA-256 en Windows es `8df56f1ec6806fd730e5d2232e81cd55b6ec852428dae8f9d32acee123b53464`.

**Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy` aprueban. En la primera ronda, seguridad y calidad no aprobaron por la memoria del redimensionado y de la máscara. En la segunda, calidad no aprobó porque una nota archivada podía seguir visible tras un conflicto. Las tres cosas están corregidas y con pruebas.

**Pendiente.**
- Resuelto en S3.4: qué hacer con una página que la ingesta admite y `detect` no, el tipo inicial al repetir `detect` y la duda entre las dos clases de texto.
- S3.6: medir con páginas reales el umbral de confianza, las constantes de la máscara y las cajas que abarcan otros textos ya detectados.
- Una marca casi tapada por el contorno del globo se puede perder con una máscara `Usable`: 38 de unas 3050 en una prueba forzada.
- Resuelto en [S4.2](sprint-4.md#s42-área-autorizada-y-protección-del-arte), que protege su caja: una región `Ignore` conserva la máscara automática de su caja anterior y no la recalcula. Sirve para proteger el arte (§6.4), así que hay que decidir si se calcula también para esas regiones o si se protege la caja.
- Los proyectos anteriores a la ingesta con paleta, transparencia o 16 bits fallan en `detect`, y la CLI aconseja repetir la orden aunque no lo resuelve. Hay que decidir si se convierten o se importan de nuevo.
- La máscara de una caja de 16 Mpx llena de puntos de 1 px ha tardado entre 7 y 87 s con el equipo ocupado por otras compilaciones y no se puede cancelar a mitad. Falta medirla con el equipo libre.
- Ninguna prueba comprueba el aviso de registro cuando falla la inferencia.
- El informe JSON no distingue una página demasiado grande de un fallo que se resuelve repitiendo.
- La huella no incluye los hilos, el proveedor ni la versión de ONNX Runtime. Hay que decidirlo antes de publicar resultados con aceleradores (§5).
- Las detecciones sustituidas siguen en disco hasta que exista la compactación.

## S3.3 Segmentación de globos

**Estado.** Verificada con muestras dibujadas. Los umbrales se miden con páginas reales en S3.6.

**Diseño.**
- `bubble_seg` es una unidad por región, con visión clásica y sin modelo. No se ejecuta si la región es `Ignore` o la máscara es una decisión humana.
- Una máscara es `Usable` si el contorno está cerrado, contiene el texto y no se detecta ninguna duda. Un hueco del contorno se cierra si no pasa del 30 % de la anchura del globo, pero solo es apto si mide unos 4 px o si la línea rota tiene dibujo por fuera, junto al hueco, y no entra nada. Los demás son `Provisional`, salvo en un [grupo cerrado](#globos-pegados-2027-01-01). Ante una duda es `Provisional` o no hay máscara, y el editor recibe `MissingBubbleMask`.
- La etapa no da confianza numérica: la aptitud cumple esa función.
- Los globos unidos se separan por el estrechamiento, en cualquier dirección. Hasta el 30 % de la anchura del globo más estrecho, el corte es apto. Desde el 80 % es un solo globo con dos textos, que comparten máscara. Entre los dos, o si el corte atraviesa un texto, es `Provisional`. Desde el 2027-01-01, un paso ancho entre dos textos también es apto si el grupo está cerrado (véase [Globos pegados](#globos-pegados-2027-01-01)).
- Un globo que no se puede cerrar da una elipse `Provisional`, que no habilita la limpieza. Un fondo complejo no da máscara, salvo que el globo esté cerrado y no haya dudas en los cuellos: entonces es `Provisional`.
- Sin caja de globo solo vale un recuadro cerrado: ni una viñeta ni la página cuentan.
- La caja de globo de una región es la que más cubre su texto, con un mínimo del 50 %. A igualdad, la menor. Una región manual sin detección se busca sin caja.
- La huella de cada unidad incluye las cajas de globo de la página, así que volver a detectar solo repite las máscaras si las cajas cambian. Desde [S4.2](sprint-4.md#s42-área-autorizada-y-protección-del-arte) lee además la clase de los textos y se repite si cambia la detección, y también se ejecuta si el editor descartó la máscara, solo para saber si el texto está fuera de un globo.
- `MissingBubbleMask` y `MissingTextMask` se calculan al leer el proyecto y no se guardan, salvo las que añade `clean` desde S4.2. Aparecen y desaparecen con la máscara o el tipo, también al deshacer. No aparecen mientras la unidad está pendiente, ni si queda una máscara `Usable` anterior con la unidad obsoleta o fallida: S6.4 debe leerlas del resumen y exigir además que `detect` y `bubble_seg` estén vigentes.
- El contorno de las letras entra en su máscara salvo donde se confunde con el fondo (decisión del usuario del 2026-12-29). Solo es `Usable` sobre un fondo de otro color, sin trama ni dibujo del color del contorno al lado. `TEXT_MASK_VERSION` pasa a 2 y las máscaras automáticas se recalculan.
- Límites: 16 Mpx y 65 536 px de lado por ventana. Por encima no hay máscara y queda la incidencia.

**Evidencia** (2026-12-30, Intel Core i5-13420H, muestras dibujadas; ninguna es real).

| Globo | Aptitud | IoU |
|-------|---------|-----|
| Cerrado, claro u oscuro, con rabillo o de nube | `Usable` | ≥ 0,994 |
| Con trama de 5, 6 o 9 px | `Usable` | ≥ 0,970 |
| Dos unidos, en horizontal, vertical o diagonal | `Usable` | ≥ 0,984 |
| Tres unidos; la referencia no incluye los cuellos | `Usable` | ≥ 0,905 |
| Unidos por un cuello ancho; `Usable` desde el 2027-01-01 si el grupo está cerrado | `Provisional` | 0,994 |
| Dos textos en un globo | `Usable` | 0,995 |
| Contorno con un hueco de 3 a 20 px y dibujo por fuera de la línea | `Usable` | 0,995 |
| Contorno con un hueco de 6 px o más y papel o trama clara por fuera | `Provisional` | – |
| Abierto, con elipse | `Provisional` | 0,926 |
| Recuadro sin caja, recto, redondeado o girado | `Usable` | ≥ 0,992 |
| Texto libre, viñeta o fondo complejo | Sin máscara | – |

| Contorno de letras | Aptitud | Cobertura | Precisión |
|--------------------|---------|-----------|-----------|
| Fondo liso, 3 y 5 px | `Usable` | 1,000 | 1,000 |
| Fondo liso, 1,5 px | `Provisional` | 0,991 | 1,000 |
| Trama, 3 y 5 px | `Provisional` | ≥ 0,930 | ≥ 0,935 |
| Rayas, 3 y 5 px | `Provisional` | ≥ 0,984 | ≥ 0,926 |
| Dibujo del mismo color pegado | `Provisional` | 1,000 | ≥ 0,937 |

- 1500 globos al azar, en una medición aparte que no se guarda en el repositorio y con la que se ajustaron los umbrales: 787 `Usable`. Ninguno toma dibujo ni trama de fuera, y los 540 con el contorno cerrado no toman nada. Sin la regla de los huecos eran 1140, 169 de ellos con algo de fuera y 10 con puntos de trama. A cambio, 197 de los 431 globos rotos que estaban bien resueltos pasan a `Provisional`.
- De 1440 máscaras de letras sin contorno, también en una medición aparte, 1360 son iguales a las de la versión 1. Las otras 80 son `Provisional` en las dos: 64 mejoran y 16 empeoran.
- Globo normal en una página de 1764×2508, en `release`: 46–59 ms y 4,2 MiB. Sin caja, 83–97 ms y 7,8 MiB. Con 16 Mpx, hasta 5,3 s y 283 MiB; en una medición anterior, con el equipo ocupado, un caso tardó 7,8 s.
- `run --until bubble_seg` sobre `color.png`: los dos globos salen aptos, con más del 95 % de su interior, y no hay incidencias.
- Errores introducidos a propósito que las pruebas detectan: la anchura de un cuello claro subida al 45 %, un lóbulo sin texto que nunca es dudoso, la elipse como `Usable`, las cajas de la página fuera de la huella y una región aprobada sin máscara apta que deja de bloquear la publicación.
- Código final: 1298 pruebas del workspace correctas, 0 fallos y 14 omitidas, y 94 de la interfaz. Formato, Clippy, documentación y Cargo Deny 0.22.2 correctos. El grafo de `cargo metadata --locked` cumple §3.1 y `Cargo.lock` no cambia.

**Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy` aprueban. En la primera ronda, `test-qa` no aprobó por falta de pruebas de los límites, y seguridad pidió acotar el coste de planificar una página con miles de regiones. Al añadir las pruebas se vio que un contorno roto podía dejar entrar trama en una máscara `Usable`, y la regla se hizo más estricta. En la segunda, calidad encontró que un globo pegado al borde de la página se tomaba por roto. Todo está corregido y con pruebas.

**Pendiente.**
- Un globo con el contorno roto todavía puede ser `Usable` con algo de fondo blanco de fuera: 13 de los 787, 11 con más de 100 px y 755 como máximo, y 2334 en un caso preparado. Con líneas 2,5 veces más gruesas, uno tomó también 2 px de dibujo. Junto al borde de la página, 3 globos rotos tomaron entre 4 y 8 px de trama, en una batería de miles de casos que no se completó. La limpieza parte de la máscara del texto (§6.4), pero un globo de más deja de excluir los trazos que esa máscara haya tomado y altera el espacio de rotulación.
- S3.6: medir cuántos globos reales tienen el contorno roto, cuántas máscaras `Usable` tienen píxeles de fuera y cuántos son, no solo el IoU. Con ello hay que fijar la tolerancia antes de S4.2.
- La regla de los huecos solo reconoce líneas de hasta 8 px de grosor. Con líneas más gruesas, un hueco puede pasar por bueno. Los umbrales son píxeles fijos y no dependen de la resolución.
- Si la línea del globo está pegada al borde de la página y la máscara de texto también la marca, hasta 4 px de esa línea pueden entrar en el globo. Se ha visto al leer el código y no se ha reproducido.
- S3.6: medir con páginas reales todos los umbrales de globos y del contorno de letras. Están ajustados con muestras dibujadas.
- S3.6: en 16 de esas 1440 máscaras la cobertura baja del 99 % a cerca del 30 %, sobre todo si la caja recorta letras pequeñas sobre gris liso. Exigir más letras completas las arregla, pero empeora 72 de 1020 textos con contorno real.
- Los contornos de letra de 1 a 1,5 px sobre trama o rayas no se detectan.
- Una viñeta blanca pequeña, sin dibujo y casi llena de texto se toma por recuadro.
- Una región `Ignore` sigue separando globos unidos y cuenta como otro texto en los [globos pegados](#globos-pegados-2027-01-01). Hay que medir si conviene con páginas reales.
- Una máscara humana totalmente negra no se reconoce como vacía. Se resuelve con el pincel del editor completo.
- Una trama en rejilla recta con puntos de 2 px y separación de 6 px no se reconoce como trama. Es anterior a S3.3.
- El peor caso de 16 Mpx no se puede cancelar a mitad, y no hay un máximo de regiones por página: un proyecto preparado a propósito puede tardar horas. Cada región vuelve a leer su máscara de texto y las detecciones de la página.
- Tras cada confirmación se vuelven a planificar todas las unidades de la página. Es anterior a S3.3 y solo se nota con miles de regiones.

### Globos pegados (2027-01-01)

**Causa.** En una copia de `cap-01`, se miraron los 232 textos limpiables según `detect`, antes de clasificar: 152 de sus 156 globos `Provisional` están pegados a otro. Tras clasificar son 251 textos, con 165 `Provisional`. El vecino tocaba el borde de la zona de búsqueda, contaba como exterior y el globo se daba por abierto. La escala del capítulo no influye.

**Regla** (decisión del usuario del 2027-01-01; sustituye a la del paso ancho de S3.3). Con caja de globo del detector, un corte entre dos textos es apto aunque el paso sea ancho si el grupo:

- está cerrado: su fondo no llega al borde de la página ni de la zona de búsqueda, que se ajusta al grupo;
- tiene al menos otro texto, con la mitad de su caja dentro del grupo, y no más de 16, que es un límite de coste. Dos cajas que comparten la mitad de la menor son el mismo texto;
- casi no tiene dibujo: los huecos sin rellenar no pasan del 5 %.

Entonces tampoco cuentan que la región se salga de su caja, a la que se recorta, ni un contorno que parezca roto. Vale haya corte o no, también si dos textos comparten la máscara porque el paso llega al 80 % (decisión del usuario del 2027-01-01). En `cap-01` son 67 de los 102 globos nuevos del prototipo. Las demás dudas siguen contando. `BUBBLE_SEG_VERSION` pasa a 2, así que las máscaras automáticas se recalculan.

**Evidencia.**

| Copia de `cap-01`, solo recuentos | Antes | Ahora |
|---|---|---|
| Globos aptos, de 251 diálogos, narraciones y pensamientos | 78 | 178 |
| Textos que se podrían limpiar | 69 | 158 |

- En esas máscaras no hay píxeles que se aparten del fondo fuera de las cajas de texto y de la máscara de texto propia, salvo 2 px en una. Una máscara que ya era apta quedó sin comprobar así, porque el programa confunde su fondo. Se contaron con un programa aparte; es una comprobación indirecta y no mide el acierto frente a máscaras hechas a mano. En 25 entran letras del globo vecino: la limpieza solo las tocaría si la máscara de texto propia las hubiera tomado. La copia se ha borrado.
- 1500 escenas dibujadas al azar, en una medición aparte. Ninguna máscara que ya era apta cambia, y ninguna toma dibujo ni letras de otro texto al otro lado de un corte:

| Globos | Textos | Aptos, antes y ahora | Con papel blanco de fuera, antes y ahora |
|---|---|---|---|
| Sueltos | 282 | 278 y 278 | 0 y 0 |
| Pegados | 1149 | 19 y 719 | 0 y 0 |
| Rotos | 191 | 32 y 32 | 11 y 11 |
| Rotos y pegados | 546 | 8 y 208 | 0 y 22 |
| Abiertos | 197 | 3 y 3 | 2 y 2 |
| Abiertos y pegados | 560 | 5 y 5 | 0 y 0 |

- Tiempo en `release` de una página de 1764×2508: con 42 textos, todos pegados, de 250 a 357 ms; con 18 globos sueltos, de 200 a 101 ms.
- Peor caso medido, un grupo de casi 16 Mpx: 1,06 s por texto y 263 MiB. Con una sola ventana de ese tamaño son 0,8–1,2 s y la misma memoria. Un grupo así con 17 textos tardaría unos 18 s; es una estimación. Si el límite de textos descarta el grupo al final, hasta 0,51 s por texto y 196 MiB.
- Errores introducidos a propósito que las pruebas detectan: quitar cada condición del grupo, mover cada límite, volver a contar el desborde o el contorno roto, contar dos veces un texto con dos cajas, una zona de búsqueda desplazada y fallos en las partes que se aceleraron, que se comparan además con versiones simples.
- Al acabar las revisiones se repitieron 600 escenas: cambia 1 de 1172 resultados, de `Usable` a `Provisional`, por dos cajas del mismo texto. La tabla anterior es de antes de ese arreglo. Las cifras de `cap-01` son las finales.
- Código final: 1725 pruebas de Rust correctas, 0 fallos y 15 omitidas. Formato, Clippy, documentación y Cargo Deny correctos. El grafo de `cargo metadata --locked` cumple §3.1 y `Cargo.lock` no cambia.

**Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy` aprueban tras corregir lo que encontraron:

- Dos cajas del mismo texto, una dentro de otra, contaban como dos textos.
- El límite de 16 textos no se aplicaba si el grupo cabía en la primera zona de búsqueda, y se podía eludir en una página preparada.
- No estaba escrito si la excepción valía sin corte. Lo decidió el usuario.
- Faltaban pruebas de los límites, de la zona de búsqueda y de las partes que se aceleraron. La salida de los errores introducidos a propósito no se guardó.

**Pendiente.**

- Un globo con el contorno roto hacia una casilla blanca cerrada, dentro de un grupo, puede tomar papel blanco de ella: son los 22 casos de la tabla. La limpieza solo lo nota si la máscara de texto ha tomado trazos de esa zona; la rotulación recibirá una forma algo mayor.
- S6.2: una máscara puede incluir parte del globo vecino y sus letras. Hay que tenerlo en cuenta al colocar el texto.
- Dos textos sueltos en una viñeta blanca cerrada y casi sin dibujo, con caja de globo, salen aptos con la máscara recortada a su caja.
- Si el otro texto está lejos del centro de su globo y el paso es ancho, ese globo parece un hueco sin texto y el resultado es `Provisional`. Es una duda de más.
- S3.6: confirmar la regla con máscaras hechas a mano.

## S3.4 Viñetas, orden y clasificación local

**Estado.** Verificada con muestras dibujadas. Los umbrales se miden con páginas reales en S3.6.

**Diseño.**
- `panels_order` es una unidad por página, con visión clásica y sin modelo. Busca medianiles blancos o negros y marcos cerrados, asocia cada región a una viñeta y numera la página. Sin detección de textos también se ejecuta, y se repite cuando aparecen regiones.
- Una viñeta detectada es una caja, sin polígono. No se buscan viñetas dentro de otra: de 6 dibujadas en 200 páginas no se acertaba ninguna. Un dibujo repetido, como ladrillos o una reja, suele dar una viñeta o ninguna.
- El orden se calcula por cortes de la página y es total, con desempate por ID. Una secuencia que fijó el editor se conserva, y los elementos nuevos se intercalan.
- Un texto en dos viñetas superpuestas se queda con la que lo contiene casi entero; si está repartido, queda sin asociar. Un texto suelto se asocia a la viñeta cercana solo si no hay otra candidata.
- `classify` es una unidad por región. Propone el tipo por el trazo, la forma y el fondo, y devuelve además si hay duda entre limpiar y proteger el arte. `detect` solo propone el tipo al crear la región.
- La clasificación efectiva reúne la decisión humana y la local. Las sugerencias de la biblia llegan en S5.3. Si nadie ha comprobado la duda, se supone que la hay.
- `LowKindConfidence` no se guarda: se calcula al leer el proyecto. Con ello queda resuelto el pendiente de S1.6 sobre qué etapa la registra.
- `can_clean` es la única comprobación de limpieza y la usan el resumen e `inspect` («Listas para limpiar»). Exige detección y clasificación vigentes, máscaras aptas, ninguna duda de tipo y ninguna decisión del editor obsoleta sobre el tipo o las máscaras (decisión del usuario del 2026-12-30).
- Cambiar el tamaño de una caja no borra la duda: si comparte la mitad con un texto detectado que puede ser arte, la conserva.
- Una página con un lado de más de 65 536 px ya no se importa. Si es de un PDF, se reduce con aviso (decisión del usuario del 2026-12-30), salvo que lleve una imagen de más de 131 072 px de lado. Con ello queda resuelto el pendiente de S3.2 sobre las tiras largas.
- `project.sqlite` pasa a la versión 7 para guardar la duda. El recurso de detecciones pasa al formato 2, así que un proyecto anterior vuelve a detectar sus páginas y conserva las decisiones humanas.

**Evidencia** (2026-12-30, Intel Core i5-13420H, muestras dibujadas; ninguna es real).

| Viñetas, en páginas de 1764×2508 que no se usaron para ajustar | Referencia | Aciertos | Falsas |
|---|---|---|---|
| Con marco, 200 páginas | 1073 | 966 (90 %) | 69 |
| Sin marco, en las mismas páginas | 45 | 1 | – |
| Viñetas iguales en rejilla, 100 páginas | 990 | 978 | 0 |
| Páginas con dibujos repetidos, 200 páginas | 300 | 297 | 3 |

Acierto es un IoU de 0,9 o más; en las viñetas sin marco, de 0,6.

| Textos, 1500 muestras que no se usaron para ajustar | Resultado |
|---|---|
| Globos de óvalo, con rabillo, cuadrados y gritos | 460 de 460 como diálogo |
| Globos de nube | 97 de 108 como pensamiento, 11 como diálogo |
| Recuadros de narración | 217 de 217 |
| Onomatopeyas y carteles que saldrían limpiables sin duda | 10 de 585, 6 de ellos con máscara apta |
| Monólogos sin globo que quedan protegidos sin duda | 12 de 130 |

- Buscar viñetas en una página normal tarda entre 73 y 96 ms, con hasta 16 MiB. El peor caso medido, en páginas de 128 MiB preparadas para dar trabajo, tarda 2,0 s con el equipo ocupado, y el pico es de 38 MiB. No se puede cancelar a mitad. Clasificar una región tarda menos de 1 ms; el peor caso, 0,23 s y 92 MiB.
- Las mediciones se hicieron con herramientas aparte, que no se guardan en el repositorio.
- Errores introducidos a propósito que las pruebas detectan: los 21 de la lista final. Entre ellos, perder la duda al ampliar una caja, limpiar con una decisión obsoleta, no repetir el orden al archivar una viñeta, tomar una reja por viñetas, una viñeta que sale de la página, recortar una pieza hasta dejarla vacía y quitar el límite de lado al importar.
- Capítulo real `cap-01`, en una copia y solo con recuentos: las cinco etapas recorren sus 21 páginas en 34 s, sin errores, y ningún valor puesto a mano cambia. El acierto no se ha medido: corresponde a S3.6.
- Código final: 1409 pruebas del workspace correctas, 0 fallos y 15 omitidas, y 94 de la interfaz. Formato, Clippy, documentación y Cargo Deny correctos. El grafo de `cargo metadata --locked` cumple §3.1 y `Cargo.lock` no cambia. Después solo se simplificó una línea de una prueba, que se repitió junto con Clippy. El recorrido con la aplicación real también pasa; esperaba el orden provisional anterior y se actualizó tras fallar en la CI. En la CI, las pruebas de los crates ya no cabían en los 20 minutos de su trabajo; se reparten en dos simultáneos, sin quitar ninguna.

**Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy`. En la primera ronda, las tres primeras pidieron conservar la duda al cambiar el tamaño de una caja, repetir el orden al archivar una viñeta automática y cubrir más casos con pruebas. En la segunda aprobaron la especificación y la seguridad. Calidad encontró que una pieza de 5 o 6 celdas podía provocar un pánico, y `test-qa` pidió probar las páginas que no son múltiplo exacto de la reducción y las imágenes largas dentro de un PDF. Al corregirlo se quitaron dos reglas de dibujos repetidos que podían borrar viñetas reales pequeñas. Con esas correcciones, las cuatro aprueban.

**Pendiente.**
- Resuelto en [S3.6](#s36-benchmark-local): una prueba comprueba que la versión de las reglas del orden entra en la huella de `panels_order`.
- S3.6: medir con páginas reales las viñetas, la asociación por cercanía y la clasificación. Todos los umbrales están ajustados con muestras dibujadas y varios son píxeles fijos.
- Casi ninguna viñeta sin marco se reconoce. También se quedan unidas las que separa una sola línea y las que tienen los medianiles tapados por globos. El editor las corrige a mano.
- El cambio que evita viñetas falsas en dibujos repetidos solo reconoce los de piezas iguales y los de más de 24 piezas en una página normal. En las 200 páginas de prueba quedan como mucho 8 trozos en una. A cambio, una página real con más de 24 viñetas se toma por un dibujo.
- Un cartel recto que el detector toma por texto de globo no se distingue de una narración: es el origen de 6 de los 10 casos de arte limpiable.
- El texto sin globo dentro de un recuadro siempre pide confirmar el tipo. S5.3 puede reducir esos avisos.
- Una viñeta ambigua, o una duda entre diálogo y pensamiento, no genera incidencia propia.
- Si el editor fija un tipo, se ejecuta y después lo libera, la duda no se conoce hasta la siguiente ejecución. Mientras tanto la región no se limpia.
- S4.2, S5.3 y S6.4: los requisitos sobre `can_clean`, la duda de `classify` y las etapas vigentes están en el plan.
- S3.6: el coste por región crece con la página, porque se vuelve a planificar tras cada confirmación, y cada región lee de nuevo sus dos máscaras y las detecciones. Solo se nota con miles de regiones.

## S3.5 OCR japonés

**Estado.** Verificada con textos dibujados. El umbral de lectura dudosa es provisional y está sin calibrar. El acierto con páginas japonesas reales se mide en S3.6, cuando haya un capítulo japonés anotado.

Verificación del 2026-12-31 en el mismo equipo que S3.1. Implementaron `vision-ingest` (lector) y `pipeline-cli` (etapa y CLI). No hay dependencias nuevas ni cambios en el contrato de dominio.

**Lector** (`crates/musubi-vision/src/ocr.rs`).

- Recorta la caja con un margen del 5 % de su lado menor, sin salir de la página, y la lee con los tres modelos y el vocabulario comprobados en S3.1. No usa el polígono.
- Elige en cada paso el carácter más probable. La configuración original del modelo explora cuatro lecturas y prohíbe repetir tres caracteres seguidos, lo que estropea «ハハハハ» o «……». Sin esa prohibición lee lo mismo y tarda más.
- La confianza es la media geométrica de las probabilidades de los tokens, con el de fin. No cuenta el de inicio, que el modelo repite siempre al empezar con probabilidad casi 1 y que favorecía a los textos cortos. Es 0 si la lectura llega al límite de 299 sin terminar.
- El texto se guarda tal cual. No hay reglas de furigana: el modelo ya lo omite y las 48 muestras con furigana se leyeron bien. Por eso no hay lectura previa que conservar. Si un lector futuro corrigiera el texto, la etapa lo rechaza hasta que el proyecto tenga dónde guardar el original.

**Etapa** (`crates/musubi-pipeline/src/ocr.rs`).

- Guarda texto, origen y confianza. No lee lo que decidió el editor ni las regiones que siguen descartadas. Si el editor libera el texto o cambia el tipo, se vuelve a leer.
- Si no se lee nada, retira la propuesta automática anterior. Un texto humano liberado se conserva hasta que otra propuesta lo reemplace.
- La huella incluye la imagen, la geometría, el idioma y el lector de ese idioma, con las huellas de sus modelos. Añadir el lector de inglés no deja obsoleto nada japonés.
- Sin lector para el idioma, la región queda pendiente y la CLI lo explica. Nunca se usa el de otro idioma. Si hay lector pero la configuración no tiene su identidad, la etapa rechaza la lectura en vez de guardarla con una huella incompleta.
- `LowOcrConfidence` se calcula al consultar la región: una SFX con lectura de confianza menor que 0,85, o sin ella, mientras el editor no la confirme o la corrija. Despejar el texto no la confirma (decisión del usuario del 2026-12-24): como la confianza anterior no se conserva, toda SFX con el texto despejado sigue en la cola hasta que se escriba el texto o se apruebe con una traducción, o con la traducción despejada a propósito. La marca entra en la huella del guion. `is_unconfirmed_sfx` es la regla única para S5.4.
- La CLI registra el proveedor de los modelos y no muestra lo leído ni con `RUST_LOG=trace`.

**Medida.** Muestras dibujadas con varias fuentes, en vertical y en horizontal. Los conjuntos 1 y 2 tienen 282 con texto y 48 sin texto japonés cada uno. El CER iguala el ancho de los signos con NFKC en las dos partes y no cuenta los espacios (véase «Pendiente»). Las muestras y las herramientas no se guardan en el repositorio. Los valores conocidos de las pruebas se calculan con `scripts/reference-models.py`, con Pillow 13.0.0 y PyTorch 2.16.0.

| Conjunto | CER | Lecturas exactas |
|---|---|---|
| 1, Musubi y PyTorch con la misma descodificación | 0,35 % | 275 de 282 |
| 1, PyTorch con la configuración original | 1,11 % | 264 de 282 |
| 2, Musubi | 0,56 % | 270 de 282 |
| 2 degradado: letra de 5 a 14 px, desenfoque y JPEG | 10,45 % | 182 de 282 |

- En el conjunto 1 las 330 lecturas son idénticas a las de PyTorch. En los demás no se comparó.
- Con las cajas del detector, sobre 57 muestras: en 5 no hubo caja válida; de las otras 52, 45 lecturas exactas y un CER de 5,9 %. En los 7 fallos la caja incluía texto vecino y la confianza fue alta.
- Margen: con cajas algo desajustadas, el CER es de 0,28, 0,41, 0,76 y 2,28 % con 0, 5, 10 y 20 %. Con cajas exactas, 0,83, 0,28, 0,28 y 1,31 %.
- Lecturas que quedan por debajo de cada umbral. Los textos de 1 a 3 caracteres se miden aparte porque son los más parecidos a una onomatopeya:

| Muestras | Lecturas | 0,75 | 0,80 | **0,85** | 0,90 |
|---|---|---|---|---|---|
| Conjuntos 1 y 2 | 88 sin ningún texto | 82 | 87 | 88 | 88 |
| | 545 correctas | 2 | 2 | 2 | 4 |
| | 19 erróneas | 0 | 2 | 3 | 6 |
| 2 degradado | 182 correctas | 1 | 1 | 4 | 13 |
| | 100 erróneas | 40 | 49 | 62 | 76 |
| 1 a 3 caracteres | 140 correctas | 5 | 5 | 8 | 11 |
| | 23 erróneas | 11 | 16 | 19 | 20 |
| 1 a 3 caracteres, degradados | 89 correctas | 13 | 13 | 15 | 24 |
| | 66 erróneas | 53 | 59 | 62 | 65 |

- 0,85 es el menor de los cuatro que marca todos los recortes sin texto. Se eligió viendo todas las muestras, sin una evaluación aparte.
- Tiempo por texto en CPU, con el equipo libre y 162 lecturas en tres rondas: mediana de 0,25 s, el 90 % por debajo de 0,3 s y un máximo de 2,9 s. La primera tarda entre 1,2 y 1,5 s porque carga los modelos. Agotar el límite cuesta unos 3 s, y con el equipo saturado se midieron 14 s.
- Memoria: los modelos ocupan unos 480 MiB y cada lectura reserva 4 MiB, o unos 11 si el modelo se queda repitiendo, también con un recorte de 6500 × 6500.
- Errores introducidos a propósito en copias: se detectan los 42 del lector y 35 de los 38 de la etapa y la CLI. Los otros tres son pasar otro umbral al calcular la huella del guion, que hoy es una constante, y dos segundas barreras que la ejecución ya cubre: la cancelación tras leer y liberar el texto antes de proponer.
- Capítulo real `cap-01`, en inglés, en una copia y solo con recuentos: la orden termina con 0 y sin fallos, y los textos quedan a la espera de su lector.
- Código final: 1457 pruebas correctas, 0 fallos y 15 omitidas. Formato, Clippy, documentación y Cargo Deny correctos. El grafo de `cargo metadata --locked` cumple §3.1 y `Cargo.lock` no cambia.

**Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy`. En la primera ronda, la especificación no aprobó: despejar el texto de una SFX quitaba la duda. Calidad pidió rechazar un lector sin identidad en la configuración y no contar el token de inicio en la confianza, lo que obligó a medir de nuevo el umbral. Pruebas y seguridad aprobaron con mejoras menores: valores conocidos reproducibles, buscar también rutas en el registro y leer el vocabulario una sola vez y con límite. Tras corregirlo, las cuatro aprueban.

**Pendiente.**
- S3.6: medir el CER y calibrar el umbral con páginas japonesas reales, letra manuscrita y onomatopeyas dibujadas. No hay todavía un capítulo japonés anotado.
- S3.6: el modelo escribe siempre `!?` y `...`, nunca `！？` ni `…`. Con la comparación actual, en NFC, el CER del conjunto 1 pasa de 0,35 a 4,69 % sin que haya leído nada peor. Resuelto en [S3.6](#s36-benchmark-local): la forma de los signos no cuenta.
- La confianza no detecta un kanji cambiado por otro parecido, que es lo que ocurre con los que no están en el vocabulario, ni una caja que incluye texto vecino. A veces falla el número exacto de sílabas repetidas.
- Una SFX en la que no se lee nada queda sin texto y sin incidencia propia. Su bloqueo al publicar se define en S6.4.
- S5.3 y S5.4: qué recibe la pasada A de una SFX dudosa o de una región sin texto, si una SFX sugerida por el modelo de lenguaje cuenta como tal y si aprobar una SFX traducida a mano confirma su lectura en el guion.
- Las lecturas se hacen de una en una y no se pueden cancelar a mitad.
- Los 8 recortes con texto latino se leen con confianza alta: no se detectan como dudosos.
- Un globo con confianza muy baja no genera incidencia, porque §6.4 solo la pide para las SFX. Decidirlo en S3.6 con datos.
- Dar una sola vez la ruta de ONNX Runtime: resuelto en [S4.1](sprint-4.md).
- Varias constantes públicas de `manga_ocr` no se usan fuera del crate. Reducirlas obliga a rehacer la documentación de S3.1.
- S7.4: DirectML y CUDA. En S3.1 el descodificador tardaba el doble con DirectML.

## S3.6 Benchmark local

**Estado.** Abierta. La orden está lista y comprobada con páginas dibujadas (paso 1 y las métricas del 2). Los pasos 3 y 4, la medición y D7 esperan a que la muestra de S2.4 tenga páginas reales terminadas.

**Decisiones del usuario** (2026-12-31).
- En japonés, como en inglés, la forma de un signo no cuenta: `！？` equivale a `!?` y `…` a `...`. Un signo que falta o que es otro sí es un error.
- Los símbolos como `♥`, `♪` o `★` se quitan de los dos textos, y el informe dice en cuántos había.
- Las 21 páginas de `cap-01` bastan como capítulo inglés de calibración.
- `musubi-cli` usa directamente `unicode-normalization`, que ya estaba en `Cargo.lock` y con su licencia admitida. No entra ningún paquete nuevo.

**Diseño** (`crates/musubi-cli/src/bench/` y `crates/musubi-pipeline/src/measure.rs`).
- `bench` procesa los capítulos con las mismas etapas que `run`, en proyectos temporales. No hay otra implementación que pueda dar un resultado distinto.
- Dos pasadas por capítulo: con el detector y con las cajas anotadas. La segunda sustituye solo el detector. Mide cada etapa sin los errores de la detección. Para la forma de los globos usa además los globos que encontró el detector.
- Las cajas se emparejan una a una, empezando por las que más coinciden, con un IoU de 0,5 o más.
- Los globos se identifican por su gris: el que comparten varios textos cuenta una vez, y su máscara es la unión de las de esos textos.
- El fondo es liso si más del 92 % del anillo de 3 a 8 px alrededor de los trazos tiene el color dominante, con una tolerancia de 24 niveles, que S4.3 bajó a 12. El anillo no incluye otros textos y, si la página tiene máscara de globos, no sale del suyo. Es la regla que §6.4 fija para el relleno plano. Está en `musubi-vision` (`background.rs`) y comparte con S4.3 la proporción, la tolerancia y el ancho del anillo.
- Una región sin clasificar o una página sin ordenar cuentan como error, aunque el valor provisional coincida.
- «Se borraría» es la máscara de texto dentro de la del globo, con las dos aptas y sin duda, como en §6.4.
- El informe no dice si las páginas son dibujadas o reales: se anota en este registro.
- El informe incluye qué pasaría con otros umbrales de confianza en la detección y en la lectura, para calibrarlos sin repetir la medición.
- Lo que falla cuenta como error de Musubi y la orden termina con 1. Si falta un modelo no se da ninguna cifra.
- `PipelineConfig` lleva ahora la versión de las reglas del orden, que ya entraba en la huella de `panels_order`. Las huellas no cambian.

**Evidencia** (2026-12-31, mismo equipo que S3.1).
- 1555 pruebas de Rust correctas, 0 fallos y 15 omitidas, y 94 de la interfaz. Formato, Clippy, documentación y Cargo Deny correctos. El grafo de `cargo metadata --locked` cumple §3.1.
- `tests/bench.rs` tiene 26 pruebas de principio a fin con páginas dibujadas. 25 usan detectores y lectores falsos y comprueban recuentos conocidos. La otra ejecuta el programa con los modelos instalados.
- Errores introducidos a propósito en una copia: las pruebas detectan los 76.
- El recorrido automático de la aplicación real pasa entero. No incluye `bench`, que solo está en la CLI.

**Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy`. En la primera ronda, especificación y pruebas no aprobaron: un resultado provisional podía contar como acierto, los píxeles que se borrarían no exigían las dos máscaras aptas y varias métricas no tenían prueba. Privacidad pidió no seguir enlaces, no mostrar nombres de carpeta y proteger los archivos al guardar el informe; calidad, comprobar los modelos antes de empezar y no perder las cifras si el informe no se puede guardar. En la segunda aprobaron especificación, calidad y privacidad. `test-qa` aprobó en la cuarta, tras añadir los casos que faltaban: que cada página se mida con su anotación en las dos pasadas, y los píxeles que se borrarían o que salen del globo.

**Pendiente.**
- Páginas de `cap-01` terminadas y con sus máscaras, un capítulo de evaluación y uno en japonés. Sin ellos no se pueden ajustar los umbrales ni resolver D7.
- Medir con esas páginas el orden de la codificación de posición y las versiones de 8 bits de [S3.1](#s31-adaptador-de-inferencia-y-artefactos-de-visión), y lo que S3.2 a S3.5 y S4.1 dejan para esta tarea. La orden mide los modelos instalados: comparar otros exige sustituirlos.
- Las viñetas no se miden: §9 no les pone objetivo.
- Decidir antes de medir en japonés si equivalen `・・・` y `...`, `〇` y `○`, el `゛` suelto y el que va unido a su letra, y el katakana y la puntuación de ancho medio (`｡｢｣､`) y los normales. Hoy cuentan como error.
- El espacio temporal de un capítulo no está acotado: un corpus ajeno que repita una página en blanco puede ocupar decenas de GB mientras se mide. Si el disco se llena, la orden falla y borra la copia.
- La memoria máxima no se mide. Corresponde a S6.7, con el capítulo de 25 páginas.

## Detectar desde Desktop

Adelanto de S7.1 pedido por el usuario. Desktop ejecuta las etapas de S3.2 a S3.5 con los mismos adaptadores que la CLI. Verificación local del 2026-12-31 en el equipo de S3.1.

- **Recorrido real** (`npm run test:e2e`): sin modelos, instalarlos desde la pantalla, cancelar la detección, cerrar la ventana a mitad, seguir al reabrir y ver los textos leídos en Globos. La versión anterior al instalador pasó 10 de 11 ejecuciones, tres de ellas con el equipo cargado. Falló una comprobación de igualdad cuyo mensaje no se conservó y que no se ha reproducido.
- **Instalación en el recorrido real:** se cancela a mitad y se repite, y un modelo alterado sin cambiar su tamaño se anuncia al detectar y se repone solo ese. El origen es una copia local de los archivos: el recorrido no descarga nada.
- **Descarga real:** los 672 MB por HTTPS, con el instalador que comparten la CLI y Desktop, tardaron 24 s desde la CLI. Los 17 archivos quedaron iguales, byte a byte, a los que instaló la versión anterior. Falta hacer la descarga real desde la ventana de Desktop.
- **Trabajo humano:** una región marcada antes de detectar conserva su ID, su tipo y su caja (`the_installed_models_detect_and_read_the_open_project`).
- **Textos borrados:** no vuelven al repetir la detección, por decisión del usuario del 2026-12-31 (§4.4). `project.sqlite` pasa a la versión 8, que guarda el descarte de las regiones. Las archivadas antes de esa versión no quedan descartadas. Al borrar una caja que el detector había dividido sí aparecen los textos que encontró dentro.
- **Conflictos:** Globos los muestra y permite resolverlos y deshacerlo. El recorrido real marca con una caja los dos textos de una página sin detectar: tras detectar queda por decidir, y se comprueban las dos opciones y deshacer. También usa lo detectado en una viñeta.
- **Tiempo:** 8 copias de la página sintética `color.png` (440 × 760 píxeles, dos textos cada una) tardan 19,3 s en la compilación de depuración: 3,9 s hasta la primera página, con la carga del modelo, alrededor de 1,1 s por cada una de las siguientes y 0,35 s por texto leído. Es una sola ejecución.
- **Instalador compartido:** el instalador y verificador de S0.2 vive ahora en `musubi-pipeline` (`crates/musubi-pipeline/src/install*`) y lo usan la consola y Desktop. La salida en consola conserva los mensajes y el orden del manifiesto. Cada entrada del manifiesto indica su tamaño: Desktop comprueba las huellas antes de preguntar, enseña el tamaño total y las licencias, y solo descarga lo que se acepta. Si el manifiesto declara bibliotecas y ninguna es de esta plataforma, no se ofrecen ni se descargan modelos y la verificación lo omite con su aviso.
- **Pruebas:** 1646 pruebas de Rust correctas, 0 fallos y 15 omitidas, y 169 de la interfaz. Formato, Clippy, Cargo Deny y el grafo de `cargo metadata --locked` correctos. El recorrido real de la aplicación pasa entero, incluida la instalación de los modelos, la cancelación, la reposición de uno dañado y la detección posterior.
- **Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy`. La primera ronda pidió devolver el orden y el mensaje de la consola, aplicar la regla de plataforma también al verificar, no anunciar «instalados» hasta terminar de comprobar y separar cancelar de fallar; después se añadieron pruebas del reinicio de un trabajo, del fallo de la comprobación tras instalar y del orden de la verificación. En la última ronda, sobre el conjunto, aprobaron especificación, calidad y seguridad. Calidad señaló que Desktop podía decir a la vez que los modelos estaban instalados y que faltaban, y contar como cancelada una instalación completa. `test-qa` pidió cinco pruebas, entre ellas la de un manifiesto con bibliotecas de dos plataformas, y aprobó tras añadirlas.
- **Pendiente:** una medida con un capítulo real desde la ventana de Desktop; [desde la consola](#rendimiento-con-un-capítulo-real) ya está hecha. Falta también que el usuario decida dos casos: si `init-models --verify` debe terminar con éxito en una plataforma sin bibliotecas, donde no comprueba nada, y qué hacer con un texto cuya caja se cambió mucho antes de borrarlo, que hoy puede volver. Musubi no se ha compilado ni probado en Linux.

## Rendimiento con un capítulo real

Medida del 2026-12-31 con la revisión `b1d9bba` en `release`, en el equipo de S3.1 (Intel Core i5-13420H, solo CPU) y **con batería**. Se usó una copia de `cap-01`, de 21 páginas en inglés, y solo se anotaron cifras. Cada etapa se ejecutó por separado con la consola, así que incluye abrir el proyecto y cargar el modelo.

| Etapa | Tiempo | Memoria máxima |
|---|---|---|
| Importar | 5,5 y 5,7 s | 66 MB |
| Detección | 20 y 22 s | 400 MB |
| Globos | 6,3 y 6,8 s | 105 MB |
| Viñetas y orden | 2,3 y 2,4 s | 74 MB |
| Clasificación | 2,1 y 2,2 s | 63 MB |
| Lectura en inglés | 41 y 54 s | 215 MB |
| Repetir sin cambios | 0,4 s | 15 MB |
| Comprobar las huellas de los modelos | 0,7 s | Sin medir |

- La segunda pasada suma 77 s, unos 3,7 s por página. El objetivo de §9 es de 10 minutos para 25 páginas, pero incluye la limpieza y la composición, que no existen todavía.
- La lectura es ahora la etapa más lenta, por delante de la detección.
- **Suspensión.** En otra pasada la lectura duró 544 s porque Windows entró en espera a mitad. Musubi todavía no la evita (§6.9, S7.1). El trabajo terminó bien al despertar. Ese tiempo no cuenta en la tabla.

**Aplicación.** Se midió la parte de Rust de Desktop en `release`, sin la ventana, con una prueba temporal que no se conserva. Son medianas.

| Operación | `cap-01` leído | Sintético: 200 páginas y 2000 textos |
|---|---|---|
| Abrir el proyecto | 186 ms | 160 ms |
| Lista de páginas | 8 ms | 37 ms |
| Leer una página | 1 ms | 1 ms |
| Imagen de una página | 3 ms | 1 ms, con imágenes pequeñas |
| Guardar una edición | 20 ms | 45 ms |
| Deshacer | 31 ms | 84 ms |

Sin medir: la lectura en japonés de un capítulo real, el acierto con páginas anotadas, el tiempo de dibujo y la memoria de la ventana, un capítulo con muchos conflictos y el mismo trabajo con el equipo enchufado.

## Velocidad: medida y apertura de proyectos

**Medida** (2026-12-30, Intel Core i5-13420H, `release`, una copia de `cap-01` y solo tiempos). Procesar sus 21 páginas hasta la clasificación tarda 25 s; entre repeticiones, de 20 a 32 s. Repetir la orden sin cambios tarda 0,6 s.

| Etapa | Tiempo |
|---|---|
| Detección, casi todo el modelo | 16 s |
| Globos | 4,8 s |
| Viñetas y orden | 2,3 s |
| Clasificación, local y efectiva | 2,1 s |

- Volver a planificar tras cada confirmación, pendiente en S3.3 y S3.4, cuesta menos de 0,2 s en total. No se cambia: solo puede notarse con miles de regiones por página, y eso no se ha medido.
- Dar 6 u 8 hilos al modelo en vez de 4 no acelera. Con cuatro tareas a la vez en lugar de dos se gana un 6 %, dentro de la variación entre repeticiones y con más páginas en memoria. Se mantienen los valores por defecto.
- Para acelerar un capítulo queda la detección, es decir, los aceleradores, que siguen siendo opcionales. Los demás tiempos no se han intentado reducir.

**Cambio.** Al abrir un proyecto o una serie se compara su esquema con el que crean las migraciones. Ese esquema de referencia se construía en cada apertura y ahora se calcula una vez por proceso para cada tipo y versión. Cada base se sigue leyendo y comparando entera en cada apertura, y `quick_check` no cambia.

- En una prueba con 128 aperturas, abrir un proyecto pequeño baja de 29 a 21 ms. En la aplicación la diferencia apenas se nota; la ganancia está en las pruebas.
- La ejecución de todas las pruebas, sin contar la compilación, baja de 214 a 125 s.
- El coste de `quick_check` y de leer el esquema en un proyecto grande, pendiente en S1.2, sigue sin medirse.
- Código final: 1412 pruebas correctas, 0 fallos y 15 omitidas. Formato, Clippy, documentación y Cargo Deny correctos.
- Errores introducidos a propósito que las pruebas detectan: guardar el resultado de la comparación, guardar solo los aciertos, olvidar el tipo o la versión y tomar como referencia la primera base abierta.

**Revisiones.** `spec-conformance`, `rust-quality` y `test-qa` aprueban en la primera ronda. A propuesta de `test-qa` se añadió la prueba de una base manipulada que se abre antes que cualquier otra de su versión, y a propuesta de `rust-quality`, la de las versiones sin referencia.
