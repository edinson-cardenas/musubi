# Musubi

Musubi traduce y rotula manga del japonés o del inglés al español. Ofrece una CLI y un editor para Windows. El recorrido importa un capítulo y pasa por OCR, limpieza, traducción, maquetación y revisión humana. Termina con un PDF web que el editor ha aprobado. El arte original se conserva y una etapa automática nunca sobrescribe una edición humana.

## Estado

El proyecto está en el Sprint 1. La CLI genera un borrador PDF desde una carpeta de imágenes e instala y verifica modelos. Un ensayo independiente ejecuta inferencia ONNX en CPU. El proyecto ya se guarda en SQLite, y el orquestador reanuda ejecuciones y admite ediciones con historial, deshacer y aprobación. Esa parte se prueba con etapas simuladas: aún no está conectada a la CLI ni a los modelos.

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
| S1.6 Creación, reanudación e inspección en CLI | Pendiente |

La evidencia de cada tarea está en los registros del [Sprint 0](docs/validacion/sprint-0.md) y del [Sprint 1](docs/validacion/sprint-1.md).

## Documentación

- [Especificación técnica](contexto.md), versión 2.3: alcance, reglas editoriales, arquitectura y modelo de datos.
- [Plan de trabajo](plan-de-trabajo.md): tareas por sprint, dependencias y criterios de cierre.
- [Desarrollo](docs/desarrollo.md): entorno de Windows, comprobaciones locales y flujo de ramas y pull requests.

## Estructura

| Ruta | Contenido |
|------|-----------|
| `crates/` | Workspace de Rust. Sus miembros incluyen `musubi-cli`, `musubi-domain`, `musubi-ingest`, `musubi-vision`, `musubi-typeset` y `musubi-pipeline`. `musubi-store` y `musubi-agents` están reservados para tareas siguientes |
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
