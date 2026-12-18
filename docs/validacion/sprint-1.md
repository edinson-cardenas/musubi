# Validación del Sprint 1

| Tarea | Estado | Resultado o siguiente comprobación |
|-------|--------|------------------------------------|
| S1.1 | Verificada en Windows | `musubi-domain` con tipos, protección de ediciones humanas por tipos y contratos de etapa. 99 pruebas del dominio |
| S1.2 | Verificada en Windows | `musubi-store` con migraciones de `project.sqlite` y `series.sqlite`, historial, recursos inmutables por huella y recuperación. 76 pruebas del almacén |
| S1.3 | Pendiente | Reconciliación y orden editorial |
| S1.4 | Pendiente | Orquestación, caché y reanudación |
| S1.5 | Pendiente | Comandos editoriales e historial |
| S1.6 | Pendiente | Creación, reanudación e inspección en CLI |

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
- Un valor humano reactivado cuyas entradas cambian se muestra como propuesta obsoleta y no como `StaleHumanField`, porque ya no está protegido. S1.5 lo confirma al implementar los comandos.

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
| Retención de recursos | Se acepta el registro de solo inserción. La compactación de los derivados sustituidos se diseña en S1.4 o S1.5 |

**Revisiones.** En la primera ronda aprobó `spec-conformance`, y no aprobaron `rust-quality`, `test-qa` ni `security-privacy`. En la segunda aprobaron las cuatro. La tercera ronda corrigió los restos de gravedad baja:
- la comparación del esquema ignoraba objetos llamados `sqlite_stat*`;
- un borrador de serie se podía adoptar;
- el bloqueo estaba dentro de `cache/`;
- una copia de `AssetStore` no llevaba bloqueo.

**Pendiente.**
- Antes de S1.4 hay que decidir si la revisión de partida es global o por entidad. Con el contador global, una confirmación del pipeline que archive o borre regiones (§4.4, S1.3) choca con cualquier edición concurrente del editor.
- S1.4:
  - Valida el contrato de `CheckedByCaller` y no deja que un cierre de `update_*` cambie campos humanos ni aprobaciones.
  - Retira las aprobaciones afectadas antes de la exportación final, porque el almacén conserva su registro aunque haya perdido vigencia.
  - Diseña la compactación de recursos.
  - Mide el coste de `quick_check` y de la comparación del esquema al abrir un proyecto grande.
- S1.5 implementa deshacer y rehacer sobre `project_events`.
- Hay que ampliar la CI a Linux y macOS antes de cerrar la Fase 1 (§1.2). El código `cfg(unix)` del almacén (sincronización de directorios, enlaces duros y bloqueo) no se ha compilado.
- Riesgo aceptado: en Windows no se cuentan los enlaces duros, porque la API estable no lo permite sin `unsafe` ni una dependencia como `winapi-util`. Un `.musubi` preparado podría hacer que se cambie el atributo de solo lectura de un archivo externo enlazado.
- Desktop o S1.6 decide cómo tratar las carpetas sincronizadas (como OneDrive) y las unidades de red, porque §4.5 exige almacenamiento local.
- Deuda de pruebas y de diseño de gravedad baja:
  - la creación del proyecto no se interrumpe de verdad en ninguna prueba;
  - las posiciones del historial van en JSON y no en columnas;
  - queda un código de error genérico de SQLite;
  - la propiedad varía solo regiones;
  - el bloqueo exclusivo espera, en lugar de devolver `ProjectInUse` de inmediato, si otra apertura lo acaba de tomar.

La siguiente tarea planificada es [S1.3, reconciliación y orden editorial](../../plan-de-trabajo.md#s13-reconciliación-y-orden-editorial).
