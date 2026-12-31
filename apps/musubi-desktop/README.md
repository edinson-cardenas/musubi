# Musubi Desktop

Aplicación de escritorio con Tauri 2 y React. Por ahora crea proyectos con una
carpeta de imágenes, abre los que ya existen, instala los modelos, detecta
regiones, viñetas y textos y permite corregirlos.

Hace falta Windows con WebView2, Node 24 o posterior y el Rust que fija
`rust-toolchain.toml`. Las órdenes se ejecutan en esta carpeta.

## Desarrollo

```console
npm ci --ignore-scripts
npm run tauri -- dev
```

En una compilación de depuración, `MUSUBI_DESKTOP_PROJECT` indica la carpeta
`.musubi` que abre el botón «Abrir un proyecto», sin mostrar el selector.
`MUSUBI_DESKTOP_PAGES` y `MUSUBI_DESKTOP_DESTINATION` hacen lo mismo con la
carpeta de las imágenes y la de destino de un proyecto nuevo.
`MUSUBI_DESKTOP_DEBUG_PORT` abre las herramientas de desarrollo de WebView2 en
ese puerto y `MUSUBI_DESKTOP_PROFILE` elige la carpeta de su perfil, donde
también quedan los proyectos recientes. `MUSUBI_DESKTOP_MODELS` indica la carpeta
de los modelos y `MUSUBI_DESKTOP_MODEL_SOURCE`, otra de la que copiarlos en vez
de descargarlos. La versión de publicación no lee ninguna de ellas.

| Orden | Qué hace |
| --- | --- |
| `npm run typecheck` | Comprueba los tipos de TypeScript |
| `npm test` | Pruebas de la interfaz |
| `npm run generate:types` | Genera `src/generated/types.ts` a partir de Rust |
| `cargo test --locked -p musubi-desktop` | Pruebas del backend. No necesita la interfaz compilada, pero sí los modelos |

`npm run test:e2e` crea un proyecto con páginas sintéticas y recorre con él la
aplicación real. Antes hay que
instalar los modelos con `init-models` y compilar los dos programas en modo de
depuración:

```console
cargo build --locked -p musubi-cli
npm run tauri -- build --debug --no-bundle
npm run test:e2e
```

El proyecto y las capturas quedan en `target/e2e`.

## Compilar

```console
npm run tauri -- build --debug --no-bundle
npm run tauri -- build --no-bundle
```

El ejecutable queda en `target/debug` o `target/release`, en la raíz del
repositorio. Todavía no hay instalador.
