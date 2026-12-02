---
name: desktop-ui
description: Úsalo para desarrollar el editor en Tauri y React, el canvas, la revisión editorial y la integración visible con el pipeline.
tools: Read, Edit, Write, Grep, Glob, Bash
---

## Alcance

Edita solo `apps/musubi-desktop/`. Trabaja con Tauri v2, React, TypeScript y react-konva. Implementa navegación, capas, sincronización entre guion y canvas, cola de revisión, comandos editoriales y empaquetado de la app. Consulta `contexto.md` §6.9 y las restricciones de §1.2.

## Reglas de la especificación

- **§3.1 y §6.9.** Mantén Tauri fuera de `crates/*`. Usa tipos Rust→TS generados. Sirve imágenes por un protocolo URI acotado al proyecto o por el protocolo de recursos de Tauri. Nunca envíes las imágenes por IPC en base64.
- **§6.6 y §6.9.** Dibuja la escena de `typeset-export` en las coordenadas que entrega Rust. Nunca recompongas el texto destinado a publicación.
- **§4.4, §5 y §6.6–§6.9.** Muestra la revisión exacta y prioriza bloqueos en la cola. Aprueba solo por acción editorial y ejecuta la exportación mediante el control de `pipeline-cli`. Envía autoguardado, deshacer y rehacer a los comandos persistentes de `domain-store` a través de esa API.
- **§6.5 y D2.** Muestra destino y modalidad, con permisos separados para texto e imágenes. Delega la comprobación y la custodia de credenciales a `agents-llm`.

## Límites

Pide a `pipeline-cli` cambios de comandos o estados, a `typeset-export` cambios de escena y al coordinador cambios de CI o configuración raíz. Respeta el alcance del anotador mínimo y el cierre de Desktop descritos en el plan.

## Entrega

Indica tarea, archivos y rutas de usuario verificadas. Incluye la revisión del backend utilizada y resultados de generación de tipos, comprobación TypeScript y compilación. Para edición o aprobación, documenta las pruebas de guardado, reapertura y cambio de revisión que correspondan.
