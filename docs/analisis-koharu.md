# Análisis de Koharu

Revisión del 2026-12-30 del README y la documentación de Koharu 0.128.0, contrastados con la [especificación](../contexto.md) y el [plan](../plan-de-trabajo.md). No se ejecutó el programa ni ninguno de sus modelos: las cifras son las que publican sus autores. [S0.6](validacion/sprint-0.md#s06-revisión-de-koharu) revisó antes su código, en la versión 0.103.1, y sigue vigente: Musubi toma ideas, no código.

## Criterio

Musubi es de código abierto y quiere que cualquier persona con ganas de trabajar tenga con qué hacerlo (decisión del usuario del 2026-12-30). Cada idea se valora con tres preguntas:

1. ¿Da más libertad o deja fuera a alguien por su equipo, su dinero o su proveedor?
2. ¿Respeta el arte original, la revisión humana y la privacidad?
3. ¿Se puede ofrecer con licencias y condiciones claras?

## Se adopta en el MVP

| Idea | Qué cambia respecto a Koharu | Dónde |
|------|------------------------------|-------|
| Un tamaño de letra común por página | El texto nunca se sale del globo, y el tamaño se fija con la primera aprobación | §6.6, S6.2 |
| Buscar y reemplazar en el capítulo | Los textos cambiados vuelven a revisión | §6.9, S7.2 |
| Seguir cuando un servicio rechaza un texto | Se divide el lote, que aquí lleva varias páginas. No sirve si el servicio rechaza el guion completo, que va en cada petición: para eso está el proveedor de respaldo (D10) | §6.5, S5.4 y S5.7 |
| Rellenar degradados sin modelo | Se mantiene la protección del arte | §6.4, S4.3 |
| Repetir un solo texto o página | En Koharu, repetir sustituye lo editado si no está bloqueado. Aquí se conserva | §5.1 y §6.9, S5.4 y S7.2 |
| Importar y exportar CBZ | Límites frente a archivos maliciosos y la misma aprobación que el PDF. Sin RAR | §6.3 y §6.6, S6.9 |
| Lectura a doble página | Ninguno relevante | §6.9, S7.1 |
| No suspender el equipo y aplicar un estilo por tipo | Ninguno relevante | §6.9, S7.1 y S7.2 |

## Se mide antes de decidir

- **Koharu Layout HighRes** (detector). Separa las onomatopeyas del diálogo, algo que el detector actual no hace. En contra: según su aviso, se entrenó con Manga109, limitado a uso académico no comercial. `manga-ocr`, ya en uso, cita Manga109-s, el subconjunto que sí admite uso comercial de los resultados ([condiciones](http://www.manga109.org/en/download_s.html)). El modelo trabaja a 1920 px y el actual a 640, unas nueve veces más píxeles. Su precisión en las cajas de onomatopeyas es 0,556, frente a 0,852 en texto, y confunde con ellas algunas frases cortas. Medición opcional en S3.6.
- **Hayai OCR** (japonés, chino, coreano e inglés). Declara Apache-2.0 y tiene versión ONNX. Comparado en S4.1 con el inglés de PaddleOCR: cambia muchas mayúsculas por minúsculas, aunque sin contarlas sería más preciso, tarda más de seis veces más y sus datos de entrenamiento se publican con CC BY-NC-SA. No se adopta; las medidas están en [el registro del Sprint 4](validacion/sprint-4.md).
- **LaMa para manga** (limpieza). Una ficha declara MIT y otra, Apache-2.0: falta aclarar el origen. Koharu trabaja a la escala de la página porque reducirla le dejaba manchas con forma de letra. Se compara en S4.3.

## Libertad para elegir servicio y modelo (D9)

El primer análisis descartaba las cuentas, la lista de servicios y la aceleración con CUDA, ROCm y Vulkan. Con el criterio de arriba, pasan a [después del MVP](../plan-de-trabajo.md#después-del-mvp). El 2026-12-31, D10 adelantó al Sprint 5 los modelos locales en un servidor del equipo.

| Vía | Qué se comprobó | Consecuencia |
|-----|-----------------|--------------|
| Cuenta de ChatGPT | OpenAI documenta el uso del plan en [aplicaciones de código abierto](https://developers.openai.com/siwc/token-sharing-open-source.md) que se ejecutan en el equipo del usuario. Sus [condiciones](https://openai.com/policies/sign-in-with-chatgpt-terms/) exigen nombre propio, *tokens* guardados en local y que un plan solo sirva a su dueño. No permiten dar acceso general a otras herramientas | Viable. Limita lo que puede hacer un futuro servidor MCP |
| Cuenta de GitHub Copilot | GitHub documenta el [inicio de sesión de cada usuario con su suscripción](https://docs.github.com/en/copilot/how-tos/copilot-sdk/set-up-copilot-sdk/github-oauth) | Viable. El ejemplo usa un secreto de cliente en un servidor: hay que buscar la variante para una aplicación de escritorio |
| Cuenta de Grok | Otros programas la ofrecen, pero no se ha encontrado una autorización oficial | Solo con clave de API hasta confirmarla |
| Servicios por API | Koharu ofrece 19 | Los compatibles comparten adaptador; los demás se estudian uno a uno |
| Modelos locales | Ollama documenta [CUDA, ROCm y Vulkan](https://docs.ollama.com/gpu.md) en Windows | La vía más corta: Musubi se conecta a su servidor y no tiene que distribuir bibliotecas de GPU |

**`localhost` no garantiza privacidad.** Ollama ofrece [modelos en su nube](https://docs.ollama.com/cloud.md) desde la misma API local. Por eso Musubi pide autorización también para un servidor del propio equipo.

**CPU siempre.** Koharu no tiene modo solo CPU. En Musubi, la GPU acelera y la CPU basta para las funciones obligatorias. Los modelos de lenguaje grandes pueden ser lentos sin GPU: hay que medirlo antes de recomendar uno.

## Espera

- **Exportación PSD, agentes externos por MCP y tampón de clonar:** dan libertad, pero dependen de tener antes el editor completo.
- **Relleno generativo:** solo como opción posterior, dentro del área autorizada y, sobre onomatopeyas, solo si el editor lo acepta (D11). Varios de los modelos que usa Koharu limitan el uso comercial.
- **AVIF y JPEG XL:** si se demuestra que hacen falta.

## No se adopta

- **Galería de sitios de manga.** Leer cuentas y catálogos ajenos plantea problemas de derechos y de condiciones de uso. La libertad de trabajar con archivos propios ya la dan las carpetas, el PDF y el CBZ.
- **Motor de dibujo propio en GPU.** La escena se compone en Rust y se comparte con el PDF (§6.6). WebView2 ya puede usar la GPU para mostrarla.
- **Informes de error a terceros.** Koharu envía a Sentry informes que [pueden incluir rutas y contenido](https://koharu.rs/privacy). Musubi no los envía, y S7.4 decide qué hacer con los que WebView2 manda a Microsoft.
- **PDF como imagen, historial de 20 pasos y texto que sale del globo.** Musubi exige más.
