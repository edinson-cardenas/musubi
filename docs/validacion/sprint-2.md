# Validación del Sprint 2

## S2.1 Ingesta de carpetas

| Aspecto | Estado |
|---------|--------|
| Contrato y decisiones provisionales | Registrados en `target/s2-1/contrato.md` y en `contexto.md` |
| Formatos admitidos | Implementación inicial de PNG, JPG, JPEG y WEBP |
| Formatos conocidos rechazados | TIFF, GIF, BMP y AVIF; enlaces a imágenes |
| Comprobaciones | Pendientes de cierre |

### Diseño inicial

La enumeración acepta PNG, JPG, JPEG y WEBP en orden natural con desempate
estable por nombre y cuenta TIFF, GIF, BMP, AVIF y enlaces como entradas no
admitidas. JPG/JPEG/WEBP se decodifican con `image`, se aplica la orientación
de la imagen y se publica un PNG normalizado como recurso. PNG conserva su
ruta de lectura existente.

### Decisiones provisionales

Al no haber respuesta del usuario a la consulta del relevo, se usan las
recomendaciones registradas en `target/s2-1/contrato.md`: conservar las páginas
válidas ante una dañada, reservar su unidad fallida, aceptar el reemplazo de esa
página al reintentar y rechazar cambios en páginas confirmadas. La política
provisional de casos raros compone transparencia sobre blanco, rechaza animado y
CMYK y trata canales de 16 bits como 8 bits.

### Comprobaciones de esta entrega

Las comprobaciones mecánicas registradas en `target/s2-1/comprobaciones.txt`
terminaron con código 0: formato, ambos pases de Clippy, pruebas workspace,
documentación, cargo-deny y cargo metadata. No se incluyen aquí como cierre,
porque las revisiones independientes no aprobaron S2.1.

### Revisiones de cierre

Las revisiones independientes disponibles fueron consultadas y dieron
**NO APROBADO**:

- `spec-conformance`: faltan conservación de páginas válidas ante daños,
  reintento exclusivo y evidencia de normalización ICC.
- `rust-quality`: memoria no acotada, límites faltantes para formatos nuevos
  y perfil de color sin cierre.
- `test-qa`: faltan casos de daños/reintento, integración mixta real,
  orientación/DPI/ICC y corte/reanudación sin duplicación.
- `security-privacy`: decodificación sin límites uniformes y perfil ICC sin
  aplicar.

S2.1 queda **Pendiente de cierre** y no se considera verificada.
