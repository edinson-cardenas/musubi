# Validación del Sprint 4

## S4.1 OCR inglés

**Estado.** Abierta. Los pasos 1, 2 y 4 están hechos: el lector está elegido y conectado, y el criterio de comparación, fijado. El paso 3 y la elección definitiva esperan al benchmark de S3.6 (decisión del usuario del 2026-12-30). Hasta entonces, el acierto está medido solo con textos dibujados, sin cajas del detector de Musubi.

Verificación del 2026-12-31 en el mismo equipo que S3.1. Implementaron `vision-ingest` (lector) y `pipeline-cli` (registro de modelos y CLI). No hay dependencias nuevas ni cambios en el contrato de dominio.

**Elección.** Cada lector se midió sobre los mismos 152 recortes dibujados, con seis fuentes de cómic. El usuario autorizó las descargas el 2026-12-31.

| Lector | Tamaño | Tiempo por texto | Diálogo limpio | Diálogo degradado | Escenas limpias | Las 152 |
|---|---|---|---|---|---|---|
| **PP-OCRv6 `small`** | 23 MB | 0,05 s | 0,31 % | 0,94 % | 4,35 % | 1,45 % |
| PP-OCRv6 `medium` | 78 MB | 0,26 s | 0,31 % | 0,75 % | 3,30 % | 1,24 % |
| PP-OCRv5 inglés | 10 MB | 0,06 s | 0,44 % | 0,88 % | 6,16 % | 1,76 % |
| Hayai OCR v2.7, 8 bits | 221 MB | 0,33 s | 4,89 % | 14,85 % | 8,41 % | 9,61 % |

- Las cuatro últimas columnas son el CER. Las escenas llevan tramas, degradados, bordes de globo y texto girado. El CER sigue el criterio de [docs/anotacion.md](../anotacion.md); los textos de referencia no llevan rayas ni símbolos. Estas cifras salen de un prototipo en Python; las del lector de Musubi están más abajo.
- Los modelos de PaddleOCR leen una línea por imagen. El detector auxiliar `tiny` (1,8 MB) las separa y su tamaño está incluido. Hacía falta: con `medium`, separar las líneas por filas en blanco daba un CER del 53 % en las escenas limpias, y con el detector, del 16 % antes de enderezar el texto.
- `medium` acierta algo más, pero tarda unas cinco veces más.
- Casi todos los errores de Hayai son mayúsculas leídas como minúsculas. Sin contarlas sería el más preciso: 0,50 % en las 152, frente a 1,41 % del elegido. No se adopta por tiempo, tamaño y porque sus datos de entrenamiento se publican con CC BY-NC-SA. S3.6 puede reabrir la comparación.
- `oar-ocr` 0.12.1 no se adopta. Depende de `ort` con una función que copia sus bibliotecas y de otras que Musubi no usa, como `tokenizers`, `ndarray` y `clipper2-rust`. Musubi solo necesita dos modelos ONNX y una descodificación sencilla.
- Con una copia de `cap-01`, solo con cifras, el elegido se apartó en 3 de los 33 textos de la muestra en los que coincidían otros dos lectores (0,2 % de los caracteres). Mide coincidencia, no acierto.
- PaddlePaddle no detalla en la ficha con qué datos entrenó sus modelos.

**Artefactos.** Revisiones y huellas están en [el manifiesto](../../models/manifest.toml): el reconocedor (21 MB), el detector de líneas (1,8 MB) y la configuración con la lista de caracteres (0,15 MB). Son los ONNX que publica PaddlePaddle, con Apache-2.0 en la ficha de cada revisión. No se ha comparado su exportación con los pesos originales, así que los valores conocidos no detectarían un error en ella.

**Lector** (`crates/musubi-vision/src/english/`).

- Recorta la caja con un margen del 6 % de su lado menor. Separa las líneas, endereza el recorte si el texto está inclinado entre 1,5° y 30° y lee cada línea. No usa el polígono.
- Si hay algo dibujado junto a una línea, la lee también en una caja más ancha. Esa lectura solo sirve para añadir puntos o guiones que quedaron fuera: si cambia algo ya leído, no se usa.
- Solo escribe letras latinas, cifras, puntuación y algunos símbolos, como `♥` o `™`. Un texto en otra escritura sale con confianza baja, y una línea así junto a otra en inglés baja la del conjunto.
- Si hay una línea segura, no escribe las que suelen ser dibujo: las dudosas de hasta tres caracteres, repetitivas o con más signos que letras, y una letra, una cifra o una fila de cifras repetidas de menos del 75 % del alto habitual. Bajan la confianza, así que una SFX puede quedar para revisar. Una línea detectada que se lee en blanco no la baja. En un diálogo la confianza se guarda y no genera aviso (decisión del usuario del 2026-12-31).
- Une las líneas con un espacio y conserva el guion final: `SOME- THING`. La imagen no distingue una palabra partida de `WELL-KNOWN`.
- La confianza es la media geométrica de las probabilidades, sin los espacios. Es 0 si no se lee nada.
- Hay topes de tamaño para el recorte y la línea, y se leen como mucho 64 líneas.

**Registro de modelos** (`crates/musubi-pipeline/src/models.rs`).

- `register_models` conecta el detector y los dos lectores con una sola ruta de ONNX Runtime. Cierra el pendiente de S3.5.
- Cada modelo se carga con la primera página o texto que lo necesita. Un capítulo en inglés no carga ni exige los archivos del japonés, ni al revés.
- La identidad del lector inglés entra en la huella de los textos ingleses. La huella de los japoneses no cambia, y hay una prueba con su valor fijado.
- Un capítulo en coreano queda con los textos pendientes y la CLI lo explica.

**Medida del lector.** CER y lecturas exactas del lector de Musubi, y del prototipo en Python con los mismos dos modelos como referencia.

| Muestras | Musubi | Referencia |
|---|---|---|
| Diálogo limpio | 0,19 %, 46 de 48 | 0,31 %, 45 de 48 |
| Diálogo degradado | 0,75 %, 38 de 48 | 0,94 %, 36 de 48 |
| Escenas limpias | 1,05 %, 16 de 20 | 4,35 %, 11 de 20 |
| Escenas degradadas | 1,80 %, 10 de 20 | 2,70 %, 11 de 20 |
| Onomatopeyas | 0 %, 16 de 16 | 0 %, 16 de 16 |
| Las 152 anteriores | 0,74 %, 126 de 152 | 1,45 %, 119 de 152 |
| Calibración | 1,22 %, 102 de 116 | 3,46 %, 84 de 116 |
| Evaluación | 4,05 %, 81 de 116 | 8,70 %, 71 de 116 |

- Los ajustes se eligieron con las 152 muestras y las de calibración. Las de evaluación no se usaron para elegirlos y son la mejor estimación de las tres, aunque también son textos dibujados. Se han medido cinco veces: la primera dio 3,96 % y 82 de 116, y las demás siguieron a los cambios de las revisiones, que no buscaban mejorar esa cifra.
- Una letra, una cifra o una palabra de dos letras sola en su fila, con cuatro fuentes de cómic: 82 de 96 textos exactos. En 3 se pierde el carácter, y en dos de ellos con confianza alta, porque el detector de líneas no lo ve. En los otros 11 se confunde, como «I» con «1» o «SO» con «50».
- Comparar el alto de la línea sin ampliar conserva dos de esas letras que antes se perdían. A cambio, en 2 de las 232 muestras de calibración y evaluación se escribe un trozo del borde del globo.
- Fallos que quedan: puntuación perdida sobre tramas, «I» leída como «1», puntos y comas confundidos en texto degradado y «...» aislado y grande leído como «ooo», este con confianza de 0,3 a 0,6.
- Tiempo por texto en CPU, con el equipo libre: mediana de 71 ms, media de 84 y máximo de 463. La primera lectura tarda 0,5 s porque carga los modelos.
- Una página entera de texto, con 64 líneas a los topes, tarda entre 17 y 20 s y no se puede cancelar a mitad.
- Memoria: el proceso con los modelos cargados ocupa unos 60 MiB. El pico con recortes de 1600 × 1600 es de 386 MiB.
- Las muestras y las herramientas de medida no se guardan en el repositorio.
- Capítulo real `cap-01`, en una copia y solo con recuentos: 315 textos leídos y 29 regiones omitidas por estar descartadas, sin fallos. Repetir la orden no vuelve a leer nada y tarda 0,3 s. La copia se ha borrado.

**Comprobaciones.**

- Código final: 1508 pruebas correctas, 0 fallos y 15 omitidas, más 94 de la interfaz. Formato, Clippy, documentación y Cargo Deny correctos. El grafo de `cargo metadata --locked` cumple §3.1 y `Cargo.lock` no cambia.
- El recorrido con la aplicación de escritorio real pasa entero.
- Errores introducidos a propósito en una copia: se detectan 29 de 30. El otro usa siempre un marco blanco, y el modelo lee igual las letras blancas sobre negro de las pruebas.

**Revisiones.** Aprueban `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy`. En la primera ronda solo aprobó seguridad. Las demás pidieron fijar el criterio de los signos, que lo descartado dejara señal, no sustituir signos ya leídos, unificar el código de los dos lectores y reforzar los valores conocidos. En la segunda, `rust-quality` encontró que una línea sin texto podía hacer que se descartara el único leído. Está corregido, tiene pruebas y lo confirmó `rust-quality`; las otras tres habían aprobado antes de ese arreglo. Después solo han cambiado comentarios y documentos.

**Pendiente.**

- S3.6 (paso 3): medir el CER con páginas inglesas reales, registrar la línea base y confirmar o cambiar el lector.
- S3.6: calibrar el umbral de lectura dudosa en inglés. Hoy se aplica el 0,85 elegido con textos japoneses. La media geométrica diluye un solo carácter dudoso en un texto largo.
- S6.4: una SFX en la que no se lee nada queda sin texto y sin incidencia propia, como en S3.5.
- Una lectura no se puede cancelar a mitad.
- S7.4: DirectML y CUDA no se han probado con estos modelos.
