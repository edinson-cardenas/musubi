# MUSUBI — Especificación Técnica y Contexto de Desarrollo

> **Versión:** 2.3 · **Fecha:** 2026-12-01, actualizada el 2026-12-03 con la decisión de S0.5, el 2026-12-23 con D8, el 2026-12-30 con D9 y el 2026-12-31 con D10 y D11 · **Estado:** borrador de especificación
>
> Esta es la especificación de Musubi para el equipo editorial y de desarrollo. Las reglas **DEBE / NUNCA** y las decisiones confirmadas (§11.1) rigen la implementación. Las decisiones y validaciones pendientes tienen la evidencia esperada en §11.2. El [plan de trabajo](plan-de-trabajo.md) mantiene la secuencia de implementación, sus dependencias y sus criterios de cierre.

| Para consultar | Sección |
|----------------|---------|
| Motivos de las correcciones | [§0 Justificación de la revisión](#0-justificación-de-la-revisión-23) |
| Producto, alcance y reglas editoriales | [§1 Visión](#1-visión-y-propósito) y [§2 Reglas editoriales](#2-reglas-editoriales-obligatorias) |
| Límites de los módulos y contrato de persistencia | [§3 Arquitectura](#3-arquitectura-del-monorepo-cargo-workspace) y [§4 Modelo de datos](#4-modelo-de-datos) |
| Procesamiento, revisión y exportación | [§5 Pipeline](#5-pipeline) y [§6 Especificación por módulo](#6-especificación-por-módulo) |
| Cómo se evalúa y qué está decidido | [§9 Calidad y métricas](#9-calidad-y-métricas), [§11 Decisiones](#11-decisiones) y [plan de trabajo](plan-de-trabajo.md) |

---

## 0. Justificación de la revisión 2.3

| Inconsistencia detectada | Resolución y motivo |
|---------------------------|--------------------|
| Borrar un valor opcional eliminaba su procedencia y la redetección podía retirar regiones con trabajo editorial. | Registrar el descarte humano como estado y conservar regiones y notas con decisiones editoriales. Así, reprocesar no restaura lo que el editor retiró ni pierde su historial (§4). |
| La exportación confiaba en `Approved` aunque sus dependencias pudieran cambiar. | Vincular la aprobación a la revisión efectiva y exportar desde una instantánea fija. Esto impide publicar texto, arte retocado o posiciones que el editor no vio (§4.4, §6.6). |
| Los cambios se trataban como locales aunque la biblia, el guion completo y la numeración de notas se compartían. | Declarar las entradas y el alcance de cada etapa. Una edición conserva el trabajo vigente y vuelve a calcular todo lo que dependa del cambio (§5.1). |
| La pasada A heredaba la regla de IDs exactos de la B y el ejemplo referenciaba a un personaje ausente. | Validar referencias por pasada y usar ejemplos coherentes. Separar el glosario aplicado de las propuestas evita que una respuesta remota altere otros capítulos (§6.5 y Apéndice A). |
| Una elipse de baja confianza podía habilitar la limpieza y D7 no tenía una medida para la máscara de texto. | Proteger automáticamente las zonas de arte, reservar las máscaras provisionales para la vista previa y medir directamente la máscara de texto (§6.4, §9). |
| El canvas recibía líneas y el navegador volvía a componer los glifos. | Compartir una escena compuesta en Rust y comprobar geometría y texto buscable en el PDF antes de fijar el adaptador de exportación (§6.6). |
| La reanudación por página no describía la biblia, los lotes LLM ni las escrituras repartidas entre SQLite y archivos. | Confirmar por unidad de trabajo, publicar recursos antes de registrarlos y comprobar la revisión al aplicar resultados. Esto limita la pérdida tras un fallo y evita que una respuesta tardía pise una edición (§4.5, §5). |
| El calendario, los criterios de cierre y las decisiones técnicas estaban mezclados con la especificación. | Mantener el [plan de trabajo](plan-de-trabajo.md) como registro operativo y dejar los contratos en esta especificación. |

---

## 1. Visión y propósito

**Musubi** (結び — *unión, vínculo*) es una aplicación de escritorio Open Source en **Rust** para optimizar la traducción y maquetación editorial de manga, manhwa y novelas ligeras, con independencia de su origen o procedencia.

* **Modelo operativo — Human-in-the-Loop:** la IA hace ingesta, detección, clasificación, OCR, limpieza de globos, traducción contextual y pre-maquetación. El editor humano revisa el guion, corrige cajas y etiquetas en un canvas y aprueba las notas culturales antes de exportar. **Toda salida automática es una propuesta; ninguna exportación final se genera sin aprobación humana.** Sin ella solo se permiten borradores con marca de agua (§6.6).
* **Herramientas para cualquiera:** Musubi es de código abierto y busca que cualquier persona con ganas de trabajar tenga con qué hacerlo. Cada una elige qué servicio o modelo usa (D9). Decisión del usuario del 2026-12-30. Sirve para cualquier manga, también para adultos: Musubi no juzga ni filtra el contenido de una obra. El límite es el material que sexualice a menores, también dibujado o con personajes que lo parezcan, sea cual sea la edad que declare la obra. Ese uso queda fuera de lo que el proyecto admite, con cualquier proveedor o modelo (D10, decisión del usuario del 2026-12-31). En la práctica, las funciones obligatorias funcionan sin GPU dedicada y el trabajo a mano no exige cuenta.
* **Alcance por fases:**
  * **Fase 1 (MVP):** Manga (~25 páginas por capítulo) + CLI + Editor Desktop.
  * **Fase 2:** Manhwa / Webtoon (*Smart-Slicer* vertical, lectura arriba→abajo, a color) y OCR coreano.
  * **Fase 3:** Novelas ligeras (EPUB/TXT, traducción por capítulos con memoria de serie).

### 1.1 No-objetivos del MVP

* No borra ni redibuja por su cuenta SFX ni texto escrito sobre el dibujo: el editor lo acepta en cada caso (D11, §6.4). El texto de fondo no se borra (§2.4).
* No quita por su cuenta marcas de agua, sellos ni defectos del escaneo, como polvo o pliegues. El editor puede borrarlos a mano con los parches de §6.4, y responde de tener derecho a hacerlo: el repositorio lo advierte (decisión del usuario del 2026-12-31).
* No ofrece funciones para quitar firmas o créditos de autoría, ni para reconstruir zonas censuradas. Musubi no reconoce qué hay en la zona que marca el editor, así que no puede impedirlo.
* La traducción automática requiere un servicio con clave propia o un servidor de modelos en el propio equipo, como Ollama (D10, §6.5). Musubi no incluye ni ejecuta un modelo de lenguaje en el MVP. El uso con la cuenta de un servicio llega después (D9). La edición manual se puede hacer sin conexión (§6.5).
* No genera PDF/X certificado para imprenta en el MVP (ver §6.6).

### 1.2 Restricciones
* **Plataformas:**
  * Windows 10/11 x64 (`x86_64-pc-windows-msvc`): objetivo inicial.
  * macOS 13.4+ **solo Apple Silicon** (`aarch64-apple-darwin`): futuro.
  * Linux x64: futuro.
* Todo `crates/*` DEBE mantener una ruta de compilación en CPU para las tres plataformas. La CI empieza en Windows y amplía la matriz antes de cerrar la Fase 1. La distribución de Desktop para macOS y Linux queda para después. Los condicionales de plataforma se concentran en los adaptadores de inferencia y Desktop. `musubi-agents` puede seleccionar por plataforma el backend de credenciales para ofrecer la misma interfaz a CLI y Desktop.
* La GPU acelera, pero nunca es un requisito: toda función obligatoria tiene una ruta en CPU (D9).

---

## 2. Reglas editoriales obligatorias

Para las decisiones lingüísticas se aplica, en este orden, la guía efectiva del capítulo, el glosario vigente de la serie y las reglas por defecto. El capítulo hereda su `StyleGuide` de la serie y puede definir el destino editorial y las variantes permitidas. La protección del arte y la aprobación humana son reglas del producto.

### 2.1 Idiomas
* **Origen:** japonés (`ja`) e inglés (`en`) en la Fase 1; coreano (`ko`) en la Fase 2.
* **Destino:** español latinoamericano neutro editorial (`es-419`, por defecto) y español de España (`es-ES`, por proyecto).
* Diferencias que el prompt DEBE respetar:
  * `es-419`: *ustedes* para la 2.ª persona del plural, léxico neutro, sin voseo ni regionalismos.
  * `es-ES`: *vosotros/vosotras* para el trato plural informal y *ustedes* para el formal, con léxico peninsular.

### 2.2 Honoríficos
* Se conservan en forma romanizada (Hepburn sin macrones por defecto: `senpai`, `kohai`, `onii-chan`), unidos al nombre con guion: `Tanaka-san`, `Ji-woo-ssi`.
* **Japonés (sufijos):** `-san`, `-kun`, `-chan`, `-sama`, `-senpai`, `-kohai`, `-sensei`, `-dono`, `-tan`.
* **Coreano (sufijos):** `-ssi`, `-nim`, `-ah/-ya`.
* **Coreano (vocativos/sustantivos):** `oppa`, `hyung`, `noona`, `unnie`, `sunbae`, `hoobae`.
* Sin cursiva por defecto (configurable).
* **NUNCA** se traducen ni se eliminan, salvo que la guía de estilo del proyecto lo pida explícitamente.
* Cuando un honorífico se usa solo como sustantivo o vocativo, va en minúscula (`¡Llegas tarde, senpai!`), salvo a comienzo de frase (`¡Senpai!`). Configurable por serie en la `StyleGuide` (D3).

### 2.3 Onomatopeyas (SFX)
* **NUNCA** se borran ni se redibujan sin que el editor lo acepte en esa onomatopeya (D11, §6.4). Por defecto, el dibujo queda intacto.
* Mientras no se acepte, se coloca una etiqueta con la traducción breve, en **MAYÚSCULAS**, en la zona libre adyacente (`sfx_anchor`), con fuente estilizada y contorno contrastante. Si hay un estilo sugerido (D8), se aplica a la etiqueta.
* Si se acepta, la traducción ocupa el lugar de la onomatopeya original, también breve y en mayúsculas. La imagen de origen se conserva y la decisión se puede deshacer.
* Una SFX que se repite (`ドドドド`) se traduce una sola vez, con la repetición expresada en la etiqueta (`¡BUM BUM BUM!`).

### 2.4 Texto de fondo (`BackgroundText`)
Carteles, letreros, pantallas o pizarras dentro del arte. **No se limpian.** Según la guía de estilo:
* se traducen con una etiqueta pequeña tipo SFX, o
* se traducen con N. del T. si son relevantes para la trama, o
* se ignoran.

Por defecto, se propone etiqueta si el texto es relevante y descarte si es decorativo. Solo un descarte confirmado por el editor excluye la región de la revisión final.

### 2.5 Notas culturales (N. del T.)
* Se generan para conceptos culturales, comida, festividades, juegos de palabras (*dajare*) y modismos sin equivalente.
* Se publica una nota por término normalizado y capítulo. La llamada se vincula a la primera aparición elegible en el guion traducido, según página y `reading_order`. El pipeline resuelve las propuestas de todos los lotes al cerrar la pasada B. Si no puede ubicar la primera aparición o dos decisiones humanas entran en conflicto, conserva los registros y pide resolución editorial (§4.4).
* Longitud máxima por defecto: 220 caracteres. Debe empezar por `N. del T.:`.
* En el globo, el término lleva `*` si hay una sola nota local incluida en la página. Con dos o más, lleva un número que empieza en `1` en cada página. La serie puede agrupar las notas al final del capítulo con numeración corrida (D5). En modo por página, una nota trasladada al final usa llamadas `C1`, `C2`… para distinguirlas de las locales. Para `BackgroundText` tratado como nota, el cintillo identifica el origen por página y región, sin insertar un marcador sobre el arte.
* La pasada B devuelve el término y su ocurrencia en un campo estructurado (Apéndice A). `typeset` inserta la llamada en la presentación. El texto editable conserva cualquier asterisco literal. Las notas incluidas, pendientes o aprobadas, forman parte de la escena de revisión y del borrador. El editor ve su estado. Aprobar una nota con el mismo contenido y colocación conserva la numeración. Excluirla o moverla sí puede cambiarla (§5.1).
* Si se agota el espacio de la página, la nota se marca `overflow` para revisión humana: no se reduce la fuente por debajo del mínimo.
* Toda nota incluida en una exportación final debe tener una aprobación vigente.

### 2.6 Ortotipografía española
* Signos de apertura obligatorios: `¿?` y `¡!`.
* Puntos suspensivos con el carácter único `…`, sin espacio previo.
* Raya (`—`) para incisos. Comillas según la guía (por defecto « » con “ ” anidadas).
* Las mayúsculas llevan tilde (`ÁÉÍÓÚ`).
* **Cobertura de glifos:** al importar una fuente se DEBE verificar que tenga `ÁÉÍÓÚÜÑáéíóúüñ¿¡«»“”—…*-`, además del alfabeto básico, las cifras y la puntuación. Muchas fuentes de rotulación de cómic no la tienen y deben rechazarse o marcarse.
* Énfasis con negrita (no con mayúsculas sostenidas, salvo gritos).

---

## 3. Arquitectura del monorepo (Cargo Workspace)

```text
musubi/
├── Cargo.toml                 # [workspace] resolver = "3"; [workspace.package] edition = "2024"
├── Cargo.lock                 # versionado para CLI y Desktop
├── LICENSE-MIT, LICENSE-APACHE
├── deny.toml                  # cargo-deny: licencias permitidas
├── rust-toolchain.toml        # versión de Rust fijada (MSRV)
├── .github/workflows/         # CI: Windows primero → matriz Win/macOS-arm64/Linux
├── contexto.md
├── plan-de-trabajo.md
├── models/
│   ├── manifest.toml          # versionado: URL, SHA-256 y versión de cada artefacto
│   └── downloads/             # ignorado por Git; lo administran `musubi init-models` y Desktop
├── prompts/                   # versionados con semver; la versión queda guardada en cada traducción
│   ├── bible_v1.md            # pasada A (biblia del capítulo)
│   ├── translate_es_419_v1.md
│   ├── translate_es_es_v1.md
│   └── schemas/               # JSON Schemas de entrada/salida (Apéndice A)
├── fonts/                     # fuentes de rotulación y manifiesto de licencias
├── crates/
│   ├── musubi-domain/         # tipos puros, errores, traits. SIN I/O
│   ├── musubi-store/          # SQLite (rusqlite) + almacenamiento de imágenes en disco
│   ├── musubi-ingest/         # PDF/imágenes → páginas normalizadas; Smart-Slicer (Fase 2)
│   ├── musubi-vision/         # ONNX (ort): detección, globos, clasificación, viñetas, OCR, limpieza, sfx_anchor
│   ├── musubi-agents/         # proveedores LLM, biblia del capítulo, traducción, glosario
│   ├── musubi-typeset/        # shaping (cosmic-text), cortador de líneas, etiquetas SFX, cintillo de notas, exportación
│   ├── musubi-pipeline/       # orquestación de etapas, caché, reanudación, progreso, cancelación e instalación de modelos
│   └── musubi-cli/            # clap: pruebas end-to-end y benchmarking
└── apps/
    └── musubi-desktop/        # Tauri v2 + React + TypeScript + react-konva
```

### 3.1 Reglas de dependencias
```
domain  ←  store, ingest, vision, agents, typeset
store, ingest, vision, agents, typeset  ←  pipeline
pipeline (+ store)  ←  cli, desktop
```
* `musubi-domain` no depende de ningún crate interno.
* Los crates de etapa (`ingest`, `vision`, `agents`, `typeset`) **no** dependen de `store` ni entre sí: reciben y devuelven tipos del dominio.
* `pipeline` conecta las etapas mediante sus tipos de entrada y salida. Por ejemplo, pasa a `translate` el `max_chars` que calculó `typeset`.
* Ningún crate de `crates/*` depende de Tauri.

### 3.2 Convenciones transversales
* **Errores:** `thiserror` en las librerías y `anyhow` solo en los binarios.
* **Logs:** `tracing`, con un *span* por capítulo, página y etapa.
* **Concurrencia:**
  * `agents`, `pipeline` y Desktop usan `tokio` según su necesidad. `pipeline` expone un punto de entrada bloqueante para la CLI y uno asíncrono para Desktop que reutilizan la misma orquestación. El ejecutor bloqueante se crea en el arranque de la CLI, fuera del runtime de Desktop.
  * Visión, layout, E/S de archivos y SQLite se ejecutan fuera de los trabajadores asíncronos. El pipeline limita tareas de CPU y páginas en vuelo. Debe evitar combinar grupos de hilos sin límite con el paralelismo interno del motor ONNX.
* **Memoria:** ingesta, procesamiento y exportación leen las imágenes por páginas con concurrencia acotada. Una página JIS B5 a 300 DPI en RGBA ocupa unos 26 MB. La prueba de exportación mide también el máximo de memoria retenida por el adaptador PDF.

---

## 4. Modelo de datos

### 4.1 Jerarquía
`Series` aporta el glosario, los personajes y la guía de estilo a uno o más capítulos. Cada `Chapter` es un proyecto de trabajo con páginas. Una `Page` contiene viñetas y regiones de texto. Cada `TextRegion` pertenece siempre a una página y puede asociarse a una viñeta de esa página.

La serie conserva la memoria entre capítulos. Cada ejecución lee una versión fija de los datos aplicados de la serie (§4.5).

### 4.2 Convenciones
* **IDs:** ULID estables (`RegionId`, `PageId`…). Nunca se usan índices posicionales como identidad.
* **Coordenadas:**
  * Píxeles `f32` en el espacio de la imagen de trabajo de la página, con origen arriba a la izquierda.
  * Se guardan las dimensiones de trabajo en píxeles y el tamaño físico de la página en puntos PDF. De ambos se deriva la conversión por eje. Reducir la resolución de una imagen exportada no cambia el tamaño físico ni mueve sus rótulos.
  * Polígono opcional además de la `bbox`.
* **Máscaras:** PNG de 1 bit en disco, con referencia y huella en SQLite. Se registra si la máscara cubre toda la página o un recorte con origen y tamaño. Las imágenes y las máscaras **nunca** se guardan dentro de la base de datos. El corpus externo de evaluación (S2.4) usa PNG en gris de 8 bits con estado explícito (`reviewed`, `todo` o `not_applicable`): la máscara de texto solo con `0` y `255`, y la de globos con un gris distinto por globo, según [docs/anotacion.md](docs/anotacion.md) (decisiones del usuario del 2026-12-29).

### 4.3 Tipos centrales (esbozo)

```rust
pub enum RegionKind {
    DialogueBubble, ThoughtBubble, NarrationBox,   // se limpian y se rotulan; sin globo, según `redraw`
    SfxFloating,                                   // etiqueta en ancla, o se redibuja según `redraw`
    BackgroundText,                                // no se limpia; etiqueta en ancla
    Ignore,                                        // descartada por el editor
}

pub enum Provenance { Model, Heuristic, Llm, Human }

pub struct Tracked<T> {
    pub value: T,
    pub provenance: Provenance,
    pub confidence: Option<f32>,
    pub input_hash: Option<Hash>,
}
// Con procedencia Llm se guarda también qué proveedor y modelo hizo la propuesta (D10).

pub enum OptionalField<T> {
    Unset,
    Set(Tracked<T>),
    ClearedByHuman { input_hash: Option<Hash> },
}

// El progreso, la aprobación y las incidencias se evalúan por separado.
pub enum Stage { Detected, Recognized, Translated, Typeset }
pub enum Review {
    Pending,
    Reviewed,
    Approved { revision: Hash },
}

pub enum Issue {
    LowKindConfidence, LowOcrConfidence,
    MissingBubbleMask, MissingTextMask, ProtectedArtOverlap, InpaintFailed,
    RedrawSuggested,                               // aviso de D11: no impide publicar
    NoSfxAnchor, Overflow, MissingGlyph, LayoutCollision,
    TranslationFailed, StaleTranslation, StaleHumanField, RegionConflict, NoteConflict,
    Flag(LlmFlag),
}

pub enum BackgroundTreatment { Label, Note, Ignore }   // §2.4

pub enum Redraw { Redraw, Keep }                       // D11, §6.4

pub struct RegionGeometry {
    pub bbox: Rect,
    pub polygon: Option<Vec<Point>>,
}

pub struct TextRegion {
    pub id: RegionId,
    pub page_id: PageId,
    pub panel_id: OptionalField<PanelId>,
    pub geometry: Tracked<RegionGeometry>,
    pub kind: Tracked<RegionKind>,
    pub background: OptionalField<BackgroundTreatment>,
    pub text_mask: OptionalField<MaskRef>,        // recurso, cobertura (página o recorte) y aptitud
    pub bubble_mask: OptionalField<MaskRef>,
    pub redraw: OptionalField<Redraw>,            // solo la decide el editor (D11); despejada = sin decidir
    pub reading_order: u32,                       // ordinal derivado en la página
    pub source_text: OptionalField<String>,
    pub translation: OptionalField<String>,
    pub speaker: OptionalField<CharacterId>,
    pub register: OptionalField<Register>,
    pub sfx_anchor: OptionalField<Point>,
    pub lettering: LetteringStyle,                // estilo de rotulación (D8, desde S6.8)
    pub review: Review,                           // `Stage` se deriva de las salidas vigentes
    pub issues: BTreeSet<Issue>,
}

// Cada rasgo se propone y se protege por separado. `Unset` usa la guía.
pub struct LetteringStyle {
    pub font: OptionalField<FontFace>,
    pub size: OptionalField<FontSizePt>,
    pub fill: OptionalField<Color>,
    pub outline: OptionalField<Outline>,          // color y grosor, o sin contorno
    pub emphasis: OptionalField<TextStyle>,       // negrita y cursiva
    pub align: OptionalField<Align>,
    pub rotation: OptionalField<RotationDeg>,
}

pub struct CulturalNote {
    pub id: NoteId,
    pub origin_region_id: RegionId,
    pub term: Tracked<String>,
    pub explanation: Tracked<String>,
    pub anchor: Tracked<NoteAnchor>,
    pub disposition: Tracked<NoteDisposition>,
    pub destination_override: OptionalField<NoteDestination>,
    pub review: Review,
    pub overflow: bool,
    pub collision: bool,
}

pub enum NoteAnchor {
    Text { region_id: RegionId, text_hash: Hash, byte_range: std::ops::Range<usize> },
    Background { region_id: RegionId },
}

pub enum NoteDisposition { Candidate, Included, Excluded }
pub enum NoteDestination { Page, ChapterEnd }

pub struct CleanPatch {
    pub id: PatchId,
    pub page_id: PageId,
    pub source_hash: Hash,
    pub mask: MaskRef,
    pub action: PatchAction,                       // Restore | Paint(AssetRef)
}
```

Las viñetas (`Panel`) también llevan geometría `Tracked`. Cada página conserva las secuencias de IDs de regiones y viñetas que haya fijado el editor. El ordinal es derivado y se puede renumerar al insertar elementos, respetando esas secuencias. Se guarda también cualquier ajuste humano a la posición de la banda de notas y, desde S6.2, el tamaño común de los diálogos, con su procedencia y si está fijado (§6.6).

Las notas pertenecen al capítulo y conservan la región que originó la propuesta, aunque su llamada termine en otra. El MVP admite una llamada de nota por región. Si dos términos compiten por ella, el editor decide cuál incluir o dónde colocar la otra.

El progreso `Stage` es una vista de las salidas vigentes y no se guarda en la región. La frescura, el fallo o la omisión de cada unidad de trabajo se guardan por separado (§5). Las máscaras se referencian con `MaskRef`, que registra el recurso, su cobertura (página completa o recorte con origen y tamaño, §4.2) y su aptitud. Los campos editoriales solo cambian mediante propuestas de etapa o acciones del editor: el dominio no permite asignarlos directamente.

### 4.4 Protección de las ediciones humanas

**Ediciones humanas.** Una etapa automática NUNCA sobrescribe un valor `Human` ni un `ClearedByHuman`. `Unset` significa que una etapa puede proponer un valor. Despejar un campo registra la intención del editor aunque ya estuviera vacío. Solo una acción explícita del editor vuelve a habilitar las propuestas en ese campo. Al reactivarlas, un valor humano sigue visible hasta que una propuesta automática lo reemplace, también en los campos obligatorios como la geometría o el tipo. El estado anterior queda en el historial. Solo el editor puede marcar una región como `Ignore`.

**Cambios en las entradas.** Una corrección del texto fuente puede dejar obsoleta una traducción. La automática se conserva como referencia con `StaleTranslation` hasta reemplazarla o adoptarla explícitamente. Adoptarla es una decisión editorial: el valor pasa a ser `Human` y el historial conserva la propuesta original. Se conserva toda decisión humana, incluido un descarte, y se marca `StaleHumanField` si cambia una entrada de la que depende. Al confirmarla o editarla, se actualiza la huella de sus entradas y se registra la acción. La decisión de redibujar tiene una excepción para los cambios del propio editor (D11, §6.4).

**Aprobación.** La acción editorial guarda la revisión de lo que el editor comprobó. La revisión de región incorpora sus entradas editoriales, la escena visible de la región y la huella de la base de arte de su página. La revisión de nota incorpora contenido, anclaje, llamada y posición de presentación. Un cambio de esos elementos o de la vigencia de sus entradas devuelve a `Pending` los elementos afectados. La aprobación de una nota con la misma presentación no cambia la revisión de la región. La aprobación de región y de nota son independientes. Una página sin regiones publicables requiere una confirmación explícita «sin rotulación» ligada a su revisión.

Un elemento cuyas entradas editoriales cambian vuelve a `Pending` en la misma confirmación. Los demás elementos de la página conservan su aprobación mientras la escena está obsoleta, pero no es válida para exportar. Al recomponer la escena se recalcula su revisión: si coincide, la aprobación vuelve a valer; si no, pasan a `Pending`. Deshacer una edición recupera la aprobación anterior con esa misma regla, solo si la revisión calculada es idéntica a la aprobada. Decisión del usuario del 2026-12-22.

Aprobar una región confirma una lectura dudosa (`LowOcrConfidence`) si la región tiene traducción o si el editor la despejó a propósito. En los demás casos, como una SFX que quedó fuera de la traducción, la duda sigue en la cola hasta que el editor confirme o corrija el texto fuente. Despejarlo no confirma la lectura. Una duda de tipo que impide limpiar (`LowKindConfidence`, §5) no se confirma al aprobar: hay que confirmar o corregir el tipo, o decidir si el texto se redibuja (D11, §6.4). Una traducción despejada por el editor y aprobada se publica vacía; una vacía porque falló la traducción sigue bloqueando. Decisiones del usuario del 2026-12-24 y, para D11, del 2026-12-31.

Aprobar una región confirma también su traducción automática frente a cambios en el texto de otras regiones: esos cambios dejan obsoleto el lote para futuros relanzamientos, pero no retiran la aprobación ni impiden exportar esa región. Un cambio del glosario aplicado, la biblia, la guía lingüística o el idioma de destino sí marca `StaleTranslation` en las traducciones automáticas afectadas y retira su aprobación. Una decisión humana de traducción no queda obsoleta por el glosario, la biblia ni la guía. Aprobar de nuevo una traducción automática marcada como obsoleta cuenta como aceptarla y basta para la exportación final: conserva la marca y su procedencia automática, y otro cambio de contexto vuelve a retirar la aprobación. El término y la explicación automáticos de una nota siguen la misma regla: un cambio de ese contexto los deja obsoletos y retira la aprobación de la nota. Los personajes de la serie no cuentan por sí mismos: llegan a la traducción a través de la biblia (§6.5), así que solo retiran aprobaciones si la biblia se relanza y su contenido cambia. Decisiones del usuario del 2026-12-22 y el 2026-12-23.

**Reconciliación al redetectar.** Identificar fusiones, divisiones y regiones descartadas antes del emparejamiento ordinario. Para las demás detecciones, usar IoU (área de intersección dividida por el área de unión), con umbral inicial de 0.5. El emparejamiento es uno a uno, de mayor a menor IoU, con desempate estable por ID y posición en la página.
1. **Emparejada:** conserva su `RegionId`; solo se actualizan los campos no humanos.
2. **Detección nueva sin pareja:** recibe un ULID nuevo.
3. **Región existente sin pareja:**
   * una propuesta sin intervención editorial se archiva con su ID;
   * una región con una edición, posición fijada, descarte de campo, aprobación o nota editada se conserva y recibe `RegionConflict`.
4. Una región marcada `Ignore` por el editor se conserva incluso si deja de detectarse y absorbe coincidencias inequívocas. Una coincidencia que también abarca otra región se presenta como conflicto.
5. Una fusión o división con intervención editorial conserva las regiones e IDs afectados. Las detecciones nuevas quedan como propuestas de reconciliación hasta que el editor resuelva el conflicto.

El mismo criterio se aplica a las viñetas. Una viñeta archivada por el editor se conserva como descartada y absorbe las detecciones que coinciden con ella (mismos umbrales que una región `Ignore`); restaurarla retira el descarte. Si la detección también solapa viñetas activas, se compara el IoU: una activa solo se impone si alcanza el umbral de emparejamiento (0.5) y supera a la descartada; entonces el descarte no interviene y se aplica la reconciliación ordinaria. Si alcanza el umbral y empata, es conflicto. En los demás casos la detección se absorbe sin conflicto. Así, repetir las mismas detecciones no recupera una viñeta descartada, salvo que dos de ellas se superpongan entre sí con un IoU de al menos 0.5; el detector debe eliminar esos duplicados (Sprint 3). Las viñetas que archiva una etapa, la aceptación de detecciones o deshacer una creación no quedan descartadas. Decisiones del usuario del 2026-12-22 y el 2026-12-23; el conflicto en caso de empate es una precisión de implementación.

Una región archivada por el editor queda descartada con las mismas reglas que una viñeta: un texto borrado no vuelve al repetir la detección de su página, aunque cambie el modelo. Restaurarla o deshacer el borrado retira el descarte. Una región `Ignore` activa no compite por IoU con una descartada, porque las dos son descartes del editor. Tampoco quedan descartadas las regiones que archiva una etapa, la aceptación de detecciones o deshacer una creación. Si la región está en conflicto con dos o más detecciones pendientes que coinciden con ella, es decir, si el detector la había dividido, borrarla no la descarta: al repetir la detección aparecen los textos que encontró dentro. Los que choquen todavía con otra región siguen en conflicto con ella. Con una sola, es el mismo texto y queda descartada. Decisiones del usuario del 2026-12-31; en las viñetas no cambia nada. Como precisión de implementación, borrar una región dibujada por el editor en una página que aún no se ha detectado no la descarta, a diferencia de una viñeta: no hay ninguna detección que repetir, y la primera puede encontrar ese texto. Rehacer un borrado repone lo que hizo el original.

Como precisión de implementación, lo absorbido se decide con la última caja de la región borrada, no con la que propuso el detector. Si el editor la cambió mucho antes de borrarla, la detección puede no coincidir y el texto vuelve. Si una detección coincide a la vez con una descartada y con una `Ignore`, la absorbe la descartada sin conflicto.

Resolver un conflicto es un comando editorial: se guarda en el historial y se puede deshacer. La detección automática del conflicto no se deshace. Decisión del usuario del 2026-12-22. Restaurar un elemento archivado se registra en el historial, pero no entra en la pila de deshacer: se revierte archivándolo de nuevo. Decisión del usuario del 2026-12-22.

Hay división cuando dos o más detecciones tienen al menos la mitad de su área dentro de una región intervenida, y fusión cuando una detección cubre al menos la mitad de dos o más regiones, alguna de ellas intervenida. Sin intervención se aplica el emparejamiento ordinario. Este umbral de cobertura (0.5) es provisional y se calibra en el Sprint 3 con el corpus anotado. Cuentan como intervención:
* un campo humano o despejado;
* una posición fijada en la secuencia;
* una revisión distinta de `Pending`, aunque la aprobación esté obsoleta;
* una nota editada o revisada;
* en las viñetas, una región asociada por el editor.

Un valor humano liberado para aceptar propuestas no cuenta. Decisión del usuario del 2026-12-18.

Los umbrales son inclusivos. Una región `Ignore` absorbe una detección con IoU de al menos 0.5 o que tiene al menos la mitad de su área dentro de la región descartada. Una detección que envuelve la región descartada y la desborda no se absorbe. La reconciliación no cambia la revisión de una región emparejada: la vigencia de su aprobación la decide la invalidación de §5.1.

Precisiones de implementación de S1.3: como `Panel` no tiene `Review` ni `Issue` en §4.3, la intervención de una viñeta son su geometría humana, su posición fijada y una asociación humana de región. Una detección libre que solapa una región conservada en conflicto o una detección pendiente de un conflicto se une a ese conflicto como propuesta pendiente, en lugar de crear un duplicado, y hereda sus motivos al agruparse. Una región cuyo tipo visible es `Ignore` sigue siendo un descarte aunque se hayan reactivado propuestas en ese campo; el descarte solo deja de aplicar si una propuesta o el editor cambian el tipo.

**Notas.** Para deduplicar se usa una clave de término normalizada (Unicode NFC, comparación sin distinción de mayúsculas y espacios unificados). Si el resultado automático es inequívoco, el pipeline activa una sola nota en la primera aparición elegible y conserva las alternativas como candidatas. La exclusión editorial se guarda por capítulo y término normalizado y evita que un lote posterior vuelva a incluir la nota con otro ID. Se conservan el contenido, anclaje y selección que el editor haya fijado. Un anclaje incompatible con el texto vigente, una disputa sobre la primera aparición o dos notas humanas incompatibles requieren resolver `NoteConflict`. El editor puede elegir, reubicar, excluir o restaurar una nota conservando el historial.

**Limpieza.** La imagen limpia es un derivado regenerable. El orden de aplicación de los `CleanPatch` es el de sus comandos persistidos. `Restore` recupera píxeles de la imagen de origen. Si cambia esa imagen o su sistema de coordenadas, los parches se conservan y se marcan para revisión en lugar de aplicar coordenadas antiguas.

Precisiones de implementación de S4.4:
* Un parche de otra imagen se conserva aunque su máscara ya no quepa en la página. Mientras tanto no se aplica, aparece en la cola de revisión e impide la exportación final. El editor lo confirma para la imagen vigente, si se puede aplicar en ella, o lo archiva.
* Confirmar o archivar un parche no cambia su puesto en el orden de aplicación. Los dos comandos, y el de crearlo, se pueden deshacer. Restaurar uno archivado queda en el historial, pero fuera de la pila de deshacer, como con los demás elementos.
* Un parche se comprueba al crearlo y al confirmarlo. Se rechaza si su máscara no cabe o no marca nada, o si su pintura no es un PNG del tamaño de la máscara y del formato de la página.

### 4.5 Proyecto en disco
```text
MiSerie_cap01.musubi/
├── project.sqlite        # rusqlite (feature "bundled"), modo WAL, migraciones con rusqlite_migration
├── pages/<PageId>/assets/ # imagen de origen, arte limpio, máscaras, parches y cajas detectadas, por huella
├── cache/<etapa>/<hash>  # resultados intermedios reutilizables
└── exports/
```
En `project.sqlite` se guardan las referencias a recursos y sus roles. Los originales son inmutables. Al producir un derivado, se escribe y sincroniza un archivo temporal en el mismo volumen y se publica como recurso inmutable antes de confirmar la referencia en SQLite. La recuperación comprueba las referencias y puede retirar recursos huérfanos solo cuando ninguna revisión o historial los necesita. La compactación de derivados sustituidos sigue la misma regla: solo borra lo que no usan el estado actual, ningún evento ni ninguna revisión.

El glosario y los personajes de la serie viven en `series.sqlite`, compartido por los capítulos. El proyecto registra qué versión de la serie usa y guarda los datos necesarios para reproducir sus entradas. Adoptar una nueva versión en el capítulo activa la invalidación de §5.1. Una operación del capítulo se confirma en su propia base. Aplicar sugerencias a la serie es un comando editorial separado, porque WAL garantiza atomicidad por base y las escrituras entre las dos bases pueden confirmarse por separado. Los proyectos activos se abren en almacenamiento local: la CLI rechaza un proyecto o una serie en una ruta de red y avisa, sin detenerse, si están en una carpeta de OneDrive (decisión del usuario del 2026-12-23). Desktop aplica la misma regla al abrir un proyecto. [SQLite WAL](https://sqlite.org/wal.html#overview).

---

## 5. Pipeline

| Etapa | Módulo | Unidad | Entrada principal → salida |
|-------|--------|--------|---------------------------|
| `ingest` | ingest | Página | Origen y opciones de ingesta → página normalizada y tamaño físico |
| `detect` | vision | Página y región | Origen → cajas candidatas. Caja efectiva y origen → `text_mask` |
| `bubble_seg` | vision | Región | Origen, cajas y máscara de texto → contorno útil y confianza |
| `panels_order` | vision | Página | Origen, geometría y ajustes editoriales → viñetas y orden total de lectura |
| `classify` | vision | Región | Cajas, máscaras y rasgos visuales → `RegionKind` heurístico |
| `ocr` | vision | Región | Origen, caja efectiva e idioma → texto fuente y confianza. Usa el origen, sin depender del tipo sugerido después por el LLM |
| `text_style` | vision | Región | Origen, caja efectiva y máscara de texto → rasgos visuales del texto original y confianza (D8) |
| `bible` | agents | Capítulo | Guion ordenado, tipos heurísticos o humanos, contexto de serie y configuración → biblia y sugerencias de tipo |
| Clasificación efectiva | pipeline | Región | Tipo humano o combinación de heurística y sugerencia vigente → `kind` utilizable y decisión de limpieza |
| `clean` | vision | Página | Origen, clasificación efectiva, máscaras, decisiones de redibujar y parches → arte limpio |
| Estilo sugerido | typeset | Página | Rasgos de `text_style`, tipo efectivo y guía → fuente, énfasis, color, contorno, alineación y rotación propuestos para cada región (D8) |
| `budget` | typeset | Región | Contorno útil, guía tipográfica, y fuente y énfasis de la región → `max_chars` para los tipos que lo requieren |
| `translate` | agents | Lote | Contexto fijo del capítulo y datos de las regiones elegibles → traducciones, propuestas de notas y glosario |
| Resolver notas | pipeline | Capítulo | Texto traducido, propuestas, anclajes y orden → notas incluidas y conflictos |
| `sfx_anchor` | vision | Página | Origen, zonas ocupadas y medidas de las etiquetas visibles → anclas |
| `typeset` | typeset | Página y capítulo | Arte limpio, textos, anclas, tipografía y notas incluidas → escena y llamadas, con incidencias |
| Revisión | Desktop | Región, nota o página sin rotulación | Escena vigente → decisión editorial persistida |
| `export` | pipeline y typeset | Capítulo | Instantánea del proyecto → PDF o PNG final o borrador |

La clasificación humana tiene prioridad. El pipeline solo aplica sugerencias de una biblia vigente y deja constancia de su procedencia. Si sigue habiendo duda entre un tipo que permite limpiar y uno que protege el arte, incluso ante una sugerencia obsoleta que señalaba arte protegido, registra `LowKindConfidence` y conserva los píxeles hasta resolver la duda. Una duda entre dos tipos que permiten limpiar puede continuar si las máscaras son aptas y solo baja la confianza. Si el tipo era dudoso, decidir si el texto se redibuja también lo confirma, tanto al aceptar como al dejar el dibujo; si no lo era, no cambia su procedencia (D11). La clasificación efectiva nunca retroalimenta la pasada A.

Precisiones de S3.4: `LowKindConfidence` no se guarda. Se calcula al leer, a partir de la duda que devuelve `classify`. El texto fuera de un globo y dentro de un recuadro siempre la tiene, porque puede ser un cartel. `classify` lee la caja de la región y no su contorno, así que cambiar solo el contorno no la repite. Hasta que S3.6 fije el umbral de confianza, una confianza baja sin duda sobre el arte no genera incidencia propia.

En modo local, `bible` y `translate` no hacen llamadas. El pipeline usa la clasificación local, el guion manual y las propuestas vigentes que ya tenga. Una ejecución que solicita etapas remotas requiere el consentimiento de §6.5. La invalidación por sí sola nunca solicita una llamada.

**Caché.** Cada etapa registra la huella canónica de sus entradas efectivas, incluidos valores humanos, descartes, huellas de recursos y la configuración y versiones aplicables de etapa, modelo, prompt o esquema. Un resultado se reutiliza si coincide la clave y sus recursos siguen disponibles. En `bible` y `translate`, el proveedor y el modelo se guardan con el resultado, pero no forman parte de la clave (D10). Un resultado vigente, uno obsoleto, uno fallido y una omisión intencional se distinguen de una etapa todavía pendiente.

**Reanudación.** Una transacción corta confirma la salida por unidad de trabajo, junto con su clave y su estado. Antes de confirmarla se comprueba que las entradas siguen vigentes y que los campos destino permiten esa escritura. Los cálculos, descargas y peticiones quedan fuera de la transacción. Tras un corte se reutilizan las unidades confirmadas. Si se envió una petición remota sin registrar su resultado, queda como intento incierto. Repetirla puede generar otro cargo y requiere relanzar la unidad.

**Progreso y cancelación.** El pipeline emite etapa, unidad y avance y acepta un `CancellationToken`. La cancelación impide empezar unidades nuevas y descarta resultados tardíos de la ejecución cancelada. Las unidades ya confirmadas se conservan.

**Cola de revisión.** Muestra primero las incidencias que impiden publicar. Después muestra regiones y notas pendientes, incluidas las que no tienen incidencias.

### 5.1 Invalidación

Se invalidan las unidades que leen el valor cambiado. Si una salida derivada cambia, la invalidación sigue a sus consumidores. Al cambiar una entrada remota, la propuesta afectada se conserva como referencia y queda obsoleta hasta que se relance o el editor la confirme (§4.4).

| Dato que cambia | Unidades afectadas |
|-----------------|--------------------|
| Imagen de origen o coordenadas de página | Derivados locales de esa página. Si el guion o las imágenes enviadas cambian, también sus consumidores remotos |
| Geometría de una región | Máscara de texto en su caja efectiva, máscara de globo, clasificación y OCR de la región. Orden, arte limpio, obstáculos y escena de la página, según las salidas que cambien |
| Máscara de texto o de globo | Consumidores de esa máscara, incluidos segmentación cuando cambia el texto, clasificación, limpieza y presupuesto. La escena se invalida si cambia el área útil o la base de arte |
| Orden, pertenencia a una viñeta o texto fuente usado como contexto | Biblia y todos los lotes cuando cambia el guion del prefijo. También se revisan el orden, anclaje y alcance de las notas afectadas |
| Tipo efectivo, tratamiento de fondo o `max_chars` | Derivados locales que usen ese valor. En B se invalida el lote afectado si cambia solo su entrada variable. Un cambio en el prefijo afecta a todos los lotes |
| Biblia, glosario aplicado, idioma de destino o guía lingüística | Cada pasada que consuma el dato, con alcance de capítulo si se usa en el prefijo |
| Traducción, ancla manual o zona ocupada | Escena, el tamaño de los diálogos de la página si aún no está fijado (§6.6) y, cuando cambian medidas u obstáculos, anclas automáticas de la página. Un cambio de término u orden vuelve a resolver las notas afectadas |
| Contenido, inclusión, exclusión, anclaje o destino de una nota. Posición de banda o modo de notas | Banda y llamadas de las páginas afectadas. Con numeración por capítulo, también las llamadas y páginas de notas que cambien. Una aprobación sin cambio de presentación actualiza solo la elegibilidad de exportación |
| Fuente, tamaño o guía tipográfica | Presupuestos, tamaño común de las páginas (§6.6), etiquetas y escenas que usen esa configuración. B queda obsoleta solo en las unidades cuyas entradas efectivas cambien |
| Estilo de rotulación de una región, sugerido o humano | Presupuesto de la región si cambian la fuente o el énfasis. Etiqueta y escena de la página y, si aún no está fijado, el tamaño común de sus diálogos (§6.6). B queda obsoleta solo si cambia `max_chars`, y el tamaño nunca lo cambia |
| Proveedor o modelo de traducción, principal o de respaldo | Ninguna. Lo ya traducido sigue vigente y conserva su aprobación. Se aplica a lo pendiente y a lo que el editor pida relanzar (D10) |
| Decisión de redibujar un texto (D11) | Arte limpio, obstáculos, etiquetas y escena de la página. Por sí sola no cambia `max_chars` ni deja obsoleta una traducción. Si además confirma un tipo dudoso, se aplica también la fila del tipo efectivo, y quedan obsoletos la biblia y los lotes, porque cambia el guion |
| Parche de limpieza | Arte limpio y revisión de la página, según la base de arte que se incluya en la escena |

`bible` y `translate` se relanzan solo a petición del usuario. Autorizar el envío remoto no equivale a esa petición: la autorización permite enviar las unidades pendientes, y las obsoletas requieren además pedir su relanzamiento (decisión del 2026-12-22). El usuario puede pedir el relanzamiento de un texto, de una página o del capítulo (decisión del 2026-12-30). Precisiones de implementación:
* Una petición expresa repite también unidades vigentes, sin reutilizar su resultado guardado.
* Un texto o una página forman un lote propio, identificado por sus regiones. Su resultado sustituye la propuesta de esas regiones, y el lote original sigue valiendo para las demás.
* La petición lleva el prefijo actual, con el guion completo, aunque se pida un solo texto. La interfaz lo indica.
* Nunca sustituye un valor humano. Una traducción automática aprobada solo entra si el editor la incluye expresamente.
* Como cualquier lote, exige una biblia vigente. Si al corregir un original se puede usar la biblia anterior queda por decidir (§11.2).

Cuando una dependencia queda obsoleta se retiran las aprobaciones afectadas antes de permitir una exportación final. Qué aprobaciones de traducciones y notas automáticas se ven afectadas lo fija §4.4.

---

## 6. Especificación por módulo

### 6.1 `musubi-domain`
Tipos del §4, `StyleGuide`, traits de cada etapa (`Detector`, `BubbleSegmenter`, `OcrEngine`, `Inpainter`, `TranslationProvider`, `Typesetter`) y errores.

Sin dependencias de E/S. El dominio contiene las reglas puras de edición, reconciliación y revisión. El pipeline usa esas reglas y decide qué unidad ejecutar o invalidar. Se prueban geometría, orden y reconciliación en el dominio, y el alcance de dependencias y la vigencia de los resultados en el pipeline.

### 6.2 `musubi-store`
* `rusqlite` con la *feature* `bundled`. Se descarta `sqlx`: no hace falta un acceso asíncrono a una base local de un solo usuario.
* Migraciones versionadas con `rusqlite_migration`.
* Activar `PRAGMA journal_mode=WAL` en cada base y `foreign_keys=ON` en cada conexión. Los comandos validan su revisión de partida y actualizan estado, referencias e historial en una transacción corta. La revisión de partida es por página, y el capítulo tiene otra para sus ajustes globales, como la versión de serie, la guía de estilo o el modo y destino de las notas (D5). Un comando comprueba solo las revisiones del alcance que toca. El contador global de confirmaciones se conserva para ordenar el historial. Decisión del usuario del 2026-12-18.
* Alcance de cada escritura:
  * una nota avanza la revisión de las páginas de su región de origen y de su anclaje;
  * un parche avanza la de su página;
  * la versión de serie y los ajustes avanzan la del capítulo;
  * los estados de unidad y la confirmación de recursos solo avanzan el contador global.
* El historial `project_events` cubre regiones, páginas, viñetas, notas, parches y aprobaciones. Se usa para auditoría y para deshacer y rehacer entre sesiones. Deshacer o rehacer es otro comando que pasa por la invalidación y la revisión actuales.
* Importación y exportación del glosario en CSV/TSV.

### 6.3 `musubi-ingest`
* **PDF (`pdfium-render`):**
  * Se extrae una imagen a resolución nativa si es el único contenido visual y se puede reproducir su encuadre y orientación. Si hay capas, superposiciones o una transformación que el importador no pueda preservar, se renderiza la página visible.
  * El renderizado usa 300 DPI por defecto. Las dimensiones físicas provienen del área visible y la rotación del PDF (§4.2). Si a esa resolución la página supera el límite de imagen, se usa la mayor que quepa y la importación avisa de cuál fue. Por debajo de 150 DPI es una página demasiado grande. Una página que es una sola imagen de más de 300 DPI conserva su resolución aunque no se pueda extraer, por ejemplo una plantilla de tinta (`ImageMask`), una imagen con máscara, con margen alrededor o algo inclinada: se renderiza a la suya. Para que un logotipo suelto no dispare la resolución, la imagen debe ocupar al menos la mitad del área visible. Si no cabe a su resolución nativa, se usa la mayor que quepa, aunque supere los 300 DPI, con aviso. Decisiones del usuario del 2026-12-28.
  * No se importan las anotaciones añadidas al PDF: comentarios, subrayados, sellos ni campos de formulario. La importación avisa de qué páginas las tenían. Decisión del usuario del 2026-12-28.
  * Cada página se confirma por separado, con las mismas reglas de fallo y reintento que en una carpeta. Si al repetir la importación el PDF es otro archivo, se vuelven a leer las páginas confirmadas y se comparan con las guardadas: si son idénticas se importan solo las que faltan, y si alguna cambió se rechaza sin cambiar nada y se indica cuál. Decisión del usuario del 2026-12-28. Píxeles y dimensiones se comparan exactos; el tamaño físico admite 0,05 mm por lado, porque algunos programas lo redondean al guardar. Si una página confirmada no se puede leer en la copia nueva, no se puede comprobar: se rechaza con su propio mensaje, sin cambiar nada.
  * Un PDF que pide contraseña para abrirse, un documento ilegible o la falta de PDFium se diagnostican antes de crear nada. Musubi no pide contraseñas.
  * Un PDF admite hasta 2 GiB y 10 000 páginas, y cada imagen incrustada, hasta 256 MiB sin comprimir y 131 072 px de lado. Una página con una imagen que no se puede decodificar o está cortada es una página dañada, para no importarla incompleta sin avisar. Un JPEG aritmético, de 12 bits o sin pérdida, o con otra compresión delante que no sea Flate, ASCIIHex o ASCII85, es un formato no admitido. Con Flate y predictor puede darse por dañado, porque PDFium no informa del predictor. También un JPEG 2000 con otra compresión delante que no sea ASCIIHex o ASCII85. Excepciones, porque PDFium no permite comprobarlas: si faltan datos en una imagen CCITT o JBIG2 (decisión del usuario del 2026-12-28), las máscaras, los patrones de relleno y las fuentes que contienen imágenes, y algunos casos poco comunes en los que PDFium no da la profundidad de color ni el espacio exactos, descritos en `pdf/samples.rs`. Si no se puede saber si faltan datos, o falta menos de una fila de píxeles, la imagen se acepta. Que falte menos de una fila no se admite si la compresión Flate está cortada o dañada, ni con RunLength, que PDFium no decodifica si falta un solo byte. Una imagen dañada por dentro no se detecta si conserva todos sus bytes o, con predictor PNG, si le falta como mucho uno por fila.
  * El color es el que muestra PDFium, también en CMYK, que en un PDF se acepta. PDFium no informa de un perfil ICC dañado, así que en un PDF no hay aviso. Decisiones del usuario del 2026-12-28.
  * PDFium se ejecuta dentro del proceso y su memoria interna no se puede limitar: un PDF malicioso puede cerrar Musubi, sin perder las páginas confirmadas. Se acepta en la CLI. Antes de importar PDF desde Desktop, PDFium pasará a un proceso aparte con límite de memoria. Decisión del usuario del 2026-12-28.
  * `init-models` instala una versión de PDFium fijada y validada por plataforma (decisión del usuario del 2026-12-28), y el paquete de distribución la incluirá. Solo se carga si su SHA-256 es el que lleva fijado el programa, nunca el que indique un archivo externo.
* **Carpetas:** `PNG`/`JPG`/`JPEG`/`WEBP`, y las extensiones `jfif` y `jpe` de JPEG. Se ordenan por nombre en orden natural: cada número se compara por su valor, tenga o no ceros delante, con un desempate estable por el nombre completo (decisión del usuario del 2026-12-25). Si la imagen no trae resolución utilizable, se aplica el DPI de ingesta y se registra como asumido. Una resolución de 72 DPI en los dos ejes no se considera utilizable, porque muchos programas la escriben por defecto (decisión del usuario del 2026-12-30). Cuenta como 72 un valor a menos de 0,9 DPI, porque los archivos la guardan redondeada a enteros por metro o por centímetro.
  * Si la carpeta contiene imágenes que no se pueden importar (enlaces a imágenes, TIFF, GIF, BMP, APNG, AVIF, HEIC, HEIF, JXL o JPEG 2000), no se crea ni se cambia nada y el error indica cuántas son. Los demás archivos se ignoran, incluidos los PSD, que son archivos de trabajo. Decisión del usuario del 2026-12-25. El formato de cada página se reconoce por su contenido.
  * Cada página se lee, se normaliza y se confirma por separado, con concurrencia acotada. Una página dañada, demasiado grande, ilegible o de una variante no admitida no impide importar las demás: el proyecto se crea, esa página conserva su número y su ID como unidad `ingest` fallida, y la importación termina con error e indica el archivo. Decisión del usuario del 2026-12-24.
  * Repetir la importación solo procesa las páginas sin confirmar, cuyo archivo se puede sustituir. Si cambia, falta o sobra alguna página respecto de las confirmadas, se rechaza sin cambiar nada. Decisión del usuario del 2026-12-24.
  * Mientras falte una página por confirmar, el capítulo no se procesa ni se exporta: la biblia y la traducción necesitan el guion completo. `inspect` sí lo muestra. La cantidad de páginas se fija al empezar a importar; para prescindir de una página o importar otra cantidad se crea otro proyecto. Decisiones del usuario del 2026-12-25.
* **CBZ y ZIP** (desde S6.9). Decisión del usuario del 2026-12-30, con estas precisiones de implementación:
  * Se importan con las mismas reglas que una carpeta: formatos admitidos, orden natural, fallos por página, reanudación y rechazo de imágenes que no se pueden importar. Si las imágenes están en carpetas internas, se ordenan por la ruta completa. Los demás archivos se ignoran.
  * Admite hasta 2 GiB de archivo y 10 000 páginas, como un PDF, y los límites de imagen de una carpeta. Limita también el total descomprimido y el número de entradas del índice, incluidas las ignoradas, antes de cargarlo entero; S6.9 fija ambos valores. Si el total declarado ya supera el límite, se rechaza antes de crear nada. El tamaño se comprueba también al descomprimir, sin fiarse del declarado. Si el total se supera a mitad, la importación se detiene, conserva las páginas confirmadas e informa.
  * Las imágenes se leen en memoria: el nombre de una entrada nunca se usa como ruta en disco. Las entradas ignoradas no se descomprimen, tampoco los archivos comprimidos que haya dentro. Un enlace a una imagen se rechaza, como en una carpeta.
  * Se rechaza antes de crear nada un archivo con el índice ilegible, con alguna imagen cifrada o con nombres repetidos. Los nombres se comparan con los separadores unificados y sin distinguir mayúsculas, y al mostrarlos se escapan los caracteres de control. Una imagen que no se puede descomprimir o cuyo CRC no coincide es una página dañada. Al reanudar se compara la huella de cada imagen, no la del archivo.
  * RAR y CBR no se admiten, porque la licencia de UnRAR, su descompresor de referencia, no es libre. El error propone convertirlo a CBZ.
* **Normalización de imágenes:**
  * El recurso de origen es la imagen normalizada: PNG de 8 bits en gris o RGB, sin metadatos, con la orientación ya aplicada. Se guarda además la huella del archivo original, para compararlo al reanudar. Decisión del usuario del 2026-12-24. Los proyectos anteriores a S2.1 conservan como origen la copia exacta de su PNG.
  * Una página admite hasta 128 MiB de archivo y 128 MiB de imagen sin comprimir, y la memoria que ocupa al leerla también está limitada, con las excepciones de los PDF. Ningún lado puede pasar de 65 536 px, el máximo que procesan las etapas de visión: una tira más larga hay que dividirla (decisión del usuario del 2026-12-30). Lo que supere un límite es una página demasiado grande, salvo una página de PDF que quepa a menos resolución.
  * La transparencia se compone sobre blanco y los canales de 16 bits pasan a 8. En una carpeta, una imagen animada o un JPEG CMYK se rechazan con un diagnóstico propio. Decisión del usuario del 2026-12-24.
* **Color:**
  * Se convierte al espacio de trabajo (sRGB) respetando el perfil ICC si existe. En una carpeta, un perfil dañado se trata como sRGB y la importación avisa (decisión del usuario del 2026-12-24).
  * Una página en escala de grises se mantiene en escala de grises para no inflar la exportación. También se guarda en gris una imagen en color sin ningún píxel de color.
* **Manhwa (Fase 2) — *Smart-Slicer*:** corta solo en franjas horizontales de varianza de luminancia casi nula, con alto mínimo y máximo por tira. Nunca corta dentro de una caja detectada.

### 6.4 `musubi-vision`

**Inferencia:**
* La versión candidata es `ort = "=2.0.0-rc.15"` con ONNX Runtime 1.31. La librería queda detrás de un trait interno `InferenceBackend`. Fijar el toolchain y confirmar el mínimo de Rust del workspace al resolver las dependencias del Sprint 0. [Publicaciones de ort](https://github.com/pykeio/ort/releases/tag/v2.0.0-rc.15).
* En Windows, usar CUDA si se ha seleccionado y el binario y el hardware lo soportan. DirectML es el acelerador previsto por defecto de los paquetes que lo incluyan. CPU es la base de la CI y la salida cuando no hay un acelerador utilizable. Registrar el proveedor activo por modelo. CoreML se puede probar cuando se prepare la distribución para macOS. [Estado de DirectML](https://learn.microsoft.com/en-us/windows/ai/directml/dml#summary).
* Después del MVP, el usuario podrá elegir entre los aceleradores utilizables y la CPU (D9, P4 del plan). En Windows, DirectML sirve para GPU de NVIDIA, AMD e Intel, y CUDA solo para NVIDIA. ROCm y Vulkan llegan con el servidor de modelos de lenguaje del propio equipo, ya en el MVP (§6.5), no por ONNX Runtime: su documentación da ROCm por obsoleto y no incluye Vulkan entre los proveedores (consultada el 2026-12-30). [Proveedores de ejecución](https://onnxruntime.ai/docs/execution-providers/).
* El Sprint 0 debe comprobar la ruta CPU en Windows y documentar las variantes de aceleración que se hayan probado. La distribución de CUDA y DirectML y sus requisitos de bibliotecas quedan sujetos a esa evidencia (§11.2).

**Modelos** (declarados en `models/manifest.toml` con SHA-256; ver Apéndice B):

| Rol | Modelo | Notas |
|-----|--------|-------|
| Globos + texto | `ogkalu/comic-text-and-bubble-detector` (RT-DETR-v2) | Devuelve cajas de `bubble`, `text_bubble` y `text_free`. Fijar el ONNX exacto y verificar su licenciamiento antes de incorporarlo al manifiesto. [Ficha del modelo](https://huggingface.co/ogkalu/comic-text-and-bubble-detector). |
| Máscara de texto por píxel | Umbral adaptativo dentro de la caja efectiva | Incluye el contorno de las letras, que se limpia con ellas (decisión del usuario del 2026-12-29). El uso de `comic-text-detector` queda descartado para la implementación inicial. D7 exige medir el umbral adaptativo según §9. Si no alcanza el objetivo, se documentan los fallos y cualquier alternativa requiere verificar su licencia. |
| Máscara de globo | CV clásico en el MVP (ver más abajo) | Un modelo de segmentación dedicado queda como mejora. |
| OCR japonés | `manga-ocr` (kha-white) exportado a ONNX | Requiere validar encoder, decoder, procesador y tokenizador contra una referencia y reproducir la decodificación autorregresiva. [Proyecto manga-ocr](https://github.com/kha-white/manga-ocr). |
| OCR inglés (Fase 1) | PP-OCRv6 de PaddleOCR: `small` para leer y `tiny` para separar líneas | Elegidos en S4.1 frente a otros tamaños y a Hayai OCR. La elección se confirma con el benchmark de S3.6. [Ficha del reconocedor](https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx). |
| OCR coreano (Fase 2) | PaddleOCR | Evaluar primero el reconocedor por idioma para los recortes ya detectados. |
| *Inpainting* | `lama-manga`, LaMa reentrenado con manga (S4.3) | El recorte, la escala y la recomposición se ajustan a la entrada y a la versión del modelo elegido. |

**Segmentación de globos (`bubble_seg`):**
1. **Con caja `bubble`:** se toma la región conexa de fondo que contiene el texto, limitada a la caja; se rellenan los huecos del texto y se suaviza el contorno.
2. **Globos unidos o abiertos:** si la región se desborda de la caja o une varios textos, se intenta separar por el estrechamiento. Con caja `bubble`, si el grupo de globos unidos está cerrado por fuera, tiene varios textos y casi no contiene dibujo, el corte entre dos textos es apto aunque el paso sea ancho, porque cae sobre fondo liso. En ese grupo tampoco impiden la aptitud que la región se desborde de la caja, a la que se recorta, ni un contorno interior que parezca roto, aunque los textos compartan la máscara (decisión del usuario del 2027-01-01). Una elipse de baja confianza puede orientar la vista previa. La limpieza requiere una máscara apta o confirmada por el editor.
3. **Texto fuera de globo (`text_free`):** se busca un contenedor cerrado (rectángulo de narración). Si existe, su interior es la máscara; si no, `bubble_mask` queda vacía. Un diálogo, un pensamiento o una narración en ese caso es un **texto suelto** y sigue las reglas del redibujado (D11), sin `MissingBubbleMask`. Una región sin detección asociada, como una caja hecha a mano, lo es si ninguna caja `bubble` la contiene y no tiene recuadro.
4. En una región que deba limpiarse, una máscara de globo ausente, vacía o provisional, salvo en un texto suelto, genera `MissingBubbleMask`. Una máscara de texto ausente o no utilizable genera `MissingTextMask`. En ambos casos se conservan los píxeles hasta disponer de una máscara apta. También se conservan si el tipo o una máscara que fijó el editor están obsoletos (`StaleHumanField`), hasta que los revise (decisión del usuario del 2026-12-30).

**Clasificación de `RegionKind`.** Los detectores **no** distinguen SFX, narración, pensamiento ni texto de fondo. Se resuelve por capas:
1. **Dentro de un globo (`text_bubble`):**
   * Por defecto es `DialogueBubble`.
   * Es `ThoughtBubble` si el contorno es irregular o de nube (heurística de convexidad), con confianza baja.
   * Es `NarrationBox` si el contenedor es rectangular.
2. **Fuera de un globo (`text_free`):** es candidata a `SfxFloating`, `NarrationBox` o `BackgroundText`. Se decide con:
   * heurísticas (tamaño de trazo, rotación, densidad de tinta, contenedor rectangular);
   * después, una sugerencia del LLM con el texto del OCR (`kind_suggestion`, pasada A, §6.5).
3. Con confianza menor que el umbral, la región entra en la cola de revisión.

**Orden de lectura (por viñetas):**
1. **Segmentar las viñetas:** CV clásico en el MVP (medianiles blancos o negros + componentes conexas). Un modelo dedicado queda como mejora.
2. **Ordenar las viñetas:** manga = derecha→izquierda y arriba→abajo; manhwa = arriba→abajo. Las páginas con viñetas superpuestas o medianiles ambiguos se incluyen en la evaluación del algoritmo.
3. **Ordenar las regiones dentro de cada viñeta** con el mismo criterio y producir un orden total por página con desempate estable.
4. Una región sin viñeta se asocia a la más cercana si la asignación es inequívoca. Conserva su orden de página aunque quede sin asociación.

Precisiones de S3.4: cada viñeta detectada es una caja, sin polígono. Dos viñetas superpuestas solo se quedan una región si una sola la contiene casi entera; si no, queda sin asociar. La asociación por cercanía tiene una distancia máxima, provisional hasta S3.6. No se buscan viñetas dentro de otra: apenas se distinguen de un cuadro o una ventana del dibujo. Mientras un valor liberado por el editor siga visible (§4.4), el orden lo usa.
5. El editor puede reordenar a mano (`Provenance::Human`). Reprocesar puede insertar nuevas regiones entre las existentes preservando el orden relativo fijado por el editor.

**OCR:**
* Se recorta cada región con margen.
* `manga-ocr` no da una confianza directa: se deriva de las probabilidades de los tokens decodificados y se calibra con el *golden set*.
* Japonés vertical con `manga-ocr`. Las reglas por idioma pueden retirar furigana cuando lo identifican con certeza. Se conserva la lectura original para cotejar casos dudosos.
* Si el OCR de una SFX es dudoso, se añade `LowOcrConfidence` y esa región queda fuera del lote de traducción hasta que el editor confirme o corrija la lectura.

Precisiones de S3.5: no se lee una región cuyo texto decidió el editor ni una `Ignore`. Cada idioma usa solo su lector; si no lo hay, la región queda pendiente. Una SFX es dudosa si su lectura no declara confianza o si no llega a un umbral, provisional hasta S3.6, mientras el editor no la confirme o la corrija. También lo es si el editor despejó o liberó el texto: despejarlo no confirma la lectura (§4.4) y la confianza anterior no se conserva. `LowOcrConfidence` se calcula con esta regla al consultar la región.

Precisiones de S4.1: el texto inglés se separa en líneas, se endereza si está inclinado y se lee línea a línea. Las líneas se unen con un espacio y un guion al final de línea se conserva. Solo se escriben letras latinas, cifras, puntuación y algunos símbolos habituales, como `♥` o `™`. Si hay una línea segura, no se escriben las que suelen ser dibujo: las dudosas de hasta tres caracteres, repetitivas o con más signos que letras, y una letra, una cifra o una fila de cifras repetidas mucho más baja que las demás. Como podían ser texto, bajan la confianza de la lectura, que en una SFX puede dejarla como dudosa (decisión del usuario del 2026-12-31).

**Estilo del texto original (`text_style`, D8).** Se mide en local sobre la imagen de origen y dentro de la máscara de texto, sin enviar nada a un proveedor:
* color del texto, y color y grosor del contorno si lo hay;
* altura de los caracteres, rotación, alineación y grosor del trazo;
* clase de letra: normal, redondeada, de pincel, manuscrita o gruesa. La técnica de clasificación se decide en el Sprint 6 (§11.2).

Cada rasgo lleva su confianza. Si falta la máscara o la confianza es baja, el rasgo queda sin propuesta.

**Limpieza híbrida** (`DialogueBubble`, `ThoughtBubble` y `NarrationBox` con globo o recuadro, y los textos que el editor acepte redibujar):
1. **Área autorizada** = máscara de texto dilatada (2–4 px en la resolución de referencia de 300 DPI), intersectada con la máscara apta del globo y recortada para excluir zonas protegidas. Son zonas protegidas las SFX y los textos sueltos que el editor no haya aceptado redibujar, el texto de fondo, las regiones que podrían pertenecer a esos tipos y las regiones `Ignore`, que descartó el editor. Si la máscara de texto de una zona protegida no es fiable, se protege su caja. Un texto que el editor borró no es una zona protegida: borrar indica que ahí no hay texto (decisión del usuario del 2027-01-01). Precisiones de S4.2: la limpieza automática trata además como protegida cualquier otra región que todavía no se pueda limpiar, lo que no limita los parches del editor; la máscara que protege se dilata con el mismo margen; y la máscara automática de una región `Ignore` no es fiable, porque ya no se recalcula.
2. **Relleno plano:** si más del 92 % (configurable) de los píxeles del anillo alrededor del texto son uniformes, se rellena con el color dominante en CPU. Un píxel es uniforme si se aparta 12 niveles o menos de ese color. El anillo se mide dentro del globo y sin las letras de ningún texto que tenga máscara, y necesita al menos 32 píxeles: con menos decide el modelo. En una página en color, la uniformidad se exige en cada canal (precisiones de S4.3).
3. **Relleno de degradado:** un degradado suave se rellena en CPU, sin modelo (decisión del usuario del 2026-12-30). Se reconoce porque el anillo pasa a ser uniforme, con la misma proporción, al restarle el degradado ajustado a sus píxeles. Una trama no cuenta como degradado. Esta regla no cambia el desglose de fondos de §9.
4. **Si no (tramas o dibujo):** LaMa sobre un recorte con margen (≥ 32 px o 25 %). Según la comparación de S4.3, el recorte nunca se reduce: si cabe en la entrada del modelo, se amplía hasta llenarla, y si no, se rellena por ventanas a la escala de la página. El modelo no ve las letras de ningún texto que tenga máscara, y el nivel de su salida se corrige con los píxeles conservados de alrededor. Al volver, se recomponen **solo** los píxeles enmascarados. Si el modelo falla en una región, se conservan sus píxeles y se registra `InpaintFailed`, que impide la exportación final (§6.6). Lo mismo ocurre con un área que ocupe más de 16 Mpx. Si no queda nada limpio en la página, no se publica arte limpio. Si no está instalado, la página que lo necesita no se limpia y se indica cómo instalarlo.
5. La limpieza automática NUNCA modifica píxeles fuera del área autorizada. Si la protección impide cubrir el texto de un globo, se registra `ProtectedArtOverlap` para revisar cajas o máscaras. Que solo se recorte el margen de la dilatación no cuenta (precisión de S4.2).
6. Los `CleanPatch` humanos se reaplican al final. Pueden superar el área automática dentro de la página, respetando las zonas protegidas y conservando el original. Sirven también para defectos del escaneo, marcas de agua y sellos (§1.1): el editor marca la zona, se rellena en local con estas mismas reglas y el resultado se guarda como parche, que se puede deshacer. Musubi no detecta esas marcas ni las borra por su cuenta. Precisiones de S4.4:
   * Limitan un parche las SFX, los textos sueltos, el texto de fondo, las regiones `Ignore` y las que podrían ser de esos tipos. Un texto de globo que solo espera a poder limpiarse no lo limita. Si aún no se sabe si un texto está en un globo, porque no tiene máscara de globo ni se han buscado los de la página, se protege hasta saberlo (decisión del usuario del 2027-01-02). La máscara del parche no se dilata; la que protege, sí, como en la limpieza. Lo marcado dentro de una zona protegida se queda como estaba.
   * Rellenar una zona marcada parte del original con los parches que ya tiene la página, no del arte limpio. La interfaz sabe si se ha recortado por una zona protegida. Si no queda nada que rellenar, ocupa más de 16 Mpx o hace falta el modelo y no está instalado, no se guarda nada.
   * `InpaintFailed` se retira si los parches pintan todo el texto que la región tiene en su globo y después no se restaura.
   * Un parche nuevo repite la limpieza de su página. Las demás no cambian.

**Redibujar texto sobre el dibujo (D11).** Hay textos sin globo: onomatopeyas, pensamientos y comentarios escritos sobre tramas o dibujo. Musubi los señala, y el editor decide en cada uno si se borra el original y se redibuja lo que tapaba. Si Musubi no detecta alguno, el editor lo señala a mano. Decisión del usuario del 2026-12-31. Lo que sigue son precisiones de implementación.
1. **Aviso.** Una SFX o un texto suelto sin decisión lleva `RedrawSuggested`. También lo lleva un texto fuera de globo que Musubi haya tomado por texto de fondo, para que el editor compruebe si lo es: un comentario inclinado se parece a un cartel. Confirmar el tipo retira ese aviso. No se guarda: se calcula al leer la región. No impide publicar, y aprobar la región lo saca de la cola sin guardar una decisión.
2. **Decisión.** `Redraw` borra y redibuja. `Keep` conserva el dibujo y retira el aviso. Cualquiera de las dos confirma un tipo dudoso, así que la duda deja de impedir la exportación (decisión del usuario del 2026-12-31). Sin decisión, la duda sigue. Solo las toma el editor: ninguna etapa, biblia ni ajuste general acepta por él. Aceptar varios textos a la vez exige que el editor los haya elegido. Cada decisión se guarda en el historial, se puede deshacer y cuenta como intervención (§4.4). Depende de la imagen de origen, la caja y la máscara de texto. Si cambia la imagen, o una redetección cambia la caja o la máscara, se conserva con `StaleHumanField` y no se borra nada hasta que el editor la confirme. No caduca si el editor cambia la caja o la máscara, ni por la máscara que se recalcula a raíz de ese cambio o que se calcula por primera vez. El tipo que fijó el editor sí queda por confirmar al cambiar la caja, como en cualquier región (§4.4), y hasta entonces no se redibuja.
3. **Sin decisión o con `Keep`**, el dibujo queda intacto y la traducción va en una etiqueta con ancla, también la de un texto suelto. Las mayúsculas de §2.3 solo se aplican a las SFX.
4. **A mano.** El editor marca la caja del texto que falta, elige su tipo y acepta. También puede aceptar un texto de globo cuya máscara de globo no sea apta, que entonces sigue estas reglas en lugar de conservar `MissingBubbleMask`.
5. **Área autorizada.** Es la máscara de texto dilatada como en el punto 1 de la limpieza, recortada a la caja o el contorno de la región y sin las demás zonas protegidas. No se intersecta con un globo. Se rellena con las mismas reglas: plano, degradado o LaMa, en local y con ruta en CPU.
6. **Máscara.** El umbral adaptativo puede fallar con letras huecas, muy grandes o mezcladas con el dibujo. Si la máscara no es apta se registra `MissingTextMask` y no se cambia ningún píxel hasta que el editor la corrija o pase a `Keep`.
7. **Resultado.** Aceptar redibujar no aprueba la región. El editor compara el resultado con el original, lo retoca con parches o vuelve atrás. Una región redibujada deja de ser zona protegida mientras la decisión esté vigente y su máscara sea apta.
8. **Tipos.** No se ofrece en `BackgroundText` ni en `Ignore`: si el tipo está equivocado, el editor lo corrige y entonces decide. Si una región pasa a uno de ellos, la decisión se conserva sin efecto. Las marcas de agua y los sellos no son texto de la obra: se borran a mano con parches. Las firmas, los créditos y las zonas censuradas quedan fuera (§1.1).

**Ancla SFX:**
* Recibe las medidas de las etiquetas traducidas de SFX, textos sueltos y texto de fondo tratado como etiqueta, calculadas por `typeset`. Un texto redibujado no necesita ancla: su lugar cuenta como ocupado.
* Se buscan candidatos alrededor de la SFX (4–8 direcciones, distancia creciente).
* Las anclas manuales se reservan primero. Las automáticas se colocan en orden de lectura. Se elige el candidato de menor varianza luminosa en la imagen de origen que no solape otras etiquetas, regiones o globos y que quede dentro de la viñeta, o de la página si no hay viñeta asignada.
* Si no hay ninguno válido, se añade `NoSfxAnchor` para colocación manual. `typeset` comprueba las colisiones de la escena completa, incluida la banda de notas.

### 6.5 `musubi-agents`

**Proveedor y consentimiento.** El trait `TranslationProvider` abstrae DeepSeek y el adaptador compatible con la API de OpenAI del Sprint 5. Modelo, URL base, capacidades y tarifas se definen en la configuración. El mismo adaptador compatible sirve para un servidor de modelos en el propio equipo (D10). Que Musubi ejecute un modelo por sí mismo queda para después del MVP (D4, D9).

* Por defecto, el proyecto trabaja con el envío remoto desactivado. El consentimiento identifica proyecto, destino efectivo y modalidad autorizada. La interfaz indica el proveedor, la URL de destino y qué se enviará. Las imágenes requieren una autorización independiente de la de texto. Se valida el permiso antes de cada envío, incluidos los reintentos. El pipeline pasa la autorización en cada petición y el adaptador la vuelve a comprobar antes de cada intento, reintento o lote subdividido. Cambiar de destino requiere una autorización para el nuevo destino. Un proyecto admite una sola ejecución remota a la vez (decisión del 2026-12-22).
* Sin consentimiento de texto, las pasadas remotas quedan pendientes. La CLI devuelve un error claro si se solicitan. Se puede continuar en modo local (§6.8).
* Los logs e informes operativos NUNCA contienen el guion, traducciones, imágenes, cuerpos de petición o respuesta ni secretos. Para cada llamada se registran modelo y versión informada, versión del prompt, latencia, tokens de entrada, salida y caché y coste estimado.

**DeepSeek.** El perfil inicial usa `deepseek-flash`, con `thinking.type = "disabled"` y temperatura baja (0.2–0.4, a calibrar). Envía `response_format: {"type": "json_object"}` y el prompt pide JSON e incluye un ejemplo. [Modo JSON de DeepSeek](https://api-docs.deepseek.com/guides/json_mode/).

1. Validar JSON, esquema local (`prompts/schemas/*.json`) y referencias semánticas según el Apéndice A. Aplicar el resultado en una transacción solo después de que la unidad completa sea válida.
2. Aplicar tiempos de espera, concurrencia limitada y hasta dos reintentos por petición si la salida está vacía, es inválida o hay un fallo recuperable. Enviar al modelo solo códigos y campos del error como retroalimentación. Un envío de resultado incierto sigue la regla de reanudación de §5.
3. Con `finish_reason = "length"` se subdivide solo un lote de la pasada B que contiene varias regiones, respetando un límite total configurable de peticiones por ejecución. Una respuesta truncada en la pasada A o en un lote indivisible se reporta como fallo. En B se registra `TranslationFailed` para las regiones sin traducción vigente y se conservan los resultados ya confirmados y las ediciones del editor.
4. Un rechazo del contenido por parte del proveedor (`finish_reason = "content_filter"` o su equivalente) no debe detener todo el capítulo si se puede evitar (decisión del usuario del 2026-12-30). Precisiones de implementación:
   * No se repite la misma petición. Un lote de B con varias regiones se subdivide, con un límite propio dentro del total y comprobando la autorización antes de cada sublote.
   * Cada sublote reenvía el guion completo en su prefijo. Por eso dividir solo ayuda si el rechazo se debe a las regiones del lote o a la respuesta. Si se rechazan todos los sublotes de una división, se deja de dividir y se informa, igual que en la pasada A.
   * Una región rechazada sin traducción vigente queda con `TranslationFailed`. Las demás conservan la suya. Se descarta cualquier respuesta parcial, y la causa se registra como un código cerrado, nunca con el mensaje del proveedor. El código se guarda en el proyecto. Los informes solo llevan recuentos por código, sin páginas ni textos.
   * El editor puede cambiar de proveedor, con su autorización, tener uno de respaldo (D10) o seguir a mano, salvo en el caso del límite de D10, que solo admite seguir a mano. Musubi no altera ni omite texto para esquivar el filtro.
5. Se puede evaluar el modo estricto de herramientas en el Sprint 5. La validación local se aplica a cualquier modo y a cualquier proveedor.

**Pasada A — Biblia del capítulo** (una unidad con el guion disponible y ordenado):
* Personajes que aparecen, con su género y relaciones.
* **Matriz de registro**: quién trata de tú o de usted a quién.
* Muletillas y forma de hablar.
* Términos recurrentes y candidatos a N. del T.
* Las sugerencias de tipo solo pueden referirse a las regiones incluidas en `kind_candidate_ids`. La validación comprueba también que las relaciones apuntan a personajes de la biblia. Si falla A, se comunica la incidencia y B queda pendiente para esa revisión, salvo con la biblia vacía del modo reducido (§6.5).
* Los personajes que ya existen reutilizan su ID estable. El proyecto asigna IDs a los personajes nuevos para usarlos en la biblia del capítulo. Los términos y personajes candidatos quedan en el proyecto hasta que un editor decida aplicarlos a la serie.

**Pasada B — Traducción por lotes** (unas 5 páginas por llamada):
* Cada petición usa el mismo prefijo durante una ejecución: guion ordenado, biblia vigente, guía lingüística y glosario aplicado. Los datos variables de regiones e imágenes del lote van después. La caché de prefijo, cuando está disponible, se mide por llamada.
* Solo entran en la parte variable las regiones que requieren traducción y tienen texto fuente elegible. El prefijo marca como pendientes las lecturas de SFX que esperan confirmación, sin usar su texto provisional. Una traducción humana vigente sigue protegida.
* **Entrada por región:** `id`, página, viñeta, orden, `kind`, tratamiento de fondo cuando aplica, texto fuente efectivo, confianza y `max_chars`.
  * `max_chars` (etapa `budget`; `null` si no aplica) es un presupuesto estimado a partir del área útil del globo y del tamaño mínimo de fuente. Ayuda a que la traducción quepa.
* **Salida por región:** traducción, hablante (`CharacterId` de la biblia o `null`), registro, `footnote` opcional y `flags`. Cada ID del lote aparece exactamente una vez. Las sugerencias de glosario quedan pendientes de aplicación editorial.
* **Reglas del prompt:**
  * Honoríficos intactos (§2.2).
  * SFX breves y en mayúsculas.
  * Sin explicaciones fuera del JSON.
  * Aplicar el destino y las prioridades de la guía y el glosario (§2).

**Imágenes al LLM.** `deepseek-flash` admite imágenes. El modo visual se habilita por proyecto con su autorización aparte y una política explícita de qué páginas se adjuntan y en qué pasada. En el Sprint 5 se compara atribución de hablantes, aceptación editorial, latencia y coste con y sin imágenes sobre la misma muestra. D2 fija el valor inicial desactivado. [Entrada de imágenes de DeepSeek](https://api-docs.deepseek.com/guides/vision/).

**Libertad de elección (D9).** Cada persona elige el servicio o el modelo con el que trabaja, por API, con su cuenta o en su equipo. Decisión del usuario del 2026-12-30. También puede no usar ninguno y trabajar a mano. La tabla y las reglas son precisiones de implementación.

| Vía | Cómo se conecta | Cuándo |
|-----|-----------------|--------|
| API con clave propia | DeepSeek y cualquier servicio compatible con la API de OpenAI | MVP |
| Más servicios por API | Lista de perfiles listos para usar y adaptadores para los que no sean compatibles | Después del MVP |
| Modelo local | Un servidor en el equipo, como Ollama, LM Studio o llama.cpp, con CUDA, ROCm, Vulkan o CPU, según lo que admita ese servidor | MVP, en S5.7 (D10) |
| Cuenta del usuario | Inicio de sesión con el plan que ya tiene: ChatGPT o GitHub Copilot, y Grok cuando se confirme que su proveedor lo permite | Después del MVP |

* Los contratos, los prompts, los esquemas y los datos guardados no dependen de un proveedor. Todas las vías pasan por la misma validación, el mismo consentimiento y la misma revisión humana.
* Una cuenta solo se conecta por el método que su proveedor documente para aplicaciones de terceros, con el nombre de Musubi. Musubi NUNCA pide contraseñas ni *cookies* de sesión, no usa el identificador de otro programa y no emplea el plan de una persona para el trabajo de otra. Los *tokens* se guardan como los demás secretos.
* Un servidor en el propio equipo puede reenviar las peticiones: Ollama, por ejemplo, ofrece modelos en su nube desde la API local. Por eso `localhost` se trata como un destino que requiere la misma autorización. Autorizarlo cubre cualquier modelo que sirva, también en la nube, y la interfaz lo dice. El destino `Local`, que no la requiere, queda para un modelo que ejecute el propio Musubi.
* `http://` solo se admite para el propio equipo (`localhost`, `127.0.0.0/8` y `::1`). Cualquier otro destino exige `https://` con un certificado válido. No se siguen redirecciones a otro destino. Cada clave se guarda ligada a su destino y no se envía a otro. Las peticiones al propio equipo no usan un proxy y solo se conectan a una dirección de bucle local.
* La interfaz no recomienda un proveedor sin una medida propia que lo respalde, y muestra si el modelo elegido admite imágenes, JSON y el contexto necesario.

**Cualquier manga, sin bloqueos (D10).** La detección, la lectura y la limpieza son locales y no filtran nada. Solo puede negarse el modelo de lenguaje que traduce. Para que un rechazo no detenga el capítulo, cada persona puede elegir un proveedor principal y otro de respaldo. Decisión del usuario del 2026-12-31. Lo que sigue son precisiones de implementación.

* **Respaldo.** Es opcional. Puede ser un modelo local u otro servicio, y el principal también puede ser local. No se activa solo: el editor autoriza cada destino por separado, y la interfaz dice qué se enviará a cada uno. En el MVP, el respaldo recibe solo texto. Sin respaldo autorizado se aplican las reglas de rechazo anteriores. Añadirlo después no reenvía nada: el editor pide traducir lo que se rechazó.
* **Qué pasa al respaldo.** En la pasada B, las regiones que siguen rechazadas después de dividir el lote. Si se rechazan todos los sublotes de una división, o la pasada A, que no se puede dividir, lo rechazado suele estar en el guion completo: el resto de la pasada y las siguientes van al respaldo durante esa ejecución. Lo mismo ocurre tras un número configurable de rechazos seguidos, para no pagar más intentos inútiles. Lo ya traducido se conserva.
* **Solo por rechazo del contenido.** Un fallo de red, de saldo o de clave, o una respuesta sin el formato pedido, no cambia de proveedor: se reintenta o se informa. El editor puede pedir después que el respaldo traduzca los textos fallidos, salvo en un capítulo detenido por el límite siguiente.
* **Límite.** D10 no ampara el material que sexualice a menores (§1). Si un servicio, principal o de respaldo, indica ese motivo con un código propio, la petición no se divide, no se reintenta y no pasa a otro proveedor. La ejecución se detiene y el motivo queda guardado en el proyecto. Reanudar, relanzar, añadir un respaldo o cambiar de proveedor o de modelo no envía nada más de ese capítulo, en ninguna de las dos pasadas, porque cada petición lleva el guion completo. Lo ya traducido se conserva y lo que falte solo se puede traducir a mano, también si el aviso era erróneo. Musubi no analiza el contenido y no puede reconocer este material por sí mismo: un rechazo genérico no permite distinguirlo, y un modelo local puede no decir nada.
* **Mismo contexto.** El respaldo recibe el mismo guion, biblia, guía y glosario, para que no cambien los nombres, el trato ni la voz. Su resultado pasa por la misma validación y revisión.
* **A la vista.** Cada propuesta guarda y muestra qué proveedor y modelo la hizo, y la ejecución, cuántos textos pasaron al respaldo. Cambiar de proveedor o de modelo no deja obsoleto lo ya traducido ni retira aprobaciones (§5.1), y reanudar no vuelve a pedir lo que resolvió el respaldo. Si el nombre del modelo, configurado o devuelto, es una ruta, solo se conserva el nombre del archivo: la ruta no se guarda con la propuesta ni aparece en `inspect`, registros, informes o errores.
* **Cómo se reconoce un rechazo.** Por el código del servicio: `finish_reason = "content_filter"`, el campo `refusal`, `stop_reason = "refusal"` o un error propio, como el `400 Content Exists Risk` de DeepSeek. Puede llegar con estado HTTP 200 y cobrarse. No se buscan frases de negativa dentro de las traducciones: «no puedo» también es un diálogo normal. Una negativa escrita en lugar del JSON es una respuesta inválida, no un rechazo: con un modelo poco capaz no se pueden distinguir. [DeepSeek](https://api-docs.deepseek.com/guides/safety/), [Claude](https://platform.claude.com/docs/en/build-with-claude/refusals-and-fallback), [OpenAI](https://developers.openai.com/api/docs/guides/structured-outputs).
* **Fidelidad.** El prompt pide traducir con fidelidad, sin suavizar, censurar ni exagerar, y declarar la región que no se vaya a traducir (Apéndice A.2). Así un rechazo parcial no arrastra al resto. Musubi no puede detectar con seguridad una traducción suavizada: la interfaz lo dice y el editor la corrige.
* **Ajustes del servicio.** Si un servicio documenta un nivel de moderación, el perfil puede exponerlo y lo elige el usuario. Musubi no usa instrucciones para saltarse las normas de un servicio. Cumplir sus condiciones corresponde a quien pone la clave.
* **Formato con modelos locales.** Se pide JSON con el esquema del Apéndice A si el servidor lo admite. Si un modelo no lo consigue, hay un modo reducido, con una línea por ID, que solo devuelve la traducción. El hablante, el registro y las notas quedan vacíos y la interfaz lo indica. En la pasada A, ese modo pide solo los personajes, uno por línea. Si tampoco lo consigue, se publica una biblia vacía, con un aviso, que el editor puede completar. Así un modelo local sencillo también llega a traducir.
* **Contexto.** El guion completo tiene que caber. Ollama, por ejemplo, usa 4000 *tokens* por defecto con menos de 24 GiB de memoria gráfica, y su API compatible no permite cambiarlo. Musubi no recorta el guion en silencio: comprueba el límite configurado antes de enviar y explica cómo ampliarlo. [Contexto en Ollama](https://docs.ollama.com/context-length).
* **Obra para adultos.** Al crear un proyecto en Desktop se puede marcar como obra para adultos, y cambiarlo después. Es opcional y empieza sin marcar. La marca sirve para dos cosas: proponer modelos que no se nieguen a traducirla y ocultar su ilustración en los proyectos recientes, donde se ve el logo. Decisión del usuario del 2026-12-31. Precisiones de implementación:
  * No cambia la detección, los permisos, los prompts ni el límite anterior, y no deja nada obsoleto.
  * Se guarda en cada capítulo, así que la ve quien reciba su carpeta. Un capítulo nuevo de la misma serie la propone marcada si algún otro la tiene, y basta un capítulo marcado para ocultar la ilustración de la obra, también en el banner del Inicio.
  * No se envía a ningún proveedor ni aparece en registros, informes, anotaciones ni archivos exportados.
* **Modelos sugeridos.** Al llegar a Traducción, Desktop puede sugerir modelos locales, como principal o como respaldo. En una obra para adultos, ordena por delante los que menos textos rechazan o suavizan, entre los que cumplen el formato y la calidad medidos. Decisión del usuario del 2026-12-31. Precisiones de implementación:
  * Solo se sugiere lo que Musubi ha medido (S5.8), con licencia clara y desde su página oficial. Cuenta el resultado, no que el modelo se anuncie como «sin censura»: quitar el filtro a un modelo puede empeorar su español o su formato.
  * Cada sugerencia muestra textos que se negó a traducir, textos suavizados, calidad, respuestas válidas, memoria, tiempo, licencia y fecha de la medida. Se filtran según la memoria y la tarjeta gráfica del equipo, que se leen en local y no se registran.
  * La lista se versiona con Musubi y no se consulta por internet. Si ningún modelo medido cabe en el equipo, se dice.
  * Musubi no aloja, descarga ni instala estos modelos. La persona los instala en su servidor, puede usar cualquier otro y autoriza el destino como siempre.

**Secretos:** la API key se guarda en el almacén de credenciales del SO (crate `keyring`). Nunca va en texto plano, ni en SQLite, ni en logs.

**Coste estimado.** Las tarifas de referencia consultadas el 2026-12-01 para `deepseek-flash` fuera de hora punta son USD 0,15 por millón de tokens de entrada sin caché, USD 0,003 con caché y USD 0,60 de salida. En hora punta se duplican. La estimación se calcula con las tarifas configuradas y el consumo observado, y distingue reintentos y modo visual. El Sprint 5 mide el coste por capítulo antes de presentar una referencia editorial. [Tarifas de DeepSeek](https://api-docs.deepseek.com/quick_start/pricing/).

### 6.6 `musubi-typeset`

**Escena compartida.** Rust corta las líneas y usa `cosmic-text` para componer y medir los glifos. El `LayoutResult` conserva geometría por página y región, texto lógico, relación entre texto y glifos, huella y cara de fuente, tamaño, posiciones, rotación y estilo. [Datos de glifo de cosmic-text](https://docs.rs/cosmic-text/latest/cosmic_text/struct.LayoutGlyph.html).

* Desktop muestra esa escena como una capa de vista previa que el backend rasteriza a partir de los contornos de los glifos (Sprint 0, S0.5). Que el frontend dibuje los contornos es una alternativa que puede evaluarse en el Sprint 6 (S6.4). Los elementos de edición y selección usan las coordenadas de la escena. El frontend **NUNCA** vuelve a componer el texto destinado a publicación.
* El PDF usa los mismos glifos y posiciones. El adaptador debe conservar el mapa de caracteres para búsqueda y extracción. La geometría y la extracción de texto con la fuente principal y las de sustitución se comprobaron en el Sprint 0 (S0.5) para elegir el adaptador (§11.2).

**Ajuste según la forma del globo:**
1. El área útil parte de la máscara del globo y reserva un margen interior. El valor inicial para la prueba es 12 % del lado menor de su caja, ajustable en la guía.
2. Para cada línea se busca un tramo continuo que quepa a lo largo de su altura dentro del área útil. Se comprueba también la huella dibujada de sus glifos.
3. El cortador mide las líneas candidatas, obtiene los puntos de corte con `unicode-linebreak` y guionado, y elige una partición que quepa. El perfil depende de la altura del bloque centrado, por lo que se prueban números de líneas compatibles con la máscara.
4. Para cada región se busca el mayor tamaño comprobado que cabe entre `max_pt` y `min_pt` de la `StyleGuide`, con búsqueda acotada. Si se usa búsqueda binaria, se verifica el resultado ante cambios de partición.
5. Si a `min_pt` no cabe, se añade la incidencia `Overflow`. **NUNCA** se baja del mínimo en silencio.
6. **Tamaño común por página.** Los diálogos, pensamientos y narraciones de una página comparten tamaño, como en una rotulación profesional. Decisión del usuario del 2026-12-30, con estas precisiones de implementación:
   * Los textos sueltos no entran, ni en etiqueta ni redibujados (D11). Tampoco un texto de globo que se redibuje por no tener una máscara apta.
   * El tamaño de la página es la mediana de los tamaños del punto 4, entre los textos que caben. Cada texto usa el menor entre ese y el suyo, sin bajar de `min_pt`. Así ninguno se sale de su globo.
   * Un texto supera el tamaño común, hasta el suyo del punto 4, si su letra original es claramente mayor que la de la página, como en un grito (D8). Un tamaño fijado por el editor en un texto sigue la regla de D8.
   * Se recalcula hasta la primera aprobación de un texto en la página, y entonces queda fijado. Sigue fijado aunque esa aprobación se retire o se deshaga. Así, corregir un globo no cambia los demás ni les retira la aprobación.
   * El editor puede cambiarlo o volver a calcularlo. Si cambian la fuente, `min_pt` o `max_pt` de la guía, también se recalcula, salvo que lo haya puesto el editor: entonces se conserva, sin bajar de `min_pt`, y se marca para revisión. Cambiar el estilo de un solo texto no recalcula un tamaño ya fijado. Las aprobaciones siguen §4.4.

**Presupuesto (`budget`):** el mismo perfil de anchos, con el ancho medio de carácter de la fuente en `min_pt`, da `max_chars`. Es orientativo: el layout real decide. En un texto suelto, o de globo sin máscara apta, se estima con su caja, se redibuje o no, para que la decisión no deje obsoleta la traducción (D11).

**Guionado:**
* Se usa el crate `hyphenation` con patrones del español, solo como recurso cuando no cabe.
* Mínimo 2 letras antes del corte y 3 después. Nunca se cortan nombres propios ni honoríficos.

**Fuentes:**
* Se verifica la cobertura de glifos (§2.6) al importar y al componer con fuentes de sustitución autorizadas. Un glifo sin alternativa genera `MissingGlyph`.
* Se incrustan como subconjunto en el PDF con un mapa Unicode que conserve el texto buscable.

**Estilo sugerido (D8).** `typeset` convierte los rasgos de `text_style` en una propuesta de fuente, color, contorno, énfasis, alineación y rotación. Decisión del usuario del 2026-12-23.
* La propuesta se calcula por página después de la clasificación efectiva y antes de `budget`. El tamaño se ajusta al colocar la traducción y no cambia `max_chars`. Así, sugerir un estilo no deja obsoleta una traducción recién hecha. Decisión del usuario del 2026-12-24.
* La fuente se elige por clase de letra y tipo de región entre las del manifiesto, con licencia válida y la cobertura de §2.6. No se intenta identificar la fuente original.
* El tamaño original es una referencia. El ajuste a la forma del globo y los límites de la guía mandan, y nunca se baja de `min_pt`. Un tamaño fijado por el editor que no cabe produce `Overflow`.
* Los diálogos de una página mantienen un aspecto uniforme: una diferencia pequeña o poco fiable entre globos no cambia la fuente ni el color.
* Si el color no contrasta lo suficiente con el fondo, se propone también un contorno. Una etiqueta SFX siempre lleva contorno contrastante (§2.3), aunque el original no lo tenga.
* Una propuesta NUNCA sustituye un rasgo fijado por el editor (§4.4). Un rasgo sin propuesta usa la guía. El editor ve qué es sugerido y puede volver a la guía, que es lo que significa despejar un rasgo (`ClearedByHuman`).

**Textos redibujados (D11).** La traducción se coloca en la caja o el contorno del original, con el estilo y la rotación sugeridos por D8 y sin el margen interior de un globo. Una SFX puede superar `max_pt`. El mínimo, `Overflow` y las colisiones se aplican igual.

**Etiquetas SFX:** contorno (*stroke*) de color contrastante calculado sobre el fondo, y rotación opcional.

**Cintillo de N. del T.:**
* Banda inferior dentro del área de página, con fondo semiopaco.
* Las notas siguen el mismo orden que el término en la página y usan las llamadas de §2.5.
* Se comprueba la colisión con regiones rotuladas y globos. Si la hay, la nota se marca `collision` y vuelve a revisión. El editor puede mover la banda al borde superior, abreviar la nota o enviarla al final del capítulo. Las notas trasladadas se numeran en la sección de destino y se comprueba que sus llamadas se distingan de las notas locales. Colisiones entre otros elementos de la escena generan `LayoutCollision`.

**Exportación:**
* Se compone el arte limpio como imagen y la rotulación como **texto vectorial buscable**. El adaptador es `krilla`, elegido en el Sprint 0 (S0.5) porque conserva geometría, glifos y texto e incrusta subconjuntos de fuentes. Al adaptador solo llega arte que Musubi decodificó y volvió a codificar, nunca el archivo de imagen original, tampoco en el borrador. Los metadatos del PDF no incluyen rutas locales ni el nombre del usuario; el título puede llevar la serie y el capítulo.
* La verificación de exportación compara con la escena la geometría leída del PDF a 150 DPI. El origen de cada glifo y el extremo de cada línea admiten 1 px de distancia euclídea, más un margen numérico de 0,001 px; los límites de tamaño, inclinación y simetría figuran en el [registro de S0.5](docs/validacion/sprint-0.md#s05-escena-pdf-y-segmentación-preliminar). La tinta rasterizada actúa como guarda con 2 px de vecindad. Fuera de un tramo `ActualText`, cada glifo debe tener su texto en `ToUnicode`. Dentro de uno manda el tramo más externo, cuyo texto debe coincidir con el de los glifos que encierra. El extractor normativo es `pdftotext -raw` (xpdf), en orden de contenido, como herramienta externa de prueba que no se redistribuye. `lopdf` y `hayro` solo se usan en pruebas, salvo `lopdf` en el adaptador provisional de borrador de S0.3, que `krilla` sustituye en S6.5.
* Limitación conocida: `krilla` escribe la rotación en la matriz de transformación, y los extractores que reordenan por maquetación pueden partir las etiquetas rotadas. La búsqueda en PDFium o pdf.js y en Acrobat se comprueba en S6.5.
* `web` es el perfil por defecto y el primero que se implementa; `print` va después (D1).

| Perfil | Imagen | Texto | Uso |
|--------|--------|-------|-----|
| `print` | Sin pérdida, resolución de trabajo, gris si el original es gris | Vector, fuentes incrustadas | Entrega a imprenta o a un tercero |
| `web` | JPEG (calidad configurable), 150–200 DPI | Vector | Lectura digital y previsualización |

* **Final.** CLI y Desktop llaman a la misma comprobación en `pipeline` antes de renderizar PDF o PNG. La comprobación exige una escena completa y vigente, regiones y notas incluidas aprobadas para esa revisión, y confirmación de las páginas sin rotulación. Impiden publicar las dependencias obsoletas (salvo lo que §4.4 prevé para las traducciones y las notas aprobadas), los conflictos, los recursos requeridos que falten, las máscaras que impidan limpiar, un relleno que falló (`InpaintFailed`), aunque la región esté aprobada (decisión del usuario del 2027-01-01), los glifos ausentes, las colisiones y el desborde. Una duda de OCR o tipo que siga afectando la salida debe resolverse o confirmarse, y §4.4 fija cuándo basta con aprobar. Un globo, un texto suelto o una SFX redibujada (D11) sin traducción impide publicar, salvo que el editor haya despejado su traducción y lo haya aprobado. Las banderas orientativas del LLM se evalúan al revisar la propuesta y no sustituyen los controles de la escena.
* Se exporta la misma instantánea de datos, escenas y referencias inmutables que pasó la comprobación. El perfil puede cambiar resolución o compresión sin mover la composición. Si cambia la composición, se aplica la revisión correspondiente. Ante un bloqueo, la CLI y Desktop listan los elementos afectados.
* **Borrador.** Puede usar el arte original, decodificado y vuelto a codificar, y las capas disponibles en las páginas ingeridas. Cada página lleva una marca de agua visible y `BORRADOR` en el nombre de salida y en los metadatos del formato.
* Si se necesita linealización web (*Fast Web View*), se puede evaluar una etapa opcional con `qpdf`.
* PDF/X queda fuera del MVP.
* También se exporta a PNG por página y, desde S6.9, a CBZ, que reúne esas mismas imágenes en un archivo para lectores de cómics. El CBZ cumple las mismas reglas de versión final y de borrador. Sus entradas llevan nombres neutros, sin rutas ni datos del usuario, y en un borrador incluyen `BORRADOR`. La exportación por capas (PSD/TIFF) queda para una fase posterior.

### 6.7 `musubi-pipeline`
* Orquesta las etapas del §5 y gestiona la caché, la reanudación, los eventos de progreso y la cancelación.
* Expone la misma API de procesamiento, revisión y exportación a la CLI y al Desktop. Aprobar requiere una acción editorial sobre la revisión vista. El pipeline valida el comando y el estado de exportación.
* Contiene el instalador de modelos y bibliotecas del Apéndice B, que usan `init-models` y Desktop.
* No contiene lógica de visión, traducción ni layout.

### 6.8 `musubi-cli` (`clap`)
```text
musubi init-models [--verify]
musubi run --project cap01.musubi [--input cap01.pdf --lang ja --target es-419]
           [--series serie.sqlite]
           [--from <etapa>] [--until <etapa>] [--local-only]
           [--allow-remote-llm] [--allow-fallback-llm] [--allow-remote-images]
           [--report report.json]
           [--draft --out cap01_es.pdf]
musubi export cap01.musubi --out cap01_es.pdf [--profile web|print] [--draft]
musubi inspect <proyecto> [--page N]               # resumen de regiones, etapas, incidencias, cola de revisión; --page añade el ID, la ruta relativa de la imagen y el proveedor y modelo de cada texto
musubi export-annotations <proyecto> --out <dir> --alias <alias> --split calibration|evaluation
musubi glossary import|export <serie> <archivo.csv>
musubi bench --dataset <dir_privado> --project <proyecto> [--project ...] [--report report.json]   # métricas del §9
```

* `init-models` instala los modelos y las bibliotecas nativas del manifiesto y verifica su SHA-256 antes de activarlos. Con `--verify` solo comprueba los recursos locales. Si ninguna biblioteca del manifiesto es de esta plataforma, no instala ni comprueba los modelos, que no se podrían ejecutar, y lo dice (precisión de implementación). Hoy solo hay bibliotecas para Windows x64.
* `--input` admite una carpeta de imágenes o un archivo PDF y, desde S6.9, CBZ o ZIP (§6.3).
* `run` crea un proyecto con `--input` o reanuda el proyecto existente. Al crear, `--series` indica el archivo de la serie, que se crea si no existe y pueden compartir varios capítulos. Sin esa opción se crea una serie nueva junto al proyecto, con su mismo nombre. Si ya existe ese archivo, se reutiliza y la CLI avisa de ello. Decisiones del usuario del 2026-12-23.
* `--from` fija la primera etapa que se puede ejecutar y comprueba que estén vigentes las salidas previas que necesitan todas las unidades de esa primera etapa. No repite lo que está vigente: solo se rehace lo pendiente u obsoleto. Decisión del usuario del 2026-12-23.
* El proyecto y la serie deben estar en un disco local (§4.5). `--input`, `--out` y `--report` admiten rutas de red. Ni el informe ni el borrador pueden sustituir la entrada, la serie ni archivos internos del proyecto, salvo dentro de su carpeta `exports`. Tampoco un archivo que ya sea una base de SQLite, un PDF, un ZIP o un CBZ que no sean un borrador de Musubi, un PNG, un JPEG o un WEBP, ni uno que no se pueda leer. Las rutas de dispositivo de Windows (`\\.\...`) se rechazan en todas las opciones.
* `--local-only` limita la ejecución al trabajo local y es incompatible con `--allow-remote-llm`, `--allow-fallback-llm` y `--allow-remote-images`. No hace ninguna llamada a un modelo de lenguaje, tampoco a un servidor en `localhost`. Para detenerse tras limpiar de forma local se usa `--local-only --until clean`. Con `--draft` publica un borrador posterior al procesamiento y exige `--out`.
* Las unidades remotas obsoletas solo se relanzan si se pide expresamente (§5.1). S5.4 añade la opción de `run` para pedirlo, que se puede limitar a unas páginas. S5.7 la amplía a lo rechazado y lo fallido, y permite dirigirlo al respaldo, salvo en un capítulo detenido por el límite de D10 (§6.5).
* `--allow-remote-llm` da consentimiento de texto para esa ejecución del proyecto y el destino resuelto en su configuración. La CLI muestra el destino efectivo antes del primer envío. Si el proyecto tiene un proveedor de respaldo (D10), ese destino se autoriza aparte, con `--allow-fallback-llm`, y se muestra también. Sin `--allow-remote-llm`, esa opción solo permite lo que se pida dirigir al respaldo. Un servidor en `localhost` necesita las mismas opciones, y la CLI avisa de que puede reenviar a la nube. Habilitar imágenes en la configuración requiere también `--allow-remote-images` para enviarlas.
* `export-annotations` exporta las anotaciones de un proyecto completamente importado al formato versionado del corpus (`manifest.json` y `pages/*.json`) bajo `--out`, usando `--alias` (identificador ASCII, nunca el nombre de la carpeta) y `--split` (`calibration` o `evaluation`). No modifica el proyecto ni archivos existentes. Rechaza una salida dentro de un proyecto de Musubi o de un repositorio de Git, porque el guion podría acabar en un commit. Decisiones del usuario del 2026-12-29.
* `bench` mide las páginas terminadas de un corpus: todos los capítulos de `calibration` y `evaluation`, o uno solo. El corpus no incluye las imágenes, así que las toma por su huella de los proyectos de `--project`, que solo lee; abrirlos puede actualizar su formato. Procesa cada capítulo dos veces en una carpeta temporal que borra al terminar: con el detector y con las cajas anotadas, para separar los errores de cada etapa de los de la detección. No suma particiones ni idiomas. No alcanzar un objetivo no es un error de la orden; que falle una unidad, sí. El informe solo lleva cifras, alias y números de página, no puede guardarse dentro del corpus ni de un proyecto, salvo en `exports`, y solo sustituye otro informe.
* `export` lee un proyecto existente. Sin `--draft` exige aprobaciones vigentes. La CLI de procesamiento no aprueba automáticamente materiales.

### 6.9 `musubi-desktop` (Tauri v2 + React + TypeScript + react-konva)
* **Panel izquierdo:** miniaturas, estado por página, contador de la cola de revisión.
* **Panel central:**
  * Canvas por capas: `Original`, `Limpio`, `Diálogos`, `SFX`, `Notas al pie`, `Viñetas/Orden`.
  * Permite editar cajas, anclas y orden de lectura, y repintar, restaurar o rellenar una zona marcada (§6.4).
  * Señala los textos que se pueden redibujar (D11), con una acción para aceptar o conservar cada uno y otra para señalar los que falten. Permite comparar el resultado con el original.
* **Panel derecho:** guion sincronizado en ambos sentidos con el canvas, glosario de la serie, revisión de notas y vista de la biblia. Al seleccionar un texto se muestra su estilo, si es sugerido, manual o de la guía, y se puede cambiar (D8). La cola enlaza cada incidencia con el elemento y la revisión que el editor puede aprobar.
* **Repetir un trabajo:** en un texto se puede pedir de nuevo su máscara, su lectura o su traducción. En una página, también la detección y la limpieza. Se conserva el trabajo humano (§4.4), y repetir una traducción sigue §5.1.
* **Buscar y reemplazar:** en los originales, las traducciones o ambos, en todo el capítulo. Muestra cada cambio antes de hacerlo y permite aplicarlos de uno en uno o todos a la vez, con un solo paso para deshacer. Un texto cambiado pasa a ser humano y vuelve a revisión.
* **Aplicar un estilo:** el estilo de un texto se puede aplicar a todos los de su tipo, en la página o en el capítulo. Un rasgo fijado a mano en otro texto solo cambia si el editor lo incluye.
* **Lectura:** vista del capítulo sin herramientas, a una o dos páginas y en el sentido de la obra. La primera página puede ir sola para cuadrar los pares.
* **Procesos largos:** mientras el pipeline trabaja, el equipo no entra en suspensión. La pantalla sí puede apagarse.
* Estas cinco funciones son decisión del usuario del 2026-12-30. Sus detalles son precisiones de implementación.
* **Técnico:**
  * Las imágenes se sirven con un protocolo URI propio (*custom protocol*) o con el *asset protocol* de Tauri, **no** por IPC en base64.
  * Tipos Rust→TS generados automáticamente (`tauri-specta` o `ts-rs`) para que el contrato no se desincronice.
  * Deshacer y rehacer por comandos de edición persistidos en `project_events`.
  * Autoguardado continuo en SQLite.
  * Atajos de teclado para la revisión: siguiente pendiente, aprobar, cambiar `kind`.
* **Versión y proyectos recientes.** El Inicio muestra la versión de Musubi, según SemVer 2.0.0 (decisión del usuario del 2026-12-30). También guarda los últimos 30 proyectos abiertos, con su ruta, su idioma y su número de páginas, en un archivo local del perfil del usuario. Muestra el nombre del proyecto y el de la carpeta que lo contiene. La lista no sale del equipo y no contiene texto ni imágenes de la obra. La marca de obra para adultos (D10) se lee del proyecto y no se copia en ella. Quitar un proyecto de ella no lo borra.
* **Integración por partes.** La interfaz del editor completo se va integrando, sin esperar al Sprint 7 (decisión del usuario del 2026-12-30). Como precisión de implementación, cada pantalla entra cuando existe lo que necesita y no muestra funciones que aún no están. Ya está una primera parte del Inicio, de Páginas y de Globos, que es el anotador.
* **Crear proyectos.** Desktop crea un proyecto con una carpeta de imágenes y completa el que tenga páginas sin importar, con las reglas de §6.3 y §6.8. Muestra el avance y se puede cancelar sin perder lo importado. No ejecuta las demás etapas: eso es otra acción. Nunca completa un proyecto que otro programa acaba de crear con ese nombre. No admite PDF hasta que PDFium esté en un proceso aparte (§6.3). Tampoco permite todavía elegir la serie, que es la del nombre del proyecto, ni evita la suspensión del equipo mientras importa. La interfaz recibe el nombre de las carpetas y de los archivos que hay que revisar, nunca su ruta. De la raíz de un recurso compartido recibe el nombre del recurso, sin el servidor. Adelanto de S7.1 pedido por el usuario; los detalles son precisiones de implementación.
* **Detectar.** Con todas las páginas importadas, Desktop ejecuta estas etapas locales, iguales que en `musubi run --local-only`: `detect`, `bubble_seg`, `panels_order`, `classify` y `ocr`. No limpia. Muestra el avance, se puede cancelar sin perder lo confirmado y no repite lo vigente. Detectar no descarga nada: si faltan los modelos o están dañados, lo dice y ofrece instalarlos. Los busca en la carpeta `models` con `manifest.toml` que esté junto al ejecutable o, si se compiló en el repositorio, en su raíz, y solo abre los que tienen la huella fijada en el programa, como PDFium (§6.3). Mientras detecta no se puede editar, y una importación y una detección no coinciden. Todavía no evita la suspensión del equipo ni muestra las lecturas dudosas que sí indica `inspect`. Adelanto de S7.1 pedido por el usuario; los detalles son precisiones de implementación.
* **Instalar los modelos.** Desktop usa el mismo instalador que `musubi init-models`, que está en `musubi-pipeline`. Es lo único que descarga, y solo después de que el usuario lo acepte. Antes comprueba las huellas y muestra cuánto se va a descargar y la licencia de cada recurso, con su dirección; también si lo que hay está dañado. Se ve el avance en megabytes y se puede cancelar: los recursos completos se conservan y el que estaba a medias se descarta. Que falta un recurso se avisa al abrir un proyecto, sin leer los archivos; uno dañado se nota al detectar. En una plataforma sin bibliotecas en el manifiesto no se ofrece. No coincide con una importación ni con una detección. Adelanto de S7.1 pedido por el usuario el 2026-12-31; los detalles son precisiones de implementación.
* **Decidir los conflictos.** Desktop señala las páginas con conflictos de reconciliación de regiones o viñetas (§4.4). En Globos los lista, dibuja sobre la página lo que propone el detector y permite dejar lo que ya estaba o usar lo detectado, con los comandos editoriales de §4.4. Se puede deshacer. Adelanto de S7.2 pedido por el usuario el 2026-12-31; los detalles son precisiones de implementación.
* **Anotador (Sprint 2).** Primera versión del editor, para preparar las páginas de referencia. Decisiones del usuario del 2026-12-28.
  * Abre proyectos que ya existen. Edita cajas, contornos, `kind`, orden y texto fuente de las regiones, y las cajas y el orden de las viñetas.
  * Aspecto cuidado con una distribución fija: herramientas y páginas a la izquierda, página en el centro y propiedades a la derecha, en tema claro u oscuro según Windows. Los paneles se pueden ocultar, como en los bocetos aprobados el 2026-12-29. Mover paneles, elegir herramientas y guardar espacios de trabajo llegan con el editor completo.
  * El contorno se dibuja punto a punto. Después se pueden mover, añadir y quitar vértices.
  * Al preparar páginas de referencia, la caja rodea el texto. Las máscaras de texto y la forma de los globos se pintan con otro programa (decisión del usuario del 2026-12-29). [docs/anotacion.md](docs/anotacion.md) define su formato. El anotador permite copiar la ruta de la imagen de la página actual y muestra su ID (decisión del usuario del 2026-12-29). El pincel llega con el editor completo.

---

## 7. Proyectos de referencia

* **Koharu** es una referencia en Rust para la representación de escenas y la rotulación. La versión 0.103.1 declara `MIT OR Apache-2.0` y contiene `koharu-canvas`, `koharu-scene`, `koharu-renderer` y `koharu-psd`. El Sprint 0 documenta qué patrones puede adoptar Musubi y el coste de reutilizar sus crates. El workspace fija `publish = false`. Cualquier incorporación de código requiere fijar la revisión, revisar sus dependencias y conservar los avisos de licencia. [Workspace de Koharu 0.103.1](https://raw.githubusercontent.com/koharu-rs/koharu/0.103.1/Cargo.toml).
  El [análisis de Koharu](docs/analisis-koharu.md) del 2026-12-30 recoge qué ideas se adoptan, cuáles esperan y por qué.
* **BallonsTranslator** y **manga-image-translator** sirven de referencia para detección, OCR y limpieza. Musubi se centra en el flujo editorial en español, con guía de estilo, arte original protegido, revisión de notas y aprobación de la rotulación.

---

## 8. Modelos y datos de prueba

* Los pesos de los modelos **nunca** van en el repositorio. `models/manifest.toml` fija URL, SHA-256 y revisión inmutable para cada artefacto requerido por el modelo, incluidos el tokenizador y la configuración cuando proceda. Los recursos se descargan bajo `models/downloads/` y se verifican antes de activarse.
* **Licencia del proyecto:** `MIT OR Apache-2.0` (D6). El repositorio incluye `LICENSE-MIT` y `LICENSE-APACHE`, y cada crate declara `license = "MIT OR Apache-2.0"`.
* **Código ajeno:** **NUNCA** se incorpora ni se enlaza código con licencia *copyleft* fuerte (GPL, AGPL). La CI lo comprueba en las dependencias de Rust con `cargo-deny`. MPL-2.0 se admite solo para los paquetes concretos de Tauri que la usan, sin modificarlos (decisión del usuario del 2026-12-28). El código copiado conserva su aviso de licencia y atribución.
* **Licencias de recursos.** Los manifiestos de modelos y fuentes registran la licencia y su fuente para cada revisión. `init-models` muestra la licencia aplicable al descargar, y Desktop, antes de hacerlo. Un artefacto con licencia sin aclarar queda fuera. El OCR japonés se admite aunque su descodificador y su vocabulario salgan de un modelo CC BY-SA: el manifiesto recoge las dos licencias y la atribución, y Musubi no distribuye esos pesos. Incluirlos en un instalador exige revisarlo de nuevo (decisión del usuario del 2026-12-29). Las fuentes distribuidas deben permitir redistribución e incrustación en PDF. Revisar también las bibliotecas nativas, las dependencias del frontend y el material copiado, que no cubre el control de dependencias de Cargo.
* La CI usa páginas sintéticas con anotaciones conocidas y respuestas LLM grabadas o simuladas. Los capítulos reales, credenciales y resultados con guion privado se conservan fuera del repositorio.
* El conjunto real de referencia vive fuera del repositorio y se pasa por ruta (`MUSUBI_GOLDEN_DIR`). Se versionan el protocolo de anotación ([docs/anotacion.md](docs/anotacion.md)) y el identificador de la muestra. Cada página se anota con cajas, contornos, `kind`, orden y texto usando el canvas mínimo del Sprint 2; si la página está terminada se declara en el manifiesto del corpus, sin añadir estado a la base de datos del proyecto (decisión del usuario del 2026-12-29). Una muestra de referencia incluye máscaras de texto y de globos verificadas para los casos de limpieza. Se separan páginas de calibración y de evaluación por capítulo.

---

## 9. Calidad y métricas

Los valores son objetivos iniciales. Cada informe registra la versión de la muestra, el tamaño, la configuración, los modelos y los fallos por grupo relevante. El Sprint 6 revisa los objetivos con un capítulo completo.

| Métrica | Medición | Objetivo inicial |
|---------|----------|------------------|
| Detección de regiones de texto | Emparejamiento uno a uno de cajas con IoU ≥ 0,5. Cobertura sobre cajas de referencia y precisión sobre detecciones | Cobertura ≥ 95 %, precisión informada |
| Clasificación editorial | Exactitud en regiones emparejadas entre tipos que admiten limpieza y tipos protegidos. Informar resultados por clase y casos de arte clasificado como limpiable | ≥ 90 % |
| Máscara de globo | IoU media sobre globos de referencia, con cero para las máscaras faltantes. Un texto suelto no tiene globo de referencia | ≥ 85 % |
| Máscara de texto (D7) | Cobertura y precisión de píxeles antes de dilatar, sobre recortes de referencia anotados. Desglosar por tipo de fondo, liso o no, calculado con la proporción y la tolerancia del relleno plano de §6.4 (decisiones del usuario del 2026-12-29 y el 2027-01-01), sobre la luminancia y alrededor de los trazos, y mostrar falsos positivos sobre arte | Cobertura ≥ 95 % y precisión ≥ 90 %, objetivos provisionales del Sprint 3 |
| Orden de lectura | Proporción de pares consecutivos de referencia que conservan su precedencia. Un par con una región sin detectar cuenta como fallo | ≥ 95 % |
| OCR | Distancia de edición en caracteres dividida por la longitud del texto de referencia, agregada por idioma y tipo. Normalizar Unicode a NFC y fijar el tratamiento de espacios y puntuación antes de medir. En japonés y en inglés, la forma de un signo no cuenta: `！？` equivale a `!?`, `…` a `...`, las comillas y los apóstrofos curvos a los rectos y cada raya a un guion. Un signo que falta o que es otro sí es un error. Los símbolos como `♥`, `♪` o `★` se quitan de los dos textos, y se informa de en cuántos había (decisiones del usuario del 2026-12-31) | CER japonés en globos ≤ 10 %. Medir línea base en inglés en el Sprint 4 |
| Protección del arte | Píxeles alterados fuera del área autorizada por la limpieza automática, incluyendo pruebas de solapamiento con SFX y texto de fondo. Cualquier cambio en una SFX o un texto suelto sin aceptar cuenta como alterado (D11) | Cero en todas las pruebas |
| Redibujado (D11) | Proporción de textos sobre el dibujo de referencia que Musubi señala. Entre los aceptados, proporción que el editor aprueba sin retocar el arte | Medir línea base en el Sprint 6 |
| Traducción | Proporción de líneas automáticas aprobadas sin edición y distancia de edición normalizada respecto a la propuesta registrada | Medir y fijar objetivo tras el Sprint 6 |
| Rechazos y suavizados de traducción (D10) | Textos que el modelo no traduce, por código de rechazo o `no_traducido`, y textos suavizados según el editor, entre los enviados. Por modelo, y por separado en obras para adultos según la muestra de S5.8, nunca según la marca de un proyecto. La muestra adulta no sale del equipo: se mide solo con modelos que se ejecutan en él. Solo se publican los totales | Medir en S5.8 |
| Honoríficos y glosario | Proporción de términos aplicables conservados según la guía, con sus excepciones. Revisar los casos que el validador no pueda decidir | 100 % en casos verificables |
| Rotulación | Proporción de regiones que requieren rótulo y obtienen una escena sin `Overflow`. Los rótulos faltantes se informan como fallos | ≥ 90 % |
| Estilo sugerido (D8) | Exactitud de la clase de letra y diferencia de color sobre recortes de referencia anotados. Proporción de estilos sugeridos que se aprueban sin cambios | Medir línea base y fijar objetivo en el Sprint 6 |
| Tiempo y memoria | Capítulo de 25 páginas en CPU local sin LLM, con equipo documentado. Reportar duración y pico de memoria, con arranque en frío y reutilización de caché por separado | ≤ 10 min en frío. Documentar pico de memoria |
| Coste LLM | Suma por capítulo de las llamadas observadas, incluidas repeticiones y modo visual | Medir y mostrar estimación en Desktop |

**Tests:**
* Pruebas de propiedades para reconciliación y protección del trabajo humano.
* Pruebas de integración de reanudación, invalidación y publicación de la revisión aprobada.
* Escenas y PDF de referencia para geometría, extracción de texto e incrustación. Comparaciones de limpieza con igualdad exacta fuera del área autorizada.
* Pruebas de contrato con respuestas válidas, vacías, duplicadas, truncadas y tardías. La CI no llama a una API LLM.

---

## 10. Plan de implementación

El [plan de trabajo](plan-de-trabajo.md) describe los sprints 0–7, las pruebas que justifican las decisiones pendientes y la evidencia requerida para cerrar cada entrega. Los requisitos de comportamiento y calidad se mantienen en esta especificación.

---

## 11. Decisiones

### 11.1 Confirmadas (2026-12-01)

| ID | Tema | Decisión | Aplica en |
|----|------|----------|-----------|
| D1 | Destino principal de la exportación | `web` primero y por defecto; `print` después | §6.6, Sprint 6 |
| D2 | Página como imagen al LLM | Desactivado por defecto, con consentimiento aparte; se compara en el Sprint 5 | §6.5 |
| D3 | Honoríficos | Configurables por serie. Por defecto se conservan y van en minúscula cuando van solos, salvo al inicio de frase | §2.2 |
| D4 | Proveedor LLM alternativo o local | Adaptador compatible con OpenAI en el Sprint 5; LLM local después del MVP. D9 la amplía y D10 adelanta los modelos locales | §6.5 |
| D5 | Notas al pie | `*` con una nota en la página y números con dos o más; cintillo por página, con opción de agruparlas al final del capítulo | §2.5, §6.6 |
| D6 | Licencia del proyecto | `MIT OR Apache-2.0` (dual, a elección de quien lo use) | §8, Sprint 0 |
| D7 | `comic-text-detector` | No se usa; se descarta definitivamente si el umbral adaptativo alcanza las métricas | §6.4, Sprint 3 |
| D8 | Estilo de rotulación a partir del texto original | Incluido en el MVP (2026-12-23). Se sugieren fuente, color, contorno y demás rasgos antes de traducir, y el tamaño se ajusta al colocar la traducción. El editor decide | §4.3, §6.4, §6.6, Sprint 6 |
| D9 | Libertad para elegir servicio o modelo | Cada persona elige: API con clave propia, cuenta de un servicio o modelo local, con GPU o sin ella (2026-12-30). El MVP prepara los contratos y ofrece API. Las cuentas y la lista de servicios llegan después; los modelos locales los adelanta D10. La CPU sigue siendo suficiente para las funciones obligatorias | §1, §6.4, §6.5, Sprint 5 y [después del MVP](plan-de-trabajo.md#después-del-mvp) |
| D10 | Cualquier manga, sin bloqueos | Musubi no filtra el contenido. Cada persona puede autorizar un proveedor principal y otro de respaldo, también un modelo local, que recibe lo que el principal rechace (2026-12-31). Los modelos locales pasan al MVP a través de un servidor del equipo. No ampara el material que sexualice a menores (§1), ni quitar firmas o créditos o reconstruir zonas censuradas. Las marcas de agua y los sellos se pueden borrar a mano, bajo la responsabilidad de cada persona (§1.1). Un proyecto se puede marcar como obra para adultos, y se sugieren los modelos locales medidos que mejor la traducen | §1, §1.1, §6.4, §6.5, §9, Apéndice A, Sprints 4, 5 y 7 |
| D11 | Redibujar texto sobre el dibujo | Musubi señala las onomatopeyas y los textos sin globo. El editor acepta o no cada uno, y señala a mano los que falten (2026-12-31). Sin aceptación, el dibujo no se toca | §2.3, §4.3, §6.4, §6.6, §6.9, Sprints 4, 6 y 7 |

### 11.2 Decisiones abiertas y validaciones técnicas

Las decisiones de producto D1–D11 están confirmadas. Una nueva decisión de producto se documenta con el siguiente ID, su motivo y la evidencia para confirmarla. Las siguientes elecciones técnicas se cierran con las pruebas del [plan de trabajo](plan-de-trabajo.md).

| Elección pendiente | Evidencia para decidir |
|--------------------|------------------------|
| Versión fijada de Rust y distribución de inferencia en Windows | Sprint 0. Compilar y ejecutar un modelo ONNX en CPU. Registrar la versión efectiva y los resultados y requisitos de DirectML/CUDA en los equipos disponibles |
| Adaptador PDF y representación de vista previa | **Cerrada en S0.5 (2026-12-03):** `krilla`, vista previa rasterizada por el backend y extracción normativa con `pdftotext -raw`. Evidencia en [la validación del Sprint 0](docs/validacion/sprint-0.md#s05-escena-pdf-y-segmentación-preliminar) |
| Umbral adaptativo para la máscara de texto | Sprint 3. Informar cobertura y precisión sobre máscaras anotadas y resolver D7 con evidencia. Sprint 4 verifica que la limpieza respeta el área autorizada |
| Aporte de las imágenes al proveedor remoto | Sprint 5. Comparación pareada con y sin imágenes sobre material autorizado. D2 sigue vigente |
| Biblia al retraducir un solo texto | Decisión del usuario antes de S5.4. Corregir un original deja obsoleta la biblia. Hay que elegir entre relanzarla antes, con otra petición y posibles aprobaciones retiradas, o permitir la anterior con un aviso. Hasta entonces se exige vigente |
| Clasificación de la letra original (D8) | Sprint 6. Comparar reglas sobre el trazo con un clasificador local de licencia verificada, sobre recortes anotados, y medir exactitud, confianza y tiempo en CPU |

---

## Apéndice A — Contratos JSON

Cada pasada tiene un esquema versionado de entrada y salida. El esquema valida la forma del mensaje. Los conjuntos de IDs, las referencias entre registros y los anclajes se validan en el cliente con los datos de la petición. Los ejemplos muestran las partes variables.

### A.1 Biblia del capítulo (pasada A)

**Entrada**

```json
{
  "chapter_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
  "target": "es-419",
  "glossary": [],
  "known_characters": [
    { "id": "01ARZ3NDEKTSV4RRFFQ69G5FB0", "name": "Aki", "gender": "desconocido" }
  ],
  "kind_candidate_ids": ["01ARZ3NDEKTSV4RRFFQ69G5FAX"],
  "regions": [
    {
      "id": "01ARZ3NDEKTSV4RRFFQ69G5FAW",
      "page": 6, "panel": 2, "order": 1,
      "kind": "DialogueBubble", "kind_conf": 0.96, "background": null,
      "text": "先輩、遅いですよ！", "ocr_conf": 0.94
    },
    {
      "id": "01ARZ3NDEKTSV4RRFFQ69G5FAX",
      "page": 6, "panel": 2, "order": 2,
      "kind": "BackgroundText", "kind_conf": 0.42, "background": null,
      "text": "ドン", "ocr_conf": 0.89
    }
  ]
}
```

**Salida**

```json
{
  "characters": [
    { "ref": "c1", "character_id": null, "name": "Hana", "gender": "f", "speech": "Habla despacio." },
    { "ref": "c2", "character_id": "01ARZ3NDEKTSV4RRFFQ69G5FB0", "name": "Aki", "gender": "desconocido", "speech": "Habla de forma directa." }
  ],
  "relations": [
    { "from": "c2", "to": "c1", "relation": "kohai de", "register": "tu" }
  ],
  "terms": [
    { "source": "文化祭", "target": "festival cultural", "note_candidate": true }
  ],
  "kind_suggestions": [
    { "id": "01ARZ3NDEKTSV4RRFFQ69G5FAX", "kind": "SfxFloating", "confidence": 0.8 }
  ]
}
```
* Cada `ref` es único y toda relación referencia dos alias declarados en `characters`. Un `character_id` no nulo debe aparecer en `known_characters` y se usa como máximo una vez. Para personajes nuevos, `character_id` es `null` y el cliente asigna un ID al confirmar la biblia del capítulo.
* `gender` admite `f`, `m`, `otro` o `desconocido`. `register` admite `tu`, `usted`, `vosotros`, `ustedes` o `null` si no es aplicable o es desconocido.
* `kind_candidate_ids` es un subconjunto sin duplicados de `regions`. `kind_suggestions` admite cero o una sugerencia por ID candidato, con tipo distinto de `Ignore` y confianza entre 0 y 1. Una sugerencia ausente deja el caso en el flujo de clasificación local.
* `panel` puede ser `null`. `kind_conf` y `ocr_conf` pueden ser `null` si no hay una confianza automática. `background` admite `Label`, `Note`, `Ignore` o `null` si queda por decidir o no aplica.

### A.2 Traducción por lotes (pasada B)

**Entrada**

```json
{
  "chapter_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
  "target": "es-419",
  "batch_pages": [6],
  "regions": [
    {
      "id": "01ARZ3NDEKTSV4RRFFQ69G5FAW",
      "page": 6, "panel": 2, "order": 1,
      "kind": "DialogueBubble", "background": null,
      "text": "先輩、遅いですよ！",
      "ocr_conf": 0.94,
      "max_chars": 42
    }
  ]
}
```

**Salida**

```json
{
  "translations": [
    {
      "id": "01ARZ3NDEKTSV4RRFFQ69G5FAW",
      "text": "¡Llegas tarde, senpai!",
      "speaker": "01ARZ3NDEKTSV4RRFFQ69G5FB0",
      "register": "tu",
      "footnote": {
        "term": "senpai",
        "occurrence": 1,
        "explanation": "N. del T.: Se usa para dirigirse a quien tiene más antigüedad en un grupo."
      },
      "flags": []
    }
  ],
  "glossary_suggestions": []
}
```
* `batch_pages` enumera las páginas del lote, y cada región aparece una vez. En la respuesta, `translations` debe contener cada ID enviado exactamente una vez. `max_chars` es un entero positivo o `null`, y orienta la redacción.
* `speaker` es un `CharacterId` de la biblia o `null`. Si el ID tiene formato válido pero es desconocido, se registra `null` y se añade `ambiguo`.
* `footnote` puede ser `null`. Para una nota en un rótulo, `occurrence` es la posición empezando en 1 entre las coincidencias literales del término en el texto traducido. El cliente exige una coincidencia válida y guarda el intervalo UTF-8 y la huella del texto. En `BackgroundText` tratado como `Note`, `occurrence` es `null` y el anclaje apunta a la región. En ambos casos la explicación cumple el prefijo y el límite de la guía.
* `flags` admite `ocr_dudoso`, `no_cabe`, `ambiguo`, `juego_de_palabras` y `no_traducido`. `ocr_dudoso` se representa una vez como incidencia de confianza. `no_cabe` orienta la revisión y el desborde se verifica al componer la escena. Con `no_traducido` el modelo declara que no va a traducir esa región: `text` es `null`, los demás campos se ignoran y la región sigue las reglas de un rechazo (§6.5). `text` no puede ser `null` en otro caso.
* En el modo reducido (§6.5), la respuesta es texto plano con una línea por elemento: el ID y la traducción en B, y el alias, el nombre y el género en A. En B, un ID seguido solo de `#no_traducido` equivale a esa bandera, para que un texto rechazado no invalide el lote. El cliente la convierte en la salida normal, con los demás campos vacíos, y aplica la misma validación de IDs.

## Apéndice B — Manifiesto de modelos (ejemplo)

El ejemplo muestra la estructura. Cada entrada instalable requiere una URL inmutable, un SHA-256 real y el enlace a la licencia de la revisión exacta. `bytes` es el tamaño de la descarga: sirve para decir cuánto falta y por dónde va, y una descarga de otro tamaño se rechaza (precisión de implementación).

```toml
[[model]]
id       = "bubble-detector"
role     = "detection"
url      = "https://huggingface.co/<org>/<repo>/resolve/<commit>/detector.onnx"
sha256   = "<hash>"
bytes    = 171000000
version  = "rtdetr-v2-r50vd"
license  = "Apache-2.0"
license_url = "https://huggingface.co/<org>/<repo>/blob/<commit>/LICENSE"
optional = false
```

Una biblioteca nativa se declara por plataforma. Se conserva el archivo comprimido original, que contiene los avisos de licencia, y de él se extrae solo la biblioteca, con su propia huella.

```toml
[[library]]
id       = "pdfium-win-x64"
platform = "windows-x86_64"
url      = "https://github.com/<org>/<repo>/releases/download/<versión>/pdfium-win-x64.tgz"
sha256   = "<hash del archivo comprimido>"
bytes    = 3500000
entry    = "bin/pdfium.dll"
entry_sha256 = "<hash de la biblioteca>"
file     = "pdfium.dll"
version  = "<versión>"
license  = "BSD-3-Clause AND Apache-2.0, con avisos de terceros en licenses/"
license_url = "https://<enlace por commit a la licencia de la versión exacta>"
```
