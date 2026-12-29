// Crea un proyecto sintético con la CLI y recorre con él la aplicación:
//
//   cargo build --locked -p musubi-cli
//   npm run tauri -- build --debug --no-bundle
//   npm run test:e2e [-- <carpeta de capturas>]
//
// Lo que genera queda en `target/e2e`, que se vacía al empezar.
import { spawnSync } from "node:child_process";
import { existsSync, rmSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { writePages } from "./synthetic-pages.mjs";

const scripts = dirname(fileURLToPath(import.meta.url));
const target = resolve(scripts, "../../../target");
const [cli, app] = ["musubi.exe", "musubi-desktop.exe"].map((name) => join(target, "debug", name));
for (const executable of [cli, app]) {
  if (!existsSync(executable)) fail(`Falta ${executable}. La cabecera de este archivo dice cómo compilarlo.`);
}

const work = join(target, "e2e");
rmSync(work, { recursive: true, force: true });
const pages = join(work, "paginas");
const project = join(work, "Prueba_cap01.musubi");
writePages(pages);
// Termina con error porque una página está dañada a propósito.
run(cli, ["run", "--project", project, "--input", pages, "--lang", "ja", "--target", "es-419"]);
if (!existsSync(join(project, "project.sqlite"))) fail("No se creó el proyecto.");

const captures = resolve(process.argv[2] ?? join(work, "capturas"));
process.exit(run(process.execPath, [join(scripts, "e2e.mjs"), app, project, captures]));

function run(command, args) {
  const { status, error } = spawnSync(command, args, { stdio: "inherit" });
  if (error) fail(`No se pudo ejecutar ${command}: ${error.message}`);
  return status ?? 1;
}

function fail(message) {
  console.error(message);
  process.exit(1);
}
