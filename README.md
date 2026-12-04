# Musubi

Musubi traduce y rotula manga del japonés o del inglés al español. Ofrece una CLI y un editor para Windows. El recorrido importa un capítulo y pasa por OCR, limpieza, traducción, maquetación y revisión humana. Termina con un PDF web que el editor ha aprobado. El arte original se conserva y una etapa automática nunca sobrescribe una edición humana.

## Estado

El proyecto está en el Sprint 0, dedicado a la base técnica y las decisiones tempranas. La CLI genera un borrador PDF desde una carpeta sintética, instala y verifica modelos y ejecuta inferencia ONNX en CPU.

| Tarea | Estado |
|-------|--------|
| S0.1 Workspace y CI de Windows | Verificada |
| S0.2 Manifiesto e instalación de modelos | Verificada |
| S0.3 Recorrido sintético de CLI a PDF | Verificada |
| S0.4 Inferencia CPU y variantes Windows | Verificada |
| S0.5 Escena, PDF y segmentación preliminar | En revisión en su pull request |
| S0.6 Revisión de Koharu | Verificada |

La evidencia de cada tarea está en el [registro del Sprint 0](docs/validacion/sprint-0.md).

## Documentación

- [Especificación técnica](contexto.md), versión 2.3: alcance, reglas editoriales, arquitectura y modelo de datos.
- [Plan de trabajo](plan-de-trabajo.md): tareas por sprint, dependencias y criterios de cierre.
- [Desarrollo](docs/desarrollo.md): entorno de Windows, comprobaciones locales y flujo de ramas y pull requests.

## Estructura

| Ruta | Contenido |
|------|-----------|
| `crates/` | Workspace de Rust. Ya son miembros `musubi-cli`, `musubi-ingest`, `musubi-vision`, `musubi-typeset` y `musubi-pipeline`. `musubi-domain`, `musubi-store` y `musubi-agents` están reservados para los sprints siguientes |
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
