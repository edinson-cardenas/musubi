// Escribe `src/generated/types.ts` con los tipos de Rust. La misma prueba,
// sin la variable, comprueba que el archivo está al día.
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const result = spawnSync(
  "cargo",
  ["test", "--locked", "--quiet", "-p", "musubi-desktop", "generated_types_are_up_to_date"],
  {
    cwd: fileURLToPath(new URL("../src-tauri", import.meta.url)),
    env: { ...process.env, MUSUBI_UPDATE_TYPES: "1" },
    stdio: "inherit",
  },
);
if (result.error) {
  console.error(`No se pudo ejecutar cargo: ${result.error.message}`);
}
process.exit(result.status ?? 1);
