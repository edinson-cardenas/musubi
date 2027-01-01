# Validación del Sprint 2

## S2.1 Ingesta de carpetas

Verificación del 2026-12-25 en Windows x64 con Rust 1.100.0. El SHA-256 del lockfile probado es `7E33DE6044F61ACA5AA84964D1BD2129CF3640F65C19E4E8AD196F94FAE62C78`. Implementaron `domain-store` (contrato, plazas y migración), `vision-ingest` (lectura y normalización) y `pipeline-cli` (importación por página y CLI).

La primera implementación se integró en `main` con el [PR #13](https://github.com/edinson-cardenas/musubi/pull/13) (`35a6d5a`) sin la aprobación de las cuatro revisiones. Una página dañada detenía toda la importación, las imágenes de todo el capítulo se retenían en memoria, JPG y WEBP se leían sin límite y el perfil de color se ignoraba. Este cierre rehace la ingesta y la importación.

**Decisiones del usuario (2026-12-24 y 2026-12-25).** Están en [contexto.md](../../contexto.md) §6.3.

| Asunto | Decisión |
|--------|----------|
| Página dañada | Las demás se importan. La dañada conserva su número como unidad fallida y la orden termina con código 1 e indica el archivo |
| Reintento | Repetir la orden solo procesa lo que falta. El archivo dañado se puede sustituir; se rechaza que cambien, falten o sobren páginas confirmadas |
| Recurso de origen | Se guarda la imagen normalizada y, aparte, la huella del archivo original |
| Casos raros | Transparencia sobre blanco, 16 bits a 8, perfil dañado tratado como sRGB con aviso. WEBP y PNG animados y JPEG CMYK se rechazan con su propio mensaje |
| Formatos | `jfif` y `jpe` se importan como JPEG. HEIC, HEIF, JXL, JPEG 2000 y APNG rechazan la carpeta, igual que TIFF, GIF, BMP y AVIF. PSD se ignora |
| Orden | Los números de los nombres se comparan por su valor, con o sin ceros delante |
| Página que falta | El capítulo no se procesa ni se exporta. `inspect` sí lo abre. Para prescindir de ella se crea otro proyecto |
| Cantidad de páginas | Queda fijada al empezar a importar, aunque fallen todas |

**Criterios técnicos del coordinador.**
- Una imagen sin ningún píxel de color se guarda en gris, también si solo la separa del gris el redondeo de su perfil ICC.
- Un PNG con el CRC de `eXIf` o `pHYs` incorrecto está dañado: ignorarlo dejaría la página sin girar y sin aviso.
- Al completar una importación se repite el aviso de los perfiles dañados ya confirmados, porque puede no haberse visto si la anterior se cortó.
- El motivo del fallo y el aviso de perfil dañado se guardan en el proyecto, porque una página confirmada no se vuelve a leer.

**Diseño.**
- **Plazas.** La importación reserva una plaza por archivo, con su número y su ID, y confirma o da por fallida cada una en su propia transacción. La base impide una página sin plaza confirmada y que una plaza confirmada cambie. La unidad `ingest` refleja la plaza.
- **Migración.** El proyecto pasa a la versión 4. Cada página existente recibe una plaza confirmada, cuya huella original es la de su recurso, que hasta el PR #13 era una copia exacta del PNG. Un proyecto creado con ese PR desde JPG o WEBP se abre, pero al repetir su importación informa de que las páginas no coinciden. Lo mismo ocurre con un proyecto anterior cuya carpeta mezcla números con y sin ceros delante, porque el orden ha cambiado. En los dos casos se puede seguir sin `--input`.
- **Lectura.** El formato se reconoce por el contenido. El archivo se lee una vez, y de esos bytes salen la huella y la imagen. El archivo y la imagen admiten 128 MiB; el perfil ICC, 4 MiB; EXIF, 1 MiB.
- **Archivos incompletos.** El decodificador de JPEG rellena de gris lo que falta y no avisa, y el de WEBP no contrasta las longitudes del contenedor. La ingesta comprueba las dos cosas antes de decodificar. El modo estricto de `zune-jpeg` no basta: no lo expone `image` y no detecta un JPEG progresivo cortado y cerrado con `EOI` ni uno al que le faltan pasadas. Si `zune-jpeg` lo resolviera, `jpeg_scan.rs` podría retirarse.
- **Color.** `moxcms` convierte a sRGB perfiles RGB y grises, de matriz o de tabla. La transparencia se compone después. `moxcms` 0.8.2 aplica a los tres canales la curva del rojo si solo coinciden dos de las tres; la ingesta lo evita usando su ruta general cuando las curvas no son todas iguales. Según `vision-ingest`, la versión 0.9.3 lo corrige.
- **Resolución y orientación.** `pHYs` o JFIF y, si no sirven, EXIF, entre 20 y 10 000 DPI por eje. Fuera de ese intervalo se aplica el DPI de ingesta como asumido, y desde el 2026-12-30 también con 72 DPI en los dos ejes ([S2.4](#s24-corpus-y-prueba-de-capítulo-completo)). Las ocho orientaciones EXIF valen en los tres formatos y giran también la resolución.
- **Memoria.** Una página ocupa como mucho unos 560 MiB. Son mediciones de `vision-ingest` en release:
  - JPEG progresivo en el límite: 528 MiB.
  - WEBP con pérdida: `image-webp` copia sus datos varias veces y uno preparado a propósito llegaba a 703 MiB. Se suma lo que va a necesitar y se rechaza por tamaño si pasa de 552 MiB. El caso aceptado más caro ocupó 554 MiB.
  - WEBP sin pérdida: `image-webp` reserva las tablas de hasta 65 536 grupos de códigos sin contrastarlas con la imagen. `vp8l.rs` los cuenta antes y rechaza más de 3072. Según su código, `libwebp` genera 2600 como mucho.
  - Se procesan a la vez como mucho `pages_in_flight` páginas, dos por defecto.

**Criterio de cierre.**
- Una carpeta con nombres no consecutivos, formatos mixtos, color y gris se importa en el orden previsto: `mixed_formats_with_gaps_are_imported_in_natural_order` (`musubi-pipeline/tests/import_pages.rs`) y `the_binary_imports_every_format_in_natural_order` (`musubi-cli/tests/import.rs`), con el binario real.
- El diagnóstico y el reintento de un archivo dañado no duplican páginas: `a_damaged_page_does_not_stop_the_others_and_is_the_only_one_retried` y `a_damaged_page_is_explained_and_only_it_is_retried`, en los mismos archivos.
- Un proceso terminado entre páginas se reanuda con la misma orden: `a_process_killed_between_pages_is_resumed_with_the_same_command`.

| Comprobación | Resultado |
|--------------|-----------|
| `cargo fmt --all -- --check` | Aprobada |
| `cargo clippy --locked --workspace --all-targets -- -D warnings`, también con `--all-features` | Aprobada |
| `cargo test --locked --workspace` | Aprobada. 857 pruebas superadas y 10 ignoradas (siete procesos hijos que lanzan otras pruebas y tres mediciones manuales) |
| `cargo doc --locked --workspace --no-deps` con `-D warnings` | Aprobada |
| `cargo deny --locked check` | Aprobada |
| `cargo metadata --locked --format-version 1 --no-deps` | Dependencias internas conformes a §3.1 |
| Errores introducidos a propósito | Los 13 que ejecutó el coordinador en la primera ronda pasaron inadvertidos. Tras ampliar las pruebas se detectan 12. El restante, el límite de pasadas de un JPEG, solo acota el tiempo, porque el decodificador aplica el mismo. También se detectan otros tres de las reglas nuevas |
| Binario real con imágenes de Pillow | 84 imágenes: 72 WEBP sin pérdida de `libwebp` 1.6.0, de 1 a 5000 colores, y 12 de formatos mezclados. Se importaron todas y los píxeles coinciden con los que lee Pillow |

La prueba con el binario se hizo antes de los últimos retoques. La salida está en `target/s2-1/cierre3/` y la de los errores a propósito, en `target/s2-1/mut-coord/`.

**Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy`.
- **Primera ronda.** No aprobó ninguna. Bloqueaban la contradicción sobre los formatos, un JPEG con bytes de relleno que se daba por dañado, los casos sin prueba y la memoria de un WEBP sin pérdida malicioso. También se corrigió que un proyecto manipulado, con una plaza sin su página, se diera por completo.
- **Segunda ronda.** Aprobaron las cuatro. `security-privacy` avisó de que un WEBP con pérdida superaba la memoria declarada.
- **Tercera ronda, solo sobre los retoques.** Aprobaron `security-privacy` y `rust-quality`, que revisó también las pruebas nuevas.

**Pendiente.**
- S6.4: la comprobación compartida de la exportación final debe exigir que la importación esté completa. S6.5 la prueba.
- La clave de la unidad `ingest` es solo la huella del archivo original. No incluye el DPI ni la versión del normalizador, porque el DPI no se puede cambiar y una página confirmada no se rehace. Con la regla de 72 DPI de S2.4, el mismo archivo puede dar otro tamaño físico con la misma clave. Revisado en S4.2: la limpieza depende de la escala y su huella incluye el tamaño físico de la página, así que la clave de `ingest` no cambia. Se revisará de nuevo si el DPI pasa a ser configurable.
- Un pánico del decodificador se guarda como imagen dañada.
- La CLI no muestra el progreso por página, y tras cancelar el informe deja `pages` e `ingest` en `null`.
- S2.2: decidir la huella del original de una página de PDF, que hoy sería la misma para todo el archivo.
- Actualizar `moxcms` a la 0.9 y retirar el rodeo de las curvas de color.
- Un JPEG progresivo de más de 100 pasadas, o que no envía todos sus coeficientes, se trata como dañado. No se distingue de un archivo cortado.
- La transparencia de un WEBP cuyo contenedor no la declara se ignora, igual que hace `image-webp`.
- `gAMA` y `cHRM` no se aplican si el PNG no trae perfil ICC.
- Un JPEG no progresivo guardado en pasadas separadas se rechaza por tamaño a partir de unos 25 megapíxeles en 4:4:4.
- Un WEBP con pérdida opaco de más de unos 29 megapíxeles se rechazaría por tamaño si fuera ruido puro codificado con el método más rápido a calidad 100. No se espera en páginas reales.
- Si un archivo de casi 128 MiB crece mientras se lee, su búfer puede ocupar casi el doble y la página pasaría de los 560 MiB, hasta unos 680. Bastaría con leer como mucho un byte más del tamaño consultado.
- Un perfil gris con espacio de conexión Lab se trata como dañado, porque `moxcms` no lo admite.
- Un daño que cambie el nombre del bloque `eXIf` de un PNG lo convierte en un bloque desconocido, que se ignora.
- Si dos importaciones simultáneas confirman archivos distintos para la misma página, la imagen de la que pierde queda huérfana hasta la siguiente limpieza.
- Las pruebas no se han ejecutado en Linux ni macOS.

## S2.2 Ingesta de PDF

Verificación del 2026-12-28 en Windows x64 con Rust 1.100.0. El SHA-256 del lockfile probado es `18C304F75B59D5808E94AE8A692AF2662A18B68577A9963DEBD0337DDF6CE952`. Implementaron `domain-store` (contrato, avisos y migración), `vision-ingest` (lectura con PDFium) y `pipeline-cli` (importación, comparación de copias, instalador y CLI).

**Decisiones del usuario (2026-12-28).** Están en [contexto.md](../../contexto.md) §6.3 y §6.8.

| Asunto | Decisión |
|--------|----------|
| Biblioteca | PDFium 8179 de `bblanchon/pdfium-binaries`, instalada por `init-models` con huella fijada. No se guarda en el repositorio |
| Otra copia del PDF | Las páginas confirmadas se comparan una a una. Si coinciden, solo se importan las que faltan; si alguna cambia, se rechaza y se dice cuál |
| Página que no cabe a 300 DPI | La mayor resolución que quepa, con aviso. Por debajo de 150 DPI, falla |
| Escaneo de una imagen que no cabe a su resolución | La mayor que quepa, aunque supere 300 DPI, con aviso |
| Imagen única de más de 300 DPI que no se puede extraer (plantilla, máscara, margen o inclinación) | Conserva su resolución, o la mayor que quepa con aviso |
| Anotaciones | No se importan, con aviso |
| Imágenes CCITT y JBIG2 cortadas | Se acepta que no se detecten |
| Perfil ICC dañado dentro de un PDF | Se acepta sin aviso, porque PDFium no permite saberlo |
| CMYK dentro de un PDF | Se acepta con el color que muestra PDFium. En carpetas se sigue rechazando |
| PDF malicioso que agota la memoria | Se documenta. PDFium irá en un proceso aparte antes de importar PDF desde Desktop (S7.1) |

**Criterios técnicos del coordinador.**
- Un PDF con contraseña de apertura se rechaza.
- Límites: 2 GiB y 10 000 páginas por PDF, 128 MiB por página importada y 256 MiB por imagen incrustada ya decodificada. Un A4 en color a 1200 DPI supera este último.
- Al comparar dos copias, el tamaño físico admite 0,05 mm de diferencia: algunos programas redondean las medidas al guardar.
- Una imagen que no se extrae solo conserva su resolución si ocupa al menos la mitad del área visible, para que un logotipo suelto no la dispare.
- Si faltan datos de menos de una fila, la imagen se acepta: rechazarla bloquearía el capítulo por unos píxeles. No vale si la compresión Flate está cortada o dañada, porque entonces puede estar mal mucho más.
- Una imagen que PDFium no puede decodificar hace fallar la página. PDFium la omite sin avisar, y la página saldría incompleta.
- Las pruebas que necesitan PDFium fallan si no está instalada. La CI la instala con `init-models`.

**Diseño.**
- **Biblioteca.** Se carga solo si es un archivo de una unidad local y su SHA-256 es el que lleva el programa. El archivo queda bloqueado mientras se usa.
- **Ruta nativa.** PDFium no dice si una imagen lleva máscara, pertenece a una capa oculta o queda recortada. Por eso se comprueba el resultado: si la página tiene un único objeto visible, se renderiza a un píxel por píxel de la imagen y tiene que coincidir exactamente con la imagen decodificada. Si difiere, se renderiza a 300 DPI. El texto invisible de un OCR no cuenta como visible, y la imagen puede estar dentro de formularios.
- **Imágenes incrustadas.** PDFium usa el tamaño de la cabecera del JPEG o del JPEG 2000, no el que declara el PDF. La ingesta limita ese tamaño antes de que PDFium decodifique y recorre los datos del JPEG para detectar los cortados. Un JPEG aritmético, de 12 bits o sin pérdida saldría como página negra, así que se rechaza.
- **Datos que faltan.** PDFium los rellena y no avisa. En imágenes sin comprimir, Flate, LZW, RunLength y ASCII, la ingesta cuenta los bytes. Como PDFium no dice la profundidad de color, si no bastan para la mayor posible compara los datos con lo que muestra PDFium y solo rechaza si el final es un relleno uniforme que no corresponde a una imagen completa.
- **Turno.** PDFium no admite uso simultáneo: solo una página a la vez en todo el proceso.
- **Migración.** El proyecto pasa a la versión 5, que añade a cada plaza la resolución reducida y las anotaciones omitidas.
- **Originales.** `--report` y `--out` no sustituyen un PDF que no sea un borrador, un PNG, un JPEG ni un WEBP.

**Memoria.** Mediciones de `vision-ingest` en release, con una página:

| Caso | Pico |
|------|------|
| JPEG en color, A4 a 300 DPI | 104 MiB |
| JPEG CMYK, A4 a 600 DPI | 359 MiB |
| Página gris en el límite de 128 MiB | 514 MiB |
| RGB sin comprimir, A4 a 800 DPI | 636 MiB |
| JPEG progresivo 4:4:4, A4 a 800 DPI | 684 MiB |

**Criterio de cierre.**
- Cada caso toma la ruta prevista, con el contenido visible y el tamaño físico conservados: `only_an_image_that_reproduces_the_page_is_extracted`, `every_orientation_matches_the_visible_page`, `a_crop_takes_the_nearest_pixels` (`musubi-ingest/src/pdf/tests/extraction.rs`), `a_page_is_rendered_at_300_dpi_with_its_physical_size` (`rendering.rs`) y, con el binario real, `extracted_and_rendered_pages_are_stored_as_they_are_seen` (`musubi-cli/tests/pdfium/suite.rs`).
- Un fallo no invalida las páginas confirmadas: `a_repaired_copy_only_imports_the_damaged_page` y `a_process_killed_between_pages_is_resumed_with_the_same_command`, en `pdfium/suite.rs`.
- Los tres diagnósticos: `a_document_that_cannot_be_opened_creates_nothing` (`pdfium/suite.rs`), `each_problem_of_the_document_has_its_own_solution` y `the_binary_asks_for_the_library_before_creating_anything` (`musubi-cli/tests/import_pdf.rs`).

**Comprobaciones sobre el código definitivo.**

| Comprobación | Resultado |
|--------------|-----------|
| `cargo fmt --all -- --check` | Aprobada |
| `cargo clippy --locked --workspace --all-targets -- -D warnings`, también con `--all-features` | Aprobada |
| `cargo test --locked --workspace` | Aprobada. 975 pruebas superadas y 11 ignoradas (procesos hijos que lanzan otras pruebas y mediciones manuales) |
| `cargo doc --locked --workspace --no-deps` con `-D warnings` | Aprobada |
| `cargo deny --locked check` | Aprobada |
| `cargo metadata --locked --format-version 1 --no-deps` | Dependencias internas conformes a §3.1 |

La salida está en `target/s2-2/comprobaciones-final.txt`.

**Prueba con el binario de release.** PDF generados con PyMuPDF:
- 171 páginas completas (gris, RGB, CMYK e indexada; de 1 a 16 bits; sin comprimir, Flate y Flate con predictor PNG; con el final en blanco, en negro o toda en blanco): ninguna rechazada.
- Escaneos grises a 600 DPI con margen de 5 mm y con inclinación de 1°: 600 DPI. Con margen, en color y a 800 DPI: 680 DPI, con aviso. Un logotipo de 1200 DPI y un escaneo con texto encima: 300 DPI.
- 12 imágenes completas, cortadas o dañadas: se rechazan las seis incompletas (sin comprimir, Flate cortado, corto o dañado en medio y JPEG 2000 al 50 % y al 95 %). Se importan las completas, una con la suma de zlib incorrecta y una CCITT cortada, según lo decidido.

**Errores introducidos a propósito.** De los 16 del coordinador, las pruebas detectaron 12. Tras ampliarlas se detectan los 16. Los dueños ejecutaron los suyos en cada ronda, y sus pruebas detectan los de los últimos cambios. Los resultados están en `target/s2-2/mutaciones-coordinador*.txt` y `target/s2-2/ingesta/`.

**Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy`.
- **Primera ronda.** No aprobó ninguna. Bloqueaban las imágenes incrustadas cortadas, o con un tamaño real distinto del declarado, que se importaban sin aviso.
- **Segunda ronda.** Aprobaron todas menos `rust-quality`: una imagen que no era JPEG y a la que le faltaban datos se importaba con parte de la página vacía.
- **Tercera ronda.** Aprobaron todas menos `rust-quality`, que esperaba la regla de los escaneos con margen, decidida durante esa ronda.
- **Confirmación.** `rust-quality` y `spec-conformance` aprobaron esa regla. La prueba con el binario encontró después que la tolerancia de menos de una fila dejaba pasar una imagen Flate dañada en medio, con la mitad de las filas corruptas. Corregido, aprobaron `rust-quality`, `security-privacy` y `test-qa`. Las dos pruebas añadidas al final, que no cambian el programa, no se volvieron a revisar.

**Pendiente.**
- S7.1: ejecutar PDFium en un proceso aparte con límite de memoria. Un PDF de 130 KB preparado a propósito llegó a 1,5 GiB. JBIG2, las máscaras y las imágenes de patrones y fuentes no se pueden acotar antes de que PDFium las lea.
- S7.4: incluir los avisos de los componentes de PDFium y comprobar si la versión fijada tiene fallos de seguridad corregidos después.
- Cancelar no interrumpe una página que PDFium ya está leyendo.
- `UserUnit` se ignora, porque la API no lo ofrece: el tamaño físico de esos PDF sale en puntos.
- El texto sin fuente incrustada se dibuja con las fuentes del equipo. En otro equipo, la misma página podría no coincidir al comparar una copia.
- Otra versión de PDFium podría dibujar distinto. Al actualizarla, una copia reparada podría rechazarse.
- Un JPEG incrustado sin `EOI` ni relleno detrás se rechaza, porque PDFium pierde sus últimos bytes. También un JPEG con LZW o RunLength delante.
- No se detecta que falten datos en una imagen CCITT o JBIG2, ni en otros casos poco comunes en los que PDFium no da la profundidad de color exacta: están en la cabecera de `pdf/samples.rs`.
- Una imagen Flate dañada por dentro se importa si conserva todos sus bytes o, con predictor PNG, si le falta como mucho uno por fila. PDFium no informa del predictor ni de la suma de comprobación.
- Un PDF preparado a propósito puede repetir una imagen miles de veces y hacer que una página tarde muchísimo.
- La tolerancia de gris no cubre vectores con perfil ICC ni imágenes indexadas con perfil: esas páginas se guardan en color.
- La resolución elegida solo se guarda si es menor de la prevista.
- Tras completar un proyecto con una copia reparada, volver al PDF dañado da error. Se puede seguir sin `--input`.
- El bloqueo del PDF y de la biblioteca mientras se leen solo existe en Windows, la única plataforma con PDFium fijada.
- Las pruebas no se han ejecutado en Linux ni macOS.

## S2.3 Anotador Desktop

Verificación del 2026-12-29 en Windows x64 con Rust 1.100.0 y Node 24.22.1. El SHA-256 del lockfile probado es `800D0E2B22A320D86625F6DBF8AED0542FD52A7DC8E9983EFDC19755CA7C4B6B`. Implementaron `desktop-ui` (aplicación), `pipeline-cli` (lectura acotada de la imagen y regla de ubicación) y `domain-store` (lectura acotada de recursos).

**Decisiones del usuario (2026-12-28).** Están en [contexto.md](../../contexto.md) §6.9 y §8.

| Asunto | Decisión |
|--------|----------|
| Dependencias | Tauri 2, React, Konva, TypeScript y Vite con versiones fijas. MPL-2.0 se admite solo para los paquetes de Tauri que la usan |
| Aspecto | Cuidado, con distribución fija y tema claro u oscuro según Windows. La personalización llega con el editor completo |
| Contornos | Punto a punto, con vértices que se mueven, se añaden y se quitan |
| Máscaras de texto | Se pintan con otro programa. S2.4 define su formato |

**Criterios técnicos del coordinador y de los responsables.**
- Una región nueva entra en el orden provisional del dominio (de arriba abajo y de derecha a izquierda), no al final.
- Las cajas y los puntos se ajustan a píxeles enteros.
- La herramienta de contorno no sustituye uno que ya existe.
- Deshacer un cambio de otra página lleva a esa página.
- Desktop aplica la regla de ubicación de la CLI (§4.5): rechaza las rutas de red y avisa en OneDrive. La regla está ahora en `musubi-pipeline`.
- La CI se reparte en `crates`, `dependencias` y `escritorio`. `rust`, la comprobación que exige `main`, se aprueba solo si se aprueban los tres.

**Diseño.**
- **Guardado.** La interfaz envía las ediciones de una en una, cada una con su página y las revisiones que vio. Un cambio cuenta como guardado cuando lo confirma la base. Mientras se deshace o se cambia de página no se admiten ediciones. Si falla, el cambio se conserva y se puede repetir o descartar.
- **Relectura.** Un cambio guardado cuya página no se puede volver a leer no se repite: se ofrece leerla otra vez, y lo que se escriba mientras tanto espera en la cola.
- **Cierre.** La ventana espera al guardado. Si tarda más de 5 segundos, deja elegir entre esperar y cerrar. Solo se cierra sin esperar si la interfaz no responde.
- **Imágenes.** Llegan por un protocolo propio que solo sirve páginas del proyecto abierto. Antes de leerlas se comprueban el tamaño registrado, la cabecera, las dimensiones y el límite de 128 MiB ya decodificadas, porque el proyecto puede ser de otra persona.
- **Aislamiento.** Política de contenido estricta, solo los permisos que usa la ventana, modo privado y sin autorrelleno. WebView2 arranca sin resolución de nombres: rechazar una navegación no evitaba que la petición saliera.
- **Trazas.** Solo operación y código de error. El aviso de pánico no muestra su mensaje.

**Criterio de cierre.**
- `npm run test:e2e` recorre la aplicación real: anota una página, cambia el zoom, la guarda, cierra y reabre. Resultado: «Reabierta igual: 8 regiones y 4 viñetas, con el mismo orden e ID». Se ejecuta también en la CI.
- La comprobación de tipos y la compilación de Desktop se aprueban en Windows.

**Comprobaciones sobre el código definitivo.**

| Comprobación | Resultado |
|--------------|-----------|
| `cargo fmt --all -- --check` | Aprobada |
| `cargo clippy` de todo el workspace, con `--all-targets` y `-D warnings` (`--all-features` salvo en Desktop) | Aprobada |
| `cargo test --locked` de todo el workspace | Aprobada. 1011 pruebas superadas (981 de los crates y 30 de Desktop) y 12 ignoradas (procesos hijos y mediciones manuales) |
| `npm run typecheck`, `npm test` y `npm run build` | Aprobadas. 94 pruebas |
| `npm run generate:types` | Sin diferencias |
| `npm run tauri -- build --debug --no-bundle` y `npm run test:e2e` | Aprobadas |
| `cargo deny --locked check` | Aprobada |
| Licencias de npm, leídas de `package-lock.json` | MIT, Apache-2.0, ISC y BSD-3-Clause |
| `cargo metadata --locked --format-version 1 --no-deps` | Desktop solo depende de `musubi-pipeline`, conforme a §3.1 |

La salida está en `target/s2-3/comprobaciones/`.

**Medida.** En un capítulo de 40 páginas y 480 regiones, con la compilación de depuración, guardar una edición tarda 58 ms de mediana y 73 ms como máximo, y leer una página, 2,6 ms. Es una medición de una versión anterior a las últimas correcciones, que no cambian ese camino.

**Errores introducidos a propósito.** En una copia aparte, sobre la versión que aprobaron los revisores.
- Interfaz: 31, de los que se detectan 30. El otro es equivalente: usa la página a la vista en lugar de la de la edición, y siempre coinciden cuando se envía.
- Backend, pipeline y ubicación: 23, todos detectados. Cuatro pasaban inadvertidos hasta la segunda ronda.
- Aplicación real, con `npm run test:e2e`: 7, todos detectados. Son no guardar un texto borrado, no entregar el texto al cerrar, sustituir mal un contorno, quitar el permiso de editar, admitir `http:` en la política de contenido, arrancar con red y conservar el perfil de WebView2.
- El primero de esos siete falló al principio por otro motivo: el recorrido no esperaba a que la aplicación conociera la nueva densidad de pantalla. Se repitió tres veces, y las tres falló en su propia comprobación. La espera se corrigió después.

**Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy`.
- **Primera ronda.** No aprobó ninguna. Bloqueaban un cambio que podía guardarse en otra página al editar mientras se deshacía, cambios de la cola que se perdían o se reordenaban, y la imagen de un proyecto ajeno sin límite de tamaño.
- **Segunda ronda.** Aprobaron todas menos `rust-quality`: al quitar algo recién dibujado mientras fallaba otro guardado, «Descartar» dejaba de funcionar.
- **Confirmación.** Aprobaron `rust-quality`, `spec-conformance` y `test-qa` sobre la versión corregida. `security-privacy` había aprobado en la segunda ronda, con la condición de que las pruebas del workspace terminaran sin fallos, ya cumplida. Los retoques posteriores (las esperas del recorrido y el texto de un aviso) los comprobó el coordinador.

**Pendiente.**
- S2.4: una forma de saber qué carpeta corresponde a cada página. Hasta entonces, para pintar una máscara hay que abrir las imágenes y reconocerla.
- S7.4: avisos de licencia de los paquetes MPL-2.0, de los de npm y del cargador de WebView2; comprobación de las licencias de npm en la CI; decidir sobre los informes de fallo de WebView2. Si Windows lo permite, los envía a Microsoft y podrían contener texto o imágenes del capítulo. Tauri no ofrece un ajuste para desactivarlos.
- S7.2: mientras falta releer una página guardada, «Deshacer» puede nombrar un paso anterior al que se deshará, y la pregunta al salir puede hablar de «un cambio sin guardar» cuando solo espera un deshacer.
- Desde la versión 150, WebView2 ignora las variables `WEBVIEW2_*` si la aplicación se ejecuta como administrador ([incidencia 5640](https://github.com/MicrosoftEdge/WebView2Feedback/issues/5640)). La primera ejecución de la CI falló por eso. Las compilaciones de depuración pasan ahora el puerto y el perfil del recorrido directamente a WebView2.
- En una de las primeras ejecuciones del recorrido, una viñeta arrastrada no quedó donde se esperaba. No se conservaron los datos y no se ha repetido.
- Al mover una viñeta por debajo de su vecina, el dominio la reordena si nadie ha fijado el orden a mano.
- Una página en gris cerca del límite de 128 MiB podría ocupar unas cuatro veces más al mostrarse. No se ha medido.
- Un proyecto anterior a S2.1 con una página RGBA o de 16 bits muy grande podría no mostrarla.
- Pruebas por ampliar: la aleatoria no sigue los cambios de tipo ni de orden; la de lectura concurrente puede no comprobar nada si ninguna lectura coincide con la escritura; faltan la respuesta tardía al pedir dos páginas seguidas, rehacer cuando falla la relectura y que un cambio rechazado oculte «Reintentar».
- La imagen de la página se lee con el cerrojo del proyecto tomado.
- `workspace.rs` repite qué ediciones dependen del capítulo, y el aviso de pánico está copiado de la CLI.
- Sin comprobar: el selector de carpetas nativo, la compilación de publicación, `tauri dev`, dos monitores con distinta escala, un lector de pantalla, un método de entrada japonés y el contraste AA.
- Desktop no se ha compilado en Linux ni macOS.

## S2.4 Corpus y prueba de capítulo completo

**Estado: abierta.** Están hechos el formato, su exportación y relectura, y la prueba con un capítulo real en inglés. Falta la muestra: más páginas anotadas, las máscaras, un capítulo de evaluación y uno en japonés.

Comprobación del 2026-12-29 en Windows x64 con Rust 1.100.0 y Node 24.22.1. El lockfile no cambia: `800D0E2B22A320D86625F6DBF8AED0542FD52A7DC8E9983EFDC19755CA7C4B6B`. La primera versión la escribió otro agente en esta misma rama. El coordinador la revisó y la corrigió en los cuatro alcances (`musubi-store`, `musubi-pipeline`, `musubi-cli` y Desktop).

**Decisiones del usuario (2026-12-29).** Están en [contexto.md](../../contexto.md) §4.2, §6.8, §6.9, §8 y §9.

| Asunto | Decisión |
|--------|----------|
| Exportar anotaciones | Orden `musubi export-annotations`, con alias y partición obligatorios |
| Formato | Un manifiesto por capítulo y un JSON por página, con versión, huella de cada imagen y coordenadas en píxeles de trabajo |
| Máscaras de texto | PNG en gris de 8 bits con 0 y 255, del tamaño de la página, y estado explícito: revisada, sin hacer o no aplicable |
| Texto y globo | En Musubi se marca la caja del texto. La forma de los globos se pinta con otro programa, con un gris por globo, en las mismas páginas que la máscara de texto |
| Tipo de fondo | No se anota. La medición lo calcula con la regla del 92 % de §6.4 y solo distingue liso del resto |
| Privacidad | La exportación rechaza una carpeta que esté dentro de un repositorio de Git |
| Saber qué imagen es cada página | Botón en Desktop que copia su ruta. `inspect --page` muestra el ID y la ruta relativa |
| Página terminada | La declara quien anota en el manifiesto, no la base de datos |

**Diseño.** El formato y las reglas para casos ambiguos están en [docs/anotacion.md](../anotacion.md).
- **Relectura garantizada.** Antes de escribir, la exportación valida lo que va a guardar con las mismas reglas que el lector, que son las de geometría del dominio.
- **Corpus ajeno.** El lector acota páginas, elementos, vértices, cada archivo y el total del capítulo. Solo abre archivos con el nombre de su página, y rechaza enlaces y campos de más o de menos. Los errores dicen el archivo o la página y la posición, sin citar el contenido ni rutas completas.
- **Globos.** El lector asocia cada región con el valor que más ocupa en su caja. Avisa si falta un globo o si sobra un gris, que suele ser un borde suavizado.
- **Versión de la muestra.** Una huella del manifiesto, las páginas y las máscaras, que `bench` incluirá en sus informes.
- **Imágenes.** La exportación comprueba la huella de todas antes de crear nada, y no modifica el proyecto.

**Medición con un capítulo sintético.** 25 páginas de 2150 × 3035 a 300 PPP, 20 en gris y 5 en color, en JPG y PNG, con ruido y globos; cuatro llegan giradas con orientación EXIF. Compilación de publicación (`cargo build --release -p musubi-cli`), equipo: Intel Core i5-13420H, 24 GB. Un guion externo lanzó `musubi run … --local-only --until ingest` dos veces y después `musubi export-annotations`, midió su duración y leyó el máximo de memoria residente con `GetProcessMemoryInfo` al terminar cada proceso.

| Operación | Tiempo | Pico de memoria residente |
|-----------|--------|---------------------------|
| Importar | 7,3 s | 51 MiB |
| Repetir la importación | 0,1 s | 9 MiB |
| Exportar las anotaciones | 0,2 s | 9 MiB |

- El tamaño en píxeles y en puntos es el esperado en las 25. El orden se comprobó comparando una miniatura de 40 × 56 de cada página con la de su original, y la orientación, además, con una marca en la esquina superior izquierda. La igualdad exacta de píxeles es de S2.1.
- La exportación se midió sin anotaciones.
- Páginas en vuelo: dos como máximo, el valor por defecto. No se observó desde fuera: lo garantiza el número de hilos, que comprueba una prueba automática (`there_are_never_more_threads_than_pages_in_flight_or_cpu_tasks`).
- Es una sola medición de la versión final y no sustituye a la del capítulo real. Otra anterior, con el mismo código de importación, dio 7,6 s y 59 MiB.

**Comprobaciones.**

| Comprobación | Resultado |
|--------------|-----------|
| `cargo fmt --all -- --check` | Correcto |
| `cargo clippy --locked … --all-targets -- -D warnings`, crates y Desktop | Sin avisos |
| `cargo test --locked --workspace` | 1037 correctas, 0 fallos, 12 ignoradas |
| `npm run typecheck`, `npm test` y `npm run build` | Correcto, 94 pruebas |
| `cargo deny --locked check` | Avisos, licencias, orígenes y duplicados correctos |
| `cargo metadata --locked --format-version 1 --no-deps` | Conforme a §3.1 |
| `npm run generate:types` | Sin diferencias |
| `npm run test:e2e` con la aplicación real | Recorrido completo. Copia la ruta de una página, la lee del portapapeles y comprueba la huella del archivo |

No se ha ejecutado en Linux ni macOS.

**Errores introducidos a propósito.** Las pruebas detectan los 59 de la lista final. Cubren enlaces, límites, campos de más y de menos, orden, escala, coordenadas, globos, máscaras, repositorios de Git, proyectos y orden de escritura. En la primera pasada, de 49 casos, uno no compilaba y no se detectaban dos: escribir el manifiesto antes que las páginas y un repositorio detrás de una unión de carpetas. Tampoco se detectó después el de ignorar la altura de la caja al buscar su globo. Los tres tienen ahora prueba.

**Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy` no aprobaron la primera versión. `test-qa` y `security-privacy` aprobaron la segunda sin pedir otra ronda, y `spec-conformance` y `rust-quality` confirmaron además sus correcciones. Lo más importante que corrigieron:
- La caja del texto y la forma del globo eran la misma anotación, así que no se podían medir por separado.
- La guía pedía pintar los globos con su borde, y `bubble_seg` calcula el interior.
- La exportación podía escribir el guion dentro de un repositorio, y algunos errores citaban texto o rutas completas.
- Tres pruebas pasaban por un motivo distinto del que decían comprobar.

Después solo cambiaron dos mensajes de error y su código de salida, una prueba más estricta y detalles de los documentos, a petición de los revisores.

**Prueba con un capítulo real (2026-12-30).** Alias `cap-01`, en inglés, de uso local y guardado fuera del repositorio. Todavía no está en `MUSUBI_GOLDEN_DIR`. Mismo equipo, compilación de publicación de la revisión `3fcbcfe`, anterior a la regla de 72 DPI.

| Operación | Tiempo | Pico de memoria residente |
|-----------|--------|---------------------------|
| Importar 21 páginas PNG con `run … --local-only --until ingest` | 6,7 s | 70 MiB |
| Repetir la importación | 0,1 s | 8 MiB |
| Exportar las anotaciones, todavía sin ninguna | 0,2 s | 8 MiB |

- **Páginas:** casi todas de unos 4 Mpx, con alguna doble. Hay PNG en RGB, con paleta y con transparencia, y todos quedan en RGB.
- **Fidelidad:** los píxeles de las 21 son idénticos a los del original, con la transparencia sobre blanco. Eso confirma también el orden respecto a los archivos y la orientación. Ninguna trae orientación EXIF.
- **Orden de lectura:** se numeró una copia de los archivos para fijarlo.
- **Escala:** todas declaran 72 DPI. Con la regla anterior se conservaba y la hoja quedaba varias veces mayor que la real. El usuario decidió tratar 72 DPI como resolución no declarada (§6.3). La regla admite un margen de menos de 0,9 DPI, por los redondeos al guardar 72 DPI en enteros por metro o por centímetro (28 px/cm). Ese margen es un criterio técnico del coordinador. Con un solo eje en 72, o con 71 o 73, se respeta lo declarado. Con la regla nueva, `cap-01` se importó de nuevo en un proyecto temporal: las 21 páginas quedan a 300 DPI y con origen `assumed`, en 6,7 s.
- **Páginas en vuelo:** dos, el valor por defecto.
- **Anotación:** el usuario anotó una página en Desktop. El proyecto se exportó y se releyó con el lector del corpus, y las huellas de las 21 imágenes coinciden. Para la relectura se declaró completa en una copia temporal: todavía no está terminada.
- El coordinador no abrió las imágenes. El usuario compartió capturas de dos páginas para revisar la anotación.

**Comprobaciones de la regla de 72 DPI (2026-12-30).** Sobre el código final, con el `Cargo.lock` de SHA-256 `8df56f1ec6806fd730e5d2232e81cd55b6ec852428dae8f9d32acee123b53464`, sin cambios de dependencias.

| Comprobación | Resultado |
|--------------|-----------|
| `cargo fmt --all -- --check` | Correcto |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | Sin avisos |
| `cargo test --locked --workspace` | 1223 correctas, 0 fallos, 14 ignoradas |
| `npm run typecheck`, `npm test` y `npm run build` | Correcto, 94 pruebas |
| `cargo deny --locked check` | Avisos, licencias, orígenes y duplicados correctos |
| `cargo metadata --locked --format-version 1 --no-deps` | Sin cambios respecto a §3.1 |

- **Pruebas:** `a_default_72_dpi_is_not_a_declared_resolution` y `the_assumed_size_of_a_rotated_page_follows_its_axes` (`musubi-ingest/src/tests/metadata.rs`). Fallan al quitar la regla, si basta con un eje, con márgenes de 0,8 y de 1 DPI, y si el tamaño asumido no gira con la página.
- **Revisiones:** `rust-quality` y `test-qa` aprobaron la primera versión, con mejoras menores que se aplicaron. `spec-conformance` y `security-privacy` no la aprobaron por la documentación: faltaba esta evidencia, la guía de anotación contradecía la regla y el registro describía detalles del capítulo. Las cuatro aprobaron la segunda.

**Lo que enseñó la primera anotación.**
- Las primeras cajas y contornos rodeaban el globo, no el texto, y los globos unidos se anotaban como uno solo.
- La guía no cubre los símbolos que no son letras ni los rótulos con el nombre de quien habla.
- En inglés, quien anota copia los saltos de línea del globo.

**Pendiente para cerrar S2.4.**
- Resuelto: las 21 páginas de `cap-01` bastan como capítulo inglés de calibración, aunque el plan pide 25 (decisión del usuario del 2026-12-31). No sustituyen al de evaluación ni al japonés.
- Decidir si `cap-01` se rehace con la escala nueva y cómo conservar lo anotado. Hoy no se pueden trasladar las anotaciones a otro proyecto.
- Anotar más páginas de `cap-01`, con sus máscaras. Hacen falta también un capítulo de evaluación y uno en japonés, porque S3.6 mide el OCR japonés.
- Resuelto en [S4.1](sprint-4.md): un salto de línea cuenta como un espacio al comparar el texto en inglés, y se fijan los signos equivalentes.
- Resuelto en [S3.6](sprint-3.md#s36-benchmark-local): los símbolos como `♥` o `♪` no cuentan en la medición.
- Preparar capítulos distintos para calibración y evaluación en `MUSUBI_GOLDEN_DIR`, con la variedad de casos del plan y sus máscaras de texto y de globos revisadas.
- Registrar de cada muestra su alias, partición, páginas, regiones y límites, y que está en `MUSUBI_GOLDEN_DIR`.
- Registrar quién puede revisar el piloto editorial y, por separado, qué se autoriza a usar en local y a enviar a un proveedor.

**Límites.**
- Un proyecto importado antes de la regla de 72 DPI conserva su escala, también en lo que exporta al corpus. Reanudar una importación a medias mezclaría las dos escalas. `cap-01` está en ese caso y sirve para anotar, pero no para medir la limpieza ni el PDF.
- El anotador no pide el tratamiento de un texto de fondo ni la viñeta de cada región, así que se exportan sin valor. Ninguna métrica de §9 los usa.
- Lo que se corrige en Desktop después de exportar no llega solo al corpus. El protocolo explica cómo actualizarlo sin perder las máscaras.
- El tipo de fondo calculado no distingue una trama de un degradado o un dibujo.
- La exportación detecta un repositorio de Git o un proyecto por los archivos de sus carpetas superiores. No detecta otros sistemas de versiones ni carpetas sincronizadas: el protocolo pide evitarlas.
- S3.6: la memoria al leer máscaras está acotada, pero no su total por capítulo. Un corpus ajeno con miles de máscaras puede tardar decenas de minutos. `bench` se puede cancelar entre páginas y no las conserva en memoria.
- El lector supone que nadie más modifica la carpeta mientras lee.
- Lo que copia Desktop, la ruta de una imagen o el texto que no se pudo guardar, queda en el portapapeles hasta que se copie otra cosa. Se excluye del historial y de la nube de Windows, pero otros programas pueden leerlo.

## Corrección de S2.3: copia al portapapeles

**Fallo.** La CI de `main` falló el 2026-12-29 en el recorrido de Desktop: la aplicación decía «Copiada la ruta…» y la ruta no llegó al portapapeles. Se reprodujo ocupando el portapapeles desde otro proceso mientras se copia. `navigator.clipboard.writeText` de WebView2 se da por cumplido aunque no haya copiado nada. «Copiar el texto», que se ofrece cuando no se pudo guardar un cambio, tenía el mismo fallo.

**Corrección.** Copia Rust con `arboard`, sin su soporte de imágenes. Espera hasta un segundo a que el portapapeles quede libre y, si no puede copiar, la interfaz lo dice. Lo copiado se sigue excluyendo del historial y de la nube de Windows, como hacía WebView2 por ser una ventana privada. En Windows, `arboard` usa `clipboard-win` y `error-code`, con licencia BSL-1.0, admitida solo para esos dos paquetes por decisión del usuario del 2026-12-29.

**Pruebas.** El recorrido ocupa el portapapeles desde otro proceso y comprueba que los dos botones avisan, que se conserva lo que había, que copian cuando queda libre y que lo copiado lleva las dos exclusiones. Con la versión anterior de la aplicación se detiene en el primer botón, porque no avisa.

Comprobación del 2026-12-29 en Windows x64 con Rust 1.100.0 y Node 24.22.1. El SHA-256 del lockfile probado es `9FCC7154BECD53E1CDA7E96781F28CD48536F34D84A31DA56E358B363CECD6E5`.

| Comprobación | Resultado |
|--------------|-----------|
| `cargo fmt --all -- --check` y `cargo clippy --locked --workspace --all-targets -- -D warnings` | Correcto, sin avisos |
| `cargo test --locked --workspace` | 1041 correctas, 0 fallos, 12 ignoradas |
| `cargo deny --locked check` | Avisos, licencias, orígenes y duplicados correctos |
| `npm run typecheck`, `npm test`, `npm run build` y `npm run generate:types` | Correcto, 94 pruebas y sin diferencias en los tipos |
| `npm run test:e2e` con la aplicación real | Tres recorridos completos seguidos y otro con el guion definitivo |

**Revisiones.** `security-privacy` y `spec-conformance` aprobaron la primera versión. `rust-quality` y `test-qa` no: al volver a copiar seguía visible el aviso del intento anterior, y eso podía hacer fallar el recorrido al azar. Con eso corregido, los dos aprobaron, y `security-privacy` confirmó la exclusión del historial y de la nube, que se añadió después de su primera revisión.

**Límites.** Si otro programa ocupa el portapapeles sin una ventana, Windows deja copiar a la vez. En la prueba, la copia llegó bien. No se ha ejecutado en Linux ni macOS.
