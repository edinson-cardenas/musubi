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

## S4.2 Área autorizada y protección del arte

**Estado.** Abierta. Los tres pasos están hechos y probados con páginas dibujadas. Falta fijar con páginas reales, en S3.6, cuánto puede salirse de su globo una máscara apta. Por decisión del usuario del 2026-12-31 se empezó sin esperar a esa medida.

Verificación del 2026-12-31 y el 2027-01-01 en el mismo equipo que S3.1. Implementaron `domain-store` (resultado de `bubble_seg` y versión 9 del esquema), `vision-ingest` (cálculo del área) y `pipeline-cli` (decisión por región, etapa e incidencias). No hay dependencias nuevas.

**Ningún programa limpiaba todavía** al integrar esta tarea: los rellenos de verdad llegaron con [S4.3](#s43-limpieza-híbrida).

**Qué se decide en cada región** (`Planner::cleaning`). Lo mismo entra en la huella de `clean` y llega a su ejecutor.

| Región | Qué hace `clean` |
|---|---|
| `can_clean` lo permite | La limpia |
| Cualquier otra, con una máscara de texto fiable | Protege la máscara, dilatada con el mismo margen |
| Cualquier otra | Protege su caja entera |

- Se protege toda región que no se limpia: SFX, textos sueltos, fondo, descartes, dudosas, sin máscara apta o con una decisión obsoleta. Así el globo vecino no borra un texto pendiente. §6.4 lo recoge como precisión.
- Antes de limpiar nada se mira si cada región que se iba a limpiar tiene texto dentro de su globo. La que no, se conserva y se protege igual que las demás.
- Un texto que el editor borró no se protege (decisión del usuario del 2027-01-01). Para proteger un dibujo se marca como `Ignore`.
- Una máscara es fiable si es apta o del editor y corresponde a la caja actual. La automática de una región `Ignore` no se recalcula, así que se protege su caja. Cierra el pendiente de S3.2. Con una máscara vacía se protege la caja.
- Una caja que no toca la página no protege nada ni impide limpiarla.

**Área** (`crates/musubi-vision/src/clean/`). Es la máscara de texto dilatada, dentro de la del globo y sin las zonas protegidas. La protección siempre gana. `compose` copia solo esos píxeles, aunque el relleno devuelva más, y comprueba todo antes de tocar el arte.

**Margen: 3 px a 300 DPI.** Es el menor que no deja, junto a las letras que la máscara encuentra, restos de más de 8 niveles. Píxeles sin cubrir con las máscaras de Musubi, sobre textos dibujados; entre paréntesis, los que difieren más de 8 niveles del fondo:

| Texto a 300 DPI, según su desenfoque | 2 px | 3 px | 4 px |
|---|---|---|---|
| Negro sobre blanco y al revés, sigma 0 y 0,5 | 0 | 0 | 0 |
| Igual, sigma 0,8 | 353 (0) | 0 | 0 |
| Igual, sigma 1,2 | 1297 (41) | 327 (0) | 0 |
| Trazo fino, sigma 1,2 | 1042 (72) | 260 (72) | 164 (72) |

- Los 72 del trazo fino no bajan con ningún margen: parece tinta que la máscara no marca.
- El margen se escala por eje con la resolución, con 1 px como mínimo: 1 a 100 DPI, 2 a 150, 6 a 600.

**Texto suelto y globo que falló.** `bubble_seg` guarda si el texto está fuera de todo globo: ninguna caja `bubble` lo contiene y el detector no lo vio dentro de uno. Con eso, un diálogo sin globo ya no lleva `MissingBubbleMask`, y un globo cuya máscara falló la conserva. Sin una detección vigente no se sabe, y la incidencia se mantiene. `project.sqlite` pasa a la versión 9. Al ejecutar un proyecto anterior se repite `bubble_seg` una vez; `detect`, no.

**Por qué se conservó una zona.** Además de las incidencias que ya había, `clean` guarda las que solo se saben al mirar los píxeles:

| Caso | Incidencia |
|---|---|
| Una zona protegida tapa texto del globo | `ProtectedArtOverlap` |
| La máscara de texto del editor está vacía | `MissingTextMask` |
| El globo no contiene el texto | `MissingBubbleMask` |

Guardarlas no cambia la huella de `clean` ni retira aprobaciones. Solo cuentan mientras ese `clean` está vigente, así que desaparecen al corregir. Un texto suelto queda intacto y sin aviso propio hasta S4.7, que añade `RedrawSuggested`.

**Evidencia.**

- Cero cambios fuera del área y cero en lo protegido, canal a canal, en gris y en RGB. El relleno de prueba pinta también fuera del área: en `vision`, el recorte entero con el inverso de cada canal; en el pipeline, un color que no está en la página. En `vision` se comparan además 4000 combinaciones deterministas con una implementación ingenua.
- Casos del plan, con el orquestador y un proyecto de verdad (`crates/musubi-pipeline/tests/clean.rs`): globo que invade una SFX, con máscara y con caja; caja dudosa; fondo; `Ignore`, también tras mover su caja; texto suelto; globo fallido; máscaras ausentes, vacías, provisionales y confirmadas; decisión obsoleta; globos que se tocan; una región conservada junto a otra que se limpia; varias zonas protegidas a la vez; 150 DPI; parches en otra página; textos borrados y restaurados; cancelación, fallo y edición a mitad. En cada uno se comprueba la incidencia de la cola.
- Errores introducidos a propósito en una copia: se detectan los 31 de `vision` y 36 de los 38 del pipeline. De los otros dos, uno quita comprobaciones de cancelación que no cambian lo publicado y el otro es equivalente al código.
- Tiempo en `release` de una página de 1764×2508 con 15 globos, sin el relleno: 16 ms. Con 128 MiB y máscaras de página entera, hasta 1,4 s por región y 256 MiB además de las entradas; con 20 000 cajas protegidas del tamaño de la página, 3,1 s.
- Capítulo real `cap-01`, en una copia y solo con recuentos, con el relleno de prueba: las 21 páginas terminan sin fallos. De 251 diálogos, narraciones y pensamientos se podrían limpiar 69. Ninguno choca con una zona protegida. Faltan 165 porque su globo se encuentra, pero sale `Provisional`, y 8 porque no hay máscara de globo; los demás, por la máscara de texto, una duda de tipo o una decisión obsoleta. No mide el acierto, y el proyecto se importó con la escala antigua, así que el margen fue de 1 px. La copia se ha borrado.
- Código final: 1699 pruebas de Rust correctas, 0 fallos y 15 omitidas. Formato, Clippy, documentación y Cargo Deny correctos. El grafo de `cargo metadata --locked` cumple §3.1 y `Cargo.lock` no cambia.

**Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy` aprueban tras corregir lo que encontraron:

- Una región que se conservaba al mirar sus píxeles no quedaba protegida, y el globo vecino podía borrarle letras.
- Miles de cajas protegidas muy grandes, en un proyecto preparado para ello, alargaban mucho la limpieza.
- El arreglo de la primera reservaba memoria según el tamaño que declara la página, antes de comprobar su imagen. Ahora se comprueba antes, y una página sin nada que limpiar no lee ninguna máscara.
- `ProtectedArtOverlap` seguía visible después de corregir.
- Faltaban pruebas con varias zonas protegidas a la vez, con los dos órdenes de las regiones y de los límites del texto suelto.

**Pendiente.**

- Resuelto en parte el 2027-01-01: casi todos los globos `Provisional` de `cap-01` estaban [pegados a otro](sprint-3.md#globos-pegados-2027-01-01). Con la regla nueva se podrían limpiar 158 textos en lugar de 69.
- S3.6: medir con páginas reales cuánto se sale de su globo una máscara `Usable` y fijar la tolerancia, como pide S3.3.
- Resuelto en [S4.4](#s44-parches-humanos): una página con parches se rechazaba, para no perderlos en silencio.
- Los puntos que quedaban para S4.3 se responden en [su registro](#s43-limpieza-híbrida).

## S4.3 Limpieza híbrida

**Estado.** Verificada. `run --until clean` borra ya el texto de los globos con los tres rellenos de §6.4.

Verificación del 2027-01-01 en el mismo equipo que S3.1. Implementaron `domain-store` (contrato del relleno e incidencia), `vision-ingest` (los tres rellenos) y `pipeline-cli` (etapa, modelos y consola). No hay dependencias nuevas ni cambia el esquema de los proyectos.

**Modelo.** `lama-manga`, 207 MB. El usuario autorizó el 2027-01-01 descargarlo junto con el LaMa general para compararlos.

| | `lama-manga` | LaMa general |
|---|---|---|
| Origen de los pesos | dreMaz reentrenó `big-lama` con unas 300 000 imágenes de manga y anime que no detalla | advimman |
| Licencia declarada | MIT (dreMaz) y Apache-2.0 (mayocream, que lo convirtió a ONNX), sobre una base Apache-2.0 | Apache-2.0 |
| Error con trama fina, área mediana | **16,6** | 36,1 |
| Error con trama gruesa | **14,9** | 21,0 |
| Error con degradado de puntos | **15,5** | 27,0 |
| Error con rayas | 10,1 | **8,6** |
| Error con dibujo | **7,6** | 12,1 |

Las cifras son la diferencia media, de 0 a 255, con lo que había debajo del texto en escenas dibujadas, a la escala de la página. Las dos fichas que parecían contradecirse hablan de cosas distintas: una, de los pesos, y la otra, de la conversión. Las dos licencias son permisivas. El manifiesto recoge las tres y fija el archivo por su huella. Que el Apache-2.0 de `big-lama` cubra también sus pesos lo dice su repositorio; no se ha comprobado más allá.

**Escala del recorte.** Error medio con `lama-manga`:

| Área del texto | Trama | A la escala de la página | Ajustada a la entrada |
|---|---|---|---|
| Pequeña | Fina | 18,2 | **11,0** |
| Pequeña | Gruesa | 21,7 | **6,9** |
| Grande | Fina | **18,1** | 28,2 |
| Grande | Gruesa | **16,4** | 21,3 |

Ampliar mejora y reducir empeora. Por eso el recorte nunca se reduce: si el texto cabe con su margen en los 512 px del modelo, se amplía hasta llenarlos; si no, se rellena por ventanas de 512 px a la escala de la página, con 64 px de margen.

**Cómo se elige el relleno** (`crates/musubi-vision/src/inpaint/`).

1. Se mira un anillo de 8 px alrededor del área, dentro del globo y sin las letras de ningún texto con máscara ni su suavizado. Con menos de 32 píxeles decide el modelo.
2. Si más del 92 % se aparta 12 niveles o menos del color dominante, se usa ese color. El 92 % se puede configurar y entra en la huella de la etapa. La tolerancia de 12 es la menor que admite un JPEG de calidad 50 con grano; con más, un degradado suave pasaría por liso.
3. Si eso se cumple al restar un degradado lineal ajustado al anillo, se usa el degradado.
4. Si no, el modelo. No ve las letras de ningún texto con máscara, tampoco las de los globos vecinos, y el nivel de su salida se corrige con los píxeles conservados de alrededor.

Solo se copian los píxeles del área autorizada, sea cual sea el relleno.

**Muestras.** Arriba, la página dibujada; en medio, el área autorizada; abajo, el resultado. En las seis cambian 0 píxeles fuera del área. Las tres primeras no cargan el modelo.

![Seis globos dibujados con fondo blanco, negro, degradado, trama fina, trama gruesa y líneas, antes y después de borrar el texto](../imagenes/limpieza-muestras.webp)

**Fallos.**

| Caso | Qué ocurre |
|---|---|
| Falla el relleno de un texto | Se conservan todos sus píxeles, se guarda `InpaintFailed` y se limpian los demás. El resultado no depende del orden |
| El área ocupa más de 16 Mpx | Como si fallara el relleno. Solo ocurre con una máscara pintada a mano |
| La región falló y está aprobada | Sigue impidiendo la exportación final (decisión del usuario del 2027-01-01) |
| No queda nada limpio en la página | No se publica arte limpio: se usa el original |
| El modelo no está instalado | Se limpian las páginas que no lo necesitan. Las otras quedan pendientes y la consola dice cuántas son y cómo instalarlo |
| Se corrige la caja o la máscara | La incidencia desaparece y la página se vuelve a limpiar |

**Evidencia.**

- Igualdad exacta fuera del área, canal a canal, en gris y en RGB, con los tres rellenos; también de extremo a extremo, con un proyecto de verdad.
- Casos: fondo claro, oscuro, gris y de color; ruido de JPEG; 92 % justo y por encima; degradados en tres direcciones; tramas fina, gruesa y degradada, que van al modelo; contorno cerca del texto; letras vecinas; áreas en el borde, mayores que una ventana y en páginas menores que ella; salida no finita y modelo ausente.
- Con el modelo real, sobre tramas y dibujos, las pruebas fallan si se deja de ampliar, se reduce lo grande, se ven otras letras o no se corrige el nivel. La CI solo ejecuta con él su caso conocido y una trama de un proyecto completo; las demás se lanzan a mano por su tiempo.
- Tiempo en `release`: 5 ms o menos sin modelo. Con él, unos 4 s por ventana con 4 hilos, y 22 s la primera vez, que incluye cargarlo.
- Capítulo sintético de 200 páginas de 1764×2508 con una incidencia por página: limpiar releía el capítulo entero cada vez. Ahora solo relee la página, y el tiempo de CPU baja de 40,7 a 21,6 s.
- Capítulo real `cap-01`, en una copia y solo con recuentos: las 21 páginas se limpian en 14 s sin fallos, y repetir la orden no vuelve a limpiar ninguna. Los 158 textos que se limpian tienen el fondo liso, así que **el modelo no se ha probado todavía con páginas reales**. La copia se ha borrado.
- Errores introducidos a propósito en el relleno, la etapa y la consola: las pruebas detectan 84 de 85. Seis se escapaban al principio y obligaron a añadir pruebas, entre ellas una huella fija de los píxeles que obliga a subir la versión si cambia el resultado. El que queda sube de 0,10 a 0,12 el límite con el que se descarta un degradado por falta de fondo, y no cambió ningún píxel de las escenas de prueba.
- Pasan 1775 pruebas de Rust y 169 de la interfaz, sin fallos. Hay 16 de Rust que se omiten; la de tramas y dibujos con el modelo real se ejecutó aparte y pasa. Formato, Clippy, Cargo Deny, la documentación y el grafo de §3.1 están bien.

**La aplicación no limpia.** «Detectar globos» usa las mismas etapas que la consola y habría empezado a limpiar en silencio, con un mensaje falso si faltaba el modelo. Ahora se detiene antes de `clean` (§6.9), y una prueba lo comprueba.

**Medición.** El fondo liso de `musubi bench` usa ya la tolerancia de 12 niveles del relleno (decisión del usuario del 2027-01-01). Antes era de 24, así que `flat` no se puede comparar con mediciones anteriores. La máscara de texto no cambia.

**Lo que quedaba pendiente de S4.2.**

- Texto fuera de su globo: en los 158 textos de `cap-01` no hay ni un píxel de la máscara de texto fuera de la del globo. No se añade una incidencia. Si aparece con otras páginas, se decide en S4.6.
- Restos con el margen de 1 px: en ninguno de los 158 quedan, pegados al área, píxeles que se aparten más de 24 niveles del relleno. No mide la tinta más alejada que la máscara de texto no encontró.
- Letras de los globos vecinos: el modelo ya no las ve.

**Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy` aprueban en la segunda ronda (2027-01-01). La primera encontró que «Detectar globos» habría empezado a limpiar, que un área enorme podía agotar la memoria y que faltaban varias pruebas. Todo está corregido. El recorrido con la aplicación real pasa entero.

**Pendiente.**

- S4.6: probar el modelo con páginas reales que tengan tramas o dibujo bajo el texto.
- Resuelto en [S4.4](#s44-parches-humanos): una página con parches del editor se seguía rechazando.
- Repetir la orden no reintenta un relleno que falló, porque la página queda vigente. Hay que cambiar algo de la región. Repetir la limpieza de una página está previsto en §6.9.
- Un relleno no se puede cancelar a mitad. El mayor que se admite, de 16 Mpx sobre trama, usa unas 121 ventanas si es cuadrado, unos 8 minutos, y hasta 218 si es muy alargado, unos 15. Uno de 1000 px de lado, 9 ventanas.
- Planificar sigue creciendo con el cuadrado de las páginas que ganan una incidencia en la misma ejecución.
- S7.1: limpiar desde la aplicación y mostrar el resultado.

## S4.4 Parches humanos

**Estado.** Verificada, a falta de la interfaz, que es del Sprint 7. `clean` aplica ya los parches del editor, y el pipeline rellena una zona marcada.

Verificación del 2027-01-02 en el mismo equipo que S3.1. No hay dependencias nuevas ni cambia el esquema de los proyectos.

**Qué se puede hacer.** Son comandos del historial, como los demás del editor:

| Comando | Efecto | Se puede deshacer |
|---|---|---|
| Pintar | Copia una pintura donde marca la máscara | Sí |
| Restaurar | Devuelve los píxeles del original donde marca la máscara | Sí |
| Rellenar una zona | Calcula el relleno con las reglas de S4.3 y lo guarda como un parche que pinta | Sí |
| Confirmar | Acepta para la imagen vigente un parche de otra, si se puede aplicar en ella | Sí |
| Archivar | Lo retira sin perder su puesto en el orden | Sí |
| Recuperar uno archivado | Vuelve a su puesto | No: se archiva otra vez |

**Cómo se aplican** (`crates/musubi-pipeline/src/clean.rs`).

1. Después de la limpieza automática, en el orden de sus comandos.
2. Solo cambian lo que marca su máscara, sin dilatarla, y nada dentro de una onomatopeya, un texto suelto, un texto de fondo, una región `Ignore` o una que podría serlo. Un diálogo que solo está pendiente de limpiar no los limita. Si no se sabe si un texto está en un globo, se protege hasta saberlo (decisión del usuario del 2027-01-02).
3. Un parche de otra imagen no se aplica. Aparece en la cola como decisión por confirmar e impide la exportación final.
4. Si los parches pintan todo el texto de una región cuyo relleno falló, su incidencia se retira.
5. Si no cambia ningún píxel de la página, no se publica arte.

**Rellenar una zona.** Parte del original con los parches anteriores, así que no depende de que la limpieza esté al día. No se guarda nada si la zona está vacía o protegida entera, ocupa más de 16 Mpx, falta el modelo que necesita, se cancela o la página cambió mientras tanto. Devuelve si se ha recortado por una zona protegida.

**Evidencia.**

- Casos del plan, con el orquestador y un proyecto de verdad (`crates/musubi-pipeline/tests/clean.rs`): dos parches superpuestos, restauración, deshacer y rehacer, archivar y recuperar, arte limpio regenerado y proyecto reabierto. Una zona rellenada no cambia nada fuera de ella, píxel a píxel, en gris y en RGB, ni lo que rodea sin marcarlo.
- Con los rellenos reales y sin modelo (`installed_clean.rs`): una mancha sobre un fondo liso desaparece, y sobre una trama se indica que falta el modelo sin guardar nada.
- Parches de otra imagen, también con una máscara que ya no cabe o una pintura de otro formato; parches y pinturas que no se pueden aplicar; un recurso dañado, que hace fallar la página en lugar de perder el parche en silencio.
- Protección: una onomatopeya y su borde, también al marcar justo a su lado; un tipo dudoso o que no se puede leer; un texto del que no se sabe si está en un globo, hasta buscarlo o marcarlo; y uno cuya caja se movió, hasta buscarlo otra vez.
- Errores introducidos a propósito: las pruebas detectan 42 de 43. Uno se escapaba, el del borde de las letras protegidas, y obligó a añadir su prueba. El que queda hace que la huella de una página sin parches cambie de más, y solo repetiría su limpieza.
- Pasan 1799 pruebas de Rust y 169 de la interfaz, sin fallos. Hay 16 de Rust que se omiten. Formato, Clippy, Cargo Deny, la documentación y el grafo de §3.1 están bien. El recorrido con la aplicación real pasa entero.

**Revisiones.** `security-privacy` aprueba en la primera ronda; `spec-conformance`, `rust-quality` y `test-qa`, en la segunda (2027-01-02). La primera encontró que se podía confirmar un parche que no se puede aplicar, lo que dejaba la página sin limpiar; que cancelar al final de un relleno no evitaba guardarlo; y que faltaban varias pruebas. Todo está corregido.

**Pendiente.**

- S7.1: las herramientas de pincel, restaurar y rellenar una zona, y ver el resultado. Hasta entonces nada de esto se puede usar desde la consola ni la aplicación.
- S4.6: probar el relleno de una zona con páginas reales.
- Un parche nuevo repite la limpieza de toda su página, también los rellenos con modelo, a unos 4 s cada uno.
