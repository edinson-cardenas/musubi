# Musubi

Musubi traduce y rotula manga del japonés o del inglés al español. Ofrece una CLI y prepara un editor para Windows. El recorrido previsto importa un capítulo y pasa por OCR, limpieza, traducción, maquetación y revisión humana hasta un PDF web aprobado. El arte original se conserva y una etapa automática nunca sobrescribe una edición humana.

## Estado

El Sprint 1 está completo. La CLI crea un proyecto desde una carpeta de imágenes PNG, JPG, JPEG o WEBP o desde un PDF, lo reanuda tras una interrupción, lo inspecciona por página, guarda informes y exporta un borrador. También instala y verifica los modelos y PDFium. Los proyectos se guardan en SQLite. El orquestador reanuda ejecuciones y admite ediciones con historial, deshacer y aprobación.

El Sprint 2 está en curso. La importación de carpetas y de PDF está verificada: convierte las páginas a sRGB, aplica su orientación y su resolución, y una página dañada no detiene las demás. De un PDF se extrae la imagen original cuando reproduce la página; si no, la página se renderiza.

La detección, el OCR, la limpieza y la traducción todavía no están implementados. El recorrido completo se prueba con etapas sintéticas.

| Tarea | Estado |
|-------|--------|
| S0.1 Workspace y CI de Windows | Verificada |
| S0.2 Manifiesto e instalación de modelos | Verificada |
| S0.3 Recorrido sintético de CLI a PDF | Verificada |
| S0.4 Inferencia CPU y variantes Windows | Verificada |
| S0.5 Escena, PDF y segmentación preliminar | Verificada |
| S0.6 Revisión de Koharu | Verificada |
| S1.1 Dominio y contratos de etapa | Verificada |
| S1.2 Bases SQLite y recursos inmutables | Verificada |
| S1.3 Reconciliación y orden editorial | Verificada |
| S1.4 Orquestación, caché y reanudación | Verificada |
| S1.5 Comandos editoriales e historial | Verificada |
| S1.6 Creación, reanudación e inspección en CLI | Verificada |
| S2.1 Ingesta de carpetas | Verificada |
| S2.2 Ingesta de PDF | Verificada |

La evidencia de cada tarea está en los registros del [Sprint 0](docs/validacion/sprint-0.md), del [Sprint 1](docs/validacion/sprint-1.md) y del [Sprint 2](docs/validacion/sprint-2.md).

## Documentación

- [Especificación técnica](contexto.md), versión 2.3: alcance, reglas editoriales, arquitectura y modelo de datos.
- [Plan de trabajo](plan-de-trabajo.md): tareas por sprint, dependencias y criterios de cierre.
- [Desarrollo](docs/desarrollo.md): entorno de Windows, comprobaciones locales y flujo de ramas y pull requests.

## Estructura

| Ruta | Contenido |
|------|-----------|
| `crates/` | Workspace de Rust. Sus miembros incluyen `musubi-cli`, `musubi-domain`, `musubi-store`, `musubi-ingest`, `musubi-vision`, `musubi-typeset` y `musubi-pipeline`. `musubi-agents` está reservado para el Sprint 5 |
| `apps/musubi-desktop/` | Reservado para el editor Tauri con React y TypeScript |
| `models/` | Manifiesto de modelos y bibliotecas nativas. Se descargan con `musubi init-models` y no se versionan |
| `experiments/` | Ensayos y scripts de evidencia del Sprint 0 |
| `docs/` | Guía de desarrollo y registros de validación |

## Primeros pasos

En Windows x64, con el toolchain fijado en `rust-toolchain.toml`:

```powershell
cargo run --locked -p musubi-cli -- --help
```

Instala los modelos y bibliotecas del manifiesto. Hacen falta para importar PDF y para las pruebas:

```powershell
cargo run --locked -p musubi-cli -- init-models
```

```powershell
cargo test --locked --workspace
```

Las comprobaciones completas y la preparación del entorno se describen en [docs/desarrollo.md](docs/desarrollo.md).

## Licencia

Musubi se distribuye bajo `MIT OR Apache-2.0`, a elección de quien lo use. Consulta [LICENSE-MIT](LICENSE-MIT) y [LICENSE-APACHE](LICENSE-APACHE).
