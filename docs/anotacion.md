# Protocolo de anotación y formato del corpus (S2.4)

Cómo anotar un capítulo de referencia y qué archivos lo forman. `musubi export-annotations` produce la versión `1` del formato y [`musubi bench`](#medir) la lee.

> El corpus vive **fuera del repositorio**, en la carpeta que indica `MUSUBI_GOLDEN_DIR`. Cada capítulo se nombra solo con un **alias**. Ningún título, texto, imagen ni ruta de un capítulo privado llega al repositorio, a los pull requests ni a los informes.

Trabaja en una carpeta normal del equipo: ni sincronizada, como las de OneDrive, ni compartida con otras personas.

## Pasos

1. Importa el capítulo con `musubi run … --until ingest`. Sin esa opción las páginas llegarían con las cajas del detector, y la referencia no puede partir de lo que se va a medir. «Nuevo proyecto», en la aplicación, también vale, porque solo importa. Por lo mismo, no pulses «Detectar globos» en ese capítulo.
2. Anota sus páginas en Desktop con las [reglas de anotación](#reglas-de-anotación).
3. Exporta las anotaciones al corpus.
4. En una parte de las páginas, pinta la [máscara de texto y la de globos](#máscaras) con otro programa.
5. Declara en `manifest.json` qué páginas están terminadas y qué máscaras están revisadas.

```powershell
musubi export-annotations cap01.musubi --out <MUSUBI_GOLDEN_DIR>\calibration\cap-01 --alias cap-01 --split calibration
```

- `--alias`: de 1 a 64 caracteres entre letras sin tilde, cifras, `.`, `_` y `-`. No puede empezar por `.` ni `-`, acabar en `.`, llevar `..` ni ser un nombre reservado de Windows. No uses el título.
- `--split`: `calibration` o `evaluation`. Un capítulo entero va a una de las dos (§8).
- `--out`: una carpeta nueva o vacía. La orden no exporta dentro de un repositorio de Git, porque el guion podría acabar en un commit, ni dentro de un proyecto de Musubi. Tampoco sustituye archivos.
- El proyecto debe tener todas sus páginas importadas. La orden no lo modifica.
- `manifest.json` se escribe al final. Si la orden se interrumpe, la carpeta no tiene manifiesto y no se puede leer: borra lo que haya quedado y repite.

```text
<MUSUBI_GOLDEN_DIR>/
├── calibration/
│   └── <alias>/
│       ├── manifest.json
│       ├── pages/001.json …
│       ├── masks/001.png …      solo con text_mask.state = "reviewed"
│       └── balloons/001.png …   solo con balloon_mask.state = "reviewed"
└── evaluation/
    └── <alias>/ …
```

### Corregir una anotación ya exportada

La exportación es una copia: lo que cambies después en Desktop no llega al corpus. Para actualizarlo sin perder el manifiesto ni las máscaras:

1. Exporta otra vez a una carpeta temporal nueva, también fuera de cualquier repositorio.
2. Copia sobre el corpus solo los archivos de `pages/` de las páginas corregidas. El ID, el número y la huella no cambian mientras uses el mismo proyecto.
3. Revisa si `complete` y las máscaras de esas páginas siguen siendo correctos.
4. Borra la carpeta temporal: contiene otra copia del guion.

## Reglas de anotación

**La caja rodea el texto, no el globo.** Ajústala a los caracteres, con su furigana. La forma del globo se pinta aparte, en la [máscara de globos](#máscara-de-globos).

**El contorno es opcional y sigue el texto.** Sirve cuando está inclinado o curvado y la caja abarcaría mucho dibujo. Ninguna métrica lo usa todavía.

| Caso | Cómo anotarlo |
|------|---------------|
| **Globos unidos** | Una región por cada bloque de texto que se lee por separado, con su orden. |
| **Globo abierto o sin borde** | `DialogueBubble` o `ThoughtBubble`, con la caja ajustada al texto. |
| **Narración** | `NarrationBox`, tenga o no recuadro. |
| **Pensamiento o comentario escrito sobre el dibujo, sin globo** | `NarrationBox`. `DialogueBubble` y `ThoughtBubble` exigen un globo en su máscara. |
| **Onomatopeya** | `SfxFloating`. Si forma una sola pieza (`ドドドド`), una región. Si son trazos separados que se leen por separado, una por cada uno. |
| **Texto del escenario** | `BackgroundText`: carteles, pantallas, ropa. También el decorativo. |
| **Algo que parece texto y no lo es** | `Ignore`. |
| **Texto ilegible** | Su tipo normal y «No tiene texto». |
| **Orden dudoso** | En manga, de derecha a izquierda y de arriba abajo dentro de cada viñeta. Si dos órdenes valen igual, elige uno y repite el criterio en todo el capítulo. |

**Transcripción.** Escribe los caracteres y la puntuación tal como aparecen.

- No escribas el furigana.
- No imites las columnas ni las líneas con espacios o saltos. En inglés, separa las palabras con un solo espacio. Si una palabra se parte con un guion al final de la línea, conserva el guion y pon un espacio detrás: `SOME- THING`. Es lo que escribe el lector, porque la imagen no distingue una palabra partida de `WELL-KNOWN`.
- La medición compara el texto en Unicode NFC. En japonés no cuenta los espacios ni los saltos. En inglés, cada grupo de espacios, tabulaciones y saltos de línea equivale a un solo espacio, no se cuentan los del principio ni los del final, y un espacio de más o de menos entre palabras es un error. También lo es confundir mayúsculas y minúsculas: escribe las que se ven.
- No importa la forma de algunos signos: `…` equivale a `...`, las comillas y los apóstrofos curvos (`“ ” ‘ ’`) a los rectos y cada raya (`–`, `—`, `―`) a un guion. Los signos, las cifras y las letras de ancho completo equivalen a los normales (`！？` y `!?`), y los signos dobles, a sus partes (`⁉` y `!?`, `‼` y `!!`). Los dibujados, como `❗`, `❓` o `❝`, cuentan como `!`, `?` y `"`. Un signo que falta, sobra o es otro sí es un error.
- `〜` equivale a `～`. En japonés, `ー` no es una raya.
- Los símbolos como `♥`, `♪` o `★` no se comparan: puedes escribirlos o no. `○` sí cuenta, porque sustituye letras en un texto censurado.
- «No tiene texto» significa que lo has mirado y no hay nada que transcribir. Un campo vacío significa que falta hacerlo.

### Qué cuenta en cada medición (S3.6)

| Anotación | Efecto |
|-----------|--------|
| Página con `complete: false` | No entra en ninguna métrica |
| Región `Ignore` | No es una referencia: no cuenta en cobertura, orden ni clasificación. Si el detector la marca, es un falso positivo |
| Texto «No tiene texto», o que es solo símbolos | Cuenta en detección, clasificación y orden, pero no en OCR |
| Viñeta de una región y tratamiento de fondo | No los usa ninguna métrica. El anotador no los pide |
| Tipo de fondo | No se anota. La medición lo calcula con la regla del relleno plano (§6.4): es liso si más del 92 % del anillo que rodea el texto es uniforme. No distingue una trama de un degradado |

Las imágenes no se copian al corpus. La medición las busca por su huella (`image_sha256`) en los proyectos que se le indiquen.

## Máscaras

Se pintan en Krita, Photoshop o un programa similar, sobre la imagen exacta que guarda Musubi. Puede no coincidir en tamaño ni orientación con el archivo que importaste.

1. En Desktop, abre la página y pulsa **«Copiar ruta de la imagen»**, el icono que está abajo a la derecha junto al ID. En la CLI, `musubi inspect <proyecto> --page N` muestra su ruta dentro del proyecto: `pages/<ID de página>/assets/<huella>`.
2. Copia ese archivo fuera del proyecto y del repositorio, y añade `.png` a su nombre. No cambies nada dentro del proyecto: Musubi rechaza una imagen cuya huella no coincide.
3. Pinta en una capa nueva, sin recortar, girar ni cambiar el tamaño, y **sin suavizado de bordes**.
4. Guarda la máscara con el número de la página y declárala en el manifiesto.
5. Borra la copia de la imagen cuando termines sus dos máscaras.

La ruta copiada incluye el nombre de tu proyecto. Musubi pide a Windows que no la guarde en el historial del portapapeles ni la sincronice, pero otros programas pueden leerla mientras siga copiada.

Las dos máscaras son PNG en escala de grises de 8 bits, sin transparencia ni paleta, del tamaño exacto de la página.

### Máscara de texto

`masks/NNN.png`: `255` donde hay texto que se limpiaría, con el contorno de las letras, y `0` en todo lo demás. Mide D7.

- Pinta el texto de las regiones de diálogo, pensamiento y narración, con su furigana. No lo amplíes más allá de los trazos y su contorno.
- Si las letras llevan contorno, píntalo como parte del texto. Donde se confunda con el fondo, como un contorno blanco en un globo blanco, no pintes nada.
- No pintes onomatopeyas, texto del escenario ni dibujo. Musubi solo borra una onomatopeya si el editor lo acepta (D11), y esta medida no la incluye. D7 se mide, también en los textos sin globo, dentro de las cajas de diálogo, pensamiento y narración.
- Un valor intermedio se rechaza. Suele ser un borde suavizado.

### Máscara de globos

`balloons/NNN.png`: cada globo relleno con un gris distinto entre `1` y `255`, y `0` fuera. Mide la forma que calcula Musubi.

- Rellena solo el interior, también debajo del texto. Deja fuera la línea del borde. Incluye el hueco del rabillo si comunica con el globo. Es lo que calcula `bubble_seg` (§6.4).
- Los globos unidos llevan un gris cada uno. Sepáralos por la parte más estrecha de la unión.
- Hazlo en las páginas donde pintes la máscara de texto.
- El globo de cada región es el valor que más ocupa en su caja, también si es el `0`. Si Musubi dice que ningún globo ocupa la mayor parte de una caja y sí lo has pintado, la caja incluye demasiado fuera de él: ajústala en Desktop y vuelve a exportar esa página. Dos bloques de texto dentro de un mismo globo comparten gris.
- Todo diálogo y pensamiento necesita su globo. En uno abierto, pinta el espacio blanco que ocupa. De una narración con recuadro, pinta su interior; sin recuadro, se queda en `0`.
- Un gris que no corresponda a ninguna región de esos tres tipos se rechaza. Suele ser un borde suavizado.

### Estados

`text_mask` y `balloon_mask` llevan cada una su estado:

| `state` | `file` | Significado |
|---------|--------|-------------|
| `"todo"` | `null` | Falta hacerla. No entra en la medición |
| `"reviewed"` | `"masks/NNN.png"` o `"balloons/NNN.png"` | Revisada por una persona. Con todo a `0`, confirma que en la página no hay nada que marcar |
| `"not_applicable"` | `null` | Se decidió no medir esta página |

`complete` y las máscaras son independientes. `complete: true` declara terminadas las viñetas, las regiones, los tipos, el orden y los textos, y no admite textos sin transcribir, vacíos o solo con espacios, salvo en regiones `Ignore`. Una página puede estar completa y tener las máscaras en `todo`: eso no significa que no tenga texto.

## Formato

No se admiten campos desconocidos y no se puede omitir ninguno: si un dato no existe, se escribe `null`. La única excepción es `value`, que solo aparece en un texto transcrito y no puede ser `null`.

### `manifest.json`

```json
{
  "schema_version": 1,
  "alias": "cap-01",
  "split": "calibration",
  "source_language": "ja",
  "target_language": "es-419",
  "pages": [
    {
      "number": 1,
      "page_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
      "annotation_file": "pages/001.json",
      "image_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
      "work_size": { "width": 1654, "height": 2339 },
      "physical_size_pt": { "width": 396.96, "height": 561.36 },
      "resolution_origin": "declared",
      "complete": false,
      "text_mask": { "state": "todo", "file": null },
      "balloon_mask": { "state": "todo", "file": null }
    }
  ]
}
```

| Campo | Valores |
|-------|---------|
| `source_language` | `ja` o `en` |
| `target_language` | `es-419` o `es-ES` |
| `number` | Desde `1`, sin saltos |
| `page_id` | ULID de la página en su proyecto, sin repetir |
| `annotation_file` | `pages/<número>.json`, con ceros delante si se quiere |
| `image_sha256` | Huella de la imagen de trabajo, en minúsculas |
| `work_size` | Píxeles de trabajo |
| `physical_size_pt` | Puntos PDF |
| `resolution_origin` | `declared` si el archivo traía una resolución utilizable. `assumed` si no la traía o no servía, como 72 DPI en los dos ejes |
| `complete` | Lo declara quien anota. Se exporta `false` |

### `pages/NNN.json`

```json
{
  "schema_version": 1,
  "page_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
  "number": 1,
  "work_size": { "width": 1654, "height": 2339 },
  "physical_size_pt": { "width": 396.96, "height": 561.36 },
  "resolution_origin": "declared",
  "image_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
  "panels": [
    {
      "id": "01ARZ3NDEKTSV4RRFFQ69G5FB0",
      "reading_order": 1,
      "bbox": { "x": 100.0, "y": 50.0, "width": 700.0, "height": 600.0 },
      "polygon": null
    }
  ],
  "regions": [
    {
      "id": "01ARZ3NDEKTSV4RRFFQ69G5FAW",
      "panel_id": null,
      "reading_order": 1,
      "kind": "DialogueBubble",
      "background": null,
      "bbox": { "x": 120.0, "y": 80.0, "width": 90.0, "height": 150.0 },
      "polygon": null,
      "source_text": { "state": "set", "value": "こんにちは" }
    }
  ]
}
```

- Los siete primeros campos coinciden con los del manifiesto.
- **Coordenadas:** píxeles de `work_size` con origen arriba a la izquierda. Las cajas tienen área y caben en la página.
- **`polygon`:** `null` o de 3 a 1024 puntos `{ "x", "y" }` dentro de la caja, sin repetir el primero al final. Sus lados no se cruzan ni se tocan.
- **`reading_order`:** desde `1` y sin saltos, por separado en `panels` y en `regions`.
- **`panel_id`:** `null` o el `id` de una viñeta de la página.
- **`kind`:** `DialogueBubble`, `ThoughtBubble`, `NarrationBox`, `SfxFloating`, `BackgroundText` o `Ignore` (§4.3).
- **`background`:** `null`, `Label`, `Note` o `Ignore` (§2.4). Solo en regiones `BackgroundText`.
- **`source_text`:** `{ "state": "unset" }` si falta transcribirlo, `{ "state": "set", "value": "…" }` o `{ "state": "cleared" }` si se marcó «No tiene texto».

### Versión de la muestra

El lector calcula una huella con el contenido del manifiesto, las páginas y las máscaras revisadas. Cambia si cambia cualquiera de ellos. Los informes de `bench` la incluyen para saber con qué muestra se midió (§9).

### Límites al leer

Un corpus puede venir de otra persona. El lector rechaza enlaces y uniones, y cualquier archivo que no se llame como su página. Sus errores indican el archivo o la página y la posición, sin citar el contenido. Nadie más debe modificar la carpeta mientras se lee.

| Elemento | Máximo |
|----------|--------|
| Páginas de un capítulo | 2000 |
| Regiones de una página, y también viñetas | 2000 |
| Puntos de un contorno | 1024 |
| `manifest.json` y cada `pages/NNN.json` | 4 MiB |
| Todos los `pages/NNN.json` de un capítulo | 64 MiB |
| Cada máscara | 64 MiB, y 128 MiB descomprimida |

La exportación aplica los mismos límites antes de escribir.

## Variedad del corpus y permisos

Entre calibración y evaluación debe haber ejemplos de:

- fondos lisos y tramas;
- globos abiertos y globos unidos;
- onomatopeyas y texto del escenario;
- orden de lectura dudoso;
- páginas con las dos máscaras revisadas.

En el [registro del sprint](validacion/sprint-2.md) se anotan, sin títulos, rutas ni contenido:

1. Alias, partición, páginas, regiones y límites de cada muestra, y que está en `MUSUBI_GOLDEN_DIR`.
2. Quién puede revisar el piloto editorial (S6.7).
3. Qué se autoriza a usar en local y, por separado, qué texto y qué imágenes se pueden enviar a un proveedor (S5.6).

## Medir

`musubi bench` compara lo que calcula Musubi con las páginas que el manifiesto declara terminadas:

```powershell
cargo run --release --locked -p musubi-cli -- bench --dataset <corpus> --project <proyecto> --report <informe.json>
```

- `--dataset` es la carpeta que contiene `calibration/<alias>` y `evaluation/<alias>`, o la de un solo capítulo. Se comprueba que cada capítulo esté en su partición, que no se repitan los alias y que ninguna página con texto aparezca dos veces. Admite 100 capítulos, con 256 MiB de anotaciones en total, y no sigue enlaces.
- `--project` indica los proyectos de los que se exportaron las páginas. Se repite una vez por proyecto. Solo se leen sus páginas, aunque abrir uno creado con una versión anterior de Musubi puede actualizar su formato, como hace `inspect`.
- `--report` no puede quedar dentro del corpus ni de un proyecto, salvo en `exports`, y solo sustituye otro informe de `bench`.
- Cada capítulo se copia y se procesa en la carpeta temporal del usuario, que no puede estar en OneDrive. La copia se borra al terminar, también si se cancela con Ctrl+C. Si se pulsa dos veces, o el proceso se corta, queda una carpeta cuyo nombre empieza por `musubi-bench-`: contiene las páginas y hay que borrarla a mano. La siguiente medición avisa si queda alguna.

**Dos medidas.** Cada capítulo se procesa con el detector y otra vez con las cajas anotadas. Las métricas que terminan en `_with_reference_boxes` son de la segunda, donde una narración entra como texto fuera de un globo.

| Métrica | Cajas |
|---------|-------|
| Detección y clasificación | Del detector |
| Forma del globo y orden de lectura | Del detector, con lo que falta como error. Se informa también con las anotadas |
| Máscara de texto (D7) | Anotadas, dentro de cada caja y antes de dilatar |
| Lectura | Anotadas, para medir solo el lector. Se informa también con las del detector, y ahí un texto sin detectar es todo errores |

Las viñetas no se miden.

**El informe.** `groups` lleva un resultado por partición e idioma, que nunca se suman, y `chapters`, los recuentos de cada página. Incluye las versiones de los algoritmos, las huellas de los modelos y de la muestra y los segundos de cada capítulo, que en el primero de cada idioma incluyen cargar los modelos. Lleva el alias de cada capítulo y sus números de página, pero ni textos ni rutas ni nombres de archivo.

- `outcomes`: cada métrica con su numerador, su denominador y su objetivo. `met` es `null` si no tiene objetivo o no había nada que medir.
- `by_confidence`: qué se detectaría, o qué lecturas se darían por buenas, con otro umbral de confianza. Sirve para ajustarlos con la calibración. En la detección no baja de 0,30, el umbral con el que ya trabaja el detector.
- `wrongly_cleanable`: texto protegido y detecciones falsas que se clasifican como limpiables, y los píxeles que se borrarían en los que no dudan: los de su máscara de texto dentro de la de su globo, si las dos son aptas.
- `text_mask` separa los fondos lisos (`flat`) de los demás. `on_target` cuenta los textos que cumplen por sí solos los dos objetivos.
- `balloons.masks`: cuántas máscaras de globo son aptas para limpiar y cuántos píxeles de esas quedan fuera de su globo. La forma se mide con todas, también las provisionales.
- `failed_units`: unidades de cada etapa que fallaron o no se pudieron ejecutar; con las cajas anotadas, en `failed_units_with_reference_boxes`. Lo que les falta cuenta como error de Musubi, y la orden termina con 1.

Ajusta los umbrales solo con `calibration` y mide después con `evaluation`. Un resultado con páginas dibujadas no sustituye al de capítulos reales.
