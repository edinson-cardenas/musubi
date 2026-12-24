# Musubi

Musubi traduce y rotula manga del japonés o del inglés al español. Ofrece una CLI y prepara un editor para Windows. El recorrido previsto importa un capítulo y pasa por OCR, limpieza, traducción, maquetación y revisión humana hasta un PDF web aprobado. El arte original se conserva y una etapa automática nunca sobrescribe una edición humana.

## Estado

El Sprint 1 está implementado hasta S1.5. S1.6 incluye creación con `--input`, reapertura y reanudación, informes y `inspect`, pero su cierre documental y sus revisiones todavía están pendientes. La CLI también instala y verifica modelos. Los proyectos se guardan en SQLite; el orquestador reanuda ejecuciones y admite ediciones con historial, deshacer y aprobación.

La detección, el OCR, la limpieza y la traducción todavía no están implementados en la ruta de producción. El recorrido de S1.6 se verifica con etapas sintéticas y no representa todavía el flujo editorial completo.

S1.6 está en revisión: la CI de Rust ha aprobado su pull request, mientras que el cierre funcional/documental sigue pendiente hasta resolver y acreditar las revisiones de conformidad, calidad, pruebas y seguridad.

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
| S1.6 Creación, reanudación e inspección en CLI | Pendiente de cierre |

La evidencia de cada tarea está en los registros del [Sprint 0](docs/validacion/sprint-0.md) y del [Sprint 1](docs/validacion/sprint-1.md).

## Documentación

- [Especificación técnica](contexto.md), versión 2.3: alcance, reglas editoriales, arquitectura y modelo de datos.
- [Plan de trabajo](plan-de-trabajo.md): tareas por sprint, dependencias y criterios de cierre.
- [Desarrollo](docs/desarrollo.md): entorno de Windows, comprobaciones locales y flujo de ramas y pull requests.

## Estructura

| Ruta | Contenido |
|------|-----------|
| `crates/` | Workspace de Rust. Sus miembros incluyen `musubi-cli`, `musubi-domain`, `musubi-store`, `musubi-ingest`, `musubi-vision`, `musubi-typeset` y `musubi-pipeline`. `musubi-agents` está reservado para el Sprint 5 |
| `apps/musubi-desktop/` | Reservado para el editor Tauri con React y TypeScript |
| `models/` | Manifiesto de modelos. Los pesos se descargan con `musubi init-models` y no se versionan |
| `experiments/` | Ensayos y scripts de evidencia del Sprint 0 |
| `docs/` | Guía de desarrollo y registros de validación |

## Primeros pasos

En Windows x64, con el toolchain fijado en `rust-toolchain.toml`:

```powershell
cargo run --locked -p musubi-cli -- --help
```

```powershell
cargo test --locked --workspace
```

Las comprobaciones completas y la preparación del entorno se describen en [docs/desarrollo.md](docs/desarrollo.md).

## Licencia

Musubi se distribuye bajo `MIT OR Apache-2.0`, a elección de quien lo use. Consulta [LICENSE-MIT](LICENSE-MIT) y [LICENSE-APACHE](LICENSE-APACHE).
