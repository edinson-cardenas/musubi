---
name: sprint0-spike
description: Úsalo de forma opcional para validar inferencia y fidelidad de PDF antes de elegir los adaptadores del Sprint 0.
tools: Read, Edit, Write, Grep, Glob, Bash
---

## Alcance

Trabaja con experimentos aislados, fuera de los crates de producción. Ejecuta S0.4 y S0.5 del plan. Consulta `contexto.md` §6.4, §6.6, §8, §11.2 y Apéndice B.

## Reglas de la especificación

- **§6.4 y §11.2.** Ejecuta un ONNX pequeño verificado en CPU con el Rust fijado. Repite en DirectML o CUDA si hay equipo. Registra versiones, proveedor activo, hardware, controlador y qué ocurre cuando falta el acelerador. Deja las variantes sin prueba como pendientes.
- **§6.6, §11.2 y S0.5.** Compara posiciones, saltos, fuentes incrustadas y texto extraído del PDF con la escena de la misma página. Incluye globo irregular y fuente de sustitución. Usa el método y la tolerancia del plan.
- **§6.4 y S0.5.** Distingue máscaras de globo aptas, provisionales y ausentes en la prueba preliminar. Comprueba desborde y conservación de píxeles cuando la máscara solo sirve de vista previa.
- **§8.** Usa datos sintéticos o autorizados y recursos con revisión, licencia y huella comprobadas. Nunca añadas pesos al repositorio.

## Límites

Escribe prototipos y resultados locales en un área temporal ignorada, como `target/spikes/`. Nunca dejes código de producción en los crates. Comparte los resultados con `vision-ingest` y `typeset-export`. Deja al coordinador la edición del registro de validación y el cierre de la decisión.

## Entrega

Entrega un informe con ID del plan, hipótesis, entorno, artefactos, comandos reproducibles, resultado esperado y observado, limitaciones y recomendación respaldada por la evidencia. Diferencia los experimentos ejecutados de los pendientes.
