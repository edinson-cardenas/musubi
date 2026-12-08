# Validación del Sprint 0

| Tarea | Estado | Resultado o siguiente comprobación |
|-------|--------|------------------------------------|
| S0.1 | Verificada en Windows | Workspace, estructura y CLI inicial. Línea base aprobada localmente y en GitHub Actions |
| S0.2 | Verificada en Windows | Instalación HTTPS, SHA-256, verificación local y conservación del artefacto anterior. [CI](https://github.com/edinson-cardenas/musubi/actions/runs/46899986264) aprobada |
| S0.3 | Verificada en Windows | PDF sintético de dos páginas en orden natural, propuestas extraíbles y marca visible |
| S0.4 | Verificada en Windows | Inferencia CPU comprobada; variantes GPU y límites registrados |
| S0.5 | Verificada en Windows | `krilla`, vista previa rasterizada en Rust y `pdftotext -raw` aprobados por el usuario. Controles y dos corridas idénticas; revisiones de conformidad, Rust, QA y seguridad aprobadas |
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

## S0.5 Escena, PDF y segmentación preliminar

Verificación del 2026-12-03 (ejecución `final-r4`, 02:47 UTC del 2026-12-04) en Windows 11 IoT Enterprise LTSC x64, compilación 26100. Rust 1.100.0 (`0ef1bc386`), Python 3.13.15, Pillow 13.0.0 y xpdf `pdftotext` 4.06. El árbol probado es la rama `codex/s0-5-escena-pdf-segmentacion` sobre `af4a072`, con los ensayos de `experiments/` aún sin confirmar; el commit se anotará al integrar. Ejecutó el coordinador. Los resultados son para `vision-ingest`, `typeset-export`, `pipeline-cli` y `desktop-ui`.

### Decisiones

El usuario aprobó el 2026-12-03:

| Decisión | Resultado |
|----------|-----------|
| Adaptador PDF | `krilla` 0.8.2 sustituye a `printpdf` como adaptador de §6.6 |
| Vista previa | Capa rasterizada en Rust por el backend a partir de los contornos de los glifos. Que Desktop dibuje los contornos queda como alternativa para S6 |
| Extractor normativo | `pdftotext -raw` de xpdf, en orden de contenido. Es GPL, así que se usa como herramienta externa de prueba: no se enlaza ni se redistribuye, y se registran su versión y su SHA-256 |
| Tolerancia | 1 px en la geometría leída del PDF, como distancia euclídea del origen de cada glifo y del extremo de cada línea rotada, más un margen numérico de 0,001 px. La tinta rasterizada actúa como guarda con 2 px de vecindad |
| Unicode | Fuera de un tramo `ActualText`, el texto de cada glifo debe estar en `ToUnicode`. Dentro de uno manda el tramo más externo, que debe coincidir con el texto de los glifos que encierra; un tramo sin glifos es un fallo |
| Fuentes | Se descargan de una revisión inmutable y se comparan con las copias usadas |
| Ensayos | Se versionan en `experiments/`, fuera del workspace, de la CI y de `cargo-deny` |
| Sprint 6 | La búsqueda de etiquetas rotadas en PDFium o pdf.js y en Acrobat es obligatoria en S6.5. Que Desktop dibuje los contornos puede evaluarse en S6.4 |
| Arte y metadatos | Al adaptador solo llega arte que Musubi decodificó y volvió a codificar, nunca el archivo original, tampoco en el borrador. Los metadatos no llevan rutas locales ni el nombre del usuario; el título puede llevar la serie y el capítulo |
| Versión del contrato | Se mantiene la 2.3, con la fecha de actualización |

Las decisiones de Unicode con `ActualText`, Sprint 6, arte y metadatos, y versión se tomaron tras la tercera ronda de revisiones. §6.6, la fila de §11.2 y la línea de versión de [contexto.md](../../contexto.md), y los pasos S6.4.1 y S6.5.3 del [plan](../../plan-de-trabajo.md), recogen estas decisiones.

### Reproducción

En Git Bash, desde cualquier punto del repositorio:

```bash
bash experiments/s0-5-escena-pdf/comprobar.sh <etiqueta>
```

El script requiere:

* las fuentes y sus licencias en `target/spikes/s0-5-fuentes-origen/`;
* `pdftotext` en el `PATH`;
* Python con Pillow instalado desde [requirements.txt](../../experiments/s0-5-segmentation/requirements.txt); la variable `PYTHON` elige el intérprete;
* los crates en la caché local, porque Cargo trabaja sin conexión.

La etiqueta solo admite letras, dígitos, `.`, `_` y `-`. El script se sitúa en la raíz del repositorio, escribe en `target/spikes/s0-5-<etiqueta>/` y falla si el directorio ya existe o queda fuera de `target/`. Registra en `comprobaciones.txt` cada comando antes de su salida y sigue estos pasos:

1. Fecha, commit, estado del árbol, versiones y SHA-256 de los archivos probados y de las fuentes.
2. En cada ensayo, `cargo fmt --check`, Clippy con `-D warnings`, compilación en `--release` y quién activa `zlib-rs`.
3. Inventario de licencias con [licencias.py](../../experiments/s0-5-escena-pdf/licencias.py).
4. Si falla algún paso anterior, se detiene sin ejecutar las corridas.
5. Dos corridas completas, `corrida-a` y `corrida-b`, en directorios nuevos. Cada una genera la escena, el PDF de `printpdf`, el de `krilla` y 18 variantes de `krilla`, los verifica y ejecuta la segmentación.
6. Comparación de los SHA-256 de todos los archivos generados en ambas corridas.

El script acumula los fallos y termina con código 1 y la lista de pasos fallidos si alguno falla. Esta verificación es la ejecución `final-r4`: terminó con «RESULTADO: todo aprobado» y código 0, y las dos corridas produjeron los mismos 111 archivos byte a byte. La evidencia queda en `target/spikes/s0-5-final-r4/`, fuera del repositorio. `comprobaciones.txt` contiene rutas locales, así que no debe adjuntarse a artefactos de CI ni copiarse al repositorio.

| Archivo probado | SHA-256 |
|-----------------|---------|
| `comprobar.sh` | `d7593c7a97715200832fa3d7a8d25f975cb08459b1256023f273b9fba0cee9cf` |
| `licencias.py` | `45f3e34a1e5a8fd96cc5139248b50613d4c2246245c38c6e368fccba94cc250e` |
| `escena/Cargo.lock` | `105188e1b2c0c473bbd6c511921a3124149f78420a1da1e04501e40df20c379b` |
| `krilla/Cargo.lock` | `a2c7d0866219db3c0da7b5d3f0f282b708d2f2201334fd0d38fb6289cf427ea4` |
| `verificacion/Cargo.lock` | `a139fad14f94a743d959d7713d7018ac3cfdefeb93bf330b24a7f9f2cd8f9d8d` |
| `escena/src/main.rs` | `139643006825bb357987c43bd6c801171edb13c2345dc6d1eb25fe17ac7af70a` |
| `krilla/src/main.rs` | `a5a27fa0ce621b388b927c7cf6e0fbf93641ef479f4177bd53fdbe5d6e4689fa` |
| `verificacion/src/main.rs` | `b8f8dcce649601361aa3aca731f0875da3b39ddecf274c2fed391e228ecb233f` |
| `segmentation.py` | `29dcff7a76bfaaea2b8d25544dfe5424e1b49c49f1fb0678d61a83aa08a66a97` |
| `requirements.txt` | `7f3b1d5f063bbbc013ef6475d834f70ee383f0f48d0b344f080f7944bdf48745` |

Los `Cargo.toml` y el resto de los hashes figuran en `comprobaciones.txt`.

### Segmentación sintética

El ensayo (`s0.5-sintetica-v3`) usa seis imágenes sintéticas de 240 × 160 píxeles, cajas conocidas y máscaras de referencia generadas aparte de la clasificación. Aplica un umbral de luminancia de 208, una razón máxima de cuello de 0,30 y una dilatación nominal de dos píxeles. El clasificador recibe la imagen y las cajas; las máscaras anotadas solo sirven para medir. Las imágenes no tienen resolución física.

La limpieza pasa por una compuerta que solo acepta máscaras aptas o confirmadas por el editor (§6.4, segmentación de globos, punto 2). Las máscaras provisionales se le entregan y debe rechazarlas. En los casos provisionales se comprueba también la rama contraria: con la máscara de referencia como confirmación del editor, la limpieza actúa. Un oráculo independiente comprueba que los cambios quedan dentro del interior anotado, fuera de lo protegido, y que cubren el texto de ese interior.

| Caso | Resultado | IoU frente a la referencia | Cambios de píxeles |
|------|-----------|----------------------------|--------------------|
| Cerrado | Apta | 1,000000 | 930, todos dentro del área autorizada |
| Unido, cuello estrecho (razón 0,085) | Aptas tras separar en x = 120 | 0,999656 y 0,999695 | 528; dos falsos positivos de borde por máscara y ningún píxel del globo vecino |
| Unido, cuello ancho (razón 0,476) | Provisional, `MissingBubbleMask` | 0,406250 y 0,361640 (elipses de vista previa) | Ninguno. Confirmada por el editor: 528 |
| Abierto | Provisional, `MissingBubbleMask` | 0,322669 (elipse de vista previa) | Ninguno. Confirmada por el editor: 453 |
| Fondo complejo | Ausente, `MissingBubbleMask` | 0 | Ninguno |
| Arte protegido sobre el texto | Apta, `ProtectedArtOverlap` | 1,000000 | 850; 80 píxeles de texto protegido quedan sin cubrir |

En todos los casos hubo cero cambios fuera del área autorizada y cero cambios en áreas protegidas. Los casos bloqueados conservaron el RGB byte a byte. En los casos aptos, todo el texto no protegido quedó cubierto. En el caso cerrado se excluyeron diez píxeles protegidos y ocho exteriores al globo que caían en la dilatación del texto; píxeles centinela confirman los tres bordes.

`metrics.json` incluye el entorno y tiene SHA-256 `bf7348f480b8be218a8eb6796aab199bbbf5287d6e9086f0a93f83a8c7b0e505` en las dos corridas.

**Límites para S3.3 y S4.2.** Responsable: `vision-ingest`.

* La prueba usa máscaras de texto anotadas y relleno plano. Evalúa la autorización, no D7 ni LaMa.
* El umbral es fijo y la semilla, sintética; no caracterizan páginas reales.
* La separación solo cubre un cuello horizontal continuo.
* Quedan sin ejercitar las ramas de globo sin dos textos, estrechamiento discontinuo, corte que atraviesa una caja de texto y semilla fuera de la región, así como una fuga por una trama clara.
* Los casos provisionales no tienen zona protegida.
* La dilatación de dos píxeles se fijó sin resolución física; a 300 DPI debe medirse de nuevo.

Para ejecutar solo la segmentación, en un entorno aislado y sin compilar desde el código fuente:

```powershell
python -m venv target/spikes/venv-s0-5
```

```powershell
target/spikes/venv-s0-5/Scripts/python -m pip install --only-binary=:all: --require-hashes -r experiments/s0-5-segmentation/requirements.txt
```

```powershell
target/spikes/venv-s0-5/Scripts/python experiments/s0-5-segmentation/segmentation.py --output target/spikes/s0-5-segmentacion
```

El script rechaza un `--output` fuera de `target/` y la ejecución con `python -O`, que desactivaría sus comprobaciones. Los hashes de Pillow proceden de la API JSON de PyPI. La ejecución `final-r4` usó el Python 3.13.15 del sistema con Pillow 13.0.0, no un entorno instalado con `--require-hashes`. Pillow se distribuye con licencia MIT-CMU y su wheel incluye bibliotecas nativas cuyas licencias deben inventariarse si se integra.

### Escena, vista previa y PDF

**Entradas.** Página sintética de 560 × 360 píxeles a 150 DPI. Contiene un globo irregular de doce vértices con margen interior del 12 % (27,48 px) y dos líneas compuestas con `cosmic-text` 0.19.0: «¿Qué oíste aquí?» y «¡Qué cañón, señor! ⏳». Lleva además la etiqueta «¡RÁFAGA!» rotada −20°.

La fuente principal es Lato Regular 2.015. Como ⏳ (U+23F3) no existe en Lato, se compone con Noto Sans Symbols 2 2.008 como fuente de sustitución. Ambas son OFL 1.1 y quedan fuera del repositorio. Las copias usadas coinciden byte a byte con las de `google/fonts` en estas revisiones, descargadas como `Lato-Regular.ttf` y `OFL.txt` de `ofl/lato/`, y `NotoSansSymbols2-Regular.ttf` y `OFL.txt` de `ofl/notosanssymbols2/`, en `https://raw.githubusercontent.com/google/fonts/<commit>/`:

| Fuente | Origen | SHA-256 de la fuente | SHA-256 de `OFL.txt` |
|--------|--------|----------------------|----------------------|
| Lato Regular 2.015 | [`ofl/lato` en `f3b885d`](https://github.com/google/fonts/tree/f3b885d5590e307e02542f1a724cec55d567fdaa/ofl/lato) | `d636e4683231f931eda222d588e944d082bfd3bdba02f928bee461c0f185b251` | `74ba064d03f1f1c4a952da936c3eb71866c34404916734de3cae73b34357e59e` |
| Noto Sans Symbols 2 2.008 | [`ofl/notosanssymbols2` en `7b6724a`](https://github.com/google/fonts/tree/7b6724ac7ececc713e9ba93af309f7520c9a80a3/ofl/notosanssymbols2) | `7d5fb73b7ca67a6798101741f5d280a3d016a56a197afcd4199dbb57b4b82a21` | `b118dd41337806a5d4797052c77caf3bd096aed783e5eb21b4d11154351e1ac0` |

Las fuentes y licencias se guardan en `target/spikes/s0-5-fuentes-origen/` con los nombres `Lato-Regular.ttf`, `Lato-OFL.txt`, `NotoSansSymbols2-Regular.ttf` y `NotoSansSymbols2-OFL.txt`. `comprobar.sh` exige los cuatro archivos y valida sus SHA-256 antes de ejecutar el ensayo. La escena, `krilla` y el verificador comprueban también el SHA-256 de las fuentes antes de usarlas. Los tres programas rechazan directorios de trabajo fuera del `target/` del repositorio.

**Ajuste y desborde.** El texto del globo cabe a 30 px, el máximo. Para recorrer la búsqueda descendente, el ensayo busca el prefijo más largo de una frase de prueba que aún cabe y comprueba que todos los prefijos más largos desbordan:

| Caso | Caracteres | Resultado |
|------|------------|-----------|
| Cabe justo al mínimo | 100 | 21 px, tres líneas |
| Un carácter más | 101 | `Overflow`; no se prueba ningún tamaño inferior a 21 px. La escena no conserva la composición a 21 px |
| Palabra de 342 caracteres sin cortes | 342 | `Overflow` |

El desborde del segundo caso lo provoca el tope de tres líneas del ensayo, no la máscara. A 21 px, el texto mide 915,9 px. Las bandas del globo miden 338, 339 y 275 px con tres líneas, y 281, 352, 315 y 214 px con cuatro.

**Método.** Cada adaptador escribe el PDF desde la misma escena, con posición, glifo, tamaño y rotación. La vista previa dibuja con `tiny-skia` los contornos de los glifos de la escena leídos con `ttf-parser`. El verificador, también en Rust:

1. comprueba las fuentes y los casos de desborde de la escena;
2. exige una sola página sin rotación, con `CropBox` igual a `MediaBox` y `UserUnit` 1, y rechaza `CropBox`, `Rotate` y `UserUnit` heredados y una cadena `/Parent` cíclica;
3. identifica cada fuente por el nombre PostScript (`BaseFont` sin la etiqueta de subconjunto, o el nombre dentro del programa incrustado), nunca por su `ToUnicode`, y exige Type0, `Identity-H` y CIDFontType2;
4. lee los flujos de contenido con `lopdf` 0.47.0 en modo estricto y recupera origen, tamaño, inclinación, simetría, rotación, fuente, GID y Unicode de cada glifo:
   * cubre `q`/`Q` con el estado de texto completo, `cm`, `Tm`, `Td`, `Tf`, `Tc`, `Tr`, `Tj` y `TJ` con anchos `/W`, imágenes y contenido marcado con `ActualText`;
   * exige el número y el tipo de operandos de cada operador interpretado, y ninguno en `q`, `Q`, `BT`, `ET` y `EMC`, que `Tm`, `Td`, `Tj` y `TJ` estén dentro de `BT`/`ET`, y el equilibrio de `q`/`Q`, `BT`/`ET` y del contenido marcado;
   * asigna a cada glifo el tramo `ActualText` más externo que lo encierra e ignora los tramos anidados dentro de otro;
   * cualquier otro operador de texto, un Form XObject, una fuente en `ExtGState` o un modo de trazado distinto de 0 es un error;
5. traduce cada CID a GID con `CIDToGIDMap` y comprueba que el GID existe en el programa incrustado y compara con la fuente original las unidades por em, el avance y el contorno del GID de la escena;
6. rasteriza el PDF con `hayro` 0.9.0 a 150 DPI, sin *hinting*, en un lienzo del tamaño de la escena. Marca como tinta los píxeles que se alejan del arte (`art.png`) al menos la mitad de la distancia entre el arte y el color de la tinta;
7. extrae el texto con `lopdf` y con `pdftotext`. Busca la frase del globo y cada línea con sus espacios en la salida `-raw`, e informa además el modo de maquetación.

| Comprobación | Criterio bloqueante |
|--------------|---------------------|
| `geometry` | Por glifo, distancia euclídea del origen ≤ 1 px y, por línea, extremo de rotación ≤ 1 px, ambos con un margen numérico de 0,001 px; tamaño ≤ 0,01 px; inclinación ≤ 0,0001; sin simetría; todas las medidas finitas |
| `ink_lines` | Por línea, caja de tinta ≤ 2 px y ningún píxel de tinta a más de 2 px en algún eje, en ambos sentidos |
| `ink_page` | En la página, ningún píxel de tinta a más de 2 px en algún eje, en ambos sentidos |
| `font_identity` | `Identity-H` y CIDFontType2. Una fuente que no es Type0 o que no se identifica por nombre es un error estructural |
| `subsetting` | Fuentes incrustadas en subconjunto |
| `glyph_outline` | GID y contorno iguales a los de la escena |
| `unicode_per_glyph` | Fuera de `ActualText`, `ToUnicode` igual al texto de la escena. Cada tramo `ActualText` encierra glifos y su texto coincide con el de ellos |
| `lopdf_character_order` | Caracteres en el orden de la escena, sin contar los espacios |
| `xpdf_raw_phrases` | Frases encontradas con `pdftotext -raw` |

Una secuencia de glifos distinta de la escena es un error estructural, no una comprobación fallida. Los píxeles a más de 1 px en algún eje (3 × 3) y fuera de un radio euclídeo de 1 px se informan sin bloquear.

**Resultados.**

| Medida | `printpdf` 0.13.0 | `krilla` 0.8.2 |
|--------|-------------------|----------------|
| Comprobaciones fallidas | `subsetting` | Ninguna |
| Error máximo de origen de los 44 glifos | 0,00027 px | 0,00002 px |
| Tamaño y extremo de la etiqueta rotada | < 0,000001 px y 0,000002 px | Igual |
| Caja de tinta por línea | 0, 1 y 0 px | 1, 1 y 0 px |
| Píxeles fuera de la guarda, por línea y en la página | 0 | 0 |
| Píxeles a más de 1 px en algún eje (informativo) | 0 | 0 |
| Píxeles fuera del radio de 1 px (informativo) | 0 | 1 en la primera línea |
| Fuentes | Identificadas por el programa incrustado: el `BaseFont` es aleatorio | `HDKTTG+Lato-Regular` y `OXRXYG+NotoSansSymbols2-Regular` |
| Glifos incrustados | **Completos**: 3023 y 2976 | **Subconjunto**: 31 y 2 |
| Tamaño del PDF | 1 903 677 bytes | 18 774 bytes |
| `pdftotext -raw` | Frases correctas | Frases correctas |
| `pdftotext` con maquetación (informativo) | Frases correctas | Globo correcto; la etiqueta sale como «AGA! ¡RÁF» |

Ambos adaptadores conservan GID, contorno y Unicode de cada glifo, incluida la sustitución. Los SHA-256 de la ejecución `final-r4`, idénticos en las dos corridas y a los de la ejecución anterior a la tercera ronda:

* `scene.json`: `60ee949267436ed3025e639b9f47f4748bb836f7b9d2c61eb0e5e7947f65abcb`;
* `art.png`: `61d4f2d45f5bd01b1632b9338dd7db813986df24c5a931e60d2c6c93695ed22d`;
* `preview.png`: `9f734a4215d3f1edec094d56a3d81b136fb87c75f56128b6bf54686a9f1696bd`;
* `printpdf.pdf`: `a64eb12a8043d499c96dc7f308c03c29bfa585b44e315287dafe7475a4c249a5`;
* `krilla.pdf`: `d7d1bd3ed54bd8af5217d9d0dd91ac127dcb471d5000a9aa5a279e30bd5a31fe`;
* `printpdf-raster.png`: `a40a0807d1a3bd9b0965e35b0c9a60adbe35f980f11cc46a30fece562f5c9fda`;
* `krilla-raster.png`: `e8a63a2678245cd89fdacf86f82b2e6602596aac5561fda3973e3e2a6aa48be3`.

El determinismo solo se comprobó en Windows x64.

**Controles.** El verificador recibe para cada PDF el conjunto exacto de comprobaciones que debe fallar y termina con error si el resultado es otro. Todos los controles se comportaron como se esperaba.

| PDF (`krilla` salvo el primero) | Comprobaciones que fallan | Medida |
|---------------------------------|---------------------------|--------|
| `printpdf`, fuentes completas | `subsetting` | — |
| Una transformación por glifo | Ninguna | Origen 0,00004 px |
| `ActualText` en cada línea | `xpdf_raw_phrases` | xpdf separa letras: «o íste», «aqu í» |
| `ActualText` erróneo en la segunda línea, con `ToUnicode` correcto | `unicode_per_glyph`, `xpdf_raw_phrases` | El tramo dice «¡Que cañón…» |
| Tramo `ActualText` sin glifos | `unicode_per_glyph` | xpdf no extrae su texto |
| Texto desplazado 0,5 px | Ninguna | Origen 0,5 px |
| Texto desplazado 0,75 px | Ninguna | Origen 0,75 px |
| Texto desplazado 1 px en x | Ninguna | Caja 1, 2 y 1 px. A más de 1 px en algún eje, 8, 35 y 16 píxeles por línea de la vista previa al PDF, y 2, 3 y 0 en sentido contrario |
| Texto desplazado 1 px en y | Ninguna | Caja 1, 2 y 1 px. A más de 1 px en algún eje, 70, 133 y 8 píxeles de la vista previa al PDF, y 19, 24 y 11 en sentido contrario |
| Texto desplazado 1,5 px en x o en y | `geometry` | Ningún píxel fuera de la guarda |
| Texto desplazado 2 px | `geometry`, `ink_lines`, `ink_page` | Caja de hasta 3 px; 38 píxeles fuera de la guarda en la página |
| Glifos escalados al 102 % | `geometry` | Tamaño 0,6 px |
| Etiqueta girada 1° más sobre el origen de la línea | `geometry` | Extremo 2,22 px; el origen también se mueve 2,09 px. La maquetación de xpdf extrae aquí la etiqueta por casualidad |
| Cada glifo girado 1° sobre su propio origen | `geometry` | Origen 0,00004 px; extremo 4,83 px |
| Cada glifo inclinado con seno 0,05, sin alargar el eje y | `geometry` | Origen 0,00004 px; tamaño 0,000001 px; inclinación 0,05 |
| Cada glifo invertido en vertical | `geometry`, `ink_lines`, `ink_page` | 44 glifos con simetría; 5910 píxeles fuera de la guarda |
| GID 0 en lugar de ⏳, con su texto | `glyph_outline`, `ink_lines`, `ink_page`, `lopdf_character_order`, `unicode_per_glyph`, `xpdf_raw_phrases` | `krilla` omite el `ToUnicode` del GID 0 |
| Primera «é» asociada a «e» | `lopdf_character_order`, `unicode_per_glyph`, `xpdf_raw_phrases` | Falla el glifo 3. `krilla` cubre la segunda «é» con un `ActualText` propio, que el verificador acepta |

El barrido confirma el límite de 1 px de la geometría: aprueba hasta 1 px y rechaza 1,5 px. La guarda de tinta solo detecta desplazamientos de 2 px, así que no sustituye a la comprobación geométrica. Con 1 y 1,5 px en y, las dos líneas del globo dan los mismos recuentos de tinta, lo que indica que `hayro` ajusta la posición vertical del texto horizontal al píxel; la tinta no distingue desplazamientos verticales fraccionarios.

`font_identity` no tiene control negativo: los dos adaptadores escriben Type0 con `Identity-H`, y un control exigiría escribir otra codificación a mano. Tampoco se ejercitan los tramos `ActualText` anidados, porque `krilla` no permite anidar contenido marcado, ni las ramas de error estructural: atributos heredados, `/Parent` cíclico, `BT`/`ET` desequilibrado, operandos inválidos y medidas no finitas.

Con la inclinación y el giro por glifo, la guarda de tinta y los recuentos de 1 px dan 0 incluso en la página: solo `geometry` los rechaza, y S6.5 debe mantenerla como comprobación bloqueante.

**Licencias.** Todas las licencias son permisivas. Estos paquetes no se pueden usar solo con MIT o Apache-2.0, la política de `deny.toml`. `licencias.py` evalúa la expresión SPDX con paréntesis y con AND por encima de OR, y comprueba su analizador con casos fijos antes de cada inventario:

| Ensayo | Paquetes |
|--------|----------|
| Escena (`cosmic-text`, `tiny-skia`, `printpdf`) | BSD-3-Clause: `alloc-no-stdlib` 2.0.4, `alloc-stdlib` 0.2.4, `glyph-names` 0.2.0, `tiny-skia` y `tiny-skia-path` 0.12.0. BSD-2-Clause: `arrayref` 0.3.9. Zlib: `slotmap` 1.1.1 y `zlib-rs` 0.6.9. `(Apache-2.0 OR MIT) AND BSD-3-Clause`: `encoding_rs` 0.8.44. `(MIT OR Apache-2.0) AND Unicode-3.0`: `unicode-ident` 1.0.27, `unicode-normalization` 0.1.26 y `unicode-properties` 0.1.5 |
| `krilla` | BSD-2-Clause: `arrayref` 0.3.9. BSD-3-Clause: `tiny-skia-path` 0.12.0. Unicode-3.0: `yoke` y `yoke-derive` 0.8.4, `zerofrom` y `zerofrom-derive` 0.1.8. `(MIT OR Apache-2.0) AND Unicode-3.0`: `unicode-ident` 1.0.27. Zlib: `zlib-rs` 0.6.9 |
| Verificador (`hayro`, `lopdf`) | BSD-3-Clause: `alloc-no-stdlib` 2.0.4 y `alloc-stdlib` 0.2.4. Zlib: `foldhash` 0.2.0 y `zlib-rs` 0.6.9. Unicode-3.0: `yoke` 0.8.4, `zerofrom` 0.1.8 y sus derivados. `(Apache-2.0 OR MIT) AND BSD-3-Clause`: `encoding_rs` 0.8.44. `(MIT OR Apache-2.0) AND Unicode-3.0`: `unicode-ident` 1.0.27, `unicode-normalization` 0.1.26 y `unicode-properties` 0.1.5 |

* `self_cell` 1.3.0, de la escena, se licencia como «Apache-2.0 OR GPL-2.0-only»; Musubi debe usarlo con Apache-2.0.
* En el verificador, `zlib-rs` lo activa `hayro-syntax` a través de `flate2`. En `krilla` y la escena aparece en el grafo resuelto, pero `cargo tree -i zlib-rs -e features` no muestra quién lo activa en esta plataforma, y `--target all` necesita descargar crates de otras plataformas. El inventario es, por tanto, un superconjunto.
* En la ejecución original, el inventario se hizo con `licencias.py` sobre `cargo metadata` para `x86_64-pc-windows-msvc`. La comprobación posterior de avisos del 2026-12-08 se registra más abajo; la revisión de licencias para integrar dependencias sigue pendiente.
* Al integrar, cada licencia nueva necesita una excepción por paquete y versión en `deny.toml`, sin ampliar la lista global.

**Hallazgos.**

* `printpdf` se compiló sin `default-features`. Según su documentación, el subconjunto requiere la feature `text_layout`, que añade `azul-layout`, `azul-core`, `azul-css` y `rust-fontconfig`; esa configuración no se midió. Sin ella incumple el subconjunto de §6.6, aunque pasa geometría y extracción. §6.6 citaba `printpdf` como candidato.
* `krilla` escribe la rotación en `cm`, no en `Tm`. La maquetación de xpdf trata entonces la etiqueta como texto horizontal y la ordena por altura; `printpdf` la escribe en `Tm` y no tiene el problema. Ni una transformación por glifo ni `ActualText` lo corrigen, y `ActualText` además estropea la extracción `-raw`. `krilla` no expone `Tm`. Se acepta la limitación con `-raw` como extractor normativo.
* La extracción con `lopdf` ignora los espacios: `printpdf` produce «¿ Q u é». Por eso el orden de caracteres se compara sin espacios y las frases se buscan con xpdf.
* `pdftotext` 4.06 se ejecutó desde `/ucrt64/bin/pdftotext` de MSYS2, con SHA-256 `8743fb6c0e3a71582ebd52a8df55cc4bc770114c54297a6aa70424b3af661c37`. Es GPL y no se enlaza ni se redistribuye. El verificador registra el binario que usa, pero no lo compara con un hash esperado.

**Limitaciones para S6.**

* El ajuste solo corta en espacios, sin `unicode-linebreak` ni guionado; admite como máximo tres líneas; fija la línea base en y = 161 y el interlineado en 1,3; y fuerza la sustitución partiendo los tramos a mano en lugar de usar la de `cosmic-text`. Responsable: `typeset-export` en S6.1 y S6.2.
* El ajuste devuelve `Overflow` sin conservar la composición al tamaño mínimo, que §6.6 exige mantener. Responsable: `typeset-export` en S6.2.
* No se probaron ligaduras ni grupos de varios glifos (fi y fl en Lato), que afectan a `ToUnicode` y a la búsqueda. La escena da un texto vacío a los glifos que siguen al primero de un grupo y el verificador acepta un `ToUnicode` ausente como texto vacío, así que falta definir el criterio para esos glifos. Responsable: `typeset-export` en S6.1.
* La vista previa y el PDF salen de la misma escena, así que se valida la fidelidad del adaptador, no la composición. Responsable: `typeset-export` en S6.5, al comparar con la escena de revisión.
* Solo se ejercitó `CIDToGIDMap` `Identity`; la rama con un flujo de correspondencias queda sin probar. Responsable: `typeset-export` en S6.5.
* Que Desktop dibuje los contornos de los glifos queda como alternativa opcional. Responsable: `desktop-ui` en S6.4.
* Los contornos de las etiquetas de efectos sonoros y la búsqueda de etiquetas rotadas en PDFium o pdf.js y en Acrobat quedan para S6.3 y S6.5. Responsable: `typeset-export`.
* El adaptador provisional de S0.3 (`lopdf` y Helvetica en `musubi-typeset`) se sustituye por `krilla` en S6.5. Responsables: `typeset-export` y `pipeline-cli`.

**Requisitos para integrar `krilla`.**

* Pasarle solo arte que Musubi decodificó y volvió a codificar, dentro de los límites de ingesta, nunca el archivo original y con los decodificadores que no se usen desactivados.
* Validar las fuentes importadas y declararlas en el manifiesto de S6.1.
* Convertir los fallos en errores tipados.
* No escribir rutas locales ni el nombre del usuario en los metadatos del PDF; el título puede llevar la serie y el capítulo.
* Escribir solo en directorios creados por el propio proceso o comprobar cada ruta final: los ensayos solo comprueban la raíz del directorio de trabajo.
* Medir la memoria retenida por la exportación.
* Usar `hayro` y `lopdf` solo como dependencias de prueba, sobre PDF generados por las propias pruebas.
* Mantener fuera del repositorio y de los artefactos de CI los informes JSON con texto lógico del corpus real.
* Repetir los controles con cada cambio del verificador.

Las constantes duplicadas entre los tres ensayos, los `assert!` y `expect` de la escena, el pánico de `std::env::args()` con argumentos que no son UTF-8 y la lectura de rangos `/W` sin límite son aceptables en un ensayo sobre PDF propios, pero no deben pasar al código integrado.

### Revisiones

Tres rondas de `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy`. En la confirmación de la tercera ronda, las cuatro aprobaron sobre la ejecución `final-r3`. Sus observaciones bajas se corrigieron después y se volvieron a comprobar en `final-r4`: `/Parent` cíclico, operandos vacíos, tramos anidados, inclinación que conserva el tamaño, control de tramo vacío, mensaje sobrante del script y casos fijos de `licencias.py` con `python -O`.

### Revalidación del 2026-12-08

Los tres lockfiles de los ensayos actualizaron `serde_json` de 1.0.154 a 1.0.157 para atender RUSTSEC-2026-0649 y RUSTSEC-2026-0659. La ejecución `bash experiments/s0-5-escena-pdf/comprobar.sh actualizacion-serde-20261208` volvió a aprobar formato, Clippy, compilación, controles de PDF y segmentación. Las dos corridas produjeron los mismos 111 archivos. El registro local está en `target/spikes/s0-5-actualizacion-serde-20261208/comprobaciones.txt`.

`cargo-deny` 0.22.2 aprobó los avisos del ensayo `krilla`. En `escena` y `verificacion` señaló RUSTSEC-2026-0192 porque `ttf-parser` 0.25.1 dejó de mantenerse y no tiene una actualización corregida. El primer ensayo lo usa directamente y mediante `cosmic-text`; el verificador lo usa como dependencia directa. Ambas aplicaciones permanecen aisladas en `experiments/`. Antes de trasladar esas dependencias a producción se debe evaluar su sustitución y volver a auditar el árbol efectivo.

Se descargó el wheel oficial de Pillow 13.0.0 para CPython 3.13 y Windows x64 y se instaló en un entorno aislado con `--require-hashes`. La segmentación se repitió en ese entorno y `metrics.json` coincidió con la corrida anterior, con SHA-256 `BF7348F480B8BE218A8EB6796AAB199BBBF5287D6E9086F0A93F83A8C7B0E505`.

La repetición `fuentes-verificadas-20261208` aprobó nuevamente todos los controles después de exigir los hashes de las dos fuentes y sus dos avisos OFL. QA verificó sobre copias que la comprobación rechaza la ausencia o alteración de cada uno de los cuatro archivos.

### Pendiente

* Comprobar las licencias de los ensayos contra `deny.toml` antes de integrar las dependencias. Responsable: el coordinador.
* Registrar la URL inmutable del paquete de MSYS2 que contiene `pdftotext` y decidir si el verificador exige su SHA-256. Antes de usar xpdf en la CI de S6.5, decidir cómo se obtiene y se fija sin que aparezca en cachés o artefactos. Responsables: el coordinador y `typeset-export`.
* Decidir dónde se distribuyen los avisos de atribución de BSD, Unicode-3.0, Zlib y la OFL, porque la especificación no define un archivo de avisos de terceros. Responsable: el coordinador, con el usuario.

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
| PDF de `koharu-desktop` | Usa krilla con `raster-images` y escribe cada página como una sola imagen, sin texto | §6.6 exige texto vectorial buscable con fuentes incrustadas. S0.5 lo comprobó con el adaptador elegido | No se adopta |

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

La siguiente tarea planificada es [S1.2, bases SQLite y recursos inmutables](../../plan-de-trabajo.md#s12-bases-sqlite-y-recursos-inmutables). S0.5 y S0.6 quedan documentadas en este registro.
