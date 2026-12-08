# Validación del Sprint 1

| Tarea | Estado | Resultado o siguiente comprobación |
|-------|--------|------------------------------------|
| S1.1 | Verificada en Windows | `musubi-domain` con tipos, protección de ediciones humanas por tipos y contratos de etapa. 99 pruebas del dominio |
| S1.2 | Pendiente | Bases SQLite y recursos inmutables |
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

La siguiente tarea planificada es [S1.2, bases SQLite y recursos inmutables](../../plan-de-trabajo.md#s12-bases-sqlite-y-recursos-inmutables).
