# Plan de trabajo de Musubi

**Especificación de referencia** v2.3 · **Fecha de referencia** 2026-12-01 · **Estado inicial** Planificado · **Primera tarea** S0.1

Musubi entrega una CLI y un editor de Windows para traducir y rotular manga de japonés o inglés a español. El recorrido de aceptación comienza con la importación de un capítulo, pasa por OCR, limpieza, traducción, maquetación y revisión humana, y termina con un PDF web autorizado. El perfil print y la exportación PNG también forman parte de la primera fase. El alcance completo, las reglas editoriales y las decisiones D1–D11 se consultan en la [especificación técnica](contexto.md).

- [Cómo ejecutar y registrar el trabajo](#ejecución-del-plan)
- [Secuencia de sprints](#secuencia-de-sprints)
- [Sprint 0](#sprint-0) · [Sprint 1](#sprint-1) · [Sprint 2](#sprint-2) · [Sprint 3](#sprint-3)
- [Sprint 4](#sprint-4) · [Sprint 5](#sprint-5) · [Sprint 6](#sprint-6) · [Sprint 7](#sprint-7)
- [Después del MVP](#después-del-mvp) · [Comprobaciones y evidencia](#comprobaciones-y-evidencia) · [Cobertura de requisitos](#cobertura-de-requisitos)

## Ejecución del plan

1. **Identificar la siguiente tarea.** Revisar `contexto.md`, las reglas del repositorio y la evidencia existente. Partir de la primera tarea pendiente con sus dependencias satisfechas. Reutilizar avances encontrados y comprobarlos antes de repetirlos.
2. **Mantener el alcance.** Ejecutar los pasos de la tarea y comprobar el resultado desde su punto de entrada normal. Una dependencia indica la salida que debe estar disponible para ejecutar la tarea. Cuando la salida exigida es una prueba real, una simulación permite preparar el trabajo y la verificación real queda pendiente. Incorporar código provisional únicamente cuando la tarea identifica dónde y cuándo se reemplaza.
3. **Registrar la evidencia.** Usar el ID de la tarea en los cambios y actualizar el registro del sprint con estado, comando o procedimiento, resultado observable y referencia a la revisión probada. Si se deja trabajo pendiente, registrar el paso exacto para retomarlo.
4. **Resolver los bloqueos.** Anotar la tarea, el insumo ausente o fallo reproducible, quién puede resolverlo y qué comprobación queda pendiente. Mientras tanto, avanzar en las tareas independientes o preparar su verificación con datos sintéticos. La evidencia sintética y la real se registran por separado.
5. **Cerrar con el criterio de la tarea.** Solo marcar como verificado un resultado observado. Para decisiones técnicas de §11.2, guardar los resultados comparados y el motivo de la elección. Si la solución requiere cambiar una decisión de producto, registrar la propuesta y limitar el trabajo dependiente a lo que permita la especificación vigente. [Decisiones y validaciones técnicas](contexto.md#112-decisiones-abiertas-y-validaciones-técnicas).

Los estados de las tareas son **Pendiente**, **En curso**, **Bloqueada** y **Verificada**. Al asignar trabajo se registra el responsable técnico y, cuando haya material privado o validación editorial, la persona que aporta ese insumo. Los sprints expresan orden y dependencias. Las fechas se fijan al programar cada entrega.

## Secuencia de sprints

| Sprint | Entrega | Para cerrar |
|--------|---------|-------------|
| [0](#sprint-0) | Base Rust, CI de Windows, PDF borrador sintético y decisiones técnicas tempranas | Ruta real de CLI probada con datos simulados, inferencia CPU ejecutada, representación de escena y adaptador PDF seleccionados con evidencia |
| [1](#sprint-1) | Dominio, almacenamiento, historial y ejecución reanudable | Fallos y ediciones concurrentes probados en proyectos temporales, con reutilización de resultados válidos |
| [2](#sprint-2) | Ingesta real, anotador Desktop y protocolo del corpus | Un capítulo completo importado en orden con memoria medida y anotaciones recuperables al reabrir |
| [3](#sprint-3) | Detección, máscaras de texto y globo, orden, clasificación y OCR japonés | Primera evaluación de visión y decisión documentada sobre el umbral adaptativo |
| [4](#sprint-4) | OCR inglés, limpieza híbrida, redibujado aceptado por el editor, parches y anclas | Ruta local funcional en ambos idiomas y cero alteraciones fuera del área autorizada en las pruebas |
| [5](#sprint-5) | Traducción contextual, consentimiento, modelos locales, respaldo ante rechazos, glosario y notas | Contratos, reanudación y permisos verificados. Cobertura de IDs en diez capítulos y comparación visual con material autorizado |
| [6](#sprint-6) | Escena definitiva, revisión, PDF web y PNG, luego print y archivos CBZ | Piloto real y exportaciones de la revisión exacta aprobada, con fidelidad y texto buscable comprobados |
| [7](#sprint-7) | Editor completo, instalación Windows y matriz de crates | Un editor completa un capítulo desde Desktop. El paquete y la CI se validan para los destinos previstos |

## Sprint 0

**Objetivo.** Ejecutar la CLI desde una carpeta sintética hasta un PDF borrador y comprobar los riesgos técnicos antes de consolidar sus adaptadores. [Arquitectura](contexto.md#3-arquitectura-del-monorepo-cargo-workspace) y [validaciones pendientes](contexto.md#112-decisiones-abiertas-y-validaciones-técnicas).

### S0.1 Workspace y CI de Windows

**Depende de** la especificación v2.3 y un entorno Windows x64 con Rust, Git y las herramientas de compilación MSVC y SDK de Windows.

1. Preparar el repositorio local si aún no existe. Crear el workspace con edición 2024 y resolver 3, `rust-toolchain.toml`, `Cargo.lock`, `.gitignore`, licencias MIT y Apache-2.0 y `deny.toml`. Crear los crates a medida que sus puntos de entrada se necesiten y mantener el grafo de dependencias de §3.1. Documentar el entorno y los comandos locales en `docs/desarrollo.md`.
2. Incorporar errores tipados en las librerías y trazas con IDs de ejecución, capítulo, página y etapa, cuando apliquen. Los datos operativos quedan separados del contenido editorial.
3. Configurar la CI base en Windows con la ruta CPU, formateo, compilación, Clippy, pruebas y `cargo-deny`. Usar el lockfile y fijar las versiones de las herramientas de CI. Registrar la versión inicial de Rust y revisarla con el resultado de S0.4.

**Se cierra cuando** los comandos de la [línea base de verificación](#comprobaciones-y-evidencia) pasan en Windows y el flujo de CI está preparado para reproducirlos. Para acreditar la ejecución en CI, guardar el resultado del job cuando el runner esté disponible.

### S0.2 Manifiesto e instalación de modelos

**Depende de** S0.1.

1. Crear `models/manifest.toml` según el Apéndice B. Mantener la revisión, URL inmutable, SHA-256, licencia y enlace al origen por artefacto, incluidos modelos, tokenizadores y configuraciones cuando correspondan. Excluir `models/downloads/` del repositorio.
2. Implementar `musubi init-models`. Mostrar las licencias, descargar a un archivo temporal, verificar la huella y activar el recurso solo tras comprobarlo. Conservar el recurso válido anterior si se interrumpe la instalación o el nuevo hash no coincide.
3. Implementar `--verify` como comprobación exclusivamente local. Distinguir recursos requeridos ausentes, recursos opcionales ausentes y artefactos alterados. Solo un recurso opcional ausente permite continuar sin él en la ruta base. Probar con recursos de ensayo válidos, ausentes, alterados y con una instalación interrumpida. Usar un origen de prueba controlado, sin depender de un servidor externo en CI.

**Se cierra cuando** la instalación activa solo el artefacto íntegro y la verificación informa qué recurso falta o falla, sin descargarlo. [Manifiesto de referencia](contexto.md#apéndice-b--manifiesto-de-modelos-ejemplo).

### S0.3 Recorrido sintético de CLI a PDF

**Depende de** S0.1.

1. Generar al menos dos páginas sintéticas con nombres que prueben el orden natural, regiones conocidas y traducciones de prueba distintas. Usar datos y una fuente aptos para reutilizar en CI.
2. Conectar ingesta de carpeta, detección simulada, propuestas de traducción precargadas, composición inicial y exportación mediante el punto de entrada normal de la CLI. El montaje inyecta solo los datos y servicios simulados. `--local-only` sigue usando el flujo real y no llama a un proveedor.
3. Ejecutar la ruta `musubi run --project … --input … --lang ja --target es-419 --local-only --draft --out …` en una prueba de integración de `musubi-cli`. El montaje crea un directorio temporal propio y conserva como artefacto de CI solamente el PDF sintético y los datos de verificación.

**Se cierra cuando** el PDF abre, tiene el número y el orden esperados de páginas, se extrae el texto sintético correcto y cada página tiene marca visible de borrador. El nombre y los metadatos contienen `BORRADOR`. El caso se ejecuta con `cargo test --locked -p musubi-cli --test s0_draft`.

### S0.4 Inferencia CPU y variantes Windows

**Depende de** S0.1 y S0.2.

1. Encapsular la inicialización de `ort` en el adaptador de visión. Probar la combinación candidata de la especificación con un ONNX pequeño, de licencia comprobada y salida conocida. Registrar versiones efectivas de Rust, runtime y librerías nativas. Si es necesario ajustar el toolchain, repetir S0.1.
2. Ejecutar el mismo caso en CPU y en DirectML o CUDA cuando haya equipo. Registrar Windows, dispositivo, controlador, proveedor elegido y error reproducible ante un acelerador ausente. Comprobar que se conserva la ruta CPU.
3. Registrar qué combinación se puede distribuir. Las variantes pendientes quedan identificadas por hardware o dependencia faltante y se validan antes de empaquetarlas en S7.4.

**Se cierra cuando** CPU produce la salida esperada en Windows y quedan registrados el toolchain confirmado, el comportamiento de la selección de proveedor y los resultados o límites de los ensayos de GPU. [Contrato de inferencia](contexto.md#64-musubi-vision).

### S0.5 Escena, PDF y segmentación preliminar

**Depende de** S0.3.

1. Crear una página de referencia con globo irregular, signos y tildes del español, una fuente de sustitución y una etiqueta rotada. Comparar la escena candidata de Rust con una vista previa de prueba y su PDF.
2. Renderizar ambos a 150 DPI con el mismo tamaño de página. Medir colocación y saltos con tolerancia geométrica inicial de un píxel. Comprobar fuentes incrustadas y extracción de texto, incluidos los glifos de sustitución. Registrar la tolerancia y el método de comparación que se usarán en S6.
3. Probar máscara de globo cerrado, unido, abierto y con fondo complejo. Distinguir máscara apta, provisional y ausente. Verificar el caso de texto que desborda en tamaño mínimo y la preservación de píxeles cuando la máscara solo sirve para vista previa.
4. Registrar la elección de adaptador PDF y representación de vista previa con entradas y resultados. Si el candidato falla en geometría o extracción, repetir la prueba con el adaptador alternativo antes de cerrar la elección.

**Se cierra cuando** se puede reproducir una escena equivalente en ambas salidas con texto extraíble, y las limitaciones de segmentación y ajuste quedan caracterizadas para S3 y S6.

### S0.6 Revisión de Koharu

**Depende de** S0.1.

1. Revisar la versión de Koharu fijada en el contexto. Comparar la escena, el renderer y la exportación por capas con el contrato de Musubi. Identificar qué patrón se puede reutilizar y qué dependencias arrastraría una incorporación de código.
2. Registrar la recomendación, versión y alcance. Si se incorpora código, fijar la revisión y conservar licencias y avisos de atribución. La exportación PSD se mantiene en una fase posterior.

**Se cierra cuando** la evidencia del sprint explica qué se adopta y qué se deja como referencia. [Proyectos de referencia](contexto.md#7-proyectos-de-referencia).

**Cierre del sprint.** Completar S0.1–S0.6, conservar la ejecución de CI y registrar las decisiones de CPU, escena y PDF. Una GPU sin equipo de prueba queda pendiente para la variante de distribución.

## Sprint 1

**Objetivo.** Hacer que un proyecto pueda abrirse, editarse y reanudar una ejecución interrumpida sin perder trabajo editorial. Las etapas de este sprint usan resultados controlados. [Modelo de datos](contexto.md#4-modelo-de-datos) y [pipeline](contexto.md#5-pipeline).

### S1.1 Dominio y contratos de etapa

**Depende de** S0.1.

1. Implementar en `musubi-domain` IDs ULID, serie, capítulo, página, viñeta, región, nota, máscara, referencia de recurso y parche. Validar que las referencias pertenezcan a su página o capítulo. Mantener coordenadas de trabajo y tamaño físico separados, con geometría finita, máscaras de página o recorte y origen arriba a la izquierda.
2. Definir `StyleGuide`, `RegionKind`, tratamiento del fondo, `Tracked<T>`, `OptionalField<T>`, `Stage`, estado de revisión e incidencias. Separar estado de cada etapa de la vista de progreso de una región.
3. Definir entradas, salidas y errores de los adaptadores de ingesta, detector, segmentador de globo, OCR, inpainting, traducción y composición según los contratos que usará el pipeline. Mantener el dominio libre de E/S y de dependencias internas.

**Se cierra cuando** las pruebas del dominio distinguen `Unset`, valor propuesto y `ClearedByHuman`, comprueban referencias y geometría válidas y muestran que una propuesta no cambia decisiones humanas.

### S1.2 Bases SQLite y recursos inmutables

**Depende de** S1.1.

1. Implementar `musubi-store` con migraciones de `project.sqlite` y `series.sqlite`, `rusqlite` con SQLite incluido, WAL por base y claves foráneas por conexión. Persistir datos editoriales, vínculos, huellas, estados de ejecución, revisiones y `project_events`. Las operaciones de serie y capítulo se confirman en sus propias bases.
2. Crear la estructura `.musubi` de §4.5. Guardar archivos de imagen, máscaras y parches por huella. Escribir y sincronizar el recurso temporal en el mismo volumen, publicarlo como inmutable y después confirmar su referencia en SQLite. Conservar originales y referencias de revisiones históricas.
3. Guardar la versión de serie aplicada al capítulo y los datos necesarios para reconstruir sus entradas. Al reabrir, comprobar recursos referenciados y distinguir recurso ausente de recurso huérfano. La limpieza de huérfanos conserva lo que usen el historial y las revisiones.

**Se cierra cuando** se crea y reabre un proyecto desde las migraciones, se rechazan vínculos inválidos y una interrupción entre la escritura del derivado y su referencia deja las unidades confirmadas accesibles. La prueba conserva archivos válidos y reproduce el estado tras reiniciar.

### S1.3 Reconciliación y orden editorial

**Depende de** S1.1 y S1.2.

1. Identificar fusiones, divisiones y descartes humanos antes de hacer el emparejamiento ordinario por IoU. Aplicar el umbral inicial del contexto, desempate estable y correspondencia uno a uno. Mantener ID en coincidencias, asignar un ID a cada detección nueva y archivar propuestas desaparecidas sin intervención editorial.
2. Conservar las regiones y viñetas intervenidas, incluidas aprobadas o ausentes en la nueva detección. Registrar `RegionConflict` cuando la correspondencia sea ambigua y guardar las detecciones nuevas como propuestas. En `Ignore`, preservar el descarte, absorber coincidencias inequívocas y señalar el solapamiento con otras regiones.
3. Persistir secuencias manuales de IDs y derivar ordinales. Probar la inserción de una región nueva entre existentes, sin alterar su orden relativo fijado.

**Se cierra cuando** las pruebas de propiedades y los casos de fusión, división, empate, desaparición y nueva detección demuestran que el reprocesado conserva el trabajo editorial y produce el mismo emparejamiento con las mismas entradas. [Protección de las ediciones humanas](contexto.md#44-protección-de-las-ediciones-humanas).

### S1.4 Orquestación, caché y reanudación

**Depende de** S1.1, S1.2 y S1.3.

1. Implementar la API compartida por CLI y Desktop. Ofrecer entrada bloqueante y asíncrona sobre la misma orquestación. Acotar páginas en vuelo, tareas CPU y E/S fuera de los trabajadores asíncronos. Las etapas reciben datos del dominio, y el pipeline lee y escribe en el almacén.
2. Modelar unidad y alcance por etapa. Calcular la huella a partir de entradas efectivas, recursos, decisiones humanas, configuración y versiones aplicables. Distinguir pendiente, vigente, obsoleta, fallida y omitida. Guardar salida, huella y estado juntos tras comprobar que las entradas y permisos de escritura siguen vigentes.
3. Implementar el avance por unidad y cancelación. Al cancelar, detener la admisión de trabajo nuevo y descartar resultados tardíos. Al reanudar, reutilizar unidades confirmadas y recalcular las requeridas con recursos perdidos o huella diferente.
4. Probar la tabla de invalidación con dos páginas y un prefijo de capítulo. Cambiar caja, máscara, orden, fuente, texto y parches por separado. Verificar el alcance local, la invalidación por prefijo y la ausencia de llamadas remotas por una edición. Representar con dobles de prueba el estado de intento remoto incierto, cuya conexión real se hace en S5.4.

**Se cierra cuando** una interrupción controlada después de confirmar una unidad permite reutilizarla al reiniciar, y la cancelación y una edición posterior al inicio de una etapa impiden confirmar su resultado atrasado. [Invalidación de la especificación](contexto.md#51-invalidación).

### S1.5 Comandos editoriales e historial

**Depende de** S1.1, S1.2 y S1.4.

1. Implementar comandos para fijar, despejar, reactivar propuestas, confirmar valores obsoletos y aplicar ediciones a regiones, viñetas, página y notas. Validar la revisión esperada. Guardar la modificación y su evento en la misma transacción.
2. Implementar deshacer y rehacer como nuevos comandos persistidos. Ambos pasan por la invalidación y el cálculo de revisión actuales. Reabrir el proyecto antes de probar el historial.
3. Implementar el contrato de aprobación ligado a una revisión y la confirmación de página sin rotulación. Usar escenas controladas para probarlo. S6.4 conecta estos comandos a la escena definitiva y al control de exportación.

**Se cierra cuando** los comandos se recuperan tras reabrir, una corrección conserva el valor anterior cuando proceda y lo marca obsoleto, y un comando basado en una revisión antigua no se aplica sobre una más nueva.

### S1.6 Creación, reanudación e inspección en CLI

**Depende de** S0.3, S1.4 y S1.5.

1. Conectar `musubi run` a la creación con `--input` y a la reapertura con `--project`. Validar opciones y dependencias de `--from` y `--until` con las etapas disponibles. Integrar `--local-only` y el informe `--report` con estados y contadores.
2. Implementar `musubi inspect` con resumen de regiones, etapas, incidencias y cola, además de filtro `--page`. Identificar proyecto inválido, página inexistente y recursos faltantes con diagnósticos claros.
3. Conectar la salida de borrador del recorrido sintético al mismo proyecto reanudable. Mantener los informes operativos sin guion, traducciones ni contenido de los artefactos.

**Se cierra cuando** una prueba invoca la CLI, crea el proyecto, detiene y reanuda el procesamiento, obtiene el resumen por página y recibe un diagnóstico útil si pide empezar en una etapa sin sus entradas.

**Cierre del sprint.** Completar S1.1–S1.6 y registrar las pruebas de persistencia, reconciliación, edición concurrente, cancelación y reapertura. Guardar el procedimiento exacto que reproduce una ejecución interrumpida.

## Sprint 2

**Objetivo.** Importar capítulos reales con memoria acotada y disponer de un editor que produzca y recupere las anotaciones que necesita el Sprint 3. [Ingesta](contexto.md#63-musubi-ingest) y [datos de prueba](contexto.md#8-modelos-y-datos-de-prueba).

### S2.1 Ingesta de carpetas

**Depende de** S1.2 y S1.6.

1. Aceptar PNG, JPG, JPEG y WEBP. Rechazar la carpeta también si contiene las imágenes de otros formatos que enumera la especificación, que hasta ahora se ignoraban. Ordenar por nombre en orden natural, con los números por su valor, y aplicar un desempate estable. Persistir el número de página y la asociación al recurso de origen para que la reanudación conserve IDs y orden.
2. Normalizar orientación, dimensiones, DPI efectivo y color. Aplicar el DPI de ingesta a los archivos sin resolución utilizable y registrar que fue asumido. Respetar perfiles ICC y mantener las páginas grises en gris.
3. Leer y persistir por página con el límite de concurrencia de S1.4. Si una imagen admitida está dañada, identificar el archivo y mantener disponibles las páginas ya confirmadas para reanudar.

**Se cierra cuando** una carpeta con nombres no consecutivos, formatos mixtos, color y gris se importa en el orden previsto, y el diagnóstico y reintento de un archivo dañado no duplican páginas confirmadas.

### S2.2 Ingesta PDF

**Depende de** S1.2 y S2.1.

1. Fijar PDFium para Windows, conectar `pdfium-render` y documentar cómo se localiza la biblioteca. Cubrir el diagnóstico de biblioteca ausente, documento ilegible y página que falle.
2. Extraer a resolución nativa cuando una única imagen reproduzca el área visible y la orientación. Renderizar si hay capas u otras transformaciones sin equivalencia directa, a 300 DPI por defecto. Guardar dimensiones físicas según el área visible y rotación, y confirmar cada página por separado.
3. Preparar casos de imagen única, página con capas, recorte, rotación y escalas de color. Comparar la página de trabajo con la visible del PDF y probar reanudación tras un fallo de ingesta.

**Se cierra cuando** cada caso toma la ruta prevista, el contenido visible y el tamaño físico se conservan, y un fallo no invalida páginas ya confirmadas cuyo origen siga vigente.

### S2.3 Anotador Desktop

**Depende de** S1.5 y S2.1.

1. Crear `apps/musubi-desktop` con Tauri v2, React, TypeScript y react-konva. Fijar el gestor y lockfile del frontend y documentar la generación de tipos Rust→TS. Usar npm como punto de partida y definir los scripts `generate:types`, `typecheck` y `build` en `package.json`.
2. Abrir un proyecto existente y navegar páginas. Servir imágenes mediante protocolo de recursos acotado al proyecto. Dibujar cajas, contornos y viñetas en coordenadas de página con la misma transformación de zoom y desplazamiento para mostrar y editar.
3. Editar cajas, contornos, tipo, orden y texto fuente mediante los comandos de S1.5. Guardar el cambio y la revisión devuelta por Rust antes de darlo por confirmado. Mostrar errores de guardado o revisión obsoleta y permitir retomar el trabajo.
4. Documentar cómo anotar y recuperar una página. Para las máscaras de texto por píxel se puede usar una herramienta local auxiliar que conserva las coordenadas definidas en S1.1.

**Se cierra cuando** se anota una página completa, se cambia el zoom, se guarda y se reabre con el mismo contenido, orden e IDs. La comprobación de tipos y compilación de Desktop pasa en Windows.

### S2.4 Corpus y prueba de capítulo completo

**Depende de** S2.2 y S2.3, y de acceso a un capítulo de 25 páginas autorizado para uso local. Por decisión del usuario del 2026-12-31, las 21 páginas de `cap-01` bastan como capítulo inglés de calibración.

1. Importar el capítulo por una ruta habitual de usuario. Registrar orden, tiempo, pico de memoria y máximo de páginas en vuelo. Comprobar que la escala física y la orientación se mantienen de principio a fin.
2. Redactar `docs/anotacion.md` con el formato de referencia que consumirá `musubi bench`. Identificar versión y capítulos de la muestra, páginas y tamaños, regiones, viñetas, orden, clases, texto de referencia y coordenadas de máscaras de texto y de globos. Incluir reglas para anotar casos ambiguos y distinguir una máscara ausente de una anotación incompleta. Dar una forma de saber qué carpeta del proyecto corresponde a cada página, porque las máscaras se pintan sobre su imagen.
3. Preparar capítulos separados para calibración y evaluación bajo `MUSUBI_GOLDEN_DIR`, fuera del repositorio. Verificar que hay ejemplos de fondos lisos, tramas, globos abiertos y unidos, SFX, fondo integrado y orden de lectura ambiguo. Revisar las clases aplicadas y las máscaras de texto y de globos del subconjunto que evaluará D7 y la IoU de globo.
4. Identificar con edición quién puede revisar el piloto y qué muestra se puede enviar opcionalmente a un proveedor en S5.6. La autorización de uso local y la autorización de texto o imágenes remotos se registran por separado.

**Se cierra cuando** el capítulo completo se importa con concurrencia acotada y el formato se comprueba con la exportación y relectura de una página anotada. El informe registra tamaño, límites de la muestra y ubicación local por alias o ID.

**Cierre del sprint.** Completar S2.1–S2.4. Entregar el editor mínimo y el protocolo de anotación a quien prepare el corpus del Sprint 3.

## Sprint 3

**Objetivo.** Obtener cajas, máscaras, orden, clases y OCR japonés sobre páginas reales y medir su calidad con una muestra separada de la calibración. [Visión](contexto.md#64-musubi-vision) y [métricas](contexto.md#9-calidad-y-métricas).

### S3.1 Adaptador de inferencia y artefactos de visión

**Depende de** S0.2, S0.4 y S1.4.

1. Convertir el ensayo de `InferenceBackend` en el adaptador de producción. Reutilizar sesiones y limitar concurrencia e hilos según S1.4 al conectarlo. Informar el proveedor efectivo por artefacto y preservar CPU cuando falle la aceleración.
2. Fijar los artefactos exactos del detector y del OCR japonés, incluida la revisión de exportación a ONNX. Declarar y comprobar en el manifiesto licencias, huellas, configuraciones, procesadores y diccionarios o tokenizadores necesarios.
3. Documentar tensores, canales, orden, dimensiones y normalización por modelo. Añadir un caso con entradas y salidas conocidas para detectar incompatibilidades de modelo o formato antes de procesar capítulos.

**Se cierra cuando** la ruta CPU carga y ejecuta los artefactos verificados y un recurso ausente, de huella incorrecta o con contrato de tensor incompatible produce un diagnóstico útil.

### S3.2 Detección y máscaras de texto

**Depende de** S1.3, S2.1 y S3.1.

1. Decodificar las cajas `bubble`, `text_bubble` y `text_free` del detector candidato. Conservar el vínculo entre la geometría del modelo y la imagen de trabajo. Invertir la transformación de escala y recorte, recortar al área de página y registrar confianza.
2. Entregar las cajas candidatas a la reconciliación del pipeline. Calcular la máscara de texto por umbral adaptativo en la caja efectiva, incluida una caja corregida a mano. Persistir su huella y el origen del recorte. El cambio manual de una caja vuelve a calcular su máscara aunque se reutilicen las detecciones de página.
3. Preparar casos de tinta clara y oscura, tramas, texto cerca del borde y regiones superpuestas. Mantener separadas la salida de cajas y la máscara por píxel para poder medir ambas.

**Se cierra cuando** las cajas se alinean con las coordenadas de trabajo y la máscara se regenera tras una edición, conservando el ID y la geometría humana. Las salidas sirven de entrada al benchmark de S3.6.

### S3.3 Segmentación de globos

**Depende de** S0.5 y S3.2.

1. Buscar la región de fondo conexa dentro de la caja de globo, rellenar huecos de texto y suavizar su contorno. En globos unidos o abiertos, intentar la separación por estrechamientos. En texto libre, buscar un contenedor narrativo cerrado.
2. Identificar máscaras aptas, provisionales y ausentes. Conservar las correcciones de máscara del editor. Cuando un globo que debería limpiarse tiene una máscara ausente, vacía o provisional, registrar `MissingBubbleMask`. Aplicar `MissingTextMask` si falta una máscara de texto utilizable. Incluir en la máscara de texto el contorno de las letras (§6.4), que S3.2 deja fuera, con casos de contorno claro y oscuro sobre dibujo y trama.
3. Cubrir globos cerrados, unidos, abiertos, con trama, un recuadro narrativo y texto libre sin contenedor. Incluir una elipse provisional y comprobar que no habilita la limpieza.

**Se cierra cuando** cada caso devuelve un contorno y una decisión de aptitud coherentes con la anotación o una incidencia que el editor puede resolver.

### S3.4 Viñetas, orden y clasificación local

**Depende de** S1.3 y S3.3.

1. Segmentar viñetas con medianiles y componentes conexas. Ordenar viñetas y regiones de derecha a izquierda y de arriba abajo, conforme al sentido de lectura del manga. Resolver empates de forma estable y dejar una región sin viñeta si el vínculo es ambiguo. Mantener las secuencias editoriales y recalcular los ordinales derivados.
2. Clasificar con tipos y niveles de confianza del contexto. Diferenciar la propuesta heurística, el tipo humano y la clasificación efectiva. Conservar la evidencia de arte protegido cuando haya duda sobre si limpiar. La integración de sugerencias de la pasada A se añade en S5.3.
3. Probar viñetas superpuestas, componentes sin asociación, reordenación manual, una clasificación incierta dentro del grupo limpiable y otra que afecte arte protegido.

**Se cierra cuando** el orden total es reproducible, las prioridades humanas se conservan y los casos ambiguos quedan en la cola adecuada. Una duda sobre arte protegido deshabilita su limpieza.

### S3.5 OCR japonés

**Depende de** S3.1, S3.2 y S3.4.

1. Ejecutar `manga-ocr` sobre recortes con margen en la imagen de origen. Validar procesador, encoder, decoder, tokenizador y fin de decodificación frente a ejemplos de referencia anotados. Probar texto vertical y horizontal.
2. Calcular la confianza a partir de las probabilidades de tokens y calibrarla con la parte asignada del corpus. La calibración con el corpus se hace en S3.6, porque todavía no hay un capítulo japonés anotado; hasta entonces el umbral es provisional. Conservar el reconocimiento bruto y aplicar correcciones de furigana solamente cuando sean fiables. Mantener el texto efectivo fijado por el editor.
3. Marcar las SFX dudosas con `LowOcrConfidence`. En la salida de la etapa, identificar esas lecturas como pendientes de confirmación para que S5.4 pueda excluirlas del lote.

**Se cierra cuando** OCR entrega texto, origen y confianza reproducibles, conserva el valor humano al repetirse y el benchmark puede medir CER japonés sobre la referencia.

### S3.6 Benchmark local y resolución de D7

**Depende de** S2.4, S3.2, S3.3, S3.4 y S3.5.

1. Implementar `musubi bench --dataset <directorio>` con lectura del formato de S2.4 y configuración del corpus local. Validar esquema de anotaciones, cantidad de páginas y separación por capítulo. El benchmark usa la ruta local. El corpus no contiene las imágenes: localizarlas por su huella en los proyectos que se indiquen, ampliar para ello la orden en §6.8, e incluir en el informe la huella de la muestra que calcula el lector. Acotar los píxeles de máscara de un capítulo o permitir cancelar entre páginas.
   Por decisión del usuario del 2026-12-31, ni la forma de los signos ni los símbolos como `♥` cuentan al medir el CER, en ningún idioma. El criterio está en §9 y en [docs/anotacion.md](docs/anotacion.md).
2. Medir detección con emparejamiento por IoU, clasificación por grupo limpiable o protegido, IoU de globo sobre la máscara de globos con faltantes en cero y contando una vez el que comparten varios textos, orden de pares consecutivos y CER japonés. Medir precisión y cobertura de máscara de texto sobre recortes anotados antes de dilatar, con el tipo de fondo calculado, siguiendo las reglas de §9 y de [docs/anotacion.md](docs/anotacion.md). Medir también el efecto del orden de la codificación de posición del detector y de las versiones de 8 bits de los modelos, según [S3.1](docs/validacion/sprint-3.md).
3. Ajustar los umbrales en calibración, incluido el de lectura dudosa de las SFX, y ejecutar la evaluación sobre la muestra ya separada. Informar numeradores, denominadores, configuración, versiones, errores por grupo y falsos positivos sobre arte.
4. Comparar máscara de texto con cobertura ≥ 95 % y precisión ≥ 90 %. Si alcanza ambos objetivos, registrar la resolución de D7. Si falla, identificar qué fondos requieren ajuste o máscara revisada, dejar constancia del trabajo correctivo y medirlo con una evaluación separada. Incorporar otro artefacto requiere revisar su licencia y la decisión del contexto.

**Se cierra cuando** el informe reproduce las métricas de visión y deja una conclusión y una ruta para los casos que no alcanzan los objetivos. Los resultados con muestras sintéticas se distinguen de los medidos en capítulos reales.

**Medición opcional, sin condicionar el cierre.** Comparar el detector actual con Koharu Layout HighRes, que separa las onomatopeyas del diálogo. Medir la separación entre texto limpiable y protegido, el tiempo en CPU y la memoria. No se incorpora: sus pesos declaran Apache-2.0, pero se entrenó con Manga109, limitado a uso académico no comercial, y usarlo exige una decisión del usuario. [Análisis de Koharu](docs/analisis-koharu.md).

**Cierre del sprint.** Completar S3.1–S3.6 con artefactos verificados, benchmark reproducible y decisión D7 registrada. La comprobación de igualdad de píxeles tras limpiar se hace en S4.2 y S4.3.

## Sprint 4

**Objetivo.** Completar la ruta local con OCR inglés y limpieza de regiones autorizadas, y entregar la lógica de colocación de etiquetas para la escena del Sprint 6. [Visión y limpieza](contexto.md#64-musubi-vision).

### S4.1 OCR inglés

**Depende de** S3.5 y S3.6. Por decisión del usuario del 2026-12-30, la elección del reconocedor y su conexión (pasos 1, 2 y 4) se adelantan y se hacen justo después de S3.5. El paso 3 y la elección definitiva esperan al benchmark de S3.6.

1. Evaluar el reconocedor inglés candidato de PaddleOCR sobre regiones ya detectadas y documentar si la integración `oar-ocr` resulta adecuada. Medir un detector auxiliar únicamente si resuelve fallos observados. Comparar también Hayai OCR sobre los mismos recortes, con su tiempo en CPU y el origen de sus pesos y datos: lee inglés y japonés, pero su inglés se entrenó sobre todo con texto sintético. Fijar versión y licencia de los artefactos elegidos.
2. Conectar el reconocedor a la misma etapa `ocr`, con recorte, confianza y procedencia. Seleccionar motor por idioma y mantener la protección de las correcciones humanas.
3. Extender `musubi bench` para medir CER en recortes ingleses anotados y registrar la línea base, la muestra y sus fallos. El OCR coreano pertenece a la siguiente fase.
4. Fijar antes de medir cómo se comparan los espacios y los saltos de línea en inglés, y recogerlo en [docs/anotacion.md](docs/anotacion.md).

**Se cierra cuando** una región inglesa produce texto con su diagnóstico y procedencia, la línea base queda medida y la ruta japonesa conserva sus pruebas.

### S4.2 Máscara autorizada y protección del arte

**Depende de** S3.3, S3.4 y S3.6. Por decisión del usuario del 2026-12-31, los tres pasos se adelantan a S3.6 y se prueban con páginas dibujadas. La tolerancia del globo con páginas reales espera a ese benchmark.

1. Construir el área de limpieza a partir de la máscara de texto dilatada de 2 a 4 px a 300 DPI, con ajuste a la resolución de trabajo, el interior apto del globo y la exclusión de zonas protegidas. Proteger SFX, textos sueltos, fondo, regiones `Ignore` y regiones ambiguas. Si la máscara protectora de texto resulta poco fiable, usar su caja. Distinguir un texto suelto de un globo cuya máscara falló con las reglas de §6.4, y no registrar `MissingBubbleMask` en los sueltos.
2. Usar `can_clean`, la comprobación de S3.4, e incluir lo que decide en la huella de `clean`. Mantener los píxeles originales cuando falten máscaras aptas. Emitir las incidencias de máscara o `ProtectedArtOverlap` correspondientes. Bloquear la limpieza de zonas en las que permanece una duda de clasificación.
3. Preparar casos de máscara de globo que invade una SFX, caja de texto dudosa, fondo integrado, `Ignore` humano, texto suelto y máscaras vacías o provisionales. Usar un relleno de prueba que sea fácil detectar para comprobar que el recorte protege todas las zonas requeridas.

**Se cierra cuando** la comparación exacta por canal encuentra cero cambios fuera del área autorizada en todas las pruebas y la cola identifica por qué se conservó una zona.

### S4.3 Limpieza híbrida

**Depende de** S3.1 y S4.2.

1. Probar uniformidad del anillo y usar relleno con el color dominante cuando más del 92 % de los píxeles sean uniformes, con umbral configurable. Usar casos de fondo claro, oscuro y gris. Añadir el relleno de degradado de §6.4 y comprobar que una trama no pasa por degradado.
2. Integrar la variante de inpainting con licencia verificada para tramas y dibujo. Aclarar el origen de los pesos de LaMa para manga, porque sus fichas declaran licencias distintas. Comparar el recorte escalado a la entrada del modelo con el recorte a la escala de la página, y registrar la elección. Aplicar el margen y la escala requeridos, transformar la salida a las coordenadas originales y copiar solo el área autorizada. Ante un fallo del modelo, conservar los píxeles afectados y registrar la incidencia.
3. Ejecutar la comparación exacta fuera de máscara en las tres rutas de producción y producir imágenes sintéticas comparables para revisar la zona autorizada y el texto residual.

**Se cierra cuando** funcionan los dos rellenos y la variante de inpainting en sus casos previstos, el original permanece intacto y la ruta real mantiene cero cambios fuera del área autorizada.

### S4.4 Parches humanos

**Depende de** S1.5 y S4.3.

1. Aplicar `Paint` y `Restore` tras la limpieza automática. Respetar el orden de comandos y zonas protegidas. Restaurar siempre a partir del original.
2. Persistir referencias y verificar la huella de origen y el espacio de coordenadas. Cuando dejen de coincidir, conservar el parche para revisión e invalidar la salida correspondiente.
3. Rellenar con las rutas de S4.3 una zona que marque el editor, como un defecto del escaneo, una marca de agua o un sello, y guardarla como parche `Paint` (§6.4). Solo a petición: no detectar esas marcas.
4. Probar dos parches superpuestos, restauración, deshacer y rehacer, regeneración del arte limpio, reapertura del proyecto y una zona rellenada que no cambia nada fuera de ella.

**Se cierra cuando** los parches sobreviven al reprocesado, se reaplican en el mismo orden y las coordenadas antiguas requieren revisión.

### S4.7 Redibujar texto sobre el dibujo

**Depende de** S1.5, S4.3 y S4.4.

1. Añadir al dominio, a `project.sqlite` y a los comandos editoriales la decisión `redraw` de D11, con historial, deshacer y protección al redetectar. Calcular `RedrawSuggested` al leer, también en un texto fuera de globo clasificado en automático como fondo. Usar la distinción de S4.2 entre un texto suelto y un globo cuya máscara falló.
2. Ampliar `can_clean` y la huella de `clean` con la decisión. Construir el área autorizada sin globo y retirar la región aceptada de las zonas protegidas. Rellenar con las rutas de S4.3. Sin máscara apta, conservar los píxeles y registrar `MissingTextMask`.
3. Mostrar en `inspect` cuántos textos se pueden redibujar y cuántos se aceptaron.
4. Probar una SFX, un pensamiento sobre trama y uno sobre dibujo, en cada caso sin decisión, con `Keep` y con `Redraw`. Probar también una SFX aceptada junto a otra sin aceptar, una región marcada a mano, letras huecas, un comentario inclinado que se toma por cartel, deshacer, redetectar con otra caja o máscara, que no debe borrar nada sin confirmar, y un cambio de tipo después de aceptar. Comprobar que la decisión sigue vigente cuando el editor cambia la caja y se recalcula la máscara, aunque no se redibuja hasta confirmar el tipo si lo había fijado, y cuando se acepta una caja hecha a mano antes de que exista su máscara. Comprobar que decidir sobre un texto de tipo claro no cambia la huella del guion, que hacerlo sobre uno dudoso confirma su tipo, también con `Keep`, y que sin decisión la duda sigue impidiendo exportar.
5. Medir en CPU el tiempo de un texto pequeño y de uno que ocupe media viñeta.

**Se cierra cuando** ningún texto sin aceptar pierde un solo píxel, el aceptado cambia solo dentro de su área y deshacer recupera el arte anterior exacto.

### S4.5 Anclas de etiquetas

**Depende de** S1.5, S3.4 y S4.7.

1. Aceptar medidas de etiqueta desde el dominio, también de textos sueltos, excluir los textos redibujados (D11) y usar medidas de prueba hasta S6.3. Reservar anclas manuales y buscar posiciones por orden de lectura, distancia y varianza del original. Usar los límites de la viñeta o de la página si la región no tiene viñeta.
2. Excluir solapamientos con etiquetas colocadas, globos y regiones. Mantener posiciones manuales y emitir `NoSfxAnchor` si ninguna posición automática es válida.
3. Probar dos etiquetas que compiten por espacio, una con giro, un ancla manual, un borde de página y un caso sin sitio libre.

**Se cierra cuando** la colocación es determinista con las mismas medidas y el conflicto permite resolución editorial. S6.3 conectará las medidas de texto compuesto y comprobará el cintillo.

### S4.6 Verificación del recorrido local

**Depende de** S1.6, S4.1, S4.4, S4.5 y S4.7.

1. Ejecutar `musubi run --project … --local-only --until clean` en proyectos de prueba preparados con origen japonés e inglés. Usar inspect para revisar páginas procesadas, regiones protegidas, máscaras incompletas e incidencias.
2. Reanudar tras cambiar una caja o aplicar un parche. Comprobar que solo se recalculan las unidades afectadas y registrar el proveedor CPU, las versiones y el consumo observado.

**Se cierra cuando** la CLI produce o recupera el arte limpio en ambos idiomas sin llamadas remotas, y permite revisar qué páginas o regiones necesitan intervención.

**Cierre del sprint.** Completar S4.1–S4.7 con línea base de OCR inglés, prueba de protección de píxeles sobre las tres rutas y comprobación del procesamiento local reanudable.

## Sprint 5

**Objetivo.** Traducir capítulos en dos pasadas, conservar la intervención editorial y medir coste y calidad con permisos explícitos. D2, D3, D4 y D10 se aplican en este sprint. [Proveedores](contexto.md#65-musubi-agents), [normas editoriales](contexto.md#2-reglas-editoriales-obligatorias) y [contratos JSON](contexto.md#apéndice-a--contratos-json).

### S5.1 Adaptadores, consentimiento y credenciales

**Depende de** S1.4 y S1.6.

1. Implementar `TranslationProvider` con perfiles para DeepSeek y un servicio compatible con la API de OpenAI. Configurar modelo, URL base, capacidades, tarifas, tiempos de espera, límite de concurrencia y total de peticiones. Definir el perfil inicial de DeepSeek con los parámetros de la especificación. Preparar D9: un perfil es configuración, con clave o sin ella, y añadir otro servicio compatible no requiere cambiar código. No implementar todavía cuentas. El servidor de modelos del propio equipo usa el mismo adaptador y se completa en S5.7. Ampliar antes el contrato de dominio con el rechazo por contenido y su código, la región que el modelo declara no traducida (Apéndice A.2) y el proveedor que hizo cada propuesta, y aclarar en él que `Local` es un modelo ejecutado por Musubi. Quitar el destino y el modelo de la huella de `bible` y `translate`, que hoy los incluye, y guardarlos con el resultado (§5).
2. Guardar las credenciales con `keyring` y exponer la misma interfaz a CLI y Desktop. Mantener la clave fuera de SQLite, configuraciones exportables, trazas y errores. Probar el flujo con un almacén de credenciales de prueba.
3. Validar proyecto, destino efectivo y modalidad antes de cada envío, reintento o petición subdividida. La CLI muestra proveedor y destino antes de enviar. Conservar autorización de texto e imágenes por separado. `--allow-remote-llm` vale para la ejecución y el destino principal; el de respaldo exige `--allow-fallback-llm` (S5.7). Una petición visual requiere además la configuración de imágenes y `--allow-remote-images`.
4. Usar un transporte simulado para probar modo local, falta de consentimiento, permiso solo de texto, cambio de destino, proveedor sin visión y datos privados en diagnósticos. Comprobar que la mera invalidación no inicia peticiones y que un destino en `localhost` exige la misma autorización. Comprobar también que se rechazan `http` hacia otro equipo y una redirección a otro destino, y que cambiar la URL no envía la clave guardada. Comprobar cero envíos con `--local-only` y un destino en `localhost`, y que una petición al propio equipo no pasa por un proxy configurado.

**Se cierra cuando** ambos adaptadores cumplen el contrato local, se cuentan cero envíos en los casos no autorizados y quedan disponibles diagnósticos útiles sin contenido privado.

### S5.2 Prompts, guía de estilo y esquemas

**Depende de** S1.1 y S5.1.

1. Crear los prompts de biblia y traducción con sus versiones semánticas en `prompts/` y esquemas de entrada y salida en `prompts/schemas/`. Usar ejemplos coherentes con el Apéndice A. Registrar las versiones en el resultado y en la huella de la unidad.
2. Aplicar guía efectiva del capítulo, glosario de la serie y defaults en ese orden. Incluir casos para `es-419` y `es-ES`, trato singular y plural, honoríficos conservados y excepciones de serie, SFX en mayúsculas y ortotipografía. Mantener la forma de nota y marcadores definidos por el contrato. Pedir una traducción fiel, sin suavizar ni exagerar, y que el modelo declare la región que no vaya a traducir (§6.5).
3. Validar sintaxis, esquema y referencias como pasos separados. Preparar respuestas grabadas o sintéticas y comprobar que los errores devuelven códigos y campos adecuados para el reintento.

**Se cierra cuando** las dos variantes de español pasan sus contratos, los casos de precedencia producen la guía esperada y cada ejemplo se puede validar con el esquema y el contexto de la petición.

### S5.3 Pasada A y clasificación efectiva

**Depende de** S3.4, S3.5 y S5.2.

1. Construir la entrada desde una instantánea ordenada de capítulo y serie. Enviar `kind_candidate_ids` para los tipos dudosos según `classify`, con su duda en la huella de `bible`. Definir antes qué se envía de una SFX con la lectura sin confirmar y de una región sin texto, si cuenta como SFX una sugerida por el LLM y si aprobar una SFX traducida a mano confirma también su lectura en el guion (§4.4). Validar unicidad de alias, referencias de relaciones, IDs conocidos, confianza y tipos devueltos. Aceptar cero o una sugerencia por ID candidato.
2. Publicar la biblia del capítulo con IDs estables para personajes conocidos y nuevos. Guardar términos y personajes propuestos solo en el proyecto. Si A falla para la revisión vigente, dejar B pendiente, salvo con la biblia vacía del modo reducido (§6.5), y conservar salidas confirmadas de otras revisiones como referencia.
3. Incorporar la sugerencia vigente a la clasificación efectiva. Subir la versión de la clasificación efectiva y adaptar `can_clean`, que hoy no limpia ninguna región con una sugerencia guardada. Mantener prioridad humana y protección de píxeles si el tipo dudoso puede ser arte protegido. La entrada de A se mantiene separada de su clasificación derivada, evitando que el resultado vuelva a disparar A.

**Se cierra cuando** una biblia válida queda persistida y puede usarse en B. Una relación con alias ausente, una sugerencia sobre un ID inventado y una respuesta de revisión antigua se rechazan. Una sugerencia opcional ausente deja actuar la clasificación local.

### S5.4 Pasada B, lotes y reanudación remota

**Depende de** S1.4, S4.6, S5.1, S5.2 y S5.3.

1. Formar lotes de unas cinco páginas, con región elegible una sola vez. Mantener el prefijo idéntico dentro de la ejecución. Usar guion ordenado, biblia vigente, guía y glosario. Marcar como pendientes las lecturas de SFX por confirmar, con la regla única `is_unconfirmed_sfx` del pipeline, y omitir ese texto provisional. Poner las regiones e imágenes de cada lote después del prefijo.
2. Proveer `max_chars` provisional a partir del área del globo, o de la caja en un texto suelto (D11), hasta S6.2. Usar `null` cuando el presupuesto no aplique. Guardar qué versión produjo la propuesta y recomputar la validez al incorporar el presupuesto definitivo.
3. Validar exactamente los IDs de B, sin duplicados ni omisiones. Aceptar un hablante de la biblia o `null`. Un ID bien formado pero desconocido devuelve `null` con `ambiguo`. Comprobar ocurrencias, rango UTF-8, prefijo y longitud de notas y flags admitidos. Confirmar el lote solo después de validarlo y comprobar vigencia y procedencia.
4. Reintentar salidas vacías, inválidas o errores recuperables hasta dos veces por petición, con espera y concurrencia configurables. Ante truncado, subdividir solo B si hay más de una región y el límite total lo permite. Ante A truncada o B indivisible, registrar el fallo. Si una petición pudo enviarse y su resultado quedó sin confirmar, marcar intento incierto y esperar relanzamiento explícito de esa unidad. Ante un rechazo por contenido, aplicar §6.5: subdividir B con límite propio, parar si se rechaza toda una división y registrar un código. Reconocerlo por el código de cada servicio, también con estado HTTP 200, y nunca por frases dentro de una traducción. S5.7 añade el respaldo.
5. Añadir a `musubi run` la opción para pedir el relanzamiento de unidades remotas obsoletas (§5.1, §6.8), separada de la autorización de envío y limitable a unas páginas. Exponer en el pipeline el relanzamiento de un texto, una página o el capítulo, también si está vigente. Requiere que el alcance de una unidad pueda ser un conjunto de regiones, además de páginas. Resolver antes con el usuario qué biblia usa (§11.2).
6. Registrar latencia, tokens separados por tarifa y caché, coste estimado, prompt, modelo y resultado de cada intento. Probar corte tras un lote confirmado, respuesta tardía, una región rechazada por contenido dentro de un lote, un rechazo debido al prefijo, contando los envíos de ambos, y fallo de un lote sin perder resultados previos ni ediciones humanas.

**Se cierra cuando** los casos válidos conservan todos los IDs, los inválidos nunca se aplican parcialmente, los lotes confirmados se reutilizan y el caso incierto no se reenvía solo.

### S5.5 Notas, glosario y memoria de serie

**Depende de** S1.5 y S5.4.

1. Resolver las notas tras cerrar los lotes. Normalizar la clave por capítulo, identificar la primera aparición elegible y guardar las alternativas como candidatas. Conservar anclaje, contenido y elección humanos, así como exclusiones por capítulo y término. Registrar `NoteConflict` ante anclaje inválido o disputa que necesite al editor.
2. Guardar la nota por ID y referenciar la región de origen y el anclaje estructurado. Para rótulos, validar la ocurrencia contra el texto vigente. Para `BackgroundText` tratado como nota, referenciar la región. Dejar la numeración visual a S6.3.
3. Implementar aplicación editorial de sugerencias a la serie y adopción de su revisión en el capítulo como comandos separados. Implementar `musubi glossary import|export` para CSV y TSV. Documentar columnas, codificación UTF-8, coincidencia de términos y diagnósticos para filas inválidas o duplicadas. Validar la importación completa antes de persistir.
4. Probar dos lotes con el mismo término, exclusión que sobrevive a reprocesado, anclaje cambiado, asterisco literal, oferta de nuevo término y adopción de una nueva versión de serie. Probar exportación e importación de ida y vuelta.

**Se cierra cuando** queda una nota incluida por término sin perder candidatas o decisiones humanas, y el glosario de otros capítulos conserva su versión hasta que un editor aplique y adopte el cambio correspondiente. [Reglas de notas](contexto.md#25-notas-culturales-n-del-t) y [proyecto en disco](contexto.md#45-proyecto-en-disco).

### S5.6 Validación del proveedor y comparación visual

**Depende de** S5.1, S5.4 y S5.5, y de una muestra y credenciales autorizadas para la comparación remota.

1. Ejecutar diez capítulos del corpus de validación. Identificar cuáles son sintéticos y cuáles reales. Contar regiones enviadas, válidas, pendientes y fallidas y comprobar que ningún ID se pierda o se acepte duplicado. Conservar fallos y reintentos en el total.
2. Comparar con y sin imágenes sobre la misma muestra autorizada, con misma guía, versión de prompt y modelo. Registrar qué páginas se adjuntan y en qué pasada. Usar la misma referencia o revisión editorial para atribución de hablantes y aceptación.
3. Medir coste por capítulo, latencia y tokens por modalidad, incluidas repeticiones y caché efectiva. Presentar resultados agregados sin guion ni páginas. D2 mantiene las imágenes desactivadas por defecto.
4. Si aún falta autorización, credencial o muestra, ejecutar y documentar la prueba sintética sin red y dejar la comparación real pendiente con su insumo exacto.

**Se cierra cuando** el informe de diez capítulos permite comprobar la cobertura de IDs y existe una comparación real pareada con coste y calidad medidos. Las respuestas simuladas cubren CI y la prueba real queda registrada por separado.

### S5.7 Modelos locales y respaldo ante rechazos

**Depende de** S5.1, S5.2, S5.3, S5.4 y, para el paso 5, del método de S5.6. Aplica D10.

1. Ofrecer un perfil para un servidor de modelos del propio equipo y probarlo con uno real, Ollama o LM Studio. Pedir JSON con esquema cuando el servidor lo admita y usar el modo reducido, en las dos pasadas, cuando un modelo no lo consiga. Comprobar antes de enviar que el guion cabe en el contexto configurado y explicar cómo ampliarlo. Si el nombre del modelo es una ruta, conservar solo el nombre del archivo (§6.5).
2. Configurar por proyecto un proveedor principal y otro de respaldo, con una autorización para cada destino. Pasar al respaldo solo lo rechazado, o el resto de la ejecución si se rechaza la biblia, toda una división o un número configurable de peticiones seguidas. Un fallo de red, saldo, clave o formato no cambia de proveedor, aunque el editor puede pedir que el respaldo traduzca lo fallido. Aplicar el límite de §6.5 si un servicio, principal o de respaldo, indica con un código propio material que sexualice a menores: detener la ejecución y no volver a enviar nada de ese capítulo.
3. Guardar qué proveedor y modelo hizo cada propuesta, y el número de textos que pasaron al respaldo. Mostrarlo en `inspect`. Ampliar la opción de relanzamiento de S5.4 a lo rechazado y lo fallido, con la posibilidad de dirigirlo al respaldo, salvo en un capítulo detenido por ese límite. Reanudar sin repetir lo que ya resolvió.
4. Probar con un transporte simulado y textos neutros: rechazo de un solo texto, de la biblia, del guion completo, al principio, a mitad y repetido; texto declarado no traducido; diálogo que contiene «no puedo» y no es un rechazo; respaldo sin autorizar o añadido después del rechazo, con cero envíos hasta que se pida; cambio de modelo que conserva traducciones y aprobaciones; respuesta sin formato que no pasa al respaldo; código por menores, del principal y del respaldo, que detiene la ejecución, con cero envíos de ese capítulo, tampoco de otro lote, al reanudar, relanzar, añadir un respaldo o cambiar de modelo; rechazo también del respaldo; reanudación tras un corte, y las dos pasadas en modo reducido, también con la biblia vacía y con un texto declarado no traducido. Comprobar que el respaldo recibe el mismo guion, biblia y glosario, que la clave de un destino nunca llega al otro, que un servidor local funciona sin clave y que una ruta usada como nombre de modelo no queda escrita.
5. Medir con el método de S5.6 al menos un modelo local en CPU y, si hay equipo, en GPU: cobertura de IDs, respuestas inválidas, aceptación editorial, tiempo por capítulo y memoria. Publicar qué tamaño de modelo sirve, sin recomendar uno que no se haya medido.

**Se cierra cuando** un capítulo termina aunque el proveedor principal rechace una parte o el guion completo, salvo por el límite de §6.5, que lo detiene; ningún texto sale hacia un destino sin autorizar, la CLI dice qué proveedor tradujo cada texto y hay una medida real de un modelo local.

### S5.8 Modelos medidos y sugerencias

**Depende de** S5.6 y S5.7. Aplica D10.

1. Preparar fuera del repositorio una muestra de obras para adultos que se puedan usar, con personajes adultos y que lo parezcan, y otra general. Medir con las dos solo modelos que se ejecutan en el equipo, sin conexión o con la nube del servidor desactivada. Si no se puede comprobar, no se mide.
2. Medir varios modelos abiertos de distinto tamaño, también alguno sin filtro, con la misma guía y los mismos prompts: textos que se niega a traducir, suavizados según el editor, calidad, respuestas válidas, memoria y tiempo. Comprobar la licencia de cada uno.
3. Guardar los resultados en una lista versionada, con revisión del modelo, equipo y fecha, sin textos, títulos ni nombres de la muestra. Fijar con los datos los mínimos de formato y calidad para sugerir un modelo.
4. Implementar la selección según la memoria, la tarjeta gráfica y la marca de obra para adultos. Añadir esa marca al dominio y a `project.sqlite`, con su migración y las reglas de §6.5 para los capítulos de una serie. Esta parte no depende de las demás y se puede adelantar. Probar con una lista sintética: orden distinto con y sin la marca, equipo sin tarjeta gráfica, ningún modelo que quepa y entrada sin licencia, que se descarta. Comprobar que la marca no llega a un proveedor, registros, informes, anotaciones ni exportaciones.

**Se cierra cuando** hay una medida real de al menos dos modelos con las dos muestras y la selección devuelve solo modelos medidos que caben en el equipo. Sin muestra adulta autorizada, la parte de obras para adultos queda pendiente y no se sugiere nada para ellas.

**Cierre del sprint.** Completar S5.1–S5.8. Conservar contratos, pruebas de consentimiento y reanudación, y el informe sin contenido privado.

## Sprint 6

**Objetivo.** Componer una escena común para el editor y los exportadores, aprobar esa revisión y probar el flujo en un capítulo real. D1 fija el orden web antes de print. D5 fija las reglas de notas. [Rotulación y exportación](contexto.md#66-musubi-typeset).

### S6.1 Fuentes y escena de glifos

**Depende de** S0.5 y S1.1.

1. Crear el manifiesto de fuentes, con huella, cara y licencia por recurso. Verificar redistribución e incrustación para las fuentes entregadas. Validar el repertorio de §2.6 al importar y durante la composición.
2. Integrar `cosmic-text` para medir y componer. Mantener texto lógico, correspondencia entre caracteres y glifos, posición, estilo, rotación y fuente efectiva, incluida la de sustitución. Representar la escena en coordenadas de trabajo y usar el tamaño físico al exportar.
3. Registrar `MissingGlyph` si no hay sustitución autorizada. Preparar referencias con tildes, ñ, signos de apertura, elipsis, raya, comillas, cifras, negrita y fuentes de sustitución.

**Se cierra cuando** la misma entrada produce posiciones y fuentes repetibles y la escena identifica de forma explícita un glifo que no pueda representar.

### S6.2 Presupuesto y ajuste a la máscara

**Depende de** S3.3, S5.4 y S6.1.

1. Calcular el área útil a partir de la máscara y el margen de la guía. Usar como valor inicial el 12 % del lado menor de la caja. Medir tramos continuos por altura de línea y comprobar la huella de glifos. Implementar el presupuesto aproximado con el mismo perfil de anchos y la fuente a tamaño mínimo. En un texto suelto, o de globo sin máscara apta, usar su caja (D11, §6.6).
2. Probar particiones según los números de líneas posibles y seleccionar el mayor tamaño comprobado entre `min_pt` y `max_pt`. Aplicar guionado en español solo si hace falta, con dos letras como mínimo antes del corte y tres después. Preservar nombres propios y honoríficos. Aplicar el tamaño común de la página (§6.6, punto 6), fijarlo con la primera aprobación y guardarlo con su procedencia, con el cambio de dominio, almacén y migración que necesite. S6.8 añade la excepción de la letra original mayor.
3. Producir `Overflow` si el texto no cabe a `min_pt`. Reemplazar el cálculo provisional de S5.4. Invalidar únicamente los lotes cuyas entradas efectivas de B cambien. Las peticiones remotas siguen dependiendo de una acción explícita.
4. Preparar casos de globo estrecho, máscara irregular, texto que cabe exactamente, guionado permitido, desborde y una página con globos de tamaños muy distintos. Comprobar que corregir un texto no retira la aprobación de los demás y que subir `min_pt` recalcula el tamaño común. Comprobar también que un texto suelto no entra en ese tamaño y que aceptar redibujarlo no cambia su `max_chars`. Conservar valores y escena de referencia para comparar resultados.

**Se cierra cuando** la huella de cada rótulo válido cabe en el área útil y un caso imposible conserva el tamaño mínimo e informa el desborde. El nuevo presupuesto se observa en la entrada de B y sus cambios respetan la invalidación.

### S6.8 Estilo sugerido a partir del texto original

**Depende de** S2.4, S3.2, S6.1 y S6.2. Se ejecuta antes de S6.3; el número solo la identifica.

1. Añadir `LetteringStyle` al dominio y al almacén con su migración, y los comandos para fijar, despejar y reactivar cada rasgo con historial. Una región existente queda sin estilo propio y sigue usando la guía.
2. Implementar la etapa `text_style`: medir color, contorno, altura, rotación, alineación y grosor dentro de la máscara de texto. Comparar reglas sobre el trazo con un clasificador local de licencia verificada para la clase de letra, y registrar la elección en §11.2.
3. Convertir los rasgos en una propuesta con las reglas de §6.6: fuentes del manifiesto, aspecto uniforme por página y contraste suficiente. Calcularla por página antes de `budget`, pasarle solo la fuente y el énfasis, y ajustar el tamaño al componer sin cambiar `max_chars`.
4. Anotar una muestra de recortes y medir la exactitud de la clase de letra y la diferencia de color. Probar texto claro sobre fondo oscuro, texto con contorno, vertical, rotado y de baja confianza.
5. Probar que una propuesta no cambia un rasgo humano, que cambiar el estilo solo invalida lo previsto en §5.1 y que no provoca ninguna llamada remota.

**Se cierra cuando** al colocar una traducción aparece un estilo sugerido legible en los casos de prueba, el editor puede cambiar cada rasgo sin que un reproceso lo sustituya y el informe recoge la línea base de aciertos. Si la clasificación de la letra no resulta fiable, la fuente usa la guía y se registra la desviación para que el usuario decida.

### S6.3 Etiquetas, llamadas y escena por página

**Depende de** S4.5, S5.5, S6.2 y S6.8.

1. Pasar a `sfx_anchor` las medidas reales de SFX, textos sueltos y etiquetas de fondo. Colocar la traducción de un texto redibujado en el lugar del original (D11, §6.6) y probar que aceptarlo no deja obsoleta su traducción si su tipo no era dudoso. Componer las etiquetas con posición, rotación y contorno contrastante. Reservar anclas humanas y marcar `NoSfxAnchor` o `LayoutCollision` cuando corresponda.
2. Componer la banda con las notas incluidas, pendientes o aprobadas. Usar `*` con una nota local, números reiniciados por página cuando haya varias, numeración corrida en modo capítulo y `C1`, `C2` para traslados al final en el modo por página. Un texto de fondo tratado como nota tiene referencia a página y región en la banda.
3. Insertar llamadas a partir de los anclajes sin reescribir la traducción. Comprobar colisión con globos y rótulos. Mantener mínimo tipográfico, registrar desborde y permitir editar el destino o la posición de la banda en la escena de revisión.
4. Probar inclusión, exclusión, traslado, anclaje modificado, asterisco literal y cambio de una a varias notas. Verificar que aprobar una nota con la misma presentación conserva llamadas y que una renumeración recalcula el conjunto correspondiente de páginas.

**Se cierra cuando** las etiquetas y notas forman una escena completa y reproducible, los casos sin espacio pasan a revisión y los cambios de nota no dejan marcadores residuales.

### S6.4 Revisión ligada a la escena

**Depende de** S1.5, S2.3, S4.7 y S6.3.

1. Mostrar la escena producida en Rust en el editor mínimo con la representación elegida en S0.5. Que el frontend dibuje los contornos de los glifos puede evaluarse como alternativa; si se adopta, se compara con la vista previa del backend con el método de S0.5. Mantener selección y edición en las mismas coordenadas. Presentar la cola con bloqueos primero y propuestas pendientes después, con navegación a región, nota o página. Mostrar los avisos de D11 con sus acciones de redibujar, dejar el dibujo y deshacer.
2. Conectar el comando de aprobación a la revisión que el editor ve. Guardar aprobaciones independientes de región y nota. La página sin regiones publicables requiere confirmación «sin rotulación» para su propia revisión. El descarte de una región es efectivo cuando el editor lo confirma.
3. Implementar en el pipeline la comprobación compartida de exportación, con listado de elementos afectados. Exigir escenas, clasificación local y clasificación efectiva vigentes, recursos requeridos y aprobaciones correspondientes. Bloquear por obsolescencia, conflictos, máscaras faltantes que impidan la limpieza, dudas que afecten el resultado, glifos faltantes, colisión y desborde. Bloquear también una región publicable sin texto que no haya despejado el editor, aunque no tenga ninguna incidencia, y definir cómo se aplica a las SFX (§4.4, §6.6).
4. Fijar la instantánea verificada con sus recursos inmutables antes de renderizar. Probar ambos casos de concurrencia, una edición antes de la verificación debe bloquear una revisión antigua y una edición posterior no debe modificar la instantánea que ya pasó el control.

**Se cierra cuando** aprobar la escena habilita la salida solo para esa revisión, modificar una entrada devuelve a revisión lo afectado y tanto CLI como Desktop consumen el mismo control.

### S6.5 Exportación web y PNG

**Depende de** S6.1, S6.3 y S6.4.

1. Implementar como predeterminado el perfil `web` de §6.6, con arte de fondo de 150–200 DPI y JPEG configurable en el PDF. Mantener arte en raster y rotulación PDF vectorial, con subconjuntos de fuentes y mapa Unicode. Generar PNG por página desde la misma escena, con orden y dimensiones correspondientes al perfil. Documentar el formato que selecciona `--out` y los sufijos de página.
2. Conectar `musubi export`, `run --draft` y exportación mínima en Desktop al pipeline. Una solicitud final bloqueada devuelve sus incidencias antes de escribir salidas finales. Para un borrador con páginas ingeridas, usar las capas disponibles y poner marca visible, `BORRADOR` en nombres y metadatos.
3. Abrir PDF y PNG de prueba, comprobar conteo, orden, dimensiones, numeración, posición de rótulos, cobertura de marca de agua y extracción de texto con tildes y fuente de sustitución. Comparar contra la escena con el método y tolerancia confirmados en S0.5. Buscar las frases, incluida una etiqueta rotada, en PDFium o pdf.js y en Acrobat. Registrar pico de memoria retenida por exportación.
4. Probar región sin aprobar, nota pendiente, página vacía sin confirmar, recurso faltante, escena obsoleta y corrección posterior a aprobación. Comprobar que estos casos impiden un final, permiten un borrador cuando haya páginas ingeridas y que aprobar la revisión vigente habilita ambas salidas.

**Se cierra cuando** el PDF web es buscable y coincide con la escena de revisión, el PNG representa la misma composición y ambos formatos respetan exactamente los modos final y borrador.

### S6.6 Perfil print

**Depende de** S6.5.

1. Añadir el perfil `print` tras validar web. Conservar raster sin pérdida, resolución de trabajo y gris de origen cuando corresponda. Reutilizar la misma composición vectorial y mantener tamaños físicos, posiciones y fuentes.
2. Comparar el mismo proyecto exportado en ambos perfiles. Documentar resolución y compresión resultantes y verificar que comparte las aprobaciones cuando la geometría no cambia. Registrar el perfil y revisión de origen del artefacto.

**Se cierra cuando** ambos perfiles son distinguibles por su tratamiento de imagen y mantienen composición, tamaño físico y texto buscable. PDF/X y linealización opcional se rigen por el alcance de §6.6.

### S6.9 Archivos CBZ

**Depende de** S2.1 y S6.5. No condiciona S6.7.

1. Importar CBZ y ZIP con las reglas de §6.3, sobre la misma ruta que las carpetas. Elegir la dependencia para leer ZIP con licencia compatible, fijar los límites del total descomprimido y del número de entradas, y pasar la revisión de seguridad.
2. Exportar CBZ con las imágenes de S6.5, con el mismo control de versión final y de borrador.
3. Probar carpetas internas, orden natural, nombres repetidos, con rutas fuera del archivo o con caracteres de control, cifrado, índice dañado, una imagen dañada, tamaño declarado falso, entradas solapadas, muchas entradas pequeñas y un archivo que se expande más allá del límite. Comprobar que `--out` no sustituye un CBZ ajeno. Importar de nuevo un CBZ exportado y comparar el número y el orden de las páginas.

**Se cierra cuando** un CBZ produce el mismo proyecto que la carpeta con sus imágenes, ningún archivo de prueba escribe fuera del proyecto ni supera los límites, y el CBZ exportado se abre en un lector externo.

### S6.7 Piloto editorial y mediciones de capítulo

**Depende de** S2.4, S5.5, S6.5 y S6.6, y de un capítulo autorizado para el piloto y una persona que lo revise. Si el piloto usa traducción remota, aplica el consentimiento de S5.1.

1. Importar un capítulo real y obtener un borrador desde el flujo habitual. El editor inspecciona original, rotulación, SFX y notas, corrige incidencias y aprueba la revisión visible. Exportar PDF web y PNG finales y comprobar de nuevo el bloqueo al editar una entrada.
2. Medir desborde y rótulos faltantes, aceptación sin edición, distancia a las propuestas, términos y honoríficos, textos sobre el dibujo señalados y aceptados (D11), y tiempo de revisión según §9. Registrar la muestra y el criterio de cada métrica. Acordar el objetivo para métricas que aún solo tienen línea base.
3. Medir un capítulo de 25 páginas en CPU, con modelos instalados y sin peticiones remotas. Registrar entorno, entradas, tiempo y pico de memoria con caché de etapas vacía y con reutilización. Usar el mismo guion local o manual en ambas corridas si se mide la composición completa. Comparar con el objetivo de diez minutos en frío.
4. Dejar el PDF real y la evidencia editorial en almacenamiento privado. Registrar un resumen sin contenido del capítulo y asignar responsable y comprobación a cada desviación que afecte la entrega.

**Se cierra cuando** un editor ha revisado el borrador real, la revisión aprobada produce un archivo final válido y el informe permite reproducir las mediciones previstas.

**Cierre del sprint.** Completar S6.1–S6.9 y adjuntar la evidencia del control común de exportación en PDF y PNG, la fiel representación de la escena y el piloto real.

## Sprint 7

**Objetivo.** Completar el flujo desde el editor, preparar una instalación reproducible en Windows y entregar evidencia de compilación multiplataforma de los crates. [Desktop](contexto.md#69-musubi-desktop-tauri-v2--react--typescript--react-konva) y [plataformas](contexto.md#12-restricciones).

### S7.1 Apertura de proyectos y navegación

**Depende de** S0.2, S2.3, S4.6, S6.4 y, para la casilla de obra para adultos, de la marca de S5.8.

**Adelanto.** La interfaz nueva se [integra por partes](docs/diseno-interfaz.md#integración-por-partes-decisión-del-usuario-del-2026-12-30) (decisión del usuario del 2026-12-30). Precisiones de implementación: cada parte entra cuando existe lo que necesita. El Inicio, con los proyectos recientes y la versión, y Globos, con las miniaturas del punto 2 y las capas de cajas, orden y viñetas, solo dependen de S2.3. Páginas, con la creación desde una carpeta de imágenes, el avance, la cancelación y la importación completada desde Desktop, depende además de S2.1. Detectar desde Páginas, con el avance, la cancelación y el aviso cuando faltan los modelos, depende de S3.2 a S3.5. Instalar los modelos desde Páginas con el servicio de S0.2, que ahora comparten la CLI y Desktop (punto 1), es otro adelanto pedido por el usuario el 2026-12-31. Quedan importar PDF, elegir la serie y evitar la suspensión del equipo mientras importa o detecta (punto 4). Mostrar y resolver en Globos los conflictos de regiones y viñetas es un adelanto de S7.2 pedido por el usuario el 2026-12-31, y solo depende de S1.3 y S2.3. Mostrar las lecturas dudosas y los conflictos de notas sigue en S7.2. Un adelanto no cierra esta tarea.

1. Aplicar el estilo elegido para el editor completo en [las notas de interfaz](docs/diseno-interfaz.md#estilo-del-editor-completo-decisión-del-usuario-del-2026-12-28). Completar creación, apertura y reanudación de proyecto desde Desktop. Usar el instalador y verificador de modelos de S0.2 mediante el mismo servicio, con acción visible cuando falte un recurso. Antes de importar PDF desde Desktop, ejecutar PDFium en un proceso aparte con límite de memoria: un PDF malicioso no debe cerrar el editor (§6.3).
2. Mostrar miniaturas, estado de páginas, avance, cancelación y contador de pendientes. Recuperar trabajos confirmados al reabrir. Cargar imágenes según navegación y conservar el límite de páginas en memoria de la ruta compartida. Añadir la casilla de obra para adultos al crear el proyecto y en sus ajustes, con la marca de S5.8, y ocultar con ella la ilustración en los recientes y en el banner (D10). Comprobar que la marca no se copia en la lista de recientes ni sale en los registros de Desktop.
3. Mostrar capas de original, limpio, diálogos, SFX, notas y viñetas u orden. Enlazar la selección de canvas y guion en ambos sentidos. Consumir la escena de Rust mediante los recursos y tipos generados en S2.3.
4. Añadir la vista de lectura a una o dos páginas y evitar la suspensión del equipo mientras el pipeline trabaja (§6.9). Comprobar que la suspensión se vuelve a permitir al terminar, cancelar o fallar.

**Se cierra cuando** un proyecto se crea y reabre desde Desktop, el avance y los estados coinciden con el backend y observar una escena conserva el mismo rótulo que el exportador.

### S7.2 Edición, cola y recuperación

**Depende de** S4.4, S6.3, S6.4 y S7.1.

1. Completar herramientas de cajas, contornos, orden, clase, texto, estilo de rotulación, anclas y parches de repintado o restauración, con el relleno de una zona marcada (S4.4). Completar las acciones de D11: decidir varios textos a la vez, señalar los que falten, corregir su máscara con el pincel y comparar con el original. Permitir editar, reubicar, excluir y restaurar notas y ajustar la banda. Mostrar el resultado del guardado y recuperarse de una revisión concurrente.
2. Mostrar primero los bloqueos y después las propuestas pendientes. Llevar al editor a su elemento y revisión. Conectar atajos para ir al siguiente pendiente, aprobar y cambiar tipo. Mostrar las acciones de confirmación de lectura, descarte y página sin rotulación.
3. Conectar autoguardado, deshacer y rehacer al historial. Probar edición y navegación en páginas distintas, guardado pendiente, reapertura y respuesta tardía durante una corrección.
4. Añadir buscar y reemplazar en el capítulo, repetir una etapa local en un texto o una página y aplicar un estilo a los textos del mismo tipo (§6.9). Probar un reemplazo en varias páginas que se deshace de una vez, el paso a revisión de los textos cambiados y que repetir una etapa conserva el trabajo humano.

**Se cierra cuando** cada herramienta refleja el cambio en la escena y en el guion, la cola se actualiza con la revisión correcta y el historial se recupera tras cerrar y reabrir.

### S7.3 Biblia, glosario, permisos y coste en Desktop

**Depende de** S5.1, S5.4, S5.5, S5.7, S5.8 y S7.1.

1. Mostrar la biblia, personajes, registro y términos junto al guion. Diferenciar glosario aplicado y propuestas. Conectar edición, aplicación a serie y adopción de una nueva revisión mediante los comandos implementados.
2. Mostrar destino y proveedor efectivos, modalidad, controles separados para texto e imágenes y acción para configurar en el almacén del SO una credencial por destino, opcional en un servidor local. Una edición local funciona con el envío desactivado. Cambiar de destino actualiza lo que se puede autorizar. Elegir el proveedor principal y el de respaldo (D10), cada uno con su permiso sin marcar, y mostrar cuál tradujo cada texto. Mostrar los modelos sugeridos con sus medidas (S5.8), sin elegir ni instalar ninguno. Avisar de que un servidor en `localhost` puede usar modelos en la nube, de cuándo se usó el modo reducido y de que una traducción suavizada no se detecta sola.
3. Mostrar estimación de coste y datos agregados por ejecución, con estado de lotes fallidos, intentos inciertos y reanudación. Ofrecer relanzamiento explícito de las unidades que lo requieran y de un texto, una página o el capítulo, con aviso de que se envía el guion completo.
4. Verificar las dos modalidades de español con ejemplos editoriales, el paso a trabajo local sin servicio y el cambio de destino o versión de serie durante un capítulo.

**Se cierra cuando** se puede resolver una propuesta de glosario, configurar un proyecto y revisar consumo y permisos desde Desktop, con el mismo estado que devuelven el pipeline y la CLI.

### S7.4 Distribución Windows y CI multiplataforma

**Depende de** S0.1, S0.4, S2.2, S6.6, S7.1, S7.2 y S7.3.

1. Empaquetar Desktop y sus dependencias nativas de Windows con la ruta CPU. Incluir y verificar `models/manifest.toml`, que usa el instalador de modelos, PDFium, las fuentes y los avisos que correspondan, incluidos los de los componentes de PDFium, los paquetes MPL-2.0 de Tauri, los de npm que forman la interfaz, el cargador de WebView2, ONNX Runtime y los modelos. Los pesos del OCR japonés no se incluyen sin revisar antes su licencia CC BY-SA (§8). ONNX Runtime necesita Microsoft Visual C++ Redistributable x64: comprobar que esté o instalarlo. Comprobar si la versión fijada de PDFium tiene fallos de seguridad corregidos después y actualizarla. Documentar qué modelos se instalan tras el arranque y cómo verificar sus huellas. Incluir aceleradores solo en las variantes validadas con la combinación registrada.
2. Probar instalación, primer arranque, creación de proyecto, ingesta y salida de borrador en entornos limpios de Windows 10 y 11 x64. Registrar versión y resultados por entorno. Probar reapertura de un proyecto de la migración vigente. Documentar errores por dependencias faltantes y recuperación.
3. Ampliar CI de los crates a `x86_64-pc-windows-msvc`, `aarch64-apple-darwin` y `x86_64-unknown-linux-gnu` con la ruta CPU. Verificar el grafo de crates y sus dependencias sin exigir distribución de Desktop para macOS ni Linux.
4. Preparar instrucciones de instalación, preparación de modelos, primer proyecto y recuperación de un procesamiento interrumpido. Revisar dependencias de Rust y frontend, bibliotecas nativas y licencias de fuentes y modelos para los artefactos incluidos. Comprobar en la CI las licencias de npm. Decidir si se desactivan los informes de fallo que WebView2 envía a Microsoft cuando Windows lo permite: podrían contener texto o imágenes del capítulo.

**Se cierra cuando** hay un paquete Windows que supera las pruebas de instalación y borrador y CI confirma los crates en los tres destinos indicados. Guardar identificadores de jobs, versiones y evidencias de instalación.

### S7.5 Aceptación final del MVP

**Depende de** S5.6, S6.7, S7.2, S7.3 y S7.4, y de un editor con un capítulo autorizado.

1. Pedir al editor que complete desde Desktop la importación, preparación de modelos si aplica, OCR, revisión de SFX, traducción, correcciones de guion y notas, reanudación tras cerrar y exportación web. Conservar la revisión del proyecto y el resultado de cada etapa.
2. Comprobar un caso en japonés y otro en inglés, y resultados editoriales para `es-419` y `es-ES`, usando casos sintéticos donde el capítulo del piloto no cubra esa combinación. Verificar al menos un cambio humano que sobreviva al reprocesado.
3. Confirmar que el editor puede obtener borrador, resolver un bloqueo y exportar la revisión aprobada. Volver a comprobar las condiciones de publicación ante desborde, arte protegido, cambios tras aprobación y ausencia de consentimiento.
4. Dejar un resumen de entrega con instrucciones, evidencias, limitaciones medidas y tareas restantes que no impidan el uso previsto. Resolver los fallos que vulneren una regla de producto antes de cerrar.

**Se cierra cuando** el editor completa un capítulo desde Desktop, la evidencia identifica el artefacto de prueba y su revisión aprobada y están disponibles el paquete y las instrucciones verificadas.

**Cierre del sprint.** Completar S7.1–S7.5. Conservar evidencia del recorrido editorial, instalación Windows y matriz de CI. Registrar como pendientes las plataformas de distribución y funcionalidades que pertenezcan a fases posteriores.

## Después del MVP

Trabajo previsto que no condiciona la entrega del MVP. P1 a P3 desarrollan D9, decidida por el usuario, y D10 adelanta a S5.7 los modelos locales en un servidor del equipo; P4 a P7 son propuestas del [análisis de Koharu](docs/analisis-koharu.md). Cada punto se convierte en tareas, con dependencias y criterio de cierre, al programarlo. El orden pone primero lo que da más libertad con menos trabajo.

| ID | Entrega | Qué hay que resolver |
|----|---------|----------------------|
| P1 | **Modelos de lenguaje ejecutados por Musubi**, sin instalar un servidor aparte | La conexión con Ollama, LM Studio o llama.cpp se entrega en S5.7. Con sus medidas, decidir si compensa: licencias, tamaño de la descarga y bibliotecas de GPU (CUDA, ROCm o Vulkan) |
| P2 | **Lista de servicios por API** lista para elegir. Candidatos: OpenAI, Anthropic, Google Gemini, xAI, MiniMax, Moonshot AI, Z.ai, Mistral AI, Xiaomi MiMo, Cohere, OpenRouter, OpenCode Zen, OpenCode Go, Groq, Together AI, Hugging Face, Venice y Doubleword, además de DeepSeek | Cuáles son compatibles con el adaptador de S5.1 y cuáles necesitan uno propio. Dirección, capacidades y tarifas con fecha de consulta |
| P3 | **Uso con la cuenta**: ChatGPT, GitHub Copilot y Grok | ChatGPT y Copilot documentan el uso desde aplicaciones de terceros. En Grok no se ha encontrado una autorización oficial: hasta confirmarla se ofrece solo con clave de API. Revisión de `security-privacy` y de las condiciones vigentes de cada servicio |
| P4 | **Elección de modelos y aceleradores de visión** | Alternativas de detección, lectura y limpieza con licencia verificada. Decidir si se admiten modelos con uso limitado, mostrando el aviso, y si el usuario puede aportar el suyo, tratado como archivo no confiable, con su huella fijada y sin cargar bibliotecas propias. Hasta entonces rige §8 |
| P5 | **Exportación por capas** (PSD) | Capas editables y licencia de la biblioteca (S0.6) |
| P6 | **Conexión con agentes externos** (MCP) | Solo propuestas, sin aprobar ni exportar versiones finales. Autorización por proyecto, con texto e imágenes por separado, porque el agente puede enviar el guion fuera. Acceso autenticado y solo desde el propio equipo, sin claves ni archivos ajenos al proyecto. Compatibilidad con las condiciones de P3, que impiden dar acceso general al plan de una cuenta |
| P7 | **Tampón de clonar** y relleno generativo opcional | Medir antes si LaMa deja tramas dañadas. Cualquier relleno actúa solo dentro del área autorizada, y sobre SFX o textos sueltos solo si el editor lo aceptó (D11, §6.4) |

## Comprobaciones y evidencia

### Línea base de verificación

Crear y mantener el procedimiento reproducible en `docs/desarrollo.md`. Ejecutar las comprobaciones de la tarea durante la implementación y la línea base en CI para cerrar cada sprint. La ruta de Windows usa CPU y las versiones fijadas por el workspace.

```powershell
rustc -Vv
cargo fmt --all -- --check
cargo check --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo deny check
```

Desde S2.3, añadir `npm ci --ignore-scripts`, `npm run generate:types`, `npm run typecheck` y `npm run build` en `apps/musubi-desktop`. Documentar las órdenes equivalentes si se usa el gestor ya fijado por el proyecto. S7.4 añade el empaquetado Windows con el comando documentado y una matriz para los paquetes de `crates/*`. Conservar un comando para reproducir por separado cada prueba de integración y el benchmark.

La CI usa páginas sintéticas, anotaciones reproducibles y respuestas simuladas o grabadas para los contratos LLM. Los modelos de producción, claves, bases de proyectos reales y resultados con contenido editorial privado permanecen fuera del repositorio y de sus artefactos de CI. Los informes operativos registran medidas y diagnósticos sin guion, traducciones, imágenes ni cuerpos de peticiones.

### Registro de resultados

Mantener `docs/validacion/sprint-<n>.md` desde que empiece cada sprint. Por cada tarea ejecutada, registrar lo siguiente.

| Campo | Contenido |
|-------|-----------|
| ID, estado y responsable | Tarea del plan, persona responsable y estado verificable |
| Revisión y entorno | Revisión probada, comandos, SO y arquitectura. Añadir GPU, runtime y proveedor cuando afecten el resultado |
| Entradas | IDs de muestras, cantidad de páginas o regiones y versiones de modelos, prompts, esquemas y configuración |
| Resultado | Criterio esperado, observación, comparación y referencia al log de CI o evidencia local |
| Siguiente acción | Trabajo concreto para reproducir o resolver un bloqueo, con su dependencia y responsable |

Para métricas de §9, incluir numerador y denominador cuando corresponda, muestras de calibración y evaluación, casos ausentes o fallidos y desglose por grupo. Si un objetivo provisional no se alcanza, registrar alcance, impacto y comprobación para el trabajo correctivo. La protección del arte, el consentimiento y la vigencia de las aprobaciones se comprueban como requisitos de publicación.

### Objetivos y criterios de medición

Los objetivos cuantitativos iniciales se comparan con el método de §9. El informe indica si cada objetivo se alcanza, queda bajo el umbral o carece aún de muestra suficiente. [Métricas de la especificación](contexto.md#9-calidad-y-métricas).

| Tarea | Medición y objetivo |
|-------|---------------------|
| S3.6 | Cobertura de detección ≥ 95 %, con precisión informada. Exactitud entre grupos limpiable y protegido ≥ 90 %. IoU media de globo ≥ 85 %. Precedencia de pares ≥ 95 %. CER japonés de globo ≤ 10 %. Para D7, cobertura de máscara de texto ≥ 95 % y precisión ≥ 90 % |
| S4.1, S4.2 y S4.3 | Línea base de CER inglés. Cero píxeles alterados fuera del área autorizada en todas las pruebas de limpieza automática |
| S4.7 | Cero píxeles alterados en los textos sobre el dibujo sin aceptar. Tiempo en CPU de redibujar un texto pequeño y uno grande (D11) |
| S5.6 | Diez capítulos con todos los IDs contabilizados, incluidas regiones pendientes y fallidas. Comparación pareada con atribución, aceptación, latencia y coste por capítulo |
| S5.8 | Textos rechazados, suavizados y válidos por modelo, con y sin obras para adultos. Calidad, memoria, tiempo y equipo |
| S6.8 | Exactitud de la clase de letra y diferencia de color sobre recortes anotados. Línea base, con objetivo por acordar |
| S6.7 | ≥ 90 % de regiones con rótulo sin desborde y 100 % de términos en casos automáticamente verificables. Medir aceptación, distancia de edición y estilos sugeridos aprobados sin cambios. Línea base de los textos sobre el dibujo señalados y aceptados (D11). ≤ 10 minutos en frío para 25 páginas en CPU sin LLM, con pico de memoria y resultado en caliente por separado |

### Dependencias externas

| Insumo | Tareas que lo necesitan | Cómo avanzar mientras falta |
|--------|-----------------------|-----------------------------|
| Equipo y runner de Windows | S0.1, S0.3, S0.4 y S7.4 | Preparar workspace, workflow y fixtures. Registrar como pendiente el resultado del runner o plataforma que aún no pudo ejecutarse |
| GPU, controlador y bibliotecas compatibles | Ensayos de S0.4 y variante de S7.4 | Ejecutar el mismo caso en CPU. Validar cada variante antes de incluirla en el paquete |
| Capítulos autorizados y tiempo de anotación | S2.4, S3.6, S6.7, S6.8 y S7.5 | Preparar formato, anotador y métricas con muestras sintéticas. Mantener el resultado real pendiente hasta su validación |
| Consentimiento remoto y credenciales válidas | S5.6 y piloto remoto cuando corresponda | Completar esquemas y ensayos con transporte simulado. Registrar la modalidad, el destino o el material que sigue pendiente antes de enviar |
| Textos de obras para adultos que se puedan usar | S5.8 | Medir con la muestra general y probar la selección con una lista sintética. No sugerir nada para obras para adultos |
| Servidor de modelos, un modelo instalado y equipo para ejecutarlo | S5.7 y S5.8 | Completar el respaldo y el modo reducido con transporte simulado. Dejar pendiente la medida real |
| Licencias y huellas de los recursos | S0.2, S3.1, S4.1, S4.3, S6.1, S6.8 y S7.4 | Probar el contrato con recursos sintéticos o ya verificados. Mantener pendiente la integración del artefacto hasta completar su ficha |

## Cobertura de requisitos

| Requisito de la especificación | Tareas que lo llevan a una comprobación |
|--------------------------------|-----------------------------------------|
| Arquitectura, persistencia, IDs, ediciones humanas y reanudación | S0.1, S1.1 a S1.6 y S7.4 |
| Ingesta y corpus de referencia | S2.1 a S2.4 y S3.6 |
| Visión, OCR y protección del arte | S3.1 a S3.6 y S4.1 a S4.7 |
| D1. Exportación web primero y print después | S6.4 a S6.7 y S7.5 |
| D2. Imágenes desactivadas por defecto y consentimiento por modalidad | S5.1, S5.6 y S7.3 |
| D3. Honoríficos, guía de estilo y español de destino | S5.2, S6.2, S6.7 y S7.5 |
| D4. Adaptadores remotos y contratos de las dos pasadas | S5.1 a S5.4 y S5.6 |
| D5. Deduplicación, anclaje y numeración de notas | S5.5, S6.3, S6.4 y S7.2 |
| D6. Licencias del proyecto y recursos | S0.1, S0.2, S0.6, S3.1, S4.1, S4.3, S6.1 y S7.4 |
| D7. Medición de la máscara de texto | S3.2, S3.6, S4.2 y S4.3 |
| D8. Estilo sugerido a partir del texto original | S6.3, S6.7, S6.8 y S7.2 |
| D9. Libertad para elegir servicio o modelo | S5.1 prepara los contratos y S5.7 añade los modelos locales. P1 a P4, después del MVP |
| D10. Cualquier manga, modelos locales y respaldo ante rechazos | S4.4, S5.1 a S5.4, S5.6 a S5.8 y S7.1 a S7.3 |
| D11. Redibujar texto sobre el dibujo si el editor lo acepta | S4.2, S4.5 a S4.7, S5.4, S6.2 a S6.4, S6.7 y S7.2 |
| Archivos CBZ | S6.9 |
| Editor completo, artefactos de entrega y verificación real | S6.7 y S7.1 a S7.5 |
