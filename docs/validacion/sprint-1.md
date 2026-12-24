# Validación del Sprint 1

| Tarea | Estado | Resultado o siguiente comprobación |
|-------|--------|------------------------------------|
| S1.1 | Verificada en Windows | `musubi-domain` con tipos, protección de ediciones humanas por tipos y contratos de etapa. 99 pruebas del dominio |
| S1.2 | Verificada en Windows | `musubi-store` con migraciones de `project.sqlite` y `series.sqlite`, historial, recursos inmutables por huella y recuperación. 76 pruebas del almacén |
| S1.3 | Verificada en Windows | Reconciliación con fusiones, divisiones, conflictos y orden persistido, revisión por página y capítulo. 282 pruebas (1 ignorada) |
| S1.4 | Verificada en Windows | Orquestación con caché por huella, reanudación, cancelación y contrato de escritura del pipeline. Corregida el 2026-12-22: 433 pruebas (4 ignoradas) |
| S1.5 | Verificada en Windows | Comandos editoriales, deshacer y rehacer persistidos y aprobación ligada a la revisión, con escenas controladas. 568 pruebas (5 ignoradas) |
| S1.6 | Verificada en Windows | Creación, reanudación, inspección, informe y borrador desde la CLI, con etapas sintéticas. 702 pruebas (8 ignoradas) |

## S1.1 Dominio y contratos de etapa

Verificación del 2026-12-04 en Windows x64 con Rust 1.100.0 (`0ef1bc386`). El SHA-256 del lockfile probado es `6260246CB395215C5FAE3B378B54921C9656FC418C65FAFD8516AAC6D8E4E96E`. Implementó `domain-store` en `crates/musubi-domain/`. El coordinador añadió el crate al workspace junto con las dependencias `ulid` y `proptest`.

El 2026-12-08, `cargo-deny` detectó los avisos RUSTSEC-2026-0649 y RUSTSEC-2026-0659 en `serde_json` 1.0.154. Se actualizó a 1.0.157 y la auditoría volvió a pasar. El SHA-256 del lockfile actualizado es `B2983EA0043FBBC22B3030535EAD0073A49EF22629EE63E1C9B97941C5E3E8B4`. La revisión añadió pruebas de IDs de viñeta repetidos y confidencialidad de diagnósticos, y amplió la de consentimiento. El dominio pasó 99 pruebas con estas correcciones.

| Comprobación | Resultado |
|--------------|-----------|
| `cargo fmt --all -- --check` | Aprobada |
| `cargo clippy --locked --workspace --all-targets -- -D warnings`, también con `--all-features` | Aprobada |
| `cargo test --locked --workspace` | Aprobada el 2026-12-04. El dominio pasó 55 pruebas unitarias, 8 de protección humana, 22 de referencias y 12 de contratos de etapa. Varias son pruebas de propiedades. El resto del workspace no cambia |
| `cargo deny --locked check` | Avisos de seguridad, dependencias prohibidas, licencias y orígenes aprobados con `cargo-deny` 0.22.2. Advierte de crates duplicados y de `pin-project-lite` 0.2.18 retirado, que ya estaban en `main` |
| `cargo metadata --locked --format-version 1 --no-deps` | `musubi-domain` solo depende de `thiserror` y `ulid` 3.0.0 sin features. En desarrollo usa `proptest` 1.12.0 y su propia feature `test-util`. No depende de ningún crate interno, como exige §3.1 |
| `cargo tree --locked -p musubi-domain -e normal,features` | `ulid` sin `std` ni `rand`. El dominio no lee reloj ni entropía |

La salida de la verificación del 2026-12-04, con el código de salida de cada orden, se conservó en `target/s1-1/comprobaciones-r3.txt`. La repetición final del 2026-12-08 quedó en `target/s1-1/comprobaciones-2026-12-08.txt` e incluye las 99 pruebas del dominio, formato y Clippy con todas las features. La auditoría de dependencias actualizada también pasó.

**Criterio de cierre.** Las pruebas distinguen `Unset`, valor propuesto y `ClearedByHuman`. Comprueban referencias y geometría válidas en un capítulo de dos páginas: IDs y números de página duplicados, IDs de viñetas repetidos entre páginas, viñetas, regiones, máscaras, notas y parches de otra página y geometría fuera de la página. La autorización rechaza por separado cambios de proveedor y de URL sin enviar peticiones. Una prueba de propiedades aplica secuencias de propuestas, ediciones, despejes, reactivaciones y confirmaciones a todos los campos de región, nota, viñeta y banda. Comprueba que ninguna propuesta automática cambia una decisión humana.

**Diseño.**
- Los ULID se interpretan y validan en el dominio. Quien llama genera los nuevos con un `IdGenerator` inyectado. La variante determinista para pruebas queda tras la feature `test-util`.
- `Fingerprint` representa la huella de 32 bytes. El dominio la recibe y nunca la calcula.
- Los campos editoriales son privados. Solo cambian con propuestas de etapa o acciones del editor, y una propuesta no puede declarar procedencia `Human`. El almacén usa en exclusiva `from_persisted` e `into_parts`, que validan los estados incoherentes.
- `Stage` se deriva de los estados de unidad. Las máscaras usan `MaskRef` con cobertura de página o recorte y con aptitud. Una máscara permite limpiar si es apta o si el editor la confirmó.
- Los traits de etapa son `Send + Sync`. `TranslationProvider` admite despacho dinámico con `DynTranslationProvider`.
- El texto editorial, las imágenes, las rutas y los destinos remotos no aparecen en `Debug` ni en los mensajes y cadenas de errores. Los adaptadores convierten sus causas a códigos cerrados; los datos de destino siguen disponibles mediante sus getters para la interfaz y el transporte.
- Cada petición remota lleva una `RemoteAuthorization` con capítulo, destino y modalidades. El adaptador la comprueba antes de cada intento. Un destino remoto rechaza una URL con credenciales, consulta o fragmento.

**Decisiones del usuario.** Se registraron en [contexto.md](../../contexto.md), §4.3, §4.4 y §6.5.

| Asunto | Decisión |
|--------|----------|
| Traducción automática obsoleta adoptada | Pasa a `Human` y el historial conserva la propuesta |
| Reactivar propuestas | El valor humano sigue visible, sin protección, hasta que una propuesta lo reemplace. Se aplica a campos obligatorios y opcionales |
| Esbozo de §4.3 | Prevalecen el texto y el plan: `Stage` derivado y `MaskRef` con cobertura |
| Detalles de `StyleGuide` | Tipos neutrales. Cada hueco queda documentado con la tarea que lo decide: S4.3, S5.2, S6.2 y S6.3 |
| Consentimiento remoto | Lo comprueban el pipeline y el adaptador |
| Protección de las ediciones humanas | Garantizada por los tipos del dominio |
| Contrato de composición | Incluye ya el arte limpio, las notas de capítulo con numeración resuelta y la medida de etiquetas |

Solo el editor puede marcar una región `Ignore` o excluir una nota. El prefijo `N. del T.:` es fijo, como exige §2.5.

**Revisiones.** `spec-conformance`, `rust-quality` y `security-privacy` aprobaron en la segunda ronda, y `test-qa` en la tercera. Las observaciones menores se corrigieron antes del cierre.

**Pendiente.**
- S1.2 añade la persistencia sobre `from_persisted` e `into_parts`, un `IdGenerator` con reloj y aleatoriedad, el cálculo de huellas y la versión de serie del capítulo.
- S1.4 prueba que la confirmación comprueba los permisos de escritura (§5) y que la feature `test-util` no llega a los binarios.
- S5.1 prueba en el adaptador real la revocación entre intentos con un solo envío. También impide que un adaptador remoto se declare local.
- Los crates de S0 (`musubi-ingest`, `musubi-vision`, `musubi-typeset` y `musubi-pipeline`) adoptan los contratos del dominio en S2.1, S3 y S6.
- Para S6.3 quedan por decidir la numeración por página en el modo de capítulo, si las notas de fondo cuentan para elegir `*` y el tamaño de las páginas de notas finales.
- Para S5.1 queda por decidir si se normaliza la URL de destino. Para S3, el número máximo de vértices de un contorno.
- Para S4.3 queda por decidir si una máscara confirmada por el editor sigue permitiendo limpiar cuando cambian sus entradas. Hoy lo permite y la región recibe `StaleHumanField`.
- Un valor humano reactivado cuyas entradas cambian se muestra como propuesta obsoleta y no como `StaleHumanField`, porque ya no está protegido. S1.5 lo confirma para la traducción y para el término y la explicación de una nota (ver sus pendientes).

## S1.2 Bases SQLite y recursos inmutables

Verificación del 2026-12-17 en Windows x64 con Rust 1.100.0 (`0ef1bc386`). El SHA-256 del lockfile probado es `83C2F0F266843506A7938146FDBF866914F1584A2D845066D41D36247BC64B76`. Implementó `domain-store` en `crates/musubi-store/` y añadió a `Panel` el par `from_persisted`/`into_parts` en el dominio, con su prueba. El coordinador añadió en la raíz el crate al workspace junto con `rusqlite` 0.43 (con SQLite incluido), `rusqlite_migration` 2.9 y `getrandom` 0.4. También añadió en `deny.toml` la excepción de licencia de `foldhash` 0.2.0 (Zlib), que llega por `rusqlite`, `hashlink` y `hashbrown`. Además actualizó `serde`, `serde_core` y `serde_derive` a 1.0.230 y `pin-project-lite` a 0.2.19, porque sus versiones anteriores se habían retirado de crates.io.

| Comprobación | Resultado |
|--------------|-----------|
| `cargo fmt --all -- --check` | Aprobada |
| `cargo clippy --locked --workspace --all-targets -- -D warnings`, también con `--all-features` | Aprobada |
| `cargo test --locked --workspace` | Aprobada. 199 pruebas superadas y 1 ignorada, que es el proceso hijo que lanza la prueba de interrupción. El almacén pasa 76: 29 unitarias, 3 de concurrencia, 2 de propiedades, 9 de recuperación, 18 de referencias, 9 de ida y vuelta, 5 de serie y 1 doctest. El dominio pasa 100 |
| `cargo deny --locked check` | Avisos de seguridad, dependencias prohibidas, licencias y orígenes aprobados con `cargo-deny` 0.22.2. Solo quedan los avisos de crates duplicados que ya estaban en `main` |
| `cargo metadata --locked --format-version 1 --no-deps` | `musubi-store` solo depende internamente de `musubi-domain` y ningún crate depende todavía de él, como exige §3.1 |

La salida de cada ronda, con el código de salida de cada orden, se conservó en `target/s1-2/comprobaciones.txt`, `comprobaciones-r2.txt` y `comprobaciones-r3.txt`. La última está en UTF-8 e incluye el SHA-256 del lockfile.

**Criterio de cierre.**
- Un proyecto se crea desde las migraciones, se cierra y se reabre con el mismo estado. El capítulo de prueba tiene dos páginas e incluye campos humanos, propuestos, despejados y reactivados, máscaras, notas, parches, revisiones y la versión de serie.
- La base rechaza los vínculos inválidos sin escrituras parciales. Entre ellos están viñetas, máscaras o recursos de otra página, notas hacia regiones inexistentes y salidas de unidad sin confirmar. También rechaza las revisiones de partida obsoletas.
- Para la interrupción, un proceso hijo confirma dos unidades con sus recursos, publica un derivado y termina dentro de la transacción siguiente. El padre comprueba que el WAL no está vacío y reabre. Las unidades, los bytes y el historial siguen accesibles, y el derivado aparece como huérfano y no como ausente. La limpieza lo retira sin tocar lo que usan el estado vigente, el historial ni las revisiones.

**Diseño.**
- **Apertura de cada base.**
  - Antes de migrar se comprueban `application_id`, `user_version`, la integridad y que el esquema coincide con el de su versión.
  - Cada conexión activa `trusted_schema=OFF`, el modo defensivo, `foreign_keys=ON`, WAL comprobado y `synchronous=FULL`, y no sigue enlaces.
  - Se rechazan una base de otro tipo, una versión de esquema futura y un esquema manipulado.
- **Entidades.**
  - Se guardan en JSON canónico propio, con las claves ordenadas, y solo se escriben y leen con `into_parts` y `from_persisted`.
  - Las claves foráneas compuestas impiden mezclar páginas.
  - `revisions`, `project_events`, `event_assets` y `assets` son de solo inserción. Los eventos guardan el estado anterior, el posterior y la posición.
- **Comandos.**
  - Cada comando confirma en una transacción `IMMEDIATE` que comprueba la revisión de partida. Un comando sin cambios no crea revisión.
  - El pipeline confirma con `Precondition::CheckedByCaller`. Solo puede crear entidades o cambiar las existentes con `update_*`, sobre la lectura dentro de la transacción. Sustituir con una copia anterior o borrar exige la revisión de partida.
  - Las lecturas devuelven contenido y revisión de la misma instantánea.
- **Recursos.**
  - Se guardan por huella SHA-256 en `pages/<PageId>/assets/`. Primero se escribe y sincroniza un temporal en el mismo directorio. Después se publica sin sobrescribir, se marca de solo lectura, se sincroniza el directorio también en Windows y solo entonces se confirma la referencia.
  - Un recurso dañado se repara volviendo a publicar los bytes correctos.
  - Las rutas deben ser directorios y archivos reales dentro del proyecto.
- **Limpieza de huérfanos.**
  - Conserva la unión de los recursos registrados, el historial y las referencias vigentes. Antes de borrar comprueba la integridad y las claves foráneas.
  - Exige el bloqueo exclusivo de `project.lock`. Cada apertura mantiene un bloqueo compartido, así que la limpieza no puede borrar publicaciones en curso de otra apertura.
- **Serie.**
  - `series.sqlite` guarda versiones inmutables con instantánea y huella. El capítulo guarda en su base la versión adoptada con su instantánea. Las dos bases nunca comparten transacción.
  - Solo `SeriesStore` construye una `SeriesSnapshot` confirmada. Dentro de un comando de serie se obtiene un borrador que no se puede adoptar.
- **IDs y errores.**
  - `SystemIdGenerator` combina reloj y `getrandom` y es monótono dentro del proceso.
  - Los errores y `Debug` no muestran rutas, SQL ni texto editorial.

**Decisiones del usuario.**

| Asunto | Decisión |
|--------|----------|
| Clave del glosario | El término de origen es único tal cual. S5.5 añade la clave normalizada de §4.4 con una migración al importar el glosario |
| Revisión persistida | Basta el contador por confirmación del proyecto. La huella de la aprobación va dentro de `Review` |
| Retención de recursos | Se acepta el registro de solo inserción. La compactación de los derivados sustituidos está diseñada en S1.5 y pendiente de implementar |

**Revisiones.** En la primera ronda aprobó `spec-conformance`, y no aprobaron `rust-quality`, `test-qa` ni `security-privacy`. En la segunda aprobaron las cuatro. La tercera ronda corrigió los restos de gravedad baja:
- la comparación del esquema ignoraba objetos llamados `sqlite_stat*`;
- un borrador de serie se podía adoptar;
- el bloqueo estaba dentro de `cache/`;
- una copia de `AssetStore` no llevaba bloqueo.

**Pendiente.**
- La revisión de partida global o por entidad se resolvió en S1.3 (2026-12-18): cada página y el capítulo tienen su revisión; el contador global solo ordena el historial (§6.2).
- S1.4 (cerrada el 2026-12-18):
  - Se validó el contrato de `CheckedByCaller` y el nuevo `Precondition::Pipeline`: ningún cierre de `update_*` cambia campos humanos ni aprobaciones y las escrituras se limitan a los alcances declarados.
  - La retirada de aprobaciones y «sin rotulación» afectados al invalidar queda diferida a S1.5/S6.4, cuando exista la revisión de región/nota y la compuerta de exportación final; se registra como pendiente en la sección de S1.4.
  - La compactación de recursos está diseñada en S1.5 y falta implementarla. Sigue pendiente la medición del coste de `quick_check` y de la comparación del esquema al abrir un proyecto grande.
- Deshacer y rehacer sobre `project_events`: resuelto en S1.5.
- Hay que ampliar la CI a Linux y macOS antes de cerrar la Fase 1 (§1.2). El código `cfg(unix)` del almacén (sincronización de directorios, enlaces duros y bloqueo) no se ha compilado.
- Riesgo aceptado: en Windows no se cuentan los enlaces duros, porque la API estable no lo permite sin `unsafe` ni una dependencia como `winapi-util`. Un `.musubi` preparado podría hacer que se cambie el atributo de solo lectura de un archivo externo enlazado.
- Desktop o S1.6 decide cómo tratar las carpetas sincronizadas (como OneDrive) y las unidades de red, porque §4.5 exige almacenamiento local.
- Deuda de pruebas y de diseño de gravedad baja:
  - la creación del proyecto no se interrumpe de verdad en ninguna prueba;
  - las posiciones del historial van en JSON y no en columnas;
  - queda un código de error genérico de SQLite;
  - la propiedad varía solo regiones;
  - el bloqueo exclusivo espera, en lugar de devolver `ProjectInUse` de inmediato, si otra apertura lo acaba de tomar.

## S1.3 Reconciliación y orden editorial

Verificación del 2026-12-18 en Windows x64 con Rust 1.100.0 (`0ef1bc386`). El SHA-256 del lockfile probado es `83C2F0F266843506A7938146FDBF866914F1584A2D845066D41D36247BC64B76`. Implementó `domain-store` en `crates/musubi-domain/` (`order.rs`, `reconcile/` y `tracked.rs`) y `crates/musubi-store/` (migración, códec, revisiones por alcance, archivo, conflictos y comandos). El coordinador completó las correcciones de formato y Clippy de las pruebas, reparó la codificación UTF-8 de `crates/musubi-domain/tests/reconciliation.rs`, añadió el caso de umbral de cobertura con IoU < 0,5 y ejecutó las mutaciones.

| Comprobación | Resultado |
|--------------|-----------|
| `cargo fmt --all -- --check` | Aprobada |
| `cargo check --locked --workspace` | Aprobada |
| `cargo clippy --locked --workspace --all-targets -- -D warnings`, también con `--all-features` | Aprobada |
| `cargo test --locked --workspace` | Aprobada. 282 pruebas superadas y 1 ignorada, el proceso hijo de la prueba de interrupción. Dominio: 64 unitarias, 8 de protección humana, 51 de reconciliación, 23 de referencias y 13 de contratos de etapa. Almacén: 30 unitarias, 3 de concurrencia, 2 de propiedades, 13 de reconciliación, 10 de recuperación (1 ignorada), 18 de referencias, 9 de ida y vuelta, 9 de alcances y 5 de serie |
| `cargo deny --locked check` | Avisos de seguridad, dependencias prohibidas, licencias y orígenes aprobados con `cargo-deny` 0.22.2. Solo quedan los avisos de crates duplicados que ya estaban en `main` |
| `cargo metadata --locked --format-version 1 --no-deps` | `musubi-domain` solo depende de `thiserror` y `ulid`; `musubi-store` solo depende internamente de `musubi-domain`; ningún crate de `crates/*` depende de Tauri, como exige §3.1 |

La salida final, con los códigos de salida, está en `target/s1-3/comprobaciones-r12.txt`, con `r10.txt` y `r11.txt` como ejecuciones previas y `comprobaciones-r2.txt` a `r7.txt` conservando las rondas intermedias. Las mutaciones de la ronda 3 quedaron en `target/s1-3/mutaciones-r3-ejecutadas.txt`: 10 de 10 detectadas y cada archivo restaurado con su SHA-256 idéntico; la mutación del umbral de `IgnoreOverlap` sobrevivió la primera vez y se añadió el caso de cobertura exactamente 0,5 con IoU 0,333 que ahora la detecta.

**Criterio de cierre.**
- Las pruebas de propiedades cubren regiones y viñetas con un oráculo independiente, un generador equilibrado (50 % sin intervención, 10 % `Ignore`, 40 % intervenidas) y casos de fusión, división, empate, desaparición, nueva detección, `IgnoreOverlap` y orden editorial.
- El reprocesado conserva el trabajo editorial y los IDs: las propiedades comprueban invariantes por pasada (campos protegidos, `Ignore`, revisión, secuencia manual, ordinales contiguos, notas), determinismo con cualquier orden de entrada, punto fijo al redetectar las cajas vigentes, idempotencia cuando `apply` no cambia el estado, convergencia acotada cuando actualiza geometría o tipo automáticos y reaplicación del mismo plan (`StalePlan` si cambió el conjunto de elementos).
- Una inserción nueva entre regiones o viñetas fijadas no altera su orden relativo; la secuencia manual y los ordinales derivados se persisten y se reabren.

**Diseño.**
- **Reconciliación (§4.4).** `reconcile_regions` y `reconcile_panels` son funciones puras sobre el estado de la página, las detecciones y los conflictos persistidos. Orden canónico de detecciones y elementos; fases: regiones `Ignore`, divisiones, fusiones, emparejamiento uno a uno por IoU, y elementos sin pareja con agrupación de conflictos. Los umbrales de IoU y cobertura (0,5) son inclusivos. Los conflictos que comparten elemento o detección se agrupan; las detecciones pendientes conservan un ULID reservado y no crean regiones.
- **Intervención editorial.** Campo humano o despejado, posición fijada en la secuencia, revisión distinta de `Pending`, nota editada o revisada, y en viñetas asociación humana de región. Un valor humano liberado no cuenta. Una propuesta automática nunca cambia un campo protegido ni `Ignore`.
- **Idempotencia de conflictos.** Los planes reciben los conflictos anteriores y reutilizan el ULID de una propuesta con la detección completa igual; el almacén compara el JSON canónico y no escribe ni crea revisión si no cambia (`Committed.changed == false`).
- **Archivado y restauración.** Viñetas, regiones y notas archivadas conservan su fila, ID y posición con `archived_revision`; las notas sin intervención se archivan con su región y las intervenidas bloquean el archivado. Los conflictos viven en `reconciliation_conflicts` por página y elemento y se purgan al archivar o borrar.
- **Revisión por alcance (§6.2).** `chapter.settings_revision` y `pages.revision` guardan la última confirmación de cada alcance; `RevisionScope`, `Revisions` y `Precondition::Expected` validan solo los alcances que toca cada comando. Las notas avanzan la revisión de las páginas de su región de origen y de su anclaje; los parches, la de su página; la versión de serie y los ajustes del capítulo, la del capítulo; los estados de unidad y la confirmación de recursos solo avanzan el contador global.
- **Orden editorial.** `merge_order` conserva la secuencia manual y coloca cada elemento nuevo tras el elemento fijado que lo precede en el orden automático; `provisional_order` ordena de arriba abajo y de derecha a izquierda hasta que S3.4 calcule el orden de lectura; `derive_ordinals` unifica la derivación en regiones, viñetas y `renumber`.
- **Migración.** Se modificó la v1 de `project.sqlite` porque S1.2 aún no estaba integrada en `main` y no había bases publicadas (decisión del usuario del 2026-12-18). A partir de la integración, todo cambio va en una migración nueva.

**Decisiones del usuario (2026-12-18).**

| Asunto | Decisión |
|--------|----------|
| Cobertura de fusión y división | Umbral 0,5 inclusivo y provisional, calibrado en el Sprint 3 con el corpus anotado |
| Intervención editorial | Campo humano o despejado, posición fijada, revisión distinta de `Pending` (aunque la aprobación esté obsoleta), nota editada o revisada y asociación humana de viñeta; un valor liberado no cuenta |
| Absorción por `Ignore` | IoU ≥ 0,5 o al menos la mitad del área de la detección dentro de la región; una detección que la envuelve y desborda no se absorbe; `Ignore` que abarca otra región es conflicto |
| Revisión de partida | Por página y capítulo; el contador global solo ordena el historial |
| Conflictos e historial | Propios de la reconciliación; si entran en deshacer/rehacer se decide en S1.5 |

**Revisiones.** Tres rondas. En la primera, `spec-conformance`, `rust-quality` y `test-qa` no aprobaron por la absorción silenciosa en `Ignore`, los alcances de revisión y la debilidad de las propiedades. En la segunda, no aprobaron por la excepción de «pareja inequívoca» frente a §4.4, el `IgnoreOverlap` entre regiones `Ignore`, la idempotencia con propuestas pendientes, el oráculo que reutilizaba código y huecos de pruebas y calidad. En la tercera aprobaron las tres: se eliminó la excepción de pareja inequívoca, `IgnoreOverlap` incluye regiones `Ignore`, se agrupan división y fusión concurrentes, el oráculo es independiente y las propiedades siguen la definición acordada con `test-qa`. `security-privacy` no aplica: S1.3 no toca agentes, logs, credenciales, ingesta, dependencias ni exportación. Observaciones no bloqueantes atendidas: codificación UTF-8 de las pruebas y caso de umbral de cobertura con IoU menor que 0,5. Quedan como deuda menor los `assert_eq!`/`.expect()` sobre invariantes internos de `ReconciliationPlan::assemble` y que el oráculo completo se evalúa en la pasada inicial y no en cada pasada de convergencia.

**Pendiente.**
- S1.4 dejó disponible el paso de conflictos persistidos en `StageInput`, pero la integración real de un adaptador de detección que llame a `reconcile_regions`/`reconcile_panels` con `Project::conflicts` corresponde a S2.1/S2.2. La cobertura de mutaciones de reconciliación en el flujo del pipeline queda para esa integración.
- Los pendientes generales de S1.2 y del Sprint 1 siguen vigentes: compactación de recursos y coste de `quick_check`; deshacer y rehacer en S1.5; CI multiplataforma antes de cerrar la Fase 1.

## S1.4 Orquestación, caché y reanudación

> **Entrega corregida el 2026-12-22.** Una revisión independiente posterior a la integración del PR #7 encontró incumplimientos de §5, §5.1 y §6.5. Lo que sigue describe la primera entrega; donde difiera, vale [Correcciones de S1.4](#correcciones-de-s14).

Verificación del 2026-12-18 en Windows x64 con Rust 1.100.0 (`x86_64-pc-windows-msvc`). El SHA-256 del lockfile probado es `B838B9E19F632554C13E2FCB4FFBD76B94F9431EF768C5C792E80EDB1B2DF4E6`. Implementó `pipeline-cli` en `crates/musubi-pipeline/` (`cancel`, `config`, `fingerprint`, `orchestrator`, `progress`, `stages`, `unit` y la suite de integración `tests/s1_4.rs`); `domain-store` añadió en `musubi-domain`/`musubi-store` los helpers `preserves_human_decisions`/`is_pure_proposal`, la precondición `Precondition::Pipeline` con alcances declarados y las pruebas `pipeline_writes.rs`; el coordinador ajustó el workspace (`musubi-store` y `tokio` con features mínimas), reparó errores de compilación y formato, movió las pruebas a integración y ejecutó las comprobaciones y las revisiones.

| Comprobación | Resultado |
|--------------|-----------|
| `cargo fmt --all -- --check` | Aprobada |
| `cargo check --locked --workspace` | Aprobada |
| `cargo clippy --locked --workspace --all-targets -- -D warnings`, también con `--all-features` | Aprobada |
| `cargo test --locked --workspace` | Aprobada. 337 pruebas superadas y 1 ignorada (el proceso hijo de la prueba de interrupción). Incluye 34 pruebas de integración de `musubi-pipeline` en `tests/s1_4.rs` y 17 de `musubi-store/tests/pipeline_writes.rs` |
| `cargo deny --locked check` | Avisos de seguridad, dependencias prohibidas, licencias y orígenes aprobados con `cargo-deny` 0.22.2. Solo quedan los avisos de crates duplicados que ya estaban en `main`; `tokio` 1.54.2 es MIT desde crates.io y no arrastra `net`, `mio` ni `socket2` |
| `cargo metadata --locked --format-version 1 --no-deps` | `musubi-domain` solo depende de `thiserror` y `ulid`; `musubi-store` solo depende internamente de `musubi-domain`; `musubi-pipeline` depende de `musubi-domain`, `musubi-store`, `musubi-ingest`, `musubi-typeset`, `tokio` (`rt`, `sync`), `tracing` y `thiserror`. Ningún crate de `crates/*` depende de Tauri, como exige §3.1 |
| `cargo tree --locked -e features -p musubi-cli` | `musubi-domain` aparece solo con la feature `default`; `test-util` no llega a la CLI |

La salida final, con los códigos de salida, está en `target/s1-4/comprobaciones-r3.txt`; `comprobaciones-r1.txt` y `comprobaciones-r2.txt` conservan las rondas intermedias.

**Criterio de cierre.**
- Una interrupción controlada después de confirmar una unidad permite reabrir el proyecto y reutilizarla sin volver a ejecutarla; las unidades pendientes siguen el plan recalculado.
- La cancelación detiene la admisión de trabajo nuevo, descarta los resultados en vuelo y conserva las unidades ya confirmadas; una edición humana posterior al inicio de una etapa (en la misma página, en otra página del prefijo, en la guía del capítulo, en `source_language` o en el alcance de un lote) impide confirmar el resultado atrasado con `ScopeConflict`/`Discarded` y conserva la edición.
- La tabla de invalidación con dos páginas y prefijo de capítulo comprueba por separado caja, máscara de globo, máscara de texto, orden, tipografía, fuente, texto, parche, dimensiones, versión/ajustes de etapa, clasificación efectiva, `Tracked`, imágenes remotas condicionales y notas al final del capítulo. Solo una parte usaba conjuntos exactos y no cubría todas las filas de §5.1; lo completan las correcciones.
- La protección de decisiones humanas se comprueba en la confirmación real del pipeline: `Precondition::Pipeline` rechaza cambios humanos, aprobaciones, sustituciones/borrados, `put_*` existentes, `remove_*`, `archive_*`, `restore_*`, `apply_*_plan` y creaciones no puras, y rechaza escrituras fuera de los alcances declarados. Las pruebas tabulares cubren los campos de región, nota, página, viñeta y parche.
- El intento remoto incierto se persiste antes del envío, sobrevive a la reapertura sin reintento automático y solo se relanza con `relaunch(key)` o `relaunch_uncertain()`. Sin consentimiento o con `local_only` no se despacha; `local_only` combinado con autorización se rechaza.
- La concurrencia respeta `pages_in_flight` y `cpu_tasks` (incluidas las páginas de unidades de capítulo y lotes), serializa las unidades que comparten alcance, captura pánicos de `StageDriver::execute` sin bloquear el gestor y la entrada asíncrona no bloquea el runtime.

**Diseño.**
- **API compartida (§5, S1.4.1).** `Orchestrator` ofrece `plan`, `run_blocking` y `run_async`; `run_async` usa `spawn_blocking` sobre la misma orquestación y el `Project` solo lo toca el hilo del motor. `UnitKey`/`UnitScope` modelan páginas, regiones, lotes y capítulo; `StageDriver::execute` recibe solo datos del dominio y el pipeline lee/escribe el almacén.
- **Plan y huellas (§5.1).** `compute_plan`/`plan_project` modelan las 14 etapas de S1.4 (sin `Ingest`, que es S2.1). Las huellas usan `FingerprintHasher` con etiquetas de contexto e incluyen decisiones humanas, configuración/versiones por etapa, `Tracked` con confianza y procedencia, y las dependencias efectivas: `bible` y `effective_classification`; `clean` depende de la clasificación efectiva; `budget` incluye origen, dimensiones, número de página, máscaras y configuración; la parte variable de `translate` incluye `effective_classification_key` y `budget_fit_key` (dimensiones, número de página, geometría, tipo, máscaras, guía y tipografía, sin imagen de origen); `sfx_anchor` y `typeset` incluyen la clasificación efectiva; `remote_images` es `false` por defecto (D2) y solo añade huellas de imagen cuando se activa; las notas con `NoteDestination::ChapterEnd` añaden la unidad `Typeset` de capítulo.
- **Confirmación y vigencia (§4.4, §5, §6.2).** `Precondition::Pipeline` verifica las revisiones de partida declaradas y aplica el modo de escritura del pipeline; `ChapterWriter` separa los alcances declarados (`guarded`) del modo pipeline (`pipeline`). `CheckedByCaller` no comprueba alcances y queda reservado a estados de unidad, invalidación e intentos inciertos. La instantánea coherente (`ChapterContent`, serie, conflictos y `Revisions`) se captura antes del plan/despacho, se refresca tras cada confirmación y la precondición usa las revisiones de esa instantánea. `unit_revision_scopes` deriva de las dependencias efectivas de la huella: `Bible`, `Translate`, `EffectiveClassification`, `Clean`, `ResolveNotes`, `Export`, `Typeset`, `Budget` y `SfxAnchor` → todas las páginas + `Chapter`; `Ocr` → su página + `Chapter`; las etapas puramente locales, solo su página.
- **Concurrencia y cancelación (§3.2, §5).** El planificador no despacha a la vez unidades que comparten alcance, cuenta páginas reales incluidas las de capítulo y lotes, y documenta que una unidad que por sí sola supera el límite se ejecuta sola. Los trabajadores capturan pánicos de `execute` como `StageError::Panicked`; los pánicos de `produced_assets`/`apply` no se capturan (documentado en `stages.rs`). `CancellationToken` detiene la admisión y descarta resultados tardíos; el progreso distingue `Cancelled` de `Discarded` y las trazas solo llevan IDs de capítulo/etapa/alcance.
- **Remotas, `Export` y errores (§6.5, §6.6).** `PipelineConfig` incluye `remote_target` y `remote_images`; el consentimiento valida capítulo, destino y modalidad de texto/imágenes antes de despachar y antes de persistir `Uncertain`. `local_only` y la autorización no se combinan; las etapas locales nunca reciben autorización. `StageKind::Export` se planifica y conserva su huella, pero su driver no se despacha (`UnitOutcome::DeferredExport`) hasta disponer de la validación de instantánea aprobada de S1.5/S6.5. `PipelineError`, `StageVersion`, `StageSettings` y `PipelineConfig` no exponen rutas, causas crudas de E/S, destinos ni valores sensibles; `StageKind::is_remote()` es la única fuente de verdad remota.
- **Dominio y almacén.** `preserves_human_decisions`/`is_pure_proposal` en las entidades y `Precondition::Pipeline` en el almacén permiten que una confirmación automática solo proponga o retire propuestas en campos automáticos, conserve humanas/descartes/aprobaciones y limites las escrituras a los alcances comprobados.

**Decisiones y supuestos (coordinador, 2026-12-18).**
- **Invalidación conservadora (sustituida el 2026-12-22).** `Translate` depende de `budget_fit_key` y de `effective_classification_key`, de modo que geometría, máscara, tipografía o un cambio de versión/ajustes de clasificación efectiva pueden marcarlo obsoleto aunque el `max_chars` final no cambie. Se acepta como cota segura mientras no se persista la salida `max_chars`; S5.3/S5.4 decidirán si se propaga por huella de salida.
- **Alcances de solo lectura y serialización.** Los alcances incluyen dependencias de lectura (por eso las etapas con capítulo/todas las páginas se serializan entre sí). Es correcto para la vigencia y los límites; separar alcances de lectura y escritura queda como optimización para S2/S6.
- **Retirada de aprobaciones.** Queda diferida a S1.5/S6.4 (contrato de aprobación y revisión de región/nota) y a la compuerta final de S6.5; S1.4 no calcula todavía esa revisión.
- **`Ingest` y `Export`.** `Ingest` no se planifica hasta S2.1. `Export` no se despacha como etapa genérica; se implementará con la validación de aprobaciones y páginas sin rotulación en S1.5/S6.5.
- **Remotas e incertidumbre.** La primera entrega consideraba que una autorización válida pedía también relanzar las remotas `Stale`. El usuario lo descartó el 2026-12-22 (ver correcciones). `Uncertain` se persiste antes de despachar la unidad remota y se mantiene aunque cambien las entradas, para evitar dobles cargos; es una postura conservadora (una cancelación antes de `execute` también puede dejar `Uncertain`). La distinción fina `Unavailable`/`Uncertain` y la garantía de imágenes sin permiso se cerrarán en S5.4.
- **Proveedor local.** `ProviderTarget::Local` (D4, post-MVP) queda pendiente de definir en S5: hoy el pipeline exige autorización para despachar remotas y `check_consent` del dominio considera `Local` sin consentimiento.
- **Pánicos.** El contrato garantiza captura en `StageDriver::execute`; un pánico en `produced_assets` o `apply` no se convierte en `StageError::Panicked`. El hook estándar de Rust puede imprimir el payload antes de capturarlo; los adaptadores no deben incluir texto editorial, rutas ni secretos en sus mensajes de pánico (hook de redacción pendiente en CLI/Desktop).

**Revisiones.** Tres rondas. En la primera no aprobaron las cuatro (`spec-conformance`, `rust-quality`, `test-qa` y `security-privacy`): la confirmación usaba `Expected` y desactivaba la protección humana, había una ventana TOCTOU de instantánea, alcances insuficientes, unidades de la misma página en conflicto, posible interbloqueo por pánico, `local_only` filtraba autorización, faltaban destino/modalidad y saneamiento de errores, y había huecos de huellas y pruebas. En la segunda aprobó `security-privacy`; no aprobaron las otras tres por `Typeset`/`Ocr` con alcances incompletos, `Precondition::Pipeline` sin restricción de alcances escritos, clasificación efectiva/dimensiones faltantes en huellas de `Translate`/`Budget`/`SfxAnchor` y cobertura de pruebas. En la tercera aprobaron las cuatro: se separó `guarded`/`pipeline` en el almacén, se derivaron los alcances de la huella, se incorporó la clasificación efectiva y las dimensiones a las huellas y se ampliaron las pruebas (34 de integración, compuertas deterministas, pureza tabular). Observaciones no bloqueantes remitidas a S1.5/S2/S5/S6: serialización conservadora por alcances de lectura, coste del refresco completo, unidades pendientes que desaparecen del plan sin registrar resultado, comprobación negativa con ventana de 150 ms, hook de pánico y `ProviderTarget::Local`.

**Pendiente.**
- S1.5: deshacer/rehacer sobre `project_events`, contrato de aprobación ligado a la revisión y retirada de aprobaciones/«sin rotulación» al invalidar; S1.6 conectará la API de orquestación con `musubi run`/`inspect` y la reanudación en CLI.
- S2.1: planificar `Ingest`. S3.1–S3.5: integrar los adaptadores reales de visión y OCR, que reconcilian con `ChapterWriter::reconcile_regions` y `reconcile_panels`.
- S5.4: validar las respuestas remotas (§9/Apéndice A), distinguir `Unavailable` de `Uncertain`, definir `ProviderTarget::Local`, garantizar que no se adjuntan imágenes sin `remote_images`.
- S6.4/S6.5: validación de la instantánea aprobada e instantánea congelada antes de exportar, y retirada de aprobaciones obsoletas antes de permitir la exportación final.
- Deuda de S1.4: separar alcances de lectura/escritura para recuperar paralelismo, captura de pánicos en `produced_assets`/`apply`, hook de pánico redactado y claridad de `ConcurrencyLimits::default`.
- Siguen pendientes de S1.2: compactación de recursos y coste de `quick_check`/comparación de esquema; CI multiplataforma antes de cerrar la Fase 1.

### Correcciones de S1.4

Verificación del 2026-12-22 en Windows x64 con Rust 1.100.0. El lockfile no cambia (SHA-256 `B838B9E19F632554C13E2FCB4FFBD76B94F9431EF768C5C792E80EDB1B2DF4E6`). `domain-store` amplió el almacén y `pipeline-cli` corrigió el orquestador y las huellas.

**Origen.** Cuatro revisores que no participaron en la primera entrega no aprobaron S1.4. Siete fallos se reprodujeron con pruebas sobre `6d3c317`, y ocho errores introducidos a propósito no los detectaba ninguna prueba del pipeline. Aún no existe un proveedor remoto real, así que no hubo envíos ni cargos.

| Fallo reproducido | Corrección |
|-------------------|------------|
| Tras una edición, los lotes remotos restantes se enviaban con el texto anterior | Un conflicto o un cambio de alcance obliga a releer y replanificar antes de admitir otra unidad |
| Dos aperturas enviaban el mismo lote | Bloqueo `remote.lock` por ejecución remota y relectura de la unidad en la transacción previa al envío |
| `translate` se enviaba aunque fallara la biblia | Las etapas remotas exigen vigentes sus dependencias; si no, la unidad queda `Blocked` |
| Una escena compuesta sin arte limpio se reutilizaba al recuperarse `clean` | La huella de un consumidor usa el resultado de la dependencia, no su clave de entrada |
| `panels_order` se invalidaba con su propia salida | Ninguna huella incluye la salida de su etapa ni de una posterior, salvo decisiones humanas |
| Las regiones nuevas no recibían su unidad `detect` | Cada etapa se replanifica hasta que no queda nada ejecutable |
| Deshacer una edición obligaba a pagar otra vez la traducción | Una unidad `Stale` cuya clave y salidas vuelven a coincidir se reutiliza |

**Decisiones del usuario (2026-12-22).**
- Autorizar el envío remoto no equivale a pedir que se relancen las unidades obsoletas: hace falta `relaunch(key)` o `relaunch_stale` ([contexto.md](../../contexto.md) §5.1). Por la misma regla de §5.1, el código exige lo mismo a una unidad remota que perdió sus recursos.
- La geometría, las máscaras y la tipografía no invalidan `translate` si no cambia `max_chars`.
- Un proyecto admite una sola ejecución remota a la vez (§6.5).
- La nota de implementación que S1.4 había añadido a `contexto.md` §6.7 se retira de la especificación. Su contenido vigente está en este registro.

**Diseño.**
- **Resultado por unidad.** `UnitResult` (`None`, `MaxChars` o `Digest`) se guarda con el estado de la unidad. `project.sqlite` pasa a la versión 2 con una migración que solo añade columnas a `work_units`.
- **Biblia obsoleta.** La clasificación efectiva distingue biblia vigente, obsoleta y ausente, y recibe el resultado obsoleto marcado como tal para poder conservar el arte protegido (§5). No escribe `region.kind`, así que no retroalimenta la pasada A.
- **Etapas locales.** Nunca esperan a una remota: la dependencia entra como ausente y se recalcula cuando se recupera.
- **Reconciliación.** `ChapterWriter::reconcile_regions` y `reconcile_panels` leen la página, calculan el plan y lo aplican en la misma transacción, con las protecciones de §4.4. Son la vía de `detect` y `panels_order`.
- **Conflictos.** Si cambia una revisión pero la clave recalculada es idéntica, se reintenta la confirmación sin volver a ejecutar. Si cambió, se descarta. Un resultado remoto descartado queda `Uncertain`.
- **Apertura simultánea.** Las primeras aperturas de una base v1 se esperan entre sí y migran una sola vez. Toda migración nueva debe fallar si se repite.
- **Envíos.** Una unidad remota se envía como máximo una vez por ejecución, sea cual sea su estado.
- **Errores y cancelación.** Un resultado rechazado por su contenido marca la unidad y la ejecución sigue; solo un fallo del almacén la detiene. La cancelación se comprueba también dentro de la transacción. `run_async` cancela al soltar el futuro y devuelve siempre el proyecto.
- **Autorización.** Se consulta antes de cada envío y se puede revocar durante la ejecución. `ProviderTarget::Local` no se despacha (D4).

**Pruebas.** `tests/invalidation.rs` compara el conjunto exacto de unidades por cada fila de §5.1, con dos páginas y dos regiones por página. `tests/execution.rs` cubre los siete fallos, las decisiones y una interrupción con un proceso hijo que muere dentro del orquestador. `tests/chain.rs` encadena todas las etapas y exige que una segunda ejecución no llame a ninguna.

| Comprobación | Resultado |
|--------------|-----------|
| `cargo fmt --all -- --check` | Aprobada |
| `cargo clippy --locked --workspace --all-targets -- -D warnings`, también con `--all-features` | Aprobada |
| `cargo test --locked --workspace` | Aprobada. 433 pruebas superadas y 4 ignoradas (tres procesos hijos y la medición manual) |
| `cargo deny --locked check` | Aprobada |
| `cargo metadata --locked --format-version 1 --no-deps` | Dependencias internas conformes a §3.1, sin cambios |
| Errores introducidos a propósito | Se detectan los 19: los ocho que antes pasaban y 11 propuestos durante las revisiones |

La salida con los códigos de salida está en `target/s1-4/comprobaciones-correcciones-r3.txt`, y la de los errores a propósito, en `target/s1-4/mutaciones-r3.txt`.

**Medición.** Con 40 páginas y 400 regiones y ejecutores sin cálculo, la primera ejecución confirma 2642 unidades en 24,6 s en release (unos 9 ms por unidad); sin cambios tarda 0,26 s. Hay que descontarlo del objetivo de tiempo de procesado cuando existan etapas reales.

**Revisiones.** Dos rondas de `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy`.
- **Primera ronda.** Aprobaron `rust-quality` y `security-privacy`. `spec-conformance` señaló que el guion leía una incidencia que escribe `translate`, que confirmar una máscara provisional no invalidaba `budget`, que la banda no incluía el ordinal de una nota de fondo y que un lote podía enviarse con el OCR obsoleto. `test-qa` pidió pruebas para cinco casos de §5.1.
- **Segunda ronda.** Aprobaron las cuatro, sin hallazgos bloqueantes. Después se añadieron las pruebas recomendadas por `test-qa`, sin cambiar el comportamiento.

**Pendiente.**
- Resuelto en S1.5: retirada de las aprobaciones afectadas y estado de la unidad al reactivar propuestas.
- S5.1 y S5.4: confirmar si, con `remote_images` activo y permiso solo de texto, se bloquea el envío (comportamiento actual) o se envía solo el texto. Antes de S5.1, `StageInput` debe dar acceso al permiso vigente y no a una copia, para que una revocación alcance los reintentos internos del adaptador.
- Antes de S5.4, decisión del usuario: un lote exige el OCR vigente de sus páginas, pero el guion que envía puede incluir texto de otra página con el OCR obsoleto. Si ese OCR da después otro texto, la biblia y el lote quedan obsoletos.
- S1.6: registrar todas las etapas al montar la CLI. `panels_order` y `classify` solo bloquean un envío si su ejecutor está registrado.
- S6.2: si la composición llega a exigir máscaras aptas, `typeset` y `sfx_anchor` deben incluir la aptitud en su huella. Confirmar también que la sección final identifica las notas por página y región, como la banda.
- S3.5: el OCR debe declarar siempre la confianza de una lectura dudosa. La huella del guion no lee la incidencia `LowOcrConfidence`, porque `translate` también la escribe.
- S5.3: la biblia debe declarar siempre un `Digest`, y falta el formato del resultado de la clasificación efectiva, que solo puede ser `None` si confirma el tipo guardado sin duda de limpieza.
- S5: `TranslationPrefix.style` lleva la guía completa; conviene usar `LinguisticGuide` para que el prompt no lea algo que la huella no cubre.
- Rendimiento: `ocr` y las etapas que leen todo el capítulo se ejecutan de una en una, porque comparten alcances.
- Linux y macOS: `remote.lock` y la migración simultánea solo se han probado en Windows; la segunda, con hilos y no con procesos. Las pruebas de enlaces simbólicos solo se compilan en Unix. Queda sin reproducir la sospecha de una carrera con un enlace colgante al crear un bloqueo en Unix.
- Windows: sigue la deuda de S1.2 sobre enlaces duros, que también afecta a los archivos de bloqueo.
- Almacén: si otra apertura retiene la base más de cinco segundos durante la migración, el error indica una migración fallida y no una espera agotada.

## S1.5 Comandos editoriales e historial

Verificación del 2026-12-23 en Windows x64 con Rust 1.100.0. El lockfile no cambia (SHA-256 `B838B9E19F632554C13E2FCB4FFBD76B94F9431EF768C5C792E80EDB1B2DF4E6`). `domain-store` implementó el historial, la restauración y la resolución de conflictos. `pipeline-cli` implementó los comandos, los campos obsoletos y la aprobación. Un intento anterior sin confirmar se rehízo: deshacer borraba ediciones posteriores y editar no retiraba la aprobación.

**Decisiones del usuario (2026-12-22 y 2026-12-23).** Están en [contexto.md](../../contexto.md) §4.4, §4.5 y §5.1.

| Asunto | Decisión |
|--------|----------|
| Editar en una página aprobada | El elemento editado vuelve a `Pending` al momento. Los demás esperan a la escena nueva y recuperan la aprobación si su revisión coincide |
| Deshacer y aprobación | Se recupera solo si la revisión calculada es idéntica a la aprobada |
| Conflictos de reconciliación | Resolverlos es un comando que se guarda y se puede deshacer. La detección automática no se deshace |
| Contexto de la traducción | Glosario, biblia, guía e idioma de destino retiran la aprobación de las traducciones y las notas automáticas afectadas. Corregir el texto de otra región, no |
| Personajes de la serie | Solo cuentan a través de la biblia: retiran aprobaciones si se relanza y su contenido cambia |
| Texto automático obsoleto | Aprobarlo de nuevo viéndolo obsoleto basta para exportar, hasta otro cambio de contexto |
| Viñeta archivada por el editor | Queda descartada y no vuelve al repetir la detección. Si la detección se parece más a la descartada que a una activa, o ninguna activa llega a un IoU de 0.5, se ignora sin conflicto |
| Restaurar un elemento archivado | Se registra, pero queda fuera de la pila de deshacer. Se revierte archivándolo |
| Compactación | Se diseña aquí y se implementa en su propio PR |

**Diseño.**
- **Comandos.** `Orchestrator::edit`, `undo` y `redo` exigen las revisiones de página y capítulo que vio el editor. El comando, sus efectos derivados y su registro se confirman en una transacción.
- **Deshacer y rehacer.** Actúan campo a campo y son comandos nuevos en un historial de solo inserción. Si después hay otra decisión humana en ese campo, o el elemento está archivado, devuelven `LaterChange` sin aplicar nada. Las confirmaciones del pipeline no entran en la pila.
- **Entradas de cada campo.** Una decisión guarda la huella de lo que el editor tenía delante (`decision_inputs`). La tabla está en `editorial/inputs.rs`. Si cambia, el valor se conserva y se marca `StaleHumanField`.
- **Dos huellas por texto.** Una propuesta automática de traducción, término o explicación incluye además el contexto del capítulo. Los adaptadores deben proponer con `TranslationContext::propose`, que aplica antes el personaje y el registro de la misma respuesta, y `propose_note`.
- **Revisión.** La calcula el pipeline con las entradas editoriales y la escena vigente que entrega un `SceneReader`. Aprobar compara la revisión vista con la calculada en la transacción. La de una nota incluye además los textos de los que dependen su explicación y su anclaje.
- **Estado efectivo.** `review_states` devuelve `Pending`, `Reviewed`, `Approved` o `AwaitingScene`. S6.4 debe exigir `Approved` y no mirar el estado del lote `translate`.
- **Reactivar.** Una unidad local queda `Pending`. Una remota queda obsoleta y solo se envía si se pide relanzarla. Deshacer la reactivación repone el estado anterior de la unidad.
- **Archivar.** Archiva una región con sus notas. Si se pierde un conflicto con detecciones pendientes, se repite la etapa local que las propuso. Si una región pierde su viñeta, se repite `panels_order` en su página.
- **Esquema.** `project.sqlite` pasa a la versión 3, con acciones editoriales, conflictos y cambios de unidad en el historial. Las bases v1 y v2 migran conservando contenido e historial.

**Diseño de la compactación (pendiente de implementar).**
- **Qué se borra.** Un recurso registrado al que no hace referencia ninguna otra tabla: ni el estado vigente (también lo archivado), ni `work_unit_outputs`, ni `event_assets`, ni `unit_event_assets`. En la práctica, artes limpios, escenas y salidas de unidad sustituidos. Las máscaras y parches que aparecen en un evento se conservan. Los originales no se borran nunca.
- **Cuándo.** Solo a petición del usuario, con el bloqueo exclusivo de `project.lock` y tras comprobar la integridad y las claves foráneas, como `remove_orphans`. Antes se muestra cuántos recursos y bytes se liberarían.
- **Cómo.** Primero se retiran las filas de `assets` en una transacción y después los archivos, que ya son huérfanos. Una interrupción deja huérfanos que retira la limpieza normal, nunca una referencia rota.
- **Migración.** El disparador `assets_immutable_delete` pasa a rechazar solo el borrado de recursos referenciados. La consulta debe reunir todas las referencias, incluidas las de elementos archivados y excluida la propia tabla `assets`. Las actuales `read_protected` y `CURRENT_REFERENCES` no sirven tal cual: la primera protege todo lo registrado y la segunda omite lo archivado. Conviene que protección y compactación partan de una misma lista para que no diverjan.
- **Pruebas exigidas.** Interrupción entre los dos pasos, deshacer y rehacer todo el historial después de compactar, y una prueba que falle si una tabla nueva con referencias a recursos no entra en la consulta.

**Pruebas.** `musubi-pipeline/tests/editorial.rs` usa escenas controladas y reabre el proyecto. Cubre el criterio de cierre, cada campo con las acciones que admite (los obligatorios no se despejan), las filas de la tabla de entradas, aprobaciones, conflictos y ediciones durante una ejecución. `musubi-store/tests/editorial_history.rs` cubre historial, restauración por campos, migraciones y viñetas descartadas. La propiedad de repetición del dominio solo usa detecciones con un IoU menor que 0.5 entre sí.

| Comprobación | Resultado |
|--------------|-----------|
| `cargo fmt --all -- --check` | Aprobada |
| `cargo clippy --locked --workspace --all-targets -- -D warnings`, también con `--all-features` | Aprobada |
| `cargo test --locked --workspace` | Aprobada. 568 pruebas superadas y 5 ignoradas (tres procesos hijos y dos mediciones manuales) |
| `cargo doc --locked --workspace --no-deps` con `-D warnings` | Aprobada |
| `cargo deny --locked check` | Aprobada |
| `cargo metadata --locked --format-version 1 --no-deps` | Dependencias internas conformes a §3.1, sin cambios |
| Errores introducidos a propósito | Se detectan los 26 que ejecutó el coordinador: 17 propuestos por `test-qa`, uno de ellos adaptado al código corregido, y nueve de las reglas añadidas durante las revisiones. Los dueños informan de 60 más en el almacén y el dominio, algunos de una versión de la regla de viñetas después sustituida, y de 61 en el pipeline |

La salida está en `target/s1-5/comprobaciones-r4.txt`, y la de los errores a propósito, en `target/s1-5/mutaciones-coordinador-r3.txt`, `mutaciones-coordinador-r4.txt`, `mutaciones-coordinador-r4b.txt` (repite los casos de una copia que conservaba compilado un error anterior), `mutaciones-store.txt` y `mutaciones-pipeline.txt`.

**Medición.** Con 40 páginas y 400 regiones en release: editar tarda 24 ms, deshacer unos 52 ms, aprobar 63 ms y consultar el estado de las 400 regiones entre 58 y 74 ms. La medición es anterior a los últimos ajustes.

**Revisiones.** Tres rondas de `spec-conformance`, `rust-quality` y `test-qa`. `security-privacy` no era obligatoria: el cambio no toca proveedores, credenciales, logs, ingesta, dependencias ni exportación.
- **Primera ronda.** No aprobó ninguna. Las notas seguían aprobadas al cambiar los textos de los que dependen, las traducciones automáticas no perdían la aprobación al cambiar su contexto, deshacer una reactivación obligaba a pagar otra vez el lote, los comandos no exigían la revisión del capítulo al leer sus idiomas, y una región restaurada podía quedar en un conflicto inexistente. Faltaban siete casos de prueba.
- **Segunda ronda.** Aprobaron `spec-conformance` y `rust-quality`. `test-qa` pidió pruebas de revisiones antiguas en páginas y notas y de mover una viñeta con su globo aprobado. El usuario extendió a las notas la regla del contexto.
- **Tercera ronda.** Aprobaron las tres. Lo que señalaron sin bloquear está en los pendientes.

**Pendiente.**
- Compactación: implementarla en su propio PR según el diseño anterior.
- S3: el detector debe eliminar viñetas casi superpuestas (IoU de al menos 0.5). Sin eso, repetir la detección puede recuperar una descartada. Además, por la regla ordinaria de S1.3, dos detecciones anidadas pueden crear una viñeta en la primera pasada y un conflicto `Merge` en la segunda; hay que calibrarlo con el corpus.
- S3: si el detector parte en tres o más una viñeta dibujada dentro de una descartada, las partes se absorben sin avisar.
- S5: fijar a mano el personaje o el registro marca obsoleta la traducción automática, pero el lote sigue vigente y pedir su relanzamiento no lo envía. §6.5 y el Apéndice A.2 tampoco los incluyen en la entrada de la pasada B. Hay que decidir si se envían antes de S5.4; hasta entonces, la salida es aprobar, confirmar o editar la traducción.
- S5.4: la clave de `translate` incluye los personajes de la serie, aunque la pasada B solo los recibe a través de la biblia. Adoptar un personaje y relanzar la biblia con el mismo resultado deja los lotes obsoletos, y relanzarlos tendría coste sin motivo. Viene de S1.4 y no provoca envíos por sí solo.
- S5.5: `TranslationContext::propose_note` no comprueba que la región que recibe sea la de origen de la nota. Con otra, los textos nacen obsoletos sin un error que lo explique.
- S5.5: una nota excluida puede estar archivada con su región. La exclusión por capítulo y término debe tenerlo en cuenta.
- S6.4: aportar el `SceneReader` real. Sin él, aprobar falla con `NoSceneReader`. El control de exportación debe aceptar una región aprobada con la marca `StaleTranslation` y una nota aprobada con textos obsoletos. Conviene leer una escena obsoleta solo si la necesita una nota revisada, porque el lector real costará más.
- Un valor humano reactivado cuyas entradas cambian solo se señala en la traducción y en el término y la explicación de una nota. En los demás campos sigue visible sin marca hasta que llega una propuesta.
- Las decisiones humanas anteriores a S1.5 no guardan huella de entradas y se marcan obsoletas al abrir el proyecto. Solo afecta a proyectos de prueba.
- Un comando que cambia y revierte un valor en la misma transacción entra en la pila.
- `SQLITE_BUSY` tras cinco segundos detiene la ejecución con un error del almacén. Es anterior a S1.5. Si ocurre en el repaso final se pierde el informe, no los datos. Falta una prueba de que un conflicto en ese repaso conserva el informe.
- Un texto automático ya aceptado como obsoleto que recibe otro cambio de contexto con la escena también obsoleta aparece como `AwaitingScene`, y no como `Pending`, hasta la siguiente ejecución. No permite exportar.
- Linux y macOS: siguen sin ejecutarse las pruebas propias de Unix.

## S1.6 Creación, reanudación e inspección en CLI

Verificación del 2026-12-24 en Windows x64 con Rust 1.100.0. El SHA-256 del lockfile probado es `5B67D84AD14A0689C97D424557BB1A6CE880F1661AF4D4161F662479B03A65B9`. Implementaron `pipeline-cli` (importación, intervalos, resumen y CLI), `vision-ingest` (lectura de PNG), `domain-store` (creación atómica de la serie e identidad de las bases) y `typeset-export` (borrador desde el proyecto).

La implementación se integró en `main` con el [PR #10](https://github.com/edinson-cardenas/musubi/pull/10) (`d76382a`) antes de cerrar la segunda ronda de revisiones, que `CLAUDE.md` exige completar primero. Esa ronda se hizo después sobre el mismo código, y sus correcciones van en un PR de cierre aparte.

**Decisiones del usuario (2026-12-23 y 2026-12-24).** Están en [contexto.md](../../contexto.md) §4.4, §4.5, §5, §5.1, §6.3, §6.6 y §6.8.

| Asunto | Decisión |
|--------|----------|
| Serie | `--series` indica el archivo y lo crea si no existe. Sin la opción se usa `<proyecto>.series.sqlite`, junto al proyecto. Si ya existe, se reutiliza y se avisa |
| `--from` | Limita por dónde se empieza. No repite lo que está vigente |
| Carpetas | Una ruta de red se rechaza para el proyecto y la serie. OneDrive produce un aviso |
| Imágenes no admitidas | Se rechaza la carpeta sin crear ni cambiar nada, con el recuento de JPG, JPEG y WEBP y de enlaces |
| Lectura dudosa | Aprobar la confirma si la región tiene traducción o el editor la despejó. En otro caso hay que confirmar el texto fuente |
| Tipo dudoso que impide limpiar | Aprobar no lo confirma: hay que confirmar o corregir el tipo |
| Globo sin texto | Se publica vacío solo si el editor despejó la traducción y lo aprobó |

El PR #10 registró también D8 (estilo de rotulación sugerido, 2026-12-23), que se implementa en S6.8. El cierre añade la decisión del 2026-12-24 de proponer la fuente antes de traducir.

**Diseño.**
- **Importación.** Todas las páginas se comprueban antes de crear nada. Las páginas se confirman en una transacción. Un corte puede dejar la serie, o la serie y un proyecto sin páginas, y se completa repitiendo la misma orden. Sobre un proyecto existente, la orden se acepta si páginas, idiomas y serie coinciden.
- **Serie.** Se prepara aparte y se publica completa sin sustituir ningún archivo, tampoco si dos procesos la crean a la vez.
- **Bases ajenas.** La identidad se comprueba leyendo la cabecera, también la del WAL, antes de crear carpetas o el bloqueo del proyecto.
- **Rutas.** Solo se admiten rutas de disco para el proyecto y la serie. Las demás se rechazan como se escribieron, sin consultarlas. El pipeline recibe la misma ruta absoluta que se comprobó.
- **Destinos.** `--report` y `--out` no pueden sustituir la entrada, la serie, archivos internos fuera de `exports`, una base de SQLite ni un archivo ilegible. Se publican completos desde un temporal.
- **Informe.** JSON con estados y contadores, sin rutas ni contenido. Un contador sin datos es `null`.
- **Resumen.** `inspect` y Desktop comparten `Orchestrator::summary`. La cola incluye lo aprobado que sigue sin poder publicarse, los conflictos y las decisiones humanas obsoletas de regiones, notas y viñetas.

**Criterio de cierre.** `musubi-cli/tests/run.rs` entra por los mismos comandos que el binario y comprueba:
- crear, cancelar y reanudar sin repetir lo confirmado, con el resumen por página (`a_cancelled_run_is_resumed_without_repeating_what_was_confirmed`);
- terminar el proceso a mitad del OCR y reanudarlo con la misma orden (`a_killed_process_is_resumed_with_the_same_command`);
- el diagnóstico de `--from` sin entradas, con etapa, unidades y páginas (`starting_at_a_stage_without_its_inputs_explains_what_is_missing`).

`musubi-cli/tests/s0_draft.rs` ejecuta el binario real con `run` e `inspect` y genera el borrador.

| Comprobación | Resultado |
|--------------|-----------|
| `cargo fmt --all -- --check` | Aprobada |
| `cargo clippy --locked --workspace --all-targets -- -D warnings`, también con `--all-features` | Aprobada |
| `cargo test --locked --workspace` | Aprobada. 702 pruebas superadas y 8 ignoradas (cinco procesos hijos que lanzan otras pruebas y tres mediciones manuales). No quedan archivos temporales |
| `cargo doc --locked --workspace --no-deps` con `-D warnings` | Aprobada |
| `cargo deny --locked check` | Aprobada |
| `cargo metadata --locked --format-version 1 --no-deps` | Dependencias internas conformes a §3.1. La CLI solo depende del pipeline, y la ingesta, del dominio |
| Errores introducidos a propósito | Antes del cierre se detectaron 26 de los 27 que ejecutó el coordinador; el restante es equivalente, según confirmó `test-qa`. En el cierre se detectan los 18: siete propuestos por `test-qa`, tres que sustituyen al octavo tras la decisión sobre las dudas y ocho de las reglas nuevas. `pipeline-cli` informa de 43 más en el cierre |

La salida está en `target/s1-6/comprobaciones-final.txt` y `test-final.txt`, y la de los errores a propósito, en `mutaciones-coordinador-r2.txt`, `mutaciones-typeset-coordinador.txt`, `mutaciones-coordinador.txt` y `mutaciones-cierre.txt`. La primera ejecución del caso de la ingesta no lanzaba sus pruebas; repetido con ellas, se detecta.

**Medición.** Con 40 páginas y 400 regiones, `summary` pasó de entre 2,6 y 4,3 s a entre 0,5 y 1,0 s al comprobar los recursos una sola vez. Con las correcciones de cierre, en release, tarda unos 0,2 s con la comprobación rápida de recursos y entre 0,6 y 0,8 s con la completa y artes de 4 MiB. Son mediciones de `pipeline-cli`.

**Revisiones.** `spec-conformance`, `rust-quality`, `test-qa` y `security-privacy`.
- **Primera ronda (2026-12-23).** Aprobaron `spec-conformance` y `rust-quality`. No aprobaron `security-privacy`, porque comprobar la serie consultaba un servidor de red antes de rechazarlo y dos tipos del borrador mostraban contenido en `Debug`, ni `test-qa`, porque ninguna prueba ejercitaba la protección de la base frente al informe.
- **Segunda ronda (2026-12-24), sobre `main`.** Aprobaron las cuatro sin bloqueantes. Sus mejoras se aplicaron en el cierre: rutas de dispositivo, dos formas de sustituir archivos a través de `exports`, series con otro nombre al reanudar, decisiones obsoletas de notas y viñetas que desaparecían de la cola, el registro con la salida de errores cerrada y las pruebas que faltaban de cancelación, informe y cola.
- **Tercera pasada, solo sobre las correcciones de cierre.** Aprobaron las cuatro. Los retoques que sugirieron se aplicaron y lo demás está en los pendientes.

**Pendiente.**
- S2.1: confirmar por página, aceptar `ingest` en `--from` y `--until`, y tratar los demás formatos de imagen.
- S3: probar Ctrl+C con señales reales y etapas de verdad. El binario aún no registra ejecutores.
- S3.4: precisar qué etapa registra `LowKindConfidence` y cuándo. Hoy impide publicar hasta que el editor fije el tipo, así que registrarla entre dos tipos que permiten limpiar bloquearía de más (§5, §6.4).
- S5.4: opción de `run` para pedir el relanzamiento de unidades remotas obsoletas.
- S5.5: las notas no guardan incidencias. Revisar la cola cuando una etapa produzca conflictos de nota.
- S6.4: bloquear una región publicable sin texto, no despejada y sin incidencias. Hoy, si se aprueba, sale de la cola.
- S6.5: el borrador provisional se compone en memoria, con un límite de 256 MiB.
- Desktop debe tratar `QueueTarget::Decision`, una viñeta con una decisión humana obsoleta.
- Una unidad de red con letra se rechaza, pero reconocerla puede consultar el servidor.
- Al reanudar, la serie con otro nombre se protege por su contenido. Sus archivos `-wal`, `-shm` y `-journal` no.
- Un destino local escrito a través de una carpeta compartida (`\\localhost\C$\...`) se compara solo como texto, y `--report` podría sustituir así una página o un recurso. Las bases siguen protegidas por su contenido. Lo cerraría permitir que se sustituyan solo archivos vacíos, informes o PDF anteriores, según la opción; cambia §6.8 y requiere decisión del usuario.
- En regiones, la obsolescencia por un cambio de contexto hecho fuera de un comando o una ejecución no aparece en el resumen hasta la siguiente ejecución.
- Las pruebas no se han ejecutado en exFAT, Linux ni macOS.

## Cierre del sprint

S1.1 a S1.6 están completas. Pruebas exigidas por el plan:

| Aspecto | Dónde |
|---------|-------|
| Persistencia y reapertura | `musubi-store/tests/` y `musubi-pipeline/tests/editorial.rs` |
| Reconciliación | Pruebas y propiedades de `musubi-domain` (S1.3) |
| Edición concurrente | `musubi-pipeline/tests/editorial.rs`: ediciones durante una ejecución y revisiones antiguas |
| Cancelación | `musubi-cli/tests/run.rs`: en una etapa, en la importación y en el borrador |

Procedimiento exacto que reproduce una ejecución interrumpida. Termina un proceso a mitad del OCR y lo reanuda con la misma orden:

```powershell
cargo test --locked -p musubi-cli --test run -- --exact a_killed_process_is_resumed_with_the_same_command
```
