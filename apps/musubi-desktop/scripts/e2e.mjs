// Recorre la aplicación real en WebView2 con el protocolo de DevTools. Hace
// falta la compilación de depuración: es la única que lee las variables
// `MUSUBI_DESKTOP_*`, con el puerto, el perfil y las carpetas que se usan sin
// mostrar los selectores. Las de WebView2 no sirven, porque las ignora si se
// ejecuta como administrador, como en la CI.
//
//   node scripts/e2e.mjs <musubi-desktop.exe> <proyecto.musubi> <carpeta de capturas>
//
// El proyecto debe ser nuevo, sin anotar, con al menos dos páginas de unos
// 1500 × 2140 píxeles y otra que no se pudo importar. La prueba lo modifica.
// `test-e2e.mjs` crea uno. Hacen falta los modelos de `init-models`.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  closeSync,
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  openSync,
  readFileSync,
  rmSync,
  writeFileSync,
  writeSync,
} from "node:fs";
import { createServer as createHttpServer } from "node:http";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { isDeepStrictEqual } from "node:util";
import { png } from "./synthetic-pages.mjs";

const [executable, project, output] = process.argv.slice(2);
if (!executable || !project || !output) {
  console.error("Uso: node scripts/e2e.mjs <ejecutable> <proyecto.musubi> <capturas>");
  process.exit(2);
}
mkdirSync(output, { recursive: true });
const ROOT = resolve(import.meta.dirname, "../../..");
const MODELS = join(ROOT, "models/downloads");

const KEYS = {
  Enter: { code: "Enter", windowsVirtualKeyCode: 13, text: "\r" },
  Escape: { code: "Escape", windowsVirtualKeyCode: 27 },
  Delete: { code: "Delete", windowsVirtualKeyCode: 46 },
  Backspace: { code: "Backspace", windowsVirtualKeyCode: 8 },
  PageDown: { code: "PageDown", windowsVirtualKeyCode: 34 },
  PageUp: { code: "PageUp", windowsVirtualKeyCode: 33 },
  End: { code: "End", windowsVirtualKeyCode: 35 },
  ArrowLeft: { code: "ArrowLeft", windowsVirtualKeyCode: 37 },
  ArrowUp: { code: "ArrowUp", windowsVirtualKeyCode: 38 },
  ArrowDown: { code: "ArrowDown", windowsVirtualKeyCode: 40 },
  Tab: { code: "Tab", windowsVirtualKeyCode: 9 },
};
/** La única versión que se escribe a mano. */
const VERSION = readFileSync(new URL("../../../Cargo.toml", import.meta.url), "utf8").match(
  /^version = "(.+)"$/m,
)[1];
/** Texto que se escribe en la aplicación y no puede quedar en su perfil. */
const SECRET = "texto que no se debe perder";
const CONTROL = 2;
const SHIFT = 8;

/** Una ejecución de la aplicación. */
class App {
  /**
   * `recents` es la lista de proyectos que ya había en el perfil. `folders`, lo
   * que contestan los selectores: `project`, `pages` y `destination`. También
   * lleva `models`, la carpeta de los modelos, y `source`, de donde se copian
   * al instalarlos en vez de descargarlos.
   */
  static async start(recents = [], folders = {}) {
    const app = new App();
    const port = await freePort();
    // Un perfil nuevo: nada depende de una caché anterior.
    app.profile = mkdtempSync(join(tmpdir(), "musubi-e2e-"));
    if (recents.length > 0) {
      const projects = recents.map(({ name, ...recent }) => ({
        ...recent,
        path: join(app.profile, `${name}.musubi`),
      }));
      writeFileSync(join(app.profile, "recientes.json"), JSON.stringify({ format: 1, projects }));
    }
    app.process = spawn(resolve(executable), [], {
      env: {
        ...process.env,
        MUSUBI_DESKTOP_PROJECT: folders.project ?? resolve(project),
        ...(folders.pages && { MUSUBI_DESKTOP_PAGES: folders.pages }),
        ...(folders.destination && { MUSUBI_DESKTOP_DESTINATION: folders.destination }),
        ...(folders.models && { MUSUBI_DESKTOP_MODELS: folders.models }),
        ...(folders.source && { MUSUBI_DESKTOP_MODEL_SOURCE: folders.source }),
        MUSUBI_DESKTOP_DEBUG_PORT: port,
        MUSUBI_DESKTOP_PROFILE: app.profile,
      },
      stdio: "inherit",
    });
    app.exited = new Promise((done) => app.process.once("exit", done));
    // El primer arranque de WebView2 en un equipo puede ser lento.
    const target = await until(
      "la ventana",
      async () => {
        const { exitCode } = app.process;
        if (exitCode !== null) return { exitCode };
        const list = await fetch(`http://127.0.0.1:${port}/json`).then((r) => r.json());
        return list.find((entry) => entry.type === "page" && entry.url.includes("tauri.localhost"));
      },
      60_000,
    );
    assert.equal(target.exitCode, undefined, "la aplicación se cerró al arrancar");
    app.socket = new WebSocket(target.webSocketDebuggerUrl);
    await new Promise((done, fail) => {
      app.socket.onopen = done;
      app.socket.onerror = fail;
    });
    app.next = 0;
    app.pending = new Map();
    app.problems = [];
    app.socket.onmessage = ({ data }) => app.receive(JSON.parse(data));
    await app.send("Runtime.enable");
    await app.send("Log.enable");
    await app.until("la interfaz", `!!document.querySelector("#root > *")`);
    return app;
  }

  receive({ id, result, error, method, params }) {
    if (id !== undefined) {
      const { done, fail } = this.pending.get(id);
      this.pending.delete(id);
      return error ? fail(new Error(error.message)) : done(result);
    }
    if (method === "Runtime.exceptionThrown") {
      this.problems.push(params.exceptionDetails.exception?.description ?? "excepción");
    }
    if (method === "Runtime.consoleAPICalled" && ["error", "warning"].includes(params.type)) {
      this.problems.push(params.args.map((arg) => arg.value ?? arg.description).join(" "));
    }
    if (method === "Log.entryAdded" && ["error", "warning"].includes(params.entry.level)) {
      this.problems.push(`${params.entry.text} ${params.entry.url ?? ""}`);
    }
  }

  send(method, params = {}) {
    const id = ++this.next;
    this.socket.send(JSON.stringify({ id, method, params }));
    return new Promise((done, fail) => this.pending.set(id, { done, fail }));
  }

  async evaluate(expression) {
    const { result, exceptionDetails } = await this.send("Runtime.evaluate", {
      expression,
      awaitPromise: true,
      returnByValue: true,
      // Por defecto, DevTools se salta la política de contenido.
      allowUnsafeEvalBlockedByCSP: false,
    });
    if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? expression);
    return result.value;
  }

  until(what, expression, patience) {
    return until(what, () => this.evaluate(expression), patience);
  }

  // -- Entrada ---------------------------------------------------------------

  mouse(type, { x, y }, more = {}) {
    return this.send("Input.dispatchMouseEvent", {
      type,
      x,
      y,
      button: type === "mouseMoved" && !more.buttons ? "none" : "left",
      clickCount: 1,
      ...more,
    });
  }

  async click(at, clickCount = 1) {
    await this.mouse("mouseMoved", at);
    await this.mouse("mousePressed", at, { buttons: 1, clickCount });
    await this.mouse("mouseReleased", at, { clickCount });
  }

  async drag(from, to, steps = 6) {
    await this.mouse("mouseMoved", from);
    await this.mouse("mousePressed", from, { buttons: 1 });
    for (let step = 1; step <= steps; step++) {
      const part = step / steps;
      const at = { x: from.x + (to.x - from.x) * part, y: from.y + (to.y - from.y) * part };
      await this.mouse("mouseMoved", at, { buttons: 1 });
    }
    await this.mouse("mouseReleased", to);
  }

  async key(key, modifiers = 0) {
    const known = KEYS[key] ?? {
      code: /\d/.test(key) ? `Digit${key}` : `Key${key.toUpperCase()}`,
      windowsVirtualKeyCode: key.toUpperCase().charCodeAt(0),
      ...(modifiers === 0 && { text: key }),
    };
    await this.send("Input.dispatchKeyEvent", { type: "keyDown", key, modifiers, ...known });
    await this.send("Input.dispatchKeyEvent", { type: "keyUp", key, modifiers, ...known });
  }

  write(text) {
    return this.send("Input.insertText", { text });
  }

  async press(selector, clickCount = 1) {
    const at = await this.evaluate(`(() => {
      const element = ${selector};
      element.scrollIntoView({ block: "nearest" });
      const box = element.getBoundingClientRect();
      return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    })()`);
    await this.click(at, clickCount);
  }

  async doubleClick(selector) {
    await this.press(selector);
    await this.press(selector, 2);
  }

  button(text) {
    return this.press(
      `[...document.querySelectorAll("button")].find((b) => b.textContent.trim().startsWith(${JSON.stringify(text)}))`,
    );
  }

  /** Posición en la ventana de un punto de la página, según la imagen real. */
  async at(x, y) {
    return this.evaluate(`(() => {
      const image = document.querySelector(".canvas img");
      const box = image.getBoundingClientRect();
      return {
        x: box.x + ${x} * box.width / image.naturalWidth,
        y: box.y + ${y} * box.height / image.naturalHeight,
      };
    })()`);
  }

  async box(x, y, width, height) {
    await this.drag(await this.at(x, y), await this.at(x + width, y + height));
    await this.saved();
  }

  async contour(points) {
    for (const [x, y] of points) await this.click(await this.at(x, y));
    await this.click(await this.at(...points[0]));
    await this.saved();
  }

  // -- Comprobación ----------------------------------------------------------

  /** Entra en la primera página desde la pantalla de Páginas. */
  async enter() {
    await this.until("la pantalla de Páginas", `!!document.querySelector(".overview .tile")`);
    await this.doubleClick(`document.querySelector(".overview .tile")`);
    await this.ready();
  }

  ready() {
    return this.until("la imagen", `!!document.querySelector(".canvas img.ready")`);
  }

  thumbnails() {
    return this.until(
      "las miniaturas de las dos páginas que hay",
      `document.querySelectorAll(".pages .thumbnail.ready").length === 2`,
    );
  }

  /** Hay algo dibujado sobre la página cerca de uno de sus puntos. */
  async painted(x, y) {
    const at = await this.at(x, y);
    return this.evaluate(`[...document.querySelectorAll(".overlay canvas")].some((canvas) => {
      const box = canvas.getBoundingClientRect();
      const scale = canvas.width / box.width;
      const [left, top] = [${at.x} - box.x - 6, ${at.y} - box.y - 6].map((side) => side * scale);
      const { data } = canvas.getContext("2d").getImageData(left, top, 12 * scale, 12 * scale);
      // El relleno de una caja es casi transparente. Un trazo, no.
      return data.some((value, index) => index % 4 === 3 && value > 150);
    })`);
  }

  saved() {
    return this.until("el guardado", `document.querySelector(".saving")?.textContent === "Guardado"`);
  }

  /** Lo que guardó Rust, leído otra vez con el comando de la aplicación. */
  async stored(number) {
    return this.evaluate(`(async () => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const project = await invoke("choose_project");
      return invoke("read_page", { page: project.pages[${number - 1}].id });
    })()`);
  }

  /** La página que se ve, tal como está guardada. */
  current() {
    return this.evaluate(`window.__TAURI_INTERNALS__.invoke("read_page", {
      page: document.querySelector(".canvas img").src.split("/").at(-1),
    })`);
  }

  async capture(name) {
    await sleep(250);
    const { data } = await this.send("Page.captureScreenshot", { format: "png" });
    writeFileSync(join(output, `${name}.png`), Buffer.from(data, "base64"));
  }

  theme(value) {
    return this.send("Emulation.setEmulatedMedia", {
      features: [{ name: "prefers-color-scheme", value }],
    });
  }

  async resize(size) {
    if (size) {
      await this.send("Emulation.setDeviceMetricsOverride", { mobile: false, ...size });
    } else {
      await this.send("Emulation.clearDeviceMetricsOverride");
    }
    await sleep(250);
    if (!size) return;
    // La aplicación se entera del tamaño y de la densidad con un evento.
    await this.until(
      "el tamaño de la ventana",
      `innerWidth === ${size.width} && innerHeight === ${size.height} && devicePixelRatio === ${size.deviceScaleFactor}`,
    );
    await this.evaluate(
      `new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => done(true))))`,
    );
    await this.until(
      "la densidad de la pantalla",
      `(() => {
        const image = document.querySelector(".canvas img");
        if (!image) return true;
        if (!image.naturalWidth) return false;
        const shown = (image.getBoundingClientRect().width * devicePixelRatio) / image.naturalWidth;
        return Math.abs(parseFloat(document.querySelector(".level").textContent) - 100 * shown) <= 1;
      })()`,
    );
  }

  /** Pide cerrar la ventana, como su botón. */
  async requestClose() {
    const close = await this.prepareClose();
    await close();
  }

  /** Lo mismo, a punto para pedirlo en el momento: PowerShell tarda en arrancar. */
  async prepareClose() {
    const script = `
      $window = Get-Process -Id ${this.process.pid}
      [Console]::Out.WriteLine("listo")
      [void][Console]::In.ReadLine()
      [void]$window.CloseMainWindow()`;
    const closer = spawn("powershell", ["-NoProfile", "-Command", script], {
      stdio: ["pipe", "pipe", "inherit"],
    });
    const exited = new Promise((done) => closer.once("exit", done));
    let output = "";
    closer.stdout.on("data", (data) => (output += data));
    try {
      await until("la orden de cerrar", () => output.includes("listo"), SLOW);
    } catch (error) {
      closer.kill();
      throw error;
    }
    return () => {
      closer.stdin.end("\n");
      return exited;
    };
  }

  async stop() {
    this.socket.close();
    if (this.process.exitCode === null) this.process.kill();
    await this.exited;
    const traces = await this.traces();
    // WebView2 tarda un momento en soltar su perfil.
    rmSync(this.profile, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
    assert.deepEqual(traces, [], "el perfil de WebView2 conserva texto del guion");
  }

  /** Archivos del perfil que contienen un texto escrito en la aplicación. */
  async traces() {
    const needles = ["utf8", "utf16le"].map((encoding) => Buffer.from(SECRET, encoding));
    const files = readdirSync(this.profile, { recursive: true, withFileTypes: true })
      .filter((entry) => entry.isFile())
      .map((entry) => join(entry.parentPath, entry.name));
    assert.ok(files.length > 0, "WebView2 no usó el perfil de la prueba");
    const found = [];
    for (const file of files) {
      const content = await until(`la lectura de ${file}`, () => {
        try {
          return { bytes: readFileSync(file) };
        } catch (error) {
          // Al cerrarse, WebView2 borra algunos archivos.
          if (error.code === "ENOENT") return { bytes: Buffer.alloc(0) };
          throw error;
        }
      });
      if (needles.some((needle) => content.bytes.includes(needle))) found.push(file);
    }
    return found;
  }
}

async function until(what, check, patience = 20_000) {
  const limit = Date.now() + patience;
  let last;
  while (Date.now() < limit) {
    try {
      const value = await check();
      if (value) return value;
    } catch (error) {
      last = error;
    }
    await sleep(50);
  }
  throw new Error(`No llegó ${what}${last ? `: ${last.message}` : ""}`);
}

function freePort() {
  return new Promise((done, fail) => {
    const server = createServer();
    server.once("error", fail);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => done(port));
    });
  });
}

const shapes = (page) => ({
  regions: page.regions.map(({ id, kind, geometry, sourceText }) => ({
    id,
    kind,
    geometry,
    sourceText,
  })),
  panels: page.panels,
});
const near = (found, expected) =>
  Object.entries(expected).every(([key, value]) => Math.abs(found[key] - value) <= 2);

const LARGE = { width: 1440, height: 900, deviceScaleFactor: 1 };
const SMALL = { width: 900, height: 560, deviceScaleFactor: 1 };

async function annotate(app) {
  await app.resize(LARGE);
  await app.theme("light");
  const { version } = await app.evaluate(`window.__TAURI_INTERNALS__.invoke("read_home")`);
  assert.equal(version, VERSION, "la aplicación no lleva la versión de Cargo.toml");
  await app.until(
    "la versión",
    `document.querySelector(".version")?.textContent === ${JSON.stringify(`${VERSION} pre-alfa`)}`,
  );
  assert.equal(await app.evaluate(`document.querySelectorAll(".recents li").length`), 0);
  await app.capture("01-inicio-claro");
  await app.theme("dark");
  await app.capture("02-inicio-oscuro");
  await app.theme("light");

  await app.button("Abrir un proyecto");
  await app.enter();
  await app.capture("03-pagina-vacia");

  // Viñetas.
  await app.key("k");
  for (const box of [
    [90, 90, 1320, 630],
    [800, 760, 610, 630],
    [90, 760, 670, 630],
    [90, 1430, 1320, 620],
  ]) {
    await app.box(...box);
  }

  // Una caja y su texto.
  await app.key("m");
  await app.box(1150, 130, 220, 340);
  await app.key("Enter");
  await app.write("先輩、\n遅いですよ！");
  await app.capture("04-escribiendo");
  await app.key("Enter", CONTROL);
  await app.saved();
  await app.key("Escape");

  // Un contorno, al 100 % y con la pantalla al 150 %.
  await app.key("p");
  await app.key("Escape");
  // La emulación solo avisa de la densidad si además cambia el tamaño.
  await app.resize({ width: 1441, height: 901, deviceScaleFactor: 1.5 });
  await app.key("1", CONTROL);
  const center = await app.at(240, 290);
  const canvas = await app.evaluate(
    `(({ x, y, width, height }) => ({ x: x + width / 2, y: y + height / 2 }))(document.querySelector(".canvas").getBoundingClientRect())`,
  );
  await app.send("Input.dispatchMouseEvent", {
    type: "mouseWheel",
    ...canvas,
    deltaX: center.x - canvas.x,
    deltaY: center.y - canvas.y,
  });
  await until("el desplazamiento", async () => {
    const now = await app.at(240, 290);
    return Math.hypot(now.x - center.x, now.y - center.y) > 1;
  });
  const level = `document.querySelector(".level").textContent`;
  assert.equal(await app.evaluate(level), "100 %");
  const size = `document.querySelector(".canvas img").getBoundingClientRect().width * devicePixelRatio`;
  assert.equal(Math.round(await app.evaluate(size)), 1500);
  // Ctrl y la rueda acercan sin mover lo que hay bajo el puntero.
  const under = await app.at(240, 290);
  const wheel = { type: "mouseWheel", ...under, modifiers: CONTROL, deltaX: 0 };
  await app.send("Input.dispatchMouseEvent", { ...wheel, deltaY: -100 });
  await app.until("el zoom", `${level} !== "100 %"`);
  const after = await app.at(240, 290);
  assert.ok(Math.hypot(after.x - under.x, after.y - under.y) < 0.5, "el zoom se desplaza");
  await app.key("1", CONTROL);
  await app.until("el zoom", `${level} === "100 %"`);
  const balloon = Array.from({ length: 12 }, (_, index) => {
    const angle = (index / 12) * 2 * Math.PI;
    return [Math.round(240 + 110 * Math.cos(angle)), Math.round(290 + 140 * Math.sin(angle))];
  });
  for (const [x, y] of balloon.slice(0, 8)) await app.click(await app.at(x, y));
  await app.mouse("mouseMoved", await app.at(...balloon[8]));
  await app.capture("05-contorno-en-curso-150");
  for (const [x, y] of balloon.slice(8)) await app.click(await app.at(x, y));
  await app.key("Enter");
  await app.saved();
  await app.resize(LARGE);
  await app.key("0", CONTROL);

  // Otro que se cruza: avisa, no se pierde y se arregla.
  await app.key("Escape");
  for (const [x, y] of [
    [840, 930],
    [1060, 930],
    [950, 800],
    [950, 1060],
  ]) {
    await app.click(await app.at(x, y));
  }
  await app.key("Enter");
  await app.until("el aviso", `document.querySelector(".message")?.textContent.includes("se cruza")`);
  await app.capture("06-contorno-cruzado");
  await app.key("Backspace");
  await app.key("Backspace");
  await app.click(await app.at(950, 1060));
  await app.key("Enter");
  await app.saved();
  await app.key("v");

  // Mover un vértice, añadir otro y quitarlo.
  await app.drag(await app.at(950, 1060), await app.at(950, 1000));
  await app.saved();
  await app.drag(await app.at(950, 930), await app.at(950, 802));
  await app.saved();
  const corners = async () => (await app.current()).regions.at(-1).geometry.contour;
  const four = await corners();
  assert.equal(four.length, 4);
  assert.ok(near(four[1], { x: 950, y: 802 }), JSON.stringify(four));
  await app.key("Delete");
  await app.saved();
  assert.deepEqual(await corners(), [four[0], four[2], four[3]]);
  await app.key("z", CONTROL);
  await app.saved();
  assert.deepEqual(await corners(), four);

  // Onomatopeya y narración, con su tipo y su texto.
  await app.key("m");
  await app.key("Escape");
  await app.box(160, 790, 530, 245);
  await app.key("4");
  await app.saved();
  await app.key("Enter");
  await app.write("ドンッ");
  await app.key("Escape");
  await app.saved();
  await app.box(130, 1470, 200, 290);
  await app.key("3");
  await app.saved();
  await app.key("Enter");
  await app.write("――その日の朝、駅前にて");
  await app.key("Escape");
  await app.saved();
  await app.box(1120, 1480, 250, 380);
  await app.key("Enter");
  await app.write("約束の時間まであと五分");
  await app.key("Escape");
  await app.saved();
  await app.box(160, 1060, 270, 280);
  await app.key("v");

  // Orden con el teclado y arrastrando.
  const grips = `document.querySelectorAll(".order:not(.square) .grip")`;
  await app.evaluate(`${grips}[4].focus()`);
  await app.key("ArrowUp");
  await app.key("ArrowUp");
  await app.saved();
  const row = (index) =>
    app.evaluate(`(({ x, y, width, height }) => ({ x: x + width / 2, y: y + height / 2 }))(
      ${grips}[${index}].getBoundingClientRect())`);
  const [first, second] = [await row(0), await row(1)];
  await app.drag(first, { x: second.x, y: second.y + 4 });
  await app.saved();
  await app.capture("07-pagina-anotada-claro");
  await app.theme("dark");
  await app.capture("08-pagina-anotada-oscuro");

  // Con una ventana pequeña.
  await app.resize(SMALL);
  await app.press(`document.querySelectorAll(".order:not(.square) .row")[0]`);
  await app.capture("09-ventana-pequena-oscuro");
  await app.theme("light");
  await app.capture("10-ventana-pequena-claro");
  await app.key("Escape");
  await app.press(`document.querySelectorAll(".order.square .row")[1]`);
  await app.capture("11-vineta-seleccionada");
  await app.resize(LARGE);

  // Un texto a medio escribir se guarda al cambiar de página.
  await app.press(`document.querySelectorAll(".order:not(.square) .row")[2]`);
  await app.evaluate(`document.querySelector("textarea").focus()`);
  await app.evaluate(`document.querySelector("textarea").select()`);
  await app.write("また、ですか");
  await app.press(`document.querySelectorAll(".pages li button")[1]`);
  await app.until("la página 2", `document.querySelector(".stepper output").textContent.startsWith("2 ")`);
  await app.ready();
  await app.capture("12-pagina-2");
  await app.key("PageUp");
  await app.until("la página 1", `document.querySelector(".stepper output").textContent.startsWith("1 ")`);
  await app.ready();
  const texts = await app.evaluate(
    `[...document.querySelectorAll(".order:not(.square) .summary")].map((row) => row.textContent)`,
  );
  assert.ok(texts.includes("また、ですか"), texts.join(" | "));
  return texts;
}

/** Mueve y cambia con el ratón lo que ya existe. Lo deja como estaba. */
async function adjust(app) {
  const initial = shapes(await app.current());
  const step = async (key, modifiers) => {
    await app.key(key, modifiers);
    await app.saved();
  };
  const regionAt = async (index) => (await app.current()).regions[index];
  const index = initial.regions.findIndex(({ geometry }) => near(geometry.bbox, { x: 160, y: 1060 }));
  const { bbox } = initial.regions[index].geometry;
  await app.key("v");
  await app.press(`document.querySelectorAll(".order:not(.square) .row")[${index}]`);

  // Mover y cambiar de tamaño, con deshacer y rehacer.
  await app.drag(await app.at(295, 1200), await app.at(375, 1160));
  await app.saved();
  const moved = (await regionAt(index)).geometry.bbox;
  assert.ok(near(moved, { ...bbox, x: bbox.x + 80, y: bbox.y - 40 }), JSON.stringify(moved));
  assert.equal(moved.width, bbox.width);
  await app.drag(
    await app.at(moved.x + moved.width, moved.y + moved.height),
    await app.at(moved.x + moved.width - 60, moved.y + moved.height + 30),
  );
  await app.saved();
  const resized = (await regionAt(index)).geometry.bbox;
  assert.ok(
    near(resized, { ...moved, width: moved.width - 60, height: moved.height + 30 }),
    JSON.stringify(resized),
  );
  assert.deepEqual([resized.x, resized.y], [moved.x, moved.y]);
  await step("z", CONTROL);
  await step("z", CONTROL);
  assert.deepEqual(shapes(await app.current()), initial);
  await step("z", CONTROL | SHIFT);
  assert.deepEqual((await regionAt(index)).geometry.bbox, moved);
  await step("z", CONTROL);

  // Un contorno sobre una caja seleccionada la sustituye, sin crear otra.
  await app.press(`document.querySelectorAll(".order:not(.square) .row")[${index}]`);
  await app.key("p");
  await app.contour([
    [180, 1090],
    [410, 1100],
    [300, 1320],
  ]);
  const outlined = shapes(await app.current());
  assert.equal(outlined.regions.length, initial.regions.length);
  assert.equal(outlined.regions[index].id, initial.regions[index].id);
  assert.equal(outlined.regions[index].geometry.contour.length, 3);
  assert.ok(near(outlined.regions[index].geometry.contour[2], { x: 300, y: 1320 }));
  await app.key("v");
  await step("z", CONTROL);

  // Sin texto a propósito no es lo mismo que sin escribir.
  const blank = initial.regions.findIndex(({ sourceText }) => sourceText.state === "unset");
  await app.press(`document.querySelectorAll(".order:not(.square) .row")[${blank}]`);
  await app.button("No tiene texto");
  await app.saved();
  assert.deepEqual((await regionAt(blank)).sourceText, { state: "cleared" });
  await app.until("el estado", `document.querySelector(".under").textContent.includes("Sin texto")`);
  await app.key("Escape");
  await step("z", CONTROL);

  // Borrar un texto ya escrito también lo deja sin texto a propósito.
  const written = initial.regions.findIndex(({ sourceText }) => sourceText.state === "set");
  await app.press(`document.querySelectorAll(".order:not(.square) .row")[${written}]`);
  await app.evaluate(`document.querySelector("textarea").focus()`);
  await app.evaluate(`document.querySelector("textarea").select()`);
  await app.key("Backspace");
  await app.key("Escape");
  await app.saved();
  assert.deepEqual((await regionAt(written)).sourceText, { state: "cleared" });
  await app.key("Escape");
  await step("z", CONTROL);

  // Deshacer con el botón entrega antes lo que se está escribiendo.
  await app.press(`document.querySelectorAll(".order:not(.square) .row")[${blank}]`);
  await app.evaluate(`document.querySelector("textarea").focus()`);
  await app.write("a medias");
  await app.press(`document.querySelector('button[aria-label^="Deshacer"]')`);
  await app.saved();
  assert.deepEqual(shapes(await app.current()), initial);
  await app.key("Escape");
  await step("z", CONTROL | SHIFT);
  assert.deepEqual((await regionAt(blank)).sourceText, { state: "set", text: "a medias" });
  await step("z", CONTROL);

  // Mover y quitar una viñeta. Hacia arriba: si baja, Rust la ordena después
  // de su vecina.
  await app.press(`document.querySelectorAll(".order.square .row")[1]`);
  await app.drag(await app.at(1250, 1250), await app.at(1220, 1230));
  await app.saved();
  const panels = async () => (await app.current()).panels;
  const panel = initial.panels[1];
  const { x, y } = panel.geometry.bbox;
  const shifted = (await panels())[1];
  assert.equal(shifted.id, panel.id);
  assert.ok(
    near(shifted.geometry.bbox, { ...panel.geometry.bbox, x: x - 30, y: y - 20 }),
    JSON.stringify([panel, shifted]),
  );
  await app.key("Delete");
  await app.saved();
  assert.deepEqual(
    (await panels()).map(({ id }) => id),
    [0, 2, 3].map((kept) => initial.panels[kept].id),
  );
  await step("z", CONTROL);
  await step("z", CONTROL);
  assert.deepEqual(shapes(await app.current()), initial);
  await app.key("Escape");
}

/** Elige qué se ve de la página, sin cambiar nada en ella. */
async function look(app) {
  const initial = shapes(await app.current());
  await app.thumbnails();
  const { regions } = await app.current();
  const read = regions.filter(({ kind }) => kind !== "ignore");
  const missing = read.filter(({ sourceText }) => sourceText.state === "unset").length;
  assert.equal(
    await app.evaluate(`document.querySelector(".texts").textContent`),
    `Faltan ${missing} de ${read.length} textos`,
  );
  assert.deepEqual(
    await app.evaluate(`[...document.querySelectorAll(".pages .state")].map((state) => state.textContent)`),
    [`${regions.length} regiones`, "sin marcar"],
  );
  const inside = await app.evaluate(`[...document.querySelectorAll(".pages .thumbnail")].map((canvas) => {
    // Su contenido no se puede leer: es de otro origen. Su tamaño dice si se dibujó.
    return [canvas.width, canvas.height];
  })`);
  assert.deepEqual(inside, [
    [208, 297],
    [208, 297],
  ]);

  const toggle = (name) => app.press(
    `[...document.querySelectorAll(".layers button")].find((b) => b.textContent === ${JSON.stringify(name)})`,
  );
  const region = `document.querySelector(".order:not(.square) [data-selected]")`;
  const panel = `document.querySelector(".order.square [data-selected]")`;
  const balloon = await app.at(1260, 300);
  await app.key("v");
  await app.click(balloon);
  await app.until("el globo elegido", `!!${region}`);
  // Sin cajas, en el mismo sitio se elige la viñeta. Sin viñetas, nada.
  await app.key("Escape");
  await toggle("Cajas");
  await app.click(balloon);
  await app.until("la viñeta elegida", `!!${panel} && !${region}`);
  await app.key("Escape");
  await toggle("Viñetas");
  await app.click(balloon);
  assert.equal(await app.evaluate(`!!${panel} || !!${region}`), false);
  await app.capture("21-solo-el-orden");
  // Para marcar otra hay que ver las que ya están.
  await app.key("m");
  await app.key("v");
  await app.click(balloon);
  await app.until("el globo elegido", `!!${region}`);
  await toggle("Viñetas");

  // Lo que se dibuja con cada capa: el borde del globo 2, el de la viñeta 1 y
  // el centro entre los globos 1 y 2, por donde pasa el recorrido.
  await app.key("Escape");
  const drawn = async () => {
    const [box, panel, path] = [
      await app.painted(1150, 300),
      await app.painted(700, 90),
      await app.painted(700, 295),
    ];
    return { box, panel, path };
  };
  const seen = (what, expected) =>
    until(what, async () => isDeepStrictEqual(await drawn(), expected));
  await seen("todas las capas", { box: true, panel: true, path: true });
  await toggle("Orden");
  await seen("cajas y viñetas", { box: true, panel: true, path: false });
  await toggle("Cajas");
  await seen("solo las viñetas", { box: false, panel: true, path: false });
  await toggle("Viñetas");
  await seen("ninguna capa", { box: false, panel: false, path: false });
  await toggle("Cajas");
  await seen("solo las cajas", { box: true, panel: false, path: false });
  await toggle("Orden");
  await toggle("Viñetas");
  await app.click(balloon);

  // Sin paneles queda todo el ancho, y escribir los devuelve.
  const width = `document.querySelector(".canvas").getBoundingClientRect().width`;
  const before = await app.evaluate(width);
  await app.key("f");
  await app.until("la página a lo ancho", `${width} > ${before + 400}`);
  await app.capture("22-sin-paneles");
  await app.key("Enter");
  await app.until("el texto", `document.activeElement === document.querySelector("textarea")`);
  assert.equal(await app.evaluate(width), before);
  // El foco no se queda en un panel que ya no se ve.
  await app.key("Escape");
  await app.evaluate(`document.querySelector(".pages button").focus()`);
  await app.key("f");
  await app.until("el foco en la página", `document.activeElement.matches(".canvas")`);
  await app.key("f");
  await app.until("los paneles", `${width} === ${before}`);
  await app.key("Escape");
  await app.key("Escape");
  await app.saved();
  assert.deepEqual(shapes(await app.current()), initial);
}

/** La ruta copiada lleva a la imagen exacta de la página que se ve. */
async function copyPath(app) {
  const { id, number } = await app.current();
  assert.equal(await app.evaluate(`document.querySelector(".page-id code").textContent`), id);
  const button = "Copiar ruta de la imagen";
  const copied = `Copiada la ruta de la imagen de la página ${number}.`;
  await refusesToCopy(app, button, copied);
  const path = await copies(app, button, copied);
  assert.ok(path.includes(id), path);
  assert.match(path, /^[A-Z]:\\/i);
  const hash = createHash("sha256").update(readFileSync(path)).digest("hex");
  assert.equal(basename(path), hash);
}

const CLIPBOARD_BUSY = "No se copió: otro programa está usando el portapapeles.";

/** Arrancar PowerShell puede ser lento en la CI. */
const SLOW = 60_000;

/** Con el portapapeles ocupado, no dice que ha copiado lo que no copió. */
async function refusesToCopy(app, button, copied) {
  const before = "lo que ya había en el portapapeles";
  await until("el texto de partida", () => {
    powershell(`Set-Clipboard '${before}'`);
    return readClipboard() === before;
  }, SLOW);
  const release = await holdClipboard();
  try {
    await app.button(button);
    await app.until("el aviso de que no se copió", shows(CLIPBOARD_BUSY));
    assert.equal(await app.evaluate(shows(copied)), false);
  } finally {
    await release();
  }
  assert.equal(await until("el portapapeles", readClipboard, SLOW), before);
}

/** Pulsa `button` y devuelve lo que quedó en el portapapeles. */
async function copies(app, button, copied) {
  await app.button(button);
  await until("el aviso de la copia", async () => {
    if (await app.evaluate(shows(copied))) return true;
    // Otro programa puede tenerlo ocupado más de lo que espera la aplicación.
    if (await app.evaluate(shows(CLIPBOARD_BUSY))) await app.button(button);
    return false;
  });
  await until("lo copiado sin historial ni nube", () => {
    const formats = powershell(
      "Add-Type -AssemblyName System.Windows.Forms; [Windows.Forms.Clipboard]::GetDataObject().GetFormats()",
    );
    return ["CanIncludeInClipboardHistory", "CanUploadToCloudClipboard"].every((format) =>
      formats?.includes(format),
    );
  }, SLOW);
  return until("el portapapeles", readClipboard, SLOW);
}

const shows = (text) => `document.body.textContent.includes(${JSON.stringify(text)})`;

function powershell(command) {
  return spawnSync("powershell", ["-NoProfile", "-Command", command], {
    encoding: "utf8",
    timeout: 10_000,
  }).stdout;
}

const readClipboard = () =>
  powershell("[Console]::OutputEncoding = [Text.Encoding]::UTF8; Get-Clipboard -Raw")?.trim();

/**
 * Ocupa el portapapeles desde otro proceso. Devuelve cómo soltarlo. Necesita una
 * ventana: si se abre sin ella, Windows deja que otro también lo abra.
 */
async function holdClipboard() {
  const script = `
    $ProgressPreference = "SilentlyContinue"
    $user32 = Add-Type -PassThru -Namespace Musubi -Name User32 -MemberDefinition '
      [DllImport("user32.dll")] public static extern bool OpenClipboard(IntPtr window);
      [DllImport("user32.dll")] public static extern bool CloseClipboard();'
    Add-Type -AssemblyName System.Windows.Forms
    $window = New-Object Windows.Forms.Form
    while (-not $user32::OpenClipboard($window.Handle)) { Start-Sleep -Milliseconds 5 }
    [Console]::Out.WriteLine("ocupado")
    [void][Console]::In.ReadLine()
    [void]$user32::CloseClipboard()`;
  const encoded = Buffer.from(script, "utf16le").toString("base64");
  const holder = spawn("powershell", ["-NoProfile", "-EncodedCommand", encoded], {
    stdio: ["pipe", "pipe", "inherit"],
  });
  const exited = new Promise((done) => holder.once("exit", done));
  let output = "";
  holder.stdout.on("data", (data) => (output += data));
  try {
    await until("el portapapeles ocupado", () => output.includes("ocupado"), SLOW);
  } catch (error) {
    holder.kill();
    throw error;
  }
  return () => {
    holder.stdin.end("\n");
    return exited;
  };
}

/**
 * Un cambio se guarda, pero no se puede volver a leer la página, mientras se
 * escribe en otro campo. Se simula entre la interfaz y Rust.
 */
async function unreadable(app) {
  const initial = shapes(await app.current());
  await app.evaluate(`(() => {
    const fetch = window.fetch;
    const answer = (result, body) =>
      new Response(JSON.stringify(body), {
        headers: { "Content-Type": "application/json", "Tauri-Response": result },
      });
    const error = { code: "storage", message: "No se pudo leer el proyecto.", hint: null };
    window.readable = () => (window.fetch = fetch);
    window.fetch = async (url, options) => {
      if (String(url).endsWith("/read_page")) return answer("error", error);
      const response = await fetch(url, options);
      if (!String(url).endsWith("/edit_page")) return response;
      const result = await response.json();
      await new Promise((done) => setTimeout(done, 700));
      return answer("ok", { ...result, page: null });
    };
  })()`);
  await app.press(`document.querySelectorAll(".order:not(.square) .row")[0]`);
  await app.key("2");
  await app.evaluate(`document.querySelector("textarea").focus()`);
  await app.write("sin releer");
  const button = `[...document.querySelectorAll(".message button")].find((b) => b.textContent === "Volver a leerla")`;
  await app.until("el aviso", `!!${button}`);
  // El foco y lo escrito siguen donde estaban, y se puede seguir.
  assert.equal(await app.evaluate(`document.activeElement.value`), "sin releer");
  await app.write("…");
  await app.capture("17-guardado-sin-releer");
  await app.key("Enter", CONTROL);
  await app.until("la espera", `!!document.querySelector(".saving.failed")`);
  await app.evaluate(`window.readable()`);
  await app.press(button);
  await app.saved();
  const [changed] = (await app.current()).regions;
  assert.equal(changed.kind, "thoughtBubble");
  assert.deepEqual(changed.sourceText, { state: "set", text: "sin releer…" });
  await app.key("Escape");
  for (let step = 0; step < 2; step++) {
    await app.key("z", CONTROL);
    await app.saved();
  }
  assert.deepEqual(shapes(await app.current()), initial);
  await app.key("Escape");
}

/** Escribe en la primera región y, antes de guardar, otro programa cambia la página. */
async function outdate(app) {
  await app.press(`document.querySelectorAll(".order:not(.square) .row")[0]`);
  await app.evaluate(`document.querySelector("textarea").focus()`);
  await app.evaluate(`document.querySelector("textarea").select()`);
  await app.write(SECRET);
  await app.evaluate(`(async () => {
    const invoke = window.__TAURI_INTERNALS__.invoke;
    const current = document.querySelector(".canvas img").src.split("/").at(-1);
    const page = await invoke("read_page", { page: current });
    const bbox = { x: 1300, y: 1950, width: 60, height: 60 };
    const edit = { type: "createRegion", kind: "ignore", shape: { type: "box", bbox } };
    await invoke("edit_page", { request: { page: page.id, seen: page.revisions, edit } });
  })()`);
  await app.key("Enter", CONTROL);
  await app.until("el conflicto", `!!document.querySelector(".saving.failed")`);
}

async function conflict(app) {
  await outdate(app);
  const shown = await app.evaluate(`document.querySelector("textarea").value`);
  assert.equal(shown, SECRET);
  await app.capture("13-revision-obsoleta");
  await refusesToCopy(app, "Copiar el texto", "Copiado");
  assert.equal(await copies(app, "Copiar el texto", "Copiado"), SECRET);
  await app.theme("dark");
  await app.capture("14-revision-obsoleta-oscuro");
  await app.press(`document.querySelectorAll(".pages li button")[1]`);
  await app.until("la pregunta", `!!document.querySelector("dialog[open]")`);
  await app.capture("15-cambio-sin-guardar");
  await app.button("Volver");
  // Volver al Inicio también pregunta antes de perderlo.
  await app.press(`document.querySelector('[aria-label="Volver al Inicio"]')`);
  await app.until("la pregunta", `!!document.querySelector("dialog[open]")`);
  await app.button("Volver");
  await app.until("el editor", `!document.querySelector("dialog[open]")`);
  assert.equal(await app.evaluate(`!!document.querySelector(".editor .saving.failed")`), true);
  await app.theme("light");
  await app.button("Guardar mi cambio");
  await app.saved();
  await app.key("z", CONTROL);
  await app.saved();

  // En la página 2, se sale sin guardarlo.
  await app.press(`document.querySelectorAll(".pages li button")[1]`);
  await app.until("la página 2", `document.querySelector(".stepper output").textContent.startsWith("2 ")`);
  await app.ready();
  await app.key("m");
  await app.box(200, 200, 300, 300);
  await app.key("v");
  await outdate(app);
  await app.press(`document.querySelectorAll(".pages li button")[0]`);
  await app.until("la pregunta", `!!document.querySelector("dialog[open]")`);
  await app.button("Seguir sin guardarlo");
  await app.until("la página 1", `document.querySelector(".stepper output").textContent.startsWith("1 ")`);
  await app.ready();
  await app.saved();
  const second = shapes(await app.stored(2));
  assert.deepEqual(
    second.regions.map(({ kind, sourceText }) => [kind, sourceText.state]),
    [
      ["dialogueBubble", "unset"],
      ["ignore", "unset"],
    ],
  );
}

/** Servidor que acepta a cualquiera y cuenta lo que se le pide. */
async function openServer() {
  const requests = [];
  const image = png(8, 8, () => 0);
  const server = createHttpServer((request, response) => {
    requests.push({ url: request.url, ...request.headers });
    response.writeHead(200, { "Content-Type": "image/png", "Access-Control-Allow-Origin": "*" });
    response.end(image);
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const url = `http://127.0.0.1:${server.address().port}/imagen.png`;
  // El servidor funciona: si después no recibe nada, es que se impidió.
  const response = await fetch(url);
  assert.deepEqual(Buffer.from(await response.arrayBuffer()), image);
  assert.equal(requests.splice(0).length, 1);
  return { url, requests, close: () => server.close() };
}

/** Lo que el protocolo de imágenes y la política de contenido no permiten. */
async function security(app) {
  const outside = await openServer();
  const url = JSON.stringify(outside.url);
  const image = await app.evaluate(`document.querySelector(".canvas img").src`);
  const load = (url) =>
    app.evaluate(`new Promise((done) => {
      const image = new Image();
      image.onload = () => done(true);
      image.onerror = () => done(false);
      image.src = ${JSON.stringify(url)};
    })`);
  assert.equal(await load(image), true);
  // Quien lo impide es la política, no solo que WebView2 esté sin red.
  await app.evaluate(`(() => {
    window.violations = [];
    document.addEventListener("securitypolicyviolation", ({ effectiveDirective, blockedURI }) =>
      window.violations.push([effectiveDirective, blockedURI]));
  })()`);
  const base = image.slice(0, image.lastIndexOf("/"));
  for (const other of [
    `${base}/01ARZ3NDEKTSV4RRFFQ69G5FAV`,
    `${base}/../project.sqlite`,
    `${image}?x=1`,
    image.replace(/\/\d+\//, "/999/"),
    outside.url,
  ]) {
    assert.equal(await load(other), false, other);
  }
  const blocked = await app.evaluate(`(async () => {
    const results = {};
    try { new Function("return 1")(); results.eval = false; } catch { results.eval = true; }
    try { await fetch(${url} + "?fetch"); results.fetch = false; } catch { results.fetch = true; }
    results.global = window.__TAURI__ === undefined;
    const denied = (command, args) =>
      window.__TAURI_INTERNALS__.invoke(command, args).then(() => false, () => true);
    results.dialog = await denied("plugin:dialog|open", { options: {} });
    results.window = await denied("plugin:window|set_title", { title: "x" });
    const before = location.href;
    location.href = ${url} + "?navegar";
    await new Promise((done) => setTimeout(done, 500));
    results.navigation = location.href === before;
    results.popup = window.open(${url} + "?abrir") === null;
    return results;
  })()`);
  for (const [name, value] of Object.entries(blocked)) assert.equal(value, true, name);
  const violations = await app.evaluate(`window.violations`);
  for (const expected of [
    ["img-src", outside.url],
    ["connect-src", `${outside.url}?fetch`],
  ]) {
    const seen = violations.some((other) => String(other) === String(expected));
    assert.ok(seen, `la política no impidió ${expected}: ${JSON.stringify(violations)}`);
  }
  await sleep(500);
  assert.deepEqual(outside.requests, [], "la interfaz llegó a la red");
  outside.close();
}

const first = await App.start();
let saved;
try {
  const texts = await annotate(first);
  console.log(`Anotada: ${texts.join(" | ")}`);
  await adjust(first);
  await look(first);
  await copyPath(first);
  await unreadable(first);
  await conflict(first);
  assert.deepEqual(first.problems, []);
  await security(first);
  saved = shapes(await first.stored(1));
  // Las nuevas entran de arriba abajo y, a la misma altura, de derecha a izquierda,
  // aunque la de la izquierda empiece un poco más arriba. Después, el teclado subió la
  // quinta dos puestos y el ratón bajó la primera uno.
  assert.deepEqual(
    saved.regions.map(({ kind, geometry: { bbox } }) => [kind, bbox.x, bbox.y]),
    [
      ["dialogueBubble", 130, 150],
      ["dialogueBubble", 1150, 130],
      ["dialogueBubble", 160, 1060],
      ["dialogueBubble", 840, 802],
      ["sfxFloating", 160, 790],
      ["dialogueBubble", 1120, 1480],
      ["narrationBox", 130, 1470],
      ["ignore", 1300, 1950],
    ],
  );
  assert.deepEqual(saved.regions[3].geometry.contour, [
    { x: 840, y: 930 },
    { x: 950, y: 802 },
    { x: 1060, y: 930 },
    { x: 950, y: 1000 },
  ]);

  // Cerrar la ventana con un texto a medio escribir también lo guarda.
  await first.press(`document.querySelector('[aria-label="Volver al Inicio"]')`);
  await first.until("el proyecto reciente", `!!document.querySelector(".recents .open:enabled")`);
  assert.equal(await first.evaluate(`document.querySelectorAll(".recents li").length`), 1);
  await first.capture("18-inicio-con-reciente");
  await first.resize(SMALL);
  await first.theme("dark");
  await first.capture("19-inicio-pequeno-oscuro");
  await first.theme("light");
  await first.resize(LARGE);
  await first.press(`document.querySelector(".recents .open")`);
  // Como falta una página, se entra por Páginas aunque ya se haya empezado.
  await first.enter();
  await first.thumbnails();

  // Con una pregunta abierta, insistir en cerrar ni cierra ni la repite.
  await first.key("p");
  await first.click(await first.at(1160, 1950));
  await first.requestClose();
  await first.until("la pregunta", `!!document.querySelector("dialog[open]")`);
  await sleep(6000);
  await first.requestClose();
  await sleep(500);
  assert.equal(first.process.exitCode, null, "se cerró con la pregunta abierta");
  assert.equal(await first.evaluate(`document.querySelectorAll("dialog[open]").length`), 1);
  await first.key("Escape");
  await first.until("el lienzo", `!document.querySelector("dialog[open], [inert]")`);
  await first.key("Escape");
  await first.key("v");

  await first.press(`document.querySelectorAll(".order:not(.square) .row")[0]`);
  await first.evaluate(`document.querySelector("textarea").focus()`);
  await first.write("　（終）");
  await first.requestClose();
  const closed = await Promise.race([first.exited.then(() => true), sleep(15_000, false)]);
  assert.equal(closed, true, "la ventana no se cerró");
} catch (error) {
  await first.capture("error").catch(() => {});
  throw error;
} finally {
  await first.stop();
}

// Un reciente que ya no existe, además del que se va a abrir.
const MOVED = { id: 7, name: "cap99", language: "ja", pages: 3 };
const second = await App.start([MOVED]);
try {
  await second.resize(LARGE);
  await second.button("Abrir un proyecto");
  await second.enter();
  await second.capture("16-reabierta");
  const reopened = shapes(await second.stored(1));
  const [last] = reopened.regions;
  const [before] = saved.regions;
  assert.equal(last.sourceText.text.replace("　（終）", ""), before.sourceText.text ?? "");
  assert.ok(last.sourceText.text.includes("（終）"), "se perdió el texto al cerrar");
  last.sourceText = before.sourceText;
  assert.deepEqual(reopened, saved);
  const caja = reopened.regions.find(({ sourceText }) => sourceText.text?.startsWith("先輩"));
  assert.ok(near(caja.geometry.bbox, { x: 1150, y: 130, width: 220, height: 340 }));
  const globo = reopened.regions.find(({ geometry }) => geometry.contour?.length === 12);
  assert.ok(near(globo.geometry.bbox, { x: 130, y: 150, width: 220, height: 280 }));
  // El último cambio se puede deshacer después de reabrir.
  await second.evaluate(`location.reload()`).catch(() => {});
  const names = `[...document.querySelectorAll(".recents .name")].map((name) => name.textContent).join()`;
  const name = basename(project, ".musubi");
  await second.until("los dos recientes", `${names} === ${JSON.stringify(`${name},cap99`)}`);
  // `MUSUBI_DESKTOP_PROJECT` solo responde al selector: aquí se abre el pulsado.
  await second.press(`document.querySelectorAll(".recents .open")[1]`);
  await second.until(
    "el aviso de que se movió",
    `document.querySelector("[role=alert]").textContent.includes("ya no está donde estaba")`,
  );
  await second.capture("20-inicio-reciente-movido");
  await second.press(`document.querySelector('[aria-label="Quitar cap99 de la lista"]')`);
  await second.until("un solo reciente", `${names} === ${JSON.stringify(name)}`);
  assert.equal(await second.evaluate(`document.querySelector("[role=alert]").textContent`), "");
  await second.button("Abrir un proyecto");
  await second.enter();
  await second.key("z", CONTROL);
  await second.saved();
  assert.deepEqual(shapes(await second.stored(1)), saved);
  assert.deepEqual(second.problems, []);
  console.log(
    `Reabierta igual: ${saved.regions.length} regiones y ${saved.panels.length} viñetas, con el mismo orden e ID.`,
  );
} catch (error) {
  await second.capture("error").catch(() => {});
  throw error;
} finally {
  await second.stop();
}

/** Crea un proyecto con una página dañada, la sustituye y lo completa. */
async function create(app, { pages, destination }) {
  const text = (selector) => app.evaluate(`document.querySelector(${JSON.stringify(selector)})?.textContent`);
  const tiles = `[...document.querySelectorAll(".overview .tile")]`;
  await app.resize(LARGE);
  await app.theme("light");
  await app.key("n", CONTROL);
  await app.until("el formulario", `!!document.querySelector(".new-project")`);
  assert.ok((await text(".new-project .value")).startsWith(`${basename(pages)}, 4 imágenes`));
  // El nombre propuesto está elegido: al escribir se sustituye.
  await app.write("con/barra");
  await app.press(`document.querySelector('[aria-label="Cambiar dónde se guarda"]')`);
  await app.until("el destino", `document.querySelector(".new-project").textContent.includes(${JSON.stringify(basename(destination))})`);
  assert.equal(await app.evaluate(`document.querySelector(".new-project input").value`), "con/barra");
  await app.button("Inglés");
  await app.button("Crear el proyecto");
  await app.until("el aviso del nombre", `document.querySelector(".new-project [role=alert]").textContent.includes("no puede llevar")`);
  assert.deepEqual(readdirSync(destination), []);
  await app.capture("23-proyecto-nuevo-con-error");
  await app.evaluate(`document.querySelector(".new-project input").select()`);
  await app.write("cap02");
  await app.capture("24-proyecto-nuevo");
  await app.key("Enter");

  await app.until("las páginas", `${tiles}.length === 4`);
  assert.deepEqual(readdirSync(destination).sort(), ["cap02.musubi", "cap02.series.sqlite"]);
  const drawn = (count) =>
    app.until("las miniaturas", `document.querySelectorAll(".overview .thumbnail.ready").length === ${count}`);
  await drawn(3);
  const pending = await text(".pending");
  assert.ok(pending.includes("Falta una página.") && pending.includes("Página 2: 002.png"), pending);
  await app.capture("25-paginas-falta-una");
  await app.theme("dark");
  await app.capture("26-paginas-oscuro");
  await app.theme("light");

  // Con otra página cambiada no se importa nada.
  const original = readFileSync(join(pages, "001.png"));
  writeFileSync(join(pages, "001.png"), readFileSync(join(pages, "003.png")));
  await app.button("Completar la importación");
  await app.until("el aviso", `document.querySelector(".pending").textContent.includes("no es la que ya estaba")`);
  assert.ok((await text(".pending")).includes("Página 1: 001.png"));
  writeFileSync(join(pages, "001.png"), original);
  writeFileSync(join(pages, "002.png"), readFileSync(join(pages, "003.png")));
  await app.button("Completar la importación");
  await app.until("todas las páginas", `!document.querySelector(".tile.missing, .pending")`);
  await drawn(4);
  await app.capture("27-paginas-completas");

  // Las flechas eligen y el deslizador cambia cuántas caben.
  await app.evaluate(`document.querySelector(".tile[aria-pressed=true]").focus()`);
  const chosen = `${tiles}.findIndex((tile) => tile.getAttribute("aria-pressed") === "true")`;
  await app.key("End");
  await app.key("ArrowLeft");
  assert.equal(await app.evaluate(chosen), 2);
  assert.equal(await app.evaluate(`document.activeElement === ${tiles}[2]`), true);
  const width = `${tiles}[0].getBoundingClientRect().width`;
  const before = await app.evaluate(width);
  await app.evaluate(`document.querySelector(".tile-size input").focus()`);
  await app.key("End");
  await app.until("miniaturas mayores", `${width} > ${before + 40}`);
  // Un clic elige. Intro abre, y al volver se conserva dónde se estaba.
  await app.press(`${tiles}[1]`);
  assert.equal(await app.evaluate(`!!document.querySelector(".overview")`), true);
  await app.key("Enter");
  await app.ready();
  assert.equal((await app.current()).number, 2);
  assert.equal(await app.evaluate(`document.activeElement.matches(".canvas")`), true);
  await app.key("m");
  await app.box(200, 200, 300, 300);
  // Un contorno a medias se pregunta antes de salir.
  await app.key("p");
  await app.click(await app.at(700, 700));
  await app.press(`document.querySelector(".path button")`);
  await app.until("la pregunta", `!!document.querySelector("dialog[open]")`);
  await app.button("Descartarlo");
  await app.until("Páginas", `!!document.querySelector(".overview")`);
  assert.equal(await app.evaluate(chosen), 1);
  assert.ok((await app.evaluate(`${tiles}[1].textContent`)).includes("1 región"));
  // Las teclas de Globos no hacen nada aquí.
  await app.key("z", CONTROL);
  await app.key("Delete");
  await app.press(`document.querySelectorAll(".path button")[1]`);
  await app.ready();
  assert.equal((await app.current()).regions.length, 1);
  await app.press(`document.querySelector('[aria-label="Volver al Inicio"]')`);
  await app.until("el reciente", `document.querySelector(".recents .name")?.textContent === "cap02"`);
}

/** Cancela una importación larga y cierra la ventana durante la siguiente. */
async function interrupt(app, { count }) {
  await app.resize(LARGE);
  const settled = `Number(document.querySelector(".working [role=status]")?.textContent.match(/^(\\d+) de/)?.[1] ?? 0)`;
  await app.button("Nuevo proyecto");
  await app.until("el formulario", `!!document.querySelector(".new-project")`);
  await app.key("Enter");
  await app.until("el avance", `${settled} > 0`);
  // El avance ocupa el lugar del formulario.
  assert.equal(await app.evaluate(`document.querySelectorAll("dialog").length`), 1);
  await app.capture("28-importando");
  // Repetir Esc no cierra la ventana mientras termina la página en curso.
  await app.key("Escape");
  await app.key("Escape");
  await app.key("Escape");
  assert.equal(await app.evaluate(`!!document.querySelector("dialog[open], .overview")`), true);
  await app.until("Páginas", `!!document.querySelector(".overview")`);
  const missing = `document.querySelectorAll(".tile.missing").length`;
  const left = await app.evaluate(missing);
  assert.ok(left > 0 && left < count, `quedaron ${left} de ${count}`);
  await app.capture("29-importacion-cancelada");
  await app.button("Completar la importación");
  await app.until("el avance", `${settled} > ${count - left}`);
  await app.requestClose();
  const closed = await Promise.race([app.exited.then(() => true), sleep(15_000, false)]);
  assert.equal(closed, true, "la ventana no se cerró");
  return left;
}

/** Lo que cuenta la detección mientras trabaja. */
const DETECTING = `(document.querySelector(".working [role=status]")?.textContent ?? "")`;
const detection = (app) =>
  app.evaluate(`document.querySelector(".detection")?.textContent ?? ""`);
/** Espera a que termine y lo cuente. Hay que partir sin nada contado antes. */
const told = (app, what, words) =>
  app.until(
    what,
    `document.querySelector(".detection [role=status]")?.textContent.includes("${words}")`,
    120_000,
  );
const someOf = (count) => `/: [1-9]\\d* de ${count}$/.test(${DETECTING})`;
/** Espera a que el botón se pueda pulsar, como haría una persona. */
const usable = (app, text) =>
  app.until(
    `el botón «${text}»`,
    `[...document.querySelectorAll("button")].some((b) => b.textContent.trim().startsWith(${JSON.stringify(text)}) && !b.disabled)`,
  );

/** Instala los modelos en un capítulo nuevo y detecta, cancelando y cerrando a mitad. */
async function stopDetecting(app, { count, models }) {
  await app.resize(LARGE);
  await app.button("Nuevo proyecto");
  await app.until("el formulario", `!!document.querySelector(".new-project")`);
  await app.key("Enter");
  await app.until("Páginas", `!!document.querySelector(".detection")`);
  await app.capture("30-paginas-sin-detectar");
  await usable(app, "Detectar globos");
  await app.button("Detectar globos");
  await told(app, "el aviso de que faltan los modelos", "Faltan los modelos.");
  await app.capture("31-sin-modelos");

  // Se instalan sin cerrar la aplicación, y solo si se acepta.
  await app.button("Instalar los modelos");
  await app.until("la pregunta", `!!document.querySelector("dialog .licenses")`);
  await app.capture("31-instalar-modelos");
  await app.key("Escape");
  await app.until("que se cierre la pregunta", `!document.querySelector("dialog")`);
  assert.ok((await detection(app)).includes("Faltan los modelos."));
  await app.button("Instalar los modelos");
  await app.until("la pregunta", `!!document.querySelector("dialog .licenses")`, 60_000);
  await app.press(`document.querySelector("dialog .button.primary")`);
  await app.until("cuánto se ha descargado", `/[1-9]\\d* de \\d+ MB/.test(${DETECTING})`, 60_000);
  await app.key("Escape");
  await told(app, "que se canceló la instalación", "Se canceló la instalación.");
  await app.button("Instalar los modelos");
  await app.until("la pregunta", `!!document.querySelector("dialog .licenses")`, 60_000);
  await app.press(`document.querySelector("dialog .button.primary")`);
  await told(app, "que se instalaron", "Los modelos están instalados.");
  assert.equal((await detection(app)).includes("Faltan los modelos."), false);
  await app.capture("31-modelos-instalados");

  // Uno dañado conserva su tamaño: solo se nota al usarlo, y se repone ese.
  const damaged = openSync(join(models, "downloads/comic-detector"), "r+");
  writeSync(damaged, "daño", 1000);
  closeSync(damaged);
  await usable(app, "Detectar globos");
  await app.button("Detectar globos");
  await told(app, "el aviso del modelo dañado", "está dañado");
  // Lo que se dijo al instalarlos ya no vale.
  assert.equal((await detection(app)).includes("Los modelos están instalados"), false);
  await app.button("Instalar los modelos");
  await app.until("la pregunta", `!!document.querySelector("dialog .licenses")`, 60_000);
  assert.equal(await app.evaluate(`document.querySelectorAll("dialog .licenses li").length`), 1);
  await app.press(`document.querySelector("dialog .button.primary")`);
  await told(app, "que se repuso", "Los modelos están instalados.");
  await usable(app, "Detectar globos");
  await app.button("Detectar globos");
  await app.until("la primera página", someOf(count), 120_000);
  await app.capture("32-detectando");
  await app.key("Escape");
  await told(app, "que se canceló", "Se canceló.");
  await app.capture("33-deteccion-cancelada");
  const close = await app.prepareClose();
  await usable(app, "Detectar globos");
  await app.button("Detectar globos");
  await app.until("otra página", someOf(count), 120_000);
  await close();
  const closed = await Promise.race([app.exited.then(() => true), sleep(15_000, false)]);
  assert.equal(closed, true, "la ventana no se cerró");
}

/** El detector encuentra dos textos en una caja: se deja, se deshace y se le hace caso. */
async function decide(app, tile) {
  assert.ok((await app.evaluate(`${tile}.textContent`)).includes("2 por decidir"));
  await app.press(tile);
  await app.key("Enter");
  await app.ready();
  const page = await app.current();
  const [mine] = page.regions;
  assert.equal(page.regions.length, 1);
  const extra = page.panels.find(({ geometry }) => geometry.bbox.width < 100);
  const [region, panel] = page.conflicts;
  assert.equal(page.conflicts.length, 2);
  assert.deepEqual(region.existing, [mine.id]);
  assert.ok(panel.existing.length === 2 && panel.existing.includes(extra.id));
  const list = `document.querySelector(".undecided-list button")`;
  await app.until("lo que hay por decidir", `${list}?.textContent === "Región 1 2 textos detectados"`);
  await app.theme("light");
  await app.capture("37-por-decidir");
  await app.press(list);
  const decision = `document.querySelector(".decision")`;
  await app.until(
    "la decisión",
    `${decision}?.textContent.includes("El detector encuentra 2 textos donde tienes la región 1.")`,
  );
  await app.capture("38-decidir");
  await app.theme("dark");
  await app.capture("39-decidir-oscuro");
  await app.resize(SMALL);
  await app.capture("40-decidir-ventana-pequena");
  await app.theme("light");
  await app.resize(LARGE);

  await app.press(`document.querySelectorAll(".undecided-list button")[1]`);
  await app.until("la viñeta", `${decision}?.textContent.includes("El detector encuentra una viñeta donde tienes las viñetas 1 y 2.")`);
  await app.button("Usar lo detectado");
  await app.saved();
  const { panels } = await app.current();
  assert.equal(panels.length, 2);
  assert.ok(panels.every(({ id }) => !panel.existing.includes(id)));
  await app.press(list);
  await app.button("Dejar lo mío");
  await app.saved();
  await app.until("nada por decidir", `!${list} && !${decision}`);
  assert.equal(await app.evaluate(`document.activeElement.matches(".canvas")`), true);
  assert.deepEqual(shapes(await app.current()).regions, shapes(page).regions);
  await app.key("z", CONTROL);
  await app.saved();
  await app.press(list);
  await app.button("Usar lo detectado");
  await app.saved();
  const { regions, conflicts } = await app.current();
  assert.deepEqual(conflicts, []);
  assert.equal(regions.length, 2);
  assert.ok(regions.every(({ id }) => id !== mine.id));
  await app.capture("41-decidido");
  await app.press(`document.querySelector(".path button")`);
  await app.until("Páginas", `!!document.querySelector(".detection")`);
  assert.equal((await detection(app)).includes("por decidir"), false);
}

/** Termina en otra sesión lo que quedó a medias y corrige lo detectado. */
async function finishDetecting(app, { count }) {
  await app.resize(LARGE);
  const openPages = async () => {
    await app.until("el Inicio", `[...document.querySelectorAll("button")].some((b) => b.textContent.includes("Abrir un proyecto"))`);
    await app.button("Abrir un proyecto");
    await app.until("un paso", `!!document.querySelector(".path button")`);
    await app.press(`document.querySelector(".path button")`);
    await app.until("Páginas", `!!document.querySelector(".detection")`);
  };
  await openPages();
  // Lo confirmado antes de cerrar sigue ahí, y no se hizo todo.
  const kept = await app.evaluate(
    `[...document.querySelectorAll(".tile")].filter((tile) => /regi(ón|ones)/.test(tile.textContent)).length`,
  );
  assert.ok(kept > 0 && kept < count, `${kept} de ${count}`);
  // En una de la que faltan los textos se marcan los dos globos con una caja.
  const unmarked = await app.evaluate(
    `[...document.querySelectorAll(".tile")].findLastIndex((tile) => !/regi(ón|ones)/.test(tile.textContent))`,
  );
  // La primera se revisa después, tal como se detecte.
  assert.ok(unmarked > 0, `sin textos: ${unmarked}`);
  const tile = `document.querySelectorAll(".tile")[${unmarked}]`;
  await app.press(tile);
  await app.key("Enter");
  await app.ready();
  const { width, height } = await app.current();
  await app.key("m");
  await app.box(10, 10, width - 20, height - 20);
  // Y una viñeta dentro de otra que ya está.
  await app.key("k");
  await app.box(40, 40, 70, 50);
  await app.key("v");
  await app.press(`document.querySelector(".path button")`);
  await app.until("Páginas", `!!document.querySelector(".detection")`);
  await usable(app, "Detectar globos");
  await app.button("Detectar globos");
  await app.until("la lectura de los textos", `${DETECTING}.startsWith("Leyendo los textos")`, 120_000);
  await app.capture("34-leyendo");
  await told(app, "lo detectado", "El capítulo tiene ahora");
  assert.equal((await detection(app)).includes("falló"), false);
  assert.ok((await detection(app)).includes(`Página ${unmarked + 1}: hay 2 cosas por decidir.`));
  await app.capture("35-paginas-detectadas");
  await decide(app, tile);

  // Lo detectado se ve en Globos, con su texto.
  await app.press(`document.querySelector(".tile")`);
  await app.key("Enter");
  await app.ready();
  const page = await app.current();
  const texts = page.regions.map(({ sourceText }) => sourceText.text ?? "");
  assert.ok(texts.includes("今日はいい天気ですね"), texts.join());
  assert.ok(texts.includes("どこへ行くの?"), texts.join());
  assert.equal(page.panels.length, 2);
  await app.capture("36-globos-detectados");
  // Repetir no rehace una página al día: lo que se quitó de ella no vuelve.
  const wrong = page.regions[0].id;
  await app.key("v");
  await app.press(`document.querySelectorAll(".order:not(.square) .row")[0]`);
  await app.key("Delete");
  await app.saved();
  // Al reabrir no queda el mensaje de la vez anterior.
  await app.press(`document.querySelector('[aria-label="Volver al Inicio"]')`);
  await openPages();
  assert.equal((await detection(app)).includes("El capítulo tiene ahora"), false);
  await usable(app, "Detectar globos");
  await app.button("Detectar globos");
  // Se repite el orden de esa página, pero no la búsqueda.
  await told(app, "lo que queda", `El capítulo tiene ahora ${2 * count - 1} regiones`);
  await app.press(`document.querySelectorAll(".path button")[1]`);
  await app.ready();
  const after = await app.current();
  assert.equal(after.regions.length, page.regions.length - 1);
  assert.ok(after.regions.every(({ id }) => id !== wrong));
  return page.regions.length;
}

/** Imágenes que se importan y proyectos que se crean con ellas. */
const work = mkdtempSync(join(tmpdir(), "musubi-importar-"));
const small = { pages: join(work, "Tren 02"), destination: join(work, "Manga") };
mkdirSync(small.destination, { recursive: true });
mkdirSync(small.pages);
const sheet = (width, height, number) =>
  png(width, height, (x, y) => ((x >> 5) + (y >> 5) + number) % 3 === 0 ? 40 * number : 255);
for (const number of [1, 2, 3, 4]) {
  const file = join(small.pages, `00${number}.png`);
  writeFileSync(file, number === 2 ? "esto no es un PNG" : sheet(900, 1280, number));
}
// Pase lo que pase, no queda nada en la carpeta temporal.
process.once("exit", () => rmSync(work, { recursive: true, force: true, maxRetries: 5 }));
const third = await App.start([], small);
try {
  await create(third, small);
  const project = await third.evaluate(`window.__TAURI_INTERNALS__.invoke("open_recent", { id: 1 })`);
  assert.equal(project.name, "cap02");
  assert.equal(project.sourceLanguage, "en");
  assert.deepEqual(third.problems, []);
  console.log("Creado y completado desde la aplicación.");
} catch (error) {
  await third.capture("error").catch(() => {});
  throw error;
} finally {
  await third.stop();
}

const large = { pages: join(work, "Largo"), count: 120 };
mkdirSync(large.pages);
const heavy = sheet(2400, 3400, 1);
for (let number = 1; number <= large.count; number++) {
  writeFileSync(join(large.pages, `${number}.png`), heavy);
}
const fourth = await App.start([], large);
let left;
try {
  left = await interrupt(fourth, large);
  assert.deepEqual(fourth.problems, []);
} catch (error) {
  await fourth.capture("error").catch(() => {});
  throw error;
} finally {
  await fourth.stop();
}

// Lo que dio tiempo a importar antes de cerrar sigue ahí, y no se importó todo.
const fifth = await App.start([], { project: join(work, "Largo.musubi") });
try {
  await fifth.button("Abrir un proyecto");
  await fifth.until("Páginas", `!!document.querySelector(".overview")`);
  const missing = await fifth.evaluate(`document.querySelectorAll(".tile.missing").length`);
  assert.ok(missing > 0 && missing < left, `faltaban ${left} y ahora ${missing}`);
  assert.deepEqual(fifth.problems, []);
  console.log(`Cancelado con ${left} páginas pendientes y cerrado con ${missing}.`);
} catch (error) {
  await fifth.capture("error").catch(() => {});
  throw error;
} finally {
  await fifth.stop();
}
// Dibujada para las pruebas del detector, con dos globos en japonés.
const drawing = join(ROOT, "crates/musubi-vision/src/known/color.png");
const chapter = {
  pages: join(work, "Detectar"),
  destination: small.destination,
  models: join(work, "models"),
  source: MODELS,
  count: 8,
};
mkdirSync(chapter.pages);
mkdirSync(chapter.models);
copyFileSync(join(ROOT, "models/manifest.toml"), join(chapter.models, "manifest.toml"));
for (let number = 1; number <= chapter.count; number++) {
  copyFileSync(drawing, join(chapter.pages, `${number}.png`));
}
const sixth = await App.start([], chapter);
try {
  await stopDetecting(sixth, chapter);
  assert.deepEqual(sixth.problems, []);
} catch (error) {
  await sixth.capture("error").catch(() => {});
  throw error;
} finally {
  await sixth.stop();
}
const seventh = await App.start([], {
  project: join(work, "Detectar.musubi"),
  models: chapter.models,
});
try {
  const found = await finishDetecting(seventh, chapter);
  assert.deepEqual(seventh.problems, []);
  console.log(`Detectado en dos sesiones: ${found} regiones en la primera página.`);
} catch (error) {
  await seventh.capture("error").catch(() => {});
  throw error;
} finally {
  await seventh.stop();
}
// Solo se llega aquí si no falló nada, incluida la revisión de los perfiles.
console.log("Recorrido completo: todas las comprobaciones pasaron.");
