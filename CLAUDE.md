# Flujo de trabajo de Musubi

Antes de trabajar, lee [contexto.md](contexto.md), [plan-de-trabajo.md](plan-de-trabajo.md) y la evidencia del sprint. Usa la especificación v2.3 como contrato y toma del plan el ID, las dependencias y el criterio de cierre.

Los cambios se desarrollan en una rama por tarea y se integran en `main` mediante pull request. Nunca hagas commits ni pushes directamente a `main`. Sigue el [flujo de ramas](docs/desarrollo.md#flujo-de-ramas-y-pull-requests) y espera a que termine la CI antes de integrar.

1. **Un escritor por crate o app.** Asigna la implementación al dueño según los perfiles de `.claude/agents/`. Si se necesita un cambio fuera de su alcance, el escritor lo solicita al dueño. El coordinador se encarga de la raíz del workspace, CI, documentación y recursos compartidos como `models/`, `prompts/` y `fonts/`, a partir de los requisitos de los responsables técnicos. Aplica §3, §8 y Apéndice B a esos cambios.
2. **Orden de construcción.** Para cada funcionalidad, cierra el contrato de dominio, implementa las etapas, intégralas en el pipeline y conecta Desktop al final. Respeta las dependencias y adelantos explícitos del plan, incluidos el recorrido sintético inicial y el anotador mínimo del Sprint 2.
3. **Revisiones de cierre.** Exige el pase de `spec-conformance`, `rust-quality` y `test-qa` antes de dar por cerrada una entrega. Exige también `security-privacy` al tocar `musubi-agents`, logs, credenciales, ingesta, dependencias o exportación.
4. **Revisión de solo lectura.** Los revisores ordenan hallazgos por gravedad e indican sección, `archivo:línea`, incumplimiento y resultado esperado. Las ambigüedades o contradicciones van aparte. El agente dueño corrige y devuelve evidencia para revisar de nuevo.
5. **Comprobaciones mecánicas.** El dueño o coordinador ejecuta los comandos o scripts aplicables y conserva su salida. Ejecuta formato, Clippy, Cargo Deny y pruebas según [docs/desarrollo.md](docs/desarrollo.md#comprobaciones-locales). Comprueba el grafo de dependencias con `cargo metadata --locked --format-version 1 --no-deps` y contrástalo con §3.1.
6. **Contradicciones y ambigüedades.** Detén el trabajo afectado y consulta al usuario. Cita las secciones y la decisión que hace falta antes de modificar el comportamiento.
7. **Decisiones técnicas.** Cierra §11.2 solo con la evidencia exigida por el plan. Usa `sprint0-spike` de forma opcional para S0.4 y S0.5. El coordinador registra el resultado y las comprobaciones pendientes en el registro del sprint.
