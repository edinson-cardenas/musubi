# Notas para el diseño de la interfaz

Notas previas al diseño. Las pantallas llegan en S2.3 y el editor completo en el Sprint 7. Si algo de aquí contradice la [especificación](../contexto.md), vale la especificación hasta que el usuario decida cambiarla.

## Criterios del usuario (2026-12-23)

- Sencilla pero completa.
- Minimalista pero personalizable.
- Edición al estilo de Photoshop.
- Koharu como referencia de diseño.
- Cada apartado (manga, manhwa y novela ligera) muestra las herramientas que mejor le corresponden.

## Decisiones del usuario (2026-12-23)

- Tema inicial: el de Windows, con claro y oscuro configurables en Ajustes.
- Revisión disponible en los dos sitios: panel rápido en el editor y pantalla completa.
- Las opciones del texto seleccionado se muestran en el panel derecho.
- Personalización: mover paneles, elegir herramientas de la barra y guardar espacios de trabajo con nombre.

Los bocetos están aparcados porque les falta pulido (2026-12-24). No se diseñan pantallas en esta entrega.

## Qué se vio en Koharu

Revisión del 2026-12-23 de la captura del README, la documentación y el componente `Editor.tsx`, en el commit `522efea8dd2d4ff726f4252262f2b358c0fb3965`. No se instaló ni se ejecutó el programa. Sirve de inspiración: reutilizar su código o sus recursos exige la revisión de licencias descrita en [S0.6](validacion/sprint-0.md#s06-revisión-de-koharu).

- **Distribución.** Lista de páginas con miniatura y avance a la izquierda, lienzo en el centro y un panel con pestañas a la derecha (`Layers`, `Story` y `Agent`). Los dos laterales cambian de ancho y se pliegan, y el espacio sobrante es para el lienzo.
- **Barra de herramientas.** Vertical, estrecha y flotante sobre el lienzo. Las opciones de texto aparecen junto al texto seleccionado.
- **Lectura y edición.** Un selector en la barra de título cambia entre leer el capítulo y editarlo.
- **Teclas de Photoshop.** `V` seleccionar, `A` selección directa, `M` marco, `L` lazo, `W` varita, `T` texto, `B` pincel, `E` borrador, `I` cuentagotas, `J` quitar, `S` clonar, `H` mano y `R` girar la vista. Todas se pueden cambiar en los ajustes.
- **Capas.** Árbol de viñeta, globo y texto, con visibilidad y bloqueo por fila.
- **Personalización.** Tema claro, oscuro o del sistema, color de fondo del lienzo, cuadrícula y atajos.
- **Revisión.** Lista del guion por página enlazada con el lienzo, búsqueda y reemplazo, y una tecla para ver el original.

## Qué conviene adoptar y qué no (propuesta)

**Adoptar:** los tres paneles plegables, que ya coinciden con §6.9, la barra vertical, las opciones según lo seleccionado, las teclas de Photoshop configurables, el modo lectura y la tecla para ver el original.

**Cambiar para Musubi:**

- La cola de revisión y la aprobación son lo principal y deben verse siempre. En lo revisado de Koharu no aparece una aprobación por elemento.
- El historial se conserva al cerrar. El de Koharu guarda 20 pasos y se borra al cerrar el proyecto.
- Las herramientas de pintura actúan sobre parches de limpieza y respetan las zonas protegidas (§6.4). El original y las onomatopeyas no se tocan.
- El relleno generativo queda fuera: no está en la especificación y choca con la protección del arte (§1.1 y §2.3).

## Herramientas por apartado (propuesta)

La base es común: páginas o capítulos, guion, glosario, notas, cola de revisión, historial y búsqueda. Al abrir un proyecto se muestran las herramientas de su tipo y el resto queda oculto.

| Apartado | Herramientas propias | Vista |
|---|---|---|
| Manga (Fase 1) | Selección, cajas y contornos de globo, viñetas y orden, texto, etiquetas de onomatopeyas, pincel, restaurar original y clonar | Página o doble página, de derecha a izquierda |
| Manhwa (Fase 2) | Las de manga, más ajustar los cortes de la tira. El orden de viñetas es vertical | Tira continua, de arriba abajo, a color |
| Novela ligera (Fase 3) | Editor de texto a dos columnas (original y traducción), estilos, capítulos, notas e ilustraciones. Sin herramientas de dibujo | Texto continuo |

## Estilo sugerido a partir del texto original

**Petición del usuario (2026-12-23).** Al colocar una traducción, la aplicación sugiere sola la fuente, el tamaño, el color, el estilo y los demás rasgos más adecuados para sustituir el texto original.

**Decisión: entra en el MVP.** Es la D8 de la [especificación](../contexto.md) (§6.4 y §6.6) y la tarea S6.8 del [plan](../plan-de-trabajo.md). Si este resumen difiere, vale la especificación.

**Cómo funciona.** No necesita IA generativa.

| Rasgo | De dónde sale |
|---|---|
| Color del texto y del contorno, y su grosor | Píxeles de la máscara de texto y de su borde |
| Tamaño | Altura de los caracteres originales como referencia. Se ajusta al globo, sin bajar del mínimo |
| Rotación, alineación y negrita | Forma y trazo del texto original |
| Fuente | Tipo de letra del original (normal, redondeada, de pincel, manuscrita, gruesa) y tipo de región. Se elige la más parecida entre las fuentes instaladas en Musubi |

Reglas:

- Es una propuesta: se ve con su confianza, se cambia con un clic y nunca sustituye un estilo elegido a mano. Si la confianza es baja, se usa la tipografía de la guía.
- Los diálogos de una misma página mantienen un aspecto uniforme. Una diferencia pequeña entre globos no cambia la fuente.
- Solo se proponen fuentes con licencia válida y con todos los caracteres del español (§2.6). No se busca identificar la fuente japonesa exacta, que normalmente no tiene letras latinas equivalentes.
- El color debe leerse bien sobre el fondo. Si no, se añade contorno.
- En las onomatopeyas, el estilo se aplica a la etiqueta. El dibujo original no se borra (§2.3).

**Koharu** hace algo parecido: toma el color y el contorno del original, y su opción `Style detection` elige un estilo de letra cuando la detección está segura.

**Dependencias.** Necesita la máscara de texto (S3.2), las fuentes (S6.1) y el ajuste al globo (S6.2). También un conjunto de textos anotados para medir los aciertos (S2.4).

## Por decidir al diseñar

- Color de acento, atajos y color del lienzo.
- Si el modo de novela ligera comparte ventana con el editor de páginas o tiene la suya.
- Si clonar y lazo entran en el MVP. §6.9 solo pide repintar y restaurar la limpieza.
