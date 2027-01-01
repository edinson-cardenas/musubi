# Notas para el diseño de la interfaz

Notas previas al diseño. El anotador llega en S2.3 y el editor completo en el Sprint 7. Si algo de aquí contradice la [especificación](../contexto.md), vale la especificación hasta que el usuario decida cambiarla.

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

Los bocetos del 2026-12-23 quedaron aparcados porque les faltaba pulido (2026-12-24).

## Estilo del editor completo (decisión del usuario del 2026-12-28)

El editor completo del Sprint 7 usa un estilo inmersivo: el arte de cada obra da color a la interfaz. Se integra [por partes](#integración-por-partes-decisión-del-usuario-del-2026-12-30).

- **Color de la obra:** la ilustración del capítulo llena el fondo y tiñe la interfaz. Cada obra tiene su paleta.
- **Paneles translúcidos**, pocos bordes, títulos grandes y formas redondeadas.
- **Inicio:** sustituye a la biblioteca de la primera propuesta. Se describe [más abajo](#pantalla-de-inicio-decisión-del-usuario-del-2026-12-29).
- **Proyecto:** el trabajo va por pasos, cada uno con su pantalla. Se describe [más abajo](#ventana-del-proyecto-petición-del-usuario-del-2026-12-29).
- **Personalizar:** espacios de trabajo con nombre, lado de cada panel u oculto, herramientas de la barra, color de la interfaz, fondo (ilustración, difuminado o neutro) y tema (oscuro, claro o el de Windows).

**Personalizar**

![Boceto del panel para personalizar paneles, herramientas y colores](imagenes/concepto-personalizar.webp)

Son bocetos con obras de muestra, no pantallas de la aplicación.

Al diseñarlo en el Sprint 7 hay que resolver:

- El contraste de los textos sobre cualquier ilustración, en claro y en oscuro.
- El fondo y la paleta de un capítulo en blanco y negro sin portada.
- Si gusta que el fondo pase solo a gris neutro en Limpieza y Rotulación, como propone la demo. Un fondo teñido altera cómo se perciben los colores.

## Pantalla de inicio (decisión del usuario del 2026-12-29)

Es la ventana que aparece al entrar en la aplicación. Sigue una imagen de referencia del usuario: fondo azul casi negro, tarjetas con borde fino y acento azul.

- **A la izquierda, siempre:** «Nuevo proyecto», buscador, orden por recientes o de la A a la Z y lista de proyectos con miniatura y tipo de obra.
- **Sin proyecto abierto (por defecto):** el banner muestra el logo de Musubi, con «Nuevo proyecto», «Abrir proyecto» y «Ajustes». Debajo van los pasos del trabajo, el estado de la aplicación y el último proyecto.
- **Con un proyecto abierto:** el banner muestra su ilustración, con «Continuar», «Nuevo capítulo», «Glosario», «Exportar PDF» y «Ajustes». Debajo van los capítulos con su estado y los datos del proyecto: entorno, idiomas, progreso y opciones. Un proyecto sin portada conserva el logo.
- **Obra para adultos:** al crear un proyecto hay una casilla opcional, sin marcar. Si se marca, los recientes muestran el logo en lugar de la ilustración, y Traducción sugiere modelos medidos para esas obras (D10, decisión del usuario del 2026-12-31). El banner también muestra el logo (precisión de implementación). No cambia el límite sobre menores de §1 de la especificación.
- **Ventana propia:** es la ventana de proyectos y no lleva pestañas. Al elegir un proyecto se ven sus capítulos. Abrir un capítulo o crear un proyecto lleva a la ventana del proyecto.
- **Módulo por definir:** hueco para el glosario rápido, la cola de IA o las notas del traductor. La demo permite elegir uno.
- **Color:** es fijo, con versión clara y oscura. El color de la obra se reserva para revisar y editar.

| Sin proyecto abierto | Con un proyecto abierto |
|---|---|
| ![Boceto del inicio sin proyecto, con el logo de Musubi en el banner](imagenes/concepto-inicio.webp) | ![Boceto del inicio con un proyecto, su ilustración, sus capítulos y sus datos](imagenes/concepto-inicio-proyecto.webp) |

El usuario aprobó esta base el 2026-12-29, con el paso intermedio de elegir capítulo. Son bocetos con obras de muestra. Una parte ya está [integrada](#integración-por-partes-decisión-del-usuario-del-2026-12-30); el resto corresponde a S7.1.

Al diseñarla hay que resolver:

- Un proyecto de Musubi es hoy un capítulo, y la serie reúne varios. En esta pantalla, «proyecto» es la obra y contiene los capítulos.
- De dónde sale la ilustración del banner: una portada elegida por el usuario o una página del capítulo.
- Qué módulo ocupa el hueco. La versión pulida muestra el glosario y permite cambiarlo.

## Integración por partes (decisión del usuario del 2026-12-30)

La interfaz nueva se va integrando en la aplicación, sin esperar al Sprint 7. Criterio de implementación: cada pantalla entra cuando existe lo que necesita, y no se muestran botones ni datos de funciones que aún no están.

| Parte | Estado | Qué le falta |
|---|---|---|
| Inicio: lista de proyectos, buscador, orden, logo, versión y «Nuevo proyecto» | Integrada | |
| Inicio: banner y capítulos de la obra, glosario, ajustes | Pendiente | Agrupar capítulos por obra, portada y preferencias (S7.1) |
| Globos: pasos, miniaturas, orden de lectura, capas y ocultar paneles | Integrada | |
| Globos: decidir lo que el detector no hace coincidir con lo marcado | Integrada | |
| Globos: color de la obra, mover y plegar paneles, agentes y «Pasar a Guion» | Pendiente | Portada, Personalizar y los pasos siguientes (S7) |
| Páginas: cuadrícula, tamaño de las miniaturas, crear desde una carpeta, completar la importación, instalar los modelos y detectar | Integrada | |
| Páginas: importar un PDF, elegir la serie o entre agentes y a mano y evitar la suspensión del equipo al importar o detectar | Pendiente | PDFium en un proceso aparte, agrupar capítulos por obra y la suspensión (S7.1), y los agentes (S5) |
| Los demás pasos y Personalizar | Pendiente | Su etapa en el pipeline (S3 a S7) |

Globos sustituye al aspecto que tenía el anotador de S2.3 y conserva sus funciones. Para abrir otro proyecto se vuelve al Inicio. Se aparta del boceto en esto:

- **Pasos:** solo se pueden pulsar Páginas y Globos, que son las pantallas que existen. El texto original se corrige y se escribe en Globos hasta que llegue Guion.
- **Color:** usa el azul del Inicio. El de la obra necesita una portada.
- **Viñetas:** se ven de partida, porque también se marcan en este paso.
- **Miniaturas:** debajo dicen cuántas regiones tiene la página o si está sin marcar.
- **Panel derecho:** añade las viñetas, los seis tipos de región y la ruta de la imagen, que hacen falta para anotar.
- **Por decidir:** los conflictos van en ámbar, el color de lo que espera a una persona. Cada uno explica en una frase qué encontró el detector, qué se quitaría y sus dos opciones, sin destacar ninguna. La propuesta se dibuja sobre la página con línea de puntos y un «?», para no distinguirla solo por el color.

Páginas sigue el boceto, con estas diferencias, que son precisiones de implementación:

- **Crear:** «Nuevo proyecto» pide primero la carpeta de las imágenes y después muestra lo que falta: nombre, idioma original, variante de español y dónde se guarda. Propone el nombre de esa carpeta y guardarlo junto a ella.
- **Durante la importación** se ve cuántas páginas van y se puede cancelar. Lo importado se conserva.
- **Panel derecho:** en lugar de elegir entre agentes o a mano, que aún no se puede, muestra la página elegida, lo que quede por importar, con el nombre de los archivos que hay que revisar, y las páginas que cambiaron al importarse, por ejemplo por un perfil de color dañado.
- **Detectar:** el botón está en el panel derecho cuando el capítulo tiene todas sus páginas, y destaca mientras parezca que falta por hacer. Durante la detección se ve el paso, de cinco, y cuánto lleva. Al terminar dice cuánto hay marcado y qué hacer con lo que falló o con los modelos que falten.
- **Modelos:** mientras falten, «Instalar los modelos» es el botón destacado y «Detectar globos» queda en segundo plano. Antes de descargar, una ventana dice cuánto ocupa, que no se envía nada de los proyectos y la licencia de cada recurso, a la vista. El foco está en «Instalar» porque no se pierde nada.
- **Entrada:** un proyecto se abre en Páginas si le falta alguna o no tiene nada marcado. Si no, en Globos.
- **Sentido de lectura:** no se indica, porque el proyecto todavía no lo guarda.

**Medida de Globos** (2026-12-30, 60 páginas sintéticas de 2150 × 3035, compilación de depuración, memoria privada de la aplicación y WebView2). La página se ve a los 222 ms de abrir el proyecto. Recorrer la lista y hacer las 60 miniaturas tarda 5 s, sin tareas de más de 50 ms en la interfaz, y la memoria pasa de 268 a 302 MB. Es una sola ejecución.

En el Inicio, la lista muestra hoy capítulos sueltos, con el nombre de su carpeta, y el idioma en lugar de la portada. La versión va junto al nombre de Musubi.

## Ventana del proyecto (petición del usuario del 2026-12-29)

**Lo que pidió:** el menú de proyectos es una ventana propia. Al elegir o crear un proyecto se entra en él, y lo primero es importar las páginas. Desde ahí se puede iniciar el trabajo con agentes o hacerlo entero a mano, con todas las herramientas. Cada apartado es una interfaz con su entorno, y se termina uno antes de pasar al siguiente.

**Flujo aprobado por el usuario el 2026-12-29, a partir de la demo**, con los cambios de D10 y D11 del 2026-12-31 en Limpieza y Permiso:

| Paso | Qué se hace | Entorno |
|---|---|---|
| 1. Páginas | Importar la carpeta o el PDF y elegir cómo trabajar | Cuadrícula de páginas y los dos modos |
| 2. Globos | Marcar textos, tipos, contornos y orden de lectura | Página con cajas y lista de orden |
| 3. Guion | Leer el original y decir quién habla | Recorte de cada globo junto a su texto, personajes y glosario |
| 4. Limpieza | Borrar el texto y, si se acepta, redibujar lo que tapaba | Pincel, restaurar y rellenar, con el arte protegido. Aceptar o conservar cada texto sobre el dibujo |
| 5. Traducción | Traducir y decidir las notas | Original y español en dos columnas, con el espacio de cada globo, y la página grande al lado |
| 6. Rotulación | Colocar el texto español | Página con el texto y panel de fuente, tamaño y color |
| 7. Revisión | Aprobar cada texto y exportar | Cola de revisión, página y ficha |

- **A mano:** el botón para pasar al siguiente paso se activa cuando no queda nada pendiente. En cada paso se puede pedir ayuda a un agente solo para ese paso.
- **Con agentes:** avanzan hasta Revisión y dejan en amarillo lo que necesita una persona. Se pueden pausar, o hacer que paren al terminar cada paso. Nunca cambian lo que escribió una persona ni aprueban nada.
- **Permiso:** la traducción usa un servicio externo o un servidor de modelos del propio equipo, y los dos necesitan permiso (D10). El permiso se pide antes de empezar y sale sin marcar. Sin él, los agentes paran antes de Traducción. El proveedor de respaldo tiene su propia casilla: sin ella, lo rechazado queda pendiente.
- **Volver atrás:** se puede volver a cualquier paso hecho. Cambiar el original marca su traducción para repasarla y retira la aprobación, sin borrar nada.
- **Por tipo de obra:** la novela ligera no tiene Limpieza y llama Párrafos y Maquetación a los pasos 2 y 6. El manhwa llama Tira al primero.

| Páginas | Globos |
|---|---|
| ![Boceto del paso Páginas, con las páginas importadas y los modos con agentes y a mano](imagenes/concepto-paginas.webp) | ![Boceto del paso Globos, con las cajas y el orden de lectura](imagenes/concepto-globos.webp) |
| **Guion** | **Limpieza** |
| ![Boceto del paso Guion, con el recorte de cada globo junto a su texto](imagenes/concepto-guion.webp) | ![Boceto del paso Limpieza, comparando la página original y la limpia](imagenes/concepto-limpieza.webp) |
| **Traducción** | **Rotulación** |
| ![Boceto del paso Traducción, con el original y el español en dos columnas y la página al lado](imagenes/concepto-traduccion.webp) | ![Boceto del paso Rotulación, con el panel de texto a la derecha](imagenes/concepto-editar.webp) |

**Revisión**

![Boceto del paso Revisión, con la cola a la izquierda y la ficha del texto a la derecha](imagenes/concepto-revisar.webp)

De la demo que aportó el usuario se conservan las capas y los números de orden por color, las miniaturas, el inspector con medidas, el original junto a la traducción, la nota junto a su texto y la comparación con deslizador. Se descartan las pestañas sueltas, exportar sin aprobar y el permiso remoto marcado de antemano.

Al diseñarla hay que resolver:

- Si se puede adelantar una página suelta. De partida, cada paso se cierra para todo el capítulo, como en la demo aprobada.
- Dónde se corrigen los personajes y el glosario del capítulo. En la [versión pulida](#versión-pulida-de-los-bocetos-aprobada-por-el-usuario-el-2026-12-29) se hace en Guion y Traducción.

## Versión pulida de los bocetos (aprobada por el usuario el 2026-12-29)

Es la base del editor. Las imágenes de este documento son de esta versión, y el [boceto interactivo](bocetos/editor.html) se abre en el navegador. Mantiene el estilo, el Inicio y los siete pasos ya aprobados. Cambia lo siguiente:

- **Más sitio para la página:** los pasos, el guardado, deshacer y Personalizar van en una sola barra. En una ventana de 1440 × 900, la página ocupa cerca del 30 % de la superficie; antes ocupaba el 23 %.
- **Guion y Traducción a la par (petición del usuario del 2026-12-29):** la página ocupa todo el alto a la derecha y los textos quedan a la izquierda, con los personajes y el glosario debajo. En Traducción, la página cambia entre original y español. Pulsar un globo lleva a su texto.
- **Paneles ajustables:** se arrastran, se pliegan, se ocultan y cambian de ancho con el ratón o el teclado. Los paneles y las herramientas de cada paso se guardan en los espacios de trabajo.
- **Un color por significado:** el color de la obra señala lo elegido y la acción principal. El ámbar avisa de lo que espera a una persona y el rojo, de lo que impide seguir.
- **El nudo:** dos anillos que indican original leído y español escrito. Se enlazan al aprobar el texto.
- **Estados:** vacío, cargando, error de un servicio, modelo que falta, página ilegible y disco lleno. Cada uno dice qué ha pasado y cómo seguir.
- **Zoom y mano, historial, capas** y comparación con deslizador.
- **Páginas sin texto:** se confirman como «sin rotulación», como pide la especificación.
- **Personajes y glosario:** se corrigen desde Guion y Traducción, y el cambio vale para toda la serie.
- **Inicio:** el título de la obra va en el banner, «Continuar» pasa a «Seguir con el capítulo» y es la acción principal, y cada capítulo muestra sus pasos hechos. «Ajustes» queda fijo abajo a la izquierda. El hueco por definir muestra el glosario y se puede cambiar por lo pendiente o las notas.
- **Gris neutro** en la mesa y en los paneles de Limpieza y Rotulación.
- **Densidad** compacta, media o amplia.
- **Buscador de órdenes** con `Ctrl K`.

**Atajos.** Los de una letra se pueden cambiar.

| Teclas | Acción |
|---|---|
| `V` `M` `P` `E` | Seleccionar, nueva caja, contorno y quitar caja |
| `B` `Y` `G` | Pincel, restaurar y rellenar globo |
| `T` `H` `Z` | Texto, mano y zoom |
| `A` `N` | Aprobar y pasar al siguiente, siguiente pendiente |
| `O` `F` | Ver el original mientras se mantiene, ocultar los paneles |
| `Ctrl Z` `Ctrl Y` `Ctrl K` `Ctrl 0` `F1` | Deshacer, rehacer, buscar, página entera y lista de atajos |

El boceto se comprobó en Chrome entre 1024 × 700 y 2560 × 1440. El contraste de los textos se midió a 1440 × 900 con tres obras de muestra, y llega al menos a 4,5:1. No se midió con el fondo «Ilustración» ni con otras portadas.

## Logos (aportados por el usuario el 2026-12-29)

El kanji 結 lleva un cordón rojo anudado. Los archivos están en [`docs/imagenes/marca`](imagenes/marca), en tres piezas y tres fondos: `oscuro`, `claro` y `transparente`.

| Pieza | Qué lleva | Dónde se usa |
|---|---|---|
| `icono` | 結 | Ejecutable, ventana y barra superior |
| `marca` | 結び | Inicio, junto al nombre escrito |
| `logo` | 結び y MUSUBI | README, portada y bienvenida del anotador |

- `logo-transparente` tiene las letras claras y va sobre fondos oscuros. `logo-transparente-letras-oscuras` es una versión añadida para fondos claros.
- El icono de la aplicación usa el fondo oscuro con las esquinas redondeadas. Hasta 32 px usa `icon-small.svg`, con el trazo más grueso para que se lea.
- El dorado y el rojo del logo no se usan en los controles. En la interfaz, el rojo indica lo que impide seguir.
- Los dos anillos del boceto indican el estado de cada texto y no son el logo.

## Anotador (decisiones del usuario del 2026-12-28)

- Primera pantalla real, con un aspecto cuidado y una distribución fija: herramientas a la izquierda, página en el centro y propiedades a la derecha.
- Tema claro u oscuro según Windows. El ajuste para elegirlo llega con el editor completo, igual que mover paneles, elegir herramientas y guardar espacios de trabajo.
- Contornos punto a punto, con vértices que se mueven, se añaden y se quitan.
- Las máscaras de texto se pintan con otro programa.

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
- Las herramientas de pintura actúan sobre parches de limpieza y respetan las zonas protegidas (§6.4). El original no se toca. Una onomatopeya o un texto sobre el dibujo solo se borra si el editor lo acepta (D11).
- El relleno generativo queda fuera: es la opción P7 del plan, posterior al MVP. Redibujar un texto aceptado usa el relleno de §6.4.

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
- En las onomatopeyas, el estilo se aplica a la etiqueta o, si se acepta redibujarlas, al texto que ocupa su lugar (D11).

**Koharu** hace algo parecido: toma el color y el contorno del original, y su opción `Style detection` elige un estilo de letra cuando la detección está segura.

**Dependencias.** Necesita la máscara de texto (S3.2), las fuentes (S6.1) y el ajuste al globo (S6.2). También un conjunto de textos anotados para medir los aciertos (S2.4).

## Texto sobre el dibujo (decisión del usuario del 2026-12-31)

Algunas viñetas llevan onomatopeyas, pensamientos o comentarios sin globo. Para poner la traducción en su sitio hay que borrar el original y redibujar lo que tapaba (D11, §6.4 de la especificación). Detalles de interfaz, como precisiones de implementación:

- En el paso Limpieza, cada texto señalado lleva una marca discreta en la página y una línea en el panel. No hay ventanas que interrumpan.
- Cada uno ofrece **Redibujar** y **Dejar el dibujo**. Las dos confirman el tipo si estaba en duda. Se pueden elegir varios y decidirlos juntos.
- **Señalar un texto** sirve para los que Musubi no encontró: se marca la caja, se elige el tipo y se decide.
- Después de redibujar se compara con el original, se retoca con el pincel o se deshace.
- Si Musubi cree que es un cartel, pide comprobar el tipo.
- Sin decidir, el dibujo queda como está y la traducción va en una etiqueta.

## Por decidir al diseñar

- Si el modo de novela ligera comparte ventana con el editor de páginas o tiene la suya.
- Si clonar y lazo entran en el MVP. §6.9 solo pide repintar y restaurar la limpieza.
