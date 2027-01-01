# Historial de cambios

Lo que cambia en cada versión de Musubi, para quien lo usa. Sigue [Keep a Changelog](https://keepachangelog.com/es-ES/1.1.0/) y las versiones siguen [SemVer 2.0.0](https://semver.org/lang/es/). [Cómo se numera y se publica una versión](docs/desarrollo.md#versiones).

Musubi es una pre-alfa: todavía no permite traducir un capítulo entero y todo puede cambiar.

## [0.1.0] - Sin publicar

Primera versión numerada. Reúne lo hecho hasta ahora.

### Añadido

Desde la consola:

- Importar un capítulo desde una carpeta de imágenes o un PDF, y reanudar la importación tras una interrupción.
- Detectar globos, textos y viñetas, proponer el tipo y el orden de lectura y leer los textos en japonés o en inglés.
- Borrar el texto de los globos sin tocar el resto del dibujo. El resultado se guarda en el proyecto y todavía no se puede ver en la aplicación ni en el borrador.
- Exportar un borrador en PDF, marcado como tal y todavía con el arte original, sin traducir.
- Exportar las anotaciones de un capítulo.
- Medir con esas anotaciones el acierto de la detección y la lectura.

En la aplicación:

- Crear un proyecto con una carpeta de imágenes, ver cómo avanza la importación, cancelarla y completarla después.
- Detectar los globos, los textos y las viñetas de un capítulo, y leer los textos en japonés o en inglés. Se ve por dónde va y se puede cancelar.
- Instalar los modelos que necesita la detección. Antes de descargar se ve cuánto ocupan y con qué licencias.
- Pantalla de Páginas, con todo el capítulo, y pasos para ir de Páginas a Globos.
- Marcar y corregir los textos, las viñetas, su orden y el texto original. Lo que borras no vuelve al detectar otra vez.
- Deshacer y rehacer, también después de cerrar.
- Pantalla de Globos nueva, con los pasos del capítulo, miniaturas de las páginas, el recorrido de lectura dibujado y la opción de ocultar capas y paneles.
- Inicio nuevo, con los proyectos recientes, buscador y la versión de Musubi.
