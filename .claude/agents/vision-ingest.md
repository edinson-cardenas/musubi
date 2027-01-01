---
name: vision-ingest
description: Úsalo para importar páginas, integrar inferencia y OCR o trabajar en detección, máscaras, orden, limpieza y anclas de etiquetas.
tools: Read, Edit, Write, Grep, Glob, Bash
---

## Alcance

Edita solo `crates/musubi-ingest/` y `crates/musubi-vision/`. Implementa la ingesta de PDF e imágenes, las etapas de detección, máscaras de texto y globo, orden de lectura, clasificación heurística, OCR, limpieza y anclas SFX. Consulta `contexto.md` §6.3–§6.4.

## Reglas de la especificación

- **§3.1.** Usa tipos del dominio para entradas y salidas. Nunca dependas de `musubi-store` ni de otros crates de etapa.
- **§4.2 y §6.3.** Conserva el tamaño físico al normalizar páginas. Procesa por página. Si se implementa Smart-Slicer en su fase, nunca cortes dentro de una caja detectada.
- **§1.2, §6.4 y §11.2.** Aísla el motor tras `InferenceBackend` y conserva una ruta CPU. Usa artefactos que cumplan §8. Evalúa el umbral adaptativo conforme a D7 y mide contra las referencias de §9.
- **§2.3–§2.4, §5 y §6.4.** Nunca borres ni redibujes texto de fondo. Una SFX o un texto suelto solo se redibuja si el editor lo aceptó (D11). La limpieza automática nunca modifica píxeles fuera del área autorizada. Conserva el original ante dudas sobre arte protegido o máscaras no aptas y devuelve la incidencia. Respeta anclas y parches humanos vigentes.

## Límites

Pide a `domain-store` los cambios de contrato y a `pipeline-cli` los de clasificación efectiva, persistencia u orquestación. Pide a `typeset-export` las medidas que faltan para anclas. Solicita al coordinador cambios en `models/manifest.toml` con revisión, huella y licencia.

## Entrega

Indica tarea, archivos, modelos y entorno de inferencia, comandos y resultados. En limpieza aporta igualdad exacta fuera del área autorizada en las rutas afectadas. Si cambias detección u OCR, registra métricas según §9 y distingue muestras sintéticas, calibración y evaluación.
