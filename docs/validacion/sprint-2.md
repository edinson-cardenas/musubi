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
- **Resolución y orientación.** `pHYs` o JFIF y, si no sirven, EXIF, entre 20 y 10 000 DPI por eje. Fuera de ese intervalo se aplica el DPI de ingesta como asumido. Las ocho orientaciones EXIF valen en los tres formatos y giran también la resolución.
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
- La clave de la unidad `ingest` es solo la huella del archivo original. No incluye el DPI ni la versión del normalizador, porque el DPI no se puede cambiar y una página confirmada no se rehace. Se revisará en S2.2 o cuando el DPI sea configurable.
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
