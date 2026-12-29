import { defineConfig } from "vitest/config";

export default defineConfig({
  // Tauri muestra sus errores en la misma consola.
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**"] },
  },
  build: {
    // WebView2 se actualiza con Windows.
    target: "chrome120",
    // Un recurso `data:` no pasaría la política de contenido.
    assetsInlineLimit: 0,
    // Se carga del disco: un solo archivo no es un problema.
    chunkSizeWarningLimit: 1000,
  },
  test: {
    include: ["src/**/*.test.ts"],
  },
});
