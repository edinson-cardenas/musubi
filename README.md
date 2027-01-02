<div align="center">

<h1>
<picture>
<source media="(prefers-color-scheme: dark)" srcset="docs/imagenes/marca/logo-transparente.svg">
<img src="docs/imagenes/marca/logo-transparente-letras-oscuras.svg" width="280" alt="Musubi">
</picture>
</h1>

**Traduce y rotula manga al español sin perder el arte original**

<img alt="Estado de la CI" src="https://img.shields.io/github/actions/workflow/status/edinson-cardenas/musubi/ci.yml?branch=main&label=CI&style=for-the-badge">
<img alt="Avance: 21 de 51 tareas" src="https://img.shields.io/badge/avance-21%20de%2051-ff8a3c?style=for-the-badge">
<img alt="Windows x64" src="https://img.shields.io/badge/Windows-x64-10668c?style=for-the-badge">
<img alt="Licencia MIT o Apache 2.0" src="https://img.shields.io/badge/licencia-MIT%20%7C%20Apache--2.0-5a1a5c?style=for-the-badge">

[Funciones](#funciones) · [Editor](#editor) · [Anotador](#anotador) · [Primeros pasos](#primeros-pasos) · [Estado](#estado) · [Documentación](#documentación)

</div>

> [!IMPORTANT]
> Musubi está en desarrollo. Hoy importa capítulos, detecta sus textos y viñetas, propone su orden, lee los textos en japonés y en inglés y permite anotarlos a mano. Desde la consola también borra el texto de los globos. La traducción no está implementada, y el editor completo es un diseño.

<div align="center">
<img src="docs/imagenes/portada.webp" alt="Bocetos del editor completo de Musubi: la revisión de una página en el centro, la ventana de proyectos a la izquierda y la traducción junto a su página a la derecha">

Bocetos del editor completo. La aplicación actual es el [anotador](#anotador).
</div>

**結び** (*musubi*) significa «nudo» o «unión» en japonés.

<h2 align="center" id="funciones">Funciones</h2>

<table>
<tr>
<td width="50%" valign="top">

**Importar**

- **Carpetas y PDF:** PNG, JPG y WEBP con su color, orientación y resolución.
- **Desde la aplicación o la consola:** «Nuevo proyecto» crea uno con una carpeta de imágenes. Los PDF, por ahora, desde la consola.
- **Páginas dañadas:** no detienen las demás. Al sustituir el archivo, solo se reintenta esa página.
- **Original intacto:** la imagen importada no se modifica nunca.

**Anotar**

- **Primera propuesta automática:** «Detectar globos» encuentra los textos y las viñetas, propone el tipo y el orden y lee el japonés y el inglés. Después se corrige. Necesita los [modelos](docs/desarrollo.md#modelos-y-bibliotecas-locales), que la aplicación instala si faltan.
- **Viñetas, globos y onomatopeyas**, con su orden de lectura.
- **Contornos punto a punto** para lo que no cabe bien en una caja.
- **Texto original** y tipo de cada región.
- **Exportación de anotaciones** a un formato propio, y `musubi bench` para medir con ellas la detección, las máscaras, el orden y la lectura.

**Limpiar**, por ahora desde la consola

- **Texto de los globos borrado en tu equipo**, sobre fondos lisos, degradados, tramas y dibujo.
- **Dibujo protegido:** no cambia ningún píxel fuera del texto y de un margen de unos 3 px. Las onomatopeyas, los textos sueltos y los dudosos se conservan.

</td>
<td width="50%" valign="top">

**Proyecto**

- **Reanudación:** continúa donde se quedó tras una interrupción.
- **Historial:** deshacer y rehacer, también después de cerrar.
- **Ediciones protegidas:** una etapa automática nunca sobrescribe lo que cambias a mano.
- **Inspección:** estado de cada página y lo que falta por revisar.

**Interfaz y privacidad**

- **Inicio:** proyectos recientes, buscador y versión del programa.
- **Tema claro u oscuro**, según Windows.
- **Trabajo local:** Musubi importa y anota en tu equipo, sin enviar el capítulo a ningún servicio.
- **Borrador en PDF** marcado como tal, por ahora con el arte original.

</td>
</tr>
</table>

<h2 align="center" id="editor">Así será el editor</h2>

Una ventana reúne los proyectos. Al abrir un capítulo, el trabajo avanza por pasos, cada uno con su pantalla y sus herramientas:

| Paso | Qué se hace |
|------|-------------|
| 1. Páginas | Importar una carpeta o un PDF y elegir cómo trabajar |
| 2. Globos | Marcar cada texto, su tipo y su orden de lectura |
| 3. Guion | Leer el original y decir quién habla |
| 4. Limpieza | Borrar el texto y, si lo aceptas, redibujar lo que tapaba |
| 5. Traducción | Traducir junto a la página, con el contexto del capítulo, el glosario y las notas |
| 6. Rotulación | Colocar el español en cada globo, con un estilo sugerido a partir del original |
| 7. Revisión | Aprobar cada texto y exportar el PDF |

<table>
<tr>
<td width="50%" valign="top">

**A mano**

Haces cada paso con todas las herramientas y puedes pedir ayuda a un agente solo donde la necesites.

</td>
<td width="50%" valign="top">

**Con agentes**

Avanzan solos hasta la revisión y señalan lo que necesita una persona. No cambian lo que has escrito ni aprueban nada, y solo envían texto a un servicio externo si lo permites.

</td>
</tr>
<tr>
<td width="50%"><img src="docs/imagenes/concepto-inicio-proyecto.webp" alt="Boceto de la ventana de proyectos, con la ilustración de la obra y sus capítulos"></td>
<td width="50%"><img src="docs/imagenes/concepto-paginas.webp" alt="Boceto del paso Páginas, con las páginas importadas y la elección entre agentes y trabajo a mano"></td>
</tr>
<tr>
<td align="center">Proyectos</td>
<td align="center">Páginas</td>
</tr>
<tr>
<td width="50%"><img src="docs/imagenes/concepto-guion.webp" alt="Boceto del paso Guion, con el recorte de cada globo junto a su texto en japonés"></td>
<td width="50%"><img src="docs/imagenes/concepto-limpieza.webp" alt="Boceto del paso Limpieza, que compara la página original con la página sin texto"></td>
</tr>
<tr>
<td align="center">Guion</td>
<td align="center">Limpieza</td>
</tr>
<tr>
<td width="50%"><img src="docs/imagenes/concepto-traduccion.webp" alt="Boceto del paso Traducción, con el original y el español en dos columnas y la página al lado"></td>
<td width="50%"><img src="docs/imagenes/concepto-editar.webp" alt="Boceto del paso Rotulación, con el texto español en la página y el panel de fuente, tamaño y color"></td>
</tr>
<tr>
<td align="center">Traducción</td>
<td align="center">Rotulación</td>
</tr>
</table>

**A tu manera**

- **Paneles:** se mueven, se pliegan y cambian de ancho. Cada distribución se guarda como un espacio de trabajo.
- **Aspecto:** tema claro u oscuro, color, fondo y densidad.
- **Teclado:** atajos configurables y un buscador de órdenes.

Son bocetos con obras de muestra. El editor completo corresponde al Sprint 7. Para probar el [boceto interactivo](docs/bocetos/editor.html), descárgalo y ábrelo en el navegador. Las decisiones están en las [notas de interfaz](docs/diseno-interfaz.md).

<h2 align="center" id="anotador">Anotador</h2>

<table>
<tr>
<td width="50%"><img src="docs/imagenes/anotador-claro.webp" alt="El anotador en tema claro, con viñetas y globos numerados y el texto japonés en el panel derecho"></td>
<td width="50%"><img src="docs/imagenes/anotador-oscuro.webp" alt="El mismo anotador en tema oscuro"></td>
</tr>
<tr>
<td align="center">Tema claro</td>
<td align="center">Tema oscuro</td>
</tr>
</table>

<div align="center">
<img src="docs/imagenes/contorno.webp" width="70%" alt="Contorno de un globo ampliado, con sus vértices, y el panel con el tipo y el texto de la región">

Contorno punto a punto, con vértices que se mueven, se añaden y se quitan
</div>

Las capturas son de la aplicación real, con páginas de muestra dibujadas para el proyecto. La [guía de desarrollo](docs/desarrollo.md#anotar-páginas-en-desktop) explica cómo usarlo, y el [protocolo de anotación](docs/anotacion.md), qué marcar y cómo exportarlo.

## Primeros pasos

En Windows x64, con el toolchain fijado en `rust-toolchain.toml`:

```powershell
cargo run --locked -p musubi-cli -- --help
```

Instala los modelos y bibliotecas del manifiesto. Hacen falta para importar PDF, para detectar textos y para las pruebas:

```powershell
cargo run --locked -p musubi-cli -- init-models
```

```powershell
cargo test --locked --workspace
```

Para abrir el anotador hace falta además Node 24:

```powershell
cd apps/musubi-desktop
npm ci --ignore-scripts
npm run tauri -- dev
```

Las comprobaciones completas y la preparación del entorno se describen en [docs/desarrollo.md](docs/desarrollo.md).

## Estado

| Sprint | Contenido | Tareas verificadas |
|--------|-----------|--------------------|
| 0 | Base técnica y pruebas de riesgo | 6 de 6 |
| 1 | Proyectos, historial, reanudación y CLI | 6 de 6 |
| 2 | Importación, anotador y corpus de prueba | 3 de 4 |
| 3 | Detección, OCR japonés y medición | 5 de 6 |
| 4 | OCR inglés, limpieza, redibujado y protección del arte | 2 de 7 |

De S2.4 están listos el formato del corpus y su exportación, probados con un capítulo real en inglés. Falta completar la muestra anotada. `musubi bench` ya puede medir con ella. `run` ya detecta globos, textos y viñetas en CPU, calcula las máscaras, propone el tipo y el orden de lectura y lee los textos en japonés y en inglés. También borra el texto de los globos. El acierto de la lectura con páginas reales no se ha medido: hasta entonces S4.1 sigue abierta. El recorrido completo se prueba con etapas sintéticas hasta que llegue la traducción.

<details>
<summary>Detalle por tarea</summary>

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
| S2.3 Anotador Desktop mínimo | Verificada |
| S2.4 Corpus y prueba de capítulo completo | Abierta: falta completar la muestra |
| S3.1 Adaptador de inferencia y modelos de visión | Verificada |
| S3.2 Detección y máscaras de texto | Verificada |
| S3.3 Segmentación de globos | Verificada |
| S3.4 Viñetas, orden y clasificación local | Verificada |
| S3.5 OCR japonés | Verificada |
| S3.6 Benchmark local | Abierta: la orden está lista, falta medir con páginas reales |
| S4.1 OCR inglés | Abierta: falta medir el acierto con páginas reales |
| S4.2 Área autorizada y protección del arte | Abierta: probada con páginas dibujadas, falta la tolerancia con páginas reales |
| S4.3 Limpieza híbrida | Verificada con páginas dibujadas. El modelo para tramas y dibujo no se ha probado aún con páginas reales |
| S4.4 Parches humanos | Verificada. Las herramientas para usarlos llegan con el editor, en el Sprint 7 |

</details>

La evidencia de cada tarea está en los registros del [Sprint 0](docs/validacion/sprint-0.md), del [Sprint 1](docs/validacion/sprint-1.md), del [Sprint 2](docs/validacion/sprint-2.md), del [Sprint 3](docs/validacion/sprint-3.md) y del [Sprint 4](docs/validacion/sprint-4.md).

## Cualquier manga, con el modelo que elijas

Musubi sirve para cualquier obra y no juzga ni filtra su contenido, con un límite: tolerancia cero con el material que sexualice a menores, también dibujado o con personajes que lo parezcan. El proyecto no admite ese uso, aunque Musubi no analiza el contenido y no puede detectarlo por sí mismo. La detección y la lectura funcionan en tu equipo. Para la traducción, prevista en el Sprint 5, cada persona elegirá:

- **Un servicio con su propia clave.** Se envía el texto si lo autorizas; las imágenes, solo con otra autorización.
- **Un modelo en su equipo**, con un servidor como Ollama, LM Studio o llama.cpp. También necesita tu permiso, porque algunos pueden usar modelos en la nube.
- **Los dos:** si el servicio rechaza una parte, la traduce el de respaldo con el mismo contexto, si también lo autorizas.

Un proyecto se podrá marcar como obra para adultos. Musubi sugerirá entonces los modelos locales que mejor la traduzcan según sus propias medidas, y ocultará su portada en los recientes.

También se puede traducir a mano, sin ningún modelo. Musubi no aloja obras ni distribuye modelos de lenguaje.

> **Aviso de responsabilidad.** Cada persona responde de sus derechos sobre la obra y de las condiciones del servicio que use. Las herramientas de retoque, previstas en el Sprint 7, permitirán borrar a mano marcas de agua y sellos. No están pensadas para quitar firmas o créditos de autoría ni para reconstruir zonas censuradas, y Musubi no puede distinguirlo. Usarlas es decisión de cada persona, que debe comprobar antes si tiene permiso: en muchos países, quitar marcas que identifican al titular puede ser ilegal. Este aviso no da permiso ni es asesoramiento legal.

## Documentación

- [Especificación técnica](contexto.md), versión 2.3: alcance, reglas editoriales, arquitectura y modelo de datos.
- [Plan de trabajo](plan-de-trabajo.md): tareas por sprint, dependencias y criterios de cierre.
- [Historial de cambios](CHANGELOG.md): qué trae cada versión. Musubi es una pre-alfa y usa [SemVer](docs/desarrollo.md#versiones).
- [Desarrollo](docs/desarrollo.md): entorno de Windows, comprobaciones locales y flujo de ramas y pull requests.
- [Protocolo de anotación](docs/anotacion.md): reglas para anotar y formato del corpus de prueba.
- [Notas de interfaz](docs/diseno-interfaz.md): criterios, decisiones y bocetos del editor.
- [Cómo contribuir](CONTRIBUTING.md): cómo proponer cambios y normas del proyecto.

## Estructura

| Ruta | Contenido |
|------|-----------|
| `crates/` | Workspace de Rust. Sus miembros incluyen `musubi-cli`, `musubi-domain`, `musubi-store`, `musubi-ingest`, `musubi-vision`, `musubi-typeset` y `musubi-pipeline`. `musubi-agents` está reservado para el Sprint 5 |
| `apps/musubi-desktop/` | Editor de escritorio con Tauri, React y TypeScript |
| `models/` | Manifiesto de modelos y bibliotecas nativas. Se descargan con `musubi init-models` o desde la aplicación y no se versionan |
| `experiments/` | Ensayos y scripts de evidencia del Sprint 0 |
| `docs/` | Guía de desarrollo, registros de validación e imágenes |

## Licencia

Musubi se distribuye bajo `MIT OR Apache-2.0`, a elección de quien lo use. Consulta [LICENSE-MIT](LICENSE-MIT) y [LICENSE-APACHE](LICENSE-APACHE).

Los modelos y las bibliotecas nativas se descargan de su origen y conservan su propia licencia, indicada en [models/manifest.toml](models/manifest.toml). El OCR japonés parte de un modelo de la Universidad de Tohoku publicado con CC BY-SA.
