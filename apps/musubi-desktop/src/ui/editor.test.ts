import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import type { ModelsView, PageItem, PageView } from "../generated/types";
import type { Screen } from "../lib/steps";
import type { Detected } from "../lib/detector";
import type { InstallerState } from "../lib/installer";
import { InstallDialog } from "./Install";
import { Detection } from "./Detection";
import { Inspector } from "./Inspector";
import { missingNote, PageList } from "./PageList";
import { Pages, Pending, sizeNote } from "./Pages";
import { DetectProgress, InstallProgress } from "./Progress";
import { StatusBar } from "./StatusBar";
import { TopBar } from "./TopBar";

const nothing = () => {};

const page = (number: number, missing = false): PageItem => ({
  id: String(number),
  number,
  regions: 0,
  panels: 0,
  conflicts: 0,
  image: missing ? null : `imagen-${number}`,
  size: missing ? null : { width: 1500, height: 2100 },
  notice: null,
  unavailable: missing ? { reason: "Falta por importar.", recovery: "repeat" } : null,
});

const bar = (pages: PageItem[], screen: Screen = "balloons") =>
  renderToStaticMarkup(
    createElement(TopBar, {
      name: "cap01",
      pages,
      screen,
      saving: "saved",
      undo: null,
      redo: null,
      onUndo: nothing,
      onRedo: nothing,
      onHome: nothing,
      onScreen: nothing,
    }),
  );

/** Los pasos, en orden. */
const steps = (html: string) =>
  html.slice(html.indexOf("<ol"), html.indexOf("</ol>")).split("</li>").slice(0, -1);

it("los pasos dicen dónde está el capítulo y llevan a las pantallas que hay", () => {
  const items = steps(bar([page(1), page(2)]));
  expect(items).toHaveLength(7);
  expect(items.map((item) => item.includes("aria-current"))).toEqual(
    items.map((_, index) => index === 1),
  );
  expect(items[1]).toContain(">Globos<");
  expect(items[0]).toContain('class="done"');
  expect(items[0]).toContain("Todas las páginas están importadas");
  expect(items.map((item) => item.includes("<button"))).toEqual(
    items.map((_, index) => index < 2),
  );
  expect(items.filter((item) => item.includes(": Todavía no<"))).toHaveLength(4);
  const [pages, balloons] = steps(bar([page(1)], "pages"));
  expect(pages).toContain("aria-current");
  expect(balloons).not.toContain("aria-current");
});

it("el paso Páginas no está hecho si falta alguna", () => {
  const html = bar([page(1), page(2, true)]);
  expect(html).toContain("Falta 1 página");
  expect(html).not.toContain('class="done"');
  expect(steps(html)[1]).not.toContain("disabled");
  // Sin ninguna página, Globos no tiene nada que enseñar.
  for (const none of [[], [page(1, true)]]) expect(steps(bar(none))[1]).toContain("disabled");
});

it("explica cómo recuperar las páginas que faltan", () => {
  const damaged = (number: number): PageItem => ({
    ...page(number, true),
    unavailable: { reason: "Dañada.", recovery: "replace" },
  });
  expect(missingNote([page(1)])).toBeNull();
  expect(missingNote([page(1), page(2, true)])).toMatch(/^Falta una página\. .*complétala/);
  expect(missingNote([page(1, true)])).not.toContain("Sustituye");
  expect(missingNote([damaged(1), page(2)])).toMatch(/^Falta una página\. Sustituye el archivo/);
  expect(missingNote([damaged(1), page(2, true)])).toMatch(/^Faltan 2 páginas\. Sustituye el/);
});

const status = (texts: { total: number; missing: number } | null) =>
  renderToStaticMarkup(
    createElement(StatusBar, {
      tool: "select",
      draft: null,
      region: null,
      outlined: false,
      item: false,
      vertex: false,
      number: 1,
      total: 2,
      hasPrevious: false,
      hasNext: true,
      zoom: 1,
      fitted: true,
      texts,
      bare: false,
      onStep: nothing,
      onZoom: nothing,
      onPanels: nothing,
    }),
  );

it("la barra inferior dice cuántos textos faltan", () => {
  expect(status({ total: 6, missing: 1 })).toContain("Falta 1 de 6 textos");
  expect(status({ total: 6, missing: 3 })).toContain("Faltan 3 de 6 textos");
  expect(status({ total: 6, missing: 0 })).toContain("Textos completos");
  expect(status({ total: 0, missing: 0 })).not.toContain("extos");
  expect(status(null)).not.toContain("extos");
});

const idle = { busy: false, error: null, outcome: null };
const ready: InstallerState = { ...idle, progress: null, missing: false, offer: null };
const overview = (pages: PageItem[], current: string | null) =>
  renderToStaticMarkup(
    createElement(Pages, {
      pages,
      current,
      importer: idle,
      detector: idle,
      installer: ready,
      children: null,
      onOpen: nothing,
      onDetect: nothing,
      onInstall: nothing,
      onComplete: nothing,
      onDismiss: nothing,
    }),
  );

it("Páginas enseña todas, con la que se estaba viendo elegida", () => {
  const noticed = { ...page(3), notice: "Comprueba sus colores." };
  const html = overview([{ ...page(1), regions: 6 }, page(2, true), noticed], "3");
  const tiles = html.slice(html.indexOf("<ol"), html.indexOf("</ol>")).split("</li>").slice(0, -1);
  expect(tiles.map((tile) => tile.includes('aria-pressed="true"'))).toEqual([false, false, true]);
  // Con el tabulador solo se entra en una.
  expect(tiles.map((tile) => tile.includes('tabindex="0"'))).toEqual([false, false, true]);
  expect(tiles[0]).toContain("6 regiones");
  expect(tiles[1]).toContain("Falta por importar.");
  expect(html).toContain("<h2>Página 3</h2>");
  expect(html).toContain("Comprueba sus colores.");
  expect(tiles[2]).toContain('aria-label="Página 3, sin marcar. Comprueba sus colores."');
  // Lo que cambió al importar se ve sin tener que elegir la página.
  const other = overview([page(1), noticed, { ...noticed, id: "4", number: 4 }], "1");
  expect(other).toContain("<strong>Páginas 3 y 4.</strong> Comprueba sus colores.");
  expect(overview([page(1)], "1")).not.toContain("Al importar");
  expect(html).toContain("Abrir en Globos");
  expect(html).toContain("Completar la importación");
  // Una que falta no se puede abrir.
  expect(overview([page(1), page(2, true)], "2")).not.toContain("Abrir en Globos");
  expect(overview([page(1)], null)).toContain("<h2>Página 1</h2>");
  expect(overview([], null)).toContain("La importación no llegó a empezar.");
});

it("dice el tamaño de las páginas solo si es el mismo", () => {
  const wide = { ...page(2), size: { width: 3000, height: 2100 } };
  expect(sizeNote([page(1), page(3), page(4, true)])).toBe("1500 × 2100 píxeles");
  expect(sizeNote([page(1), wide])).toBe("De varios tamaños");
  expect(sizeNote([page(1, true)])).toBeNull();
});

const pending = (pages: PageItem[], importer: Partial<Parameters<typeof Pending>[0]["importer"]>) =>
  renderToStaticMarkup(
    createElement(Pending, {
      pages,
      importer: { ...idle, ...importer },
      onComplete: nothing,
      onDismiss: nothing,
    }),
  );

it("cuenta lo que quedó por hacer de la importación", () => {
  const outcome = { reusedSeries: false, files: [], problem: null };
  expect(pending([page(1)], {})).toBe("");
  expect(pending([page(1)], { outcome })).toBe("");
  const files = [{ page: 2, file: "002.png" }];
  const damaged = pending([page(1), page(2, true)], { outcome: { ...outcome, files } });
  expect(damaged).toContain("Página 2: <strong>002.png</strong>");
  expect(damaged).toContain("Completar la importación");
  const problem = { code: "import" as const, message: "No coincide.", hint: "Elige otra." };
  expect(pending([page(1, true)], { outcome: { ...outcome, problem } })).toContain("No coincide.");
  // Completa: solo queda darse por enterado.
  const reused = pending([page(1)], { outcome: { ...outcome, reusedSeries: true } });
  expect(reused).toContain("usa la serie que ya había");
  expect(reused).toContain("Entendido");
  expect(reused).not.toContain("Completar");
});

const detection = (
  pages: PageItem[],
  detector: Partial<Parameters<typeof Detection>[0]["detector"]> = {},
  installer: Partial<InstallerState> = {},
) =>
  renderToStaticMarkup(
    createElement(Detection, {
      pages,
      detector: { ...idle, ...detector },
      installer: { ...ready, ...installer },
      onDetect: nothing,
      onInstall: nothing,
    }),
  );

it("la detección se ofrece con el capítulo completo, y destaca si falta por hacer", () => {
  expect(detection([])).toBe("");
  expect(detection([page(1), page(2, true)])).toBe("");
  const marked = { ...page(1), regions: 4, panels: 2 };
  const primary = 'class="button primary"';
  expect(detection([marked, page(2)])).toContain(primary);
  // Sin los modelos se encuentran las viñetas, pero ningún texto.
  expect(detection([{ ...page(1), panels: 2 }])).toContain(primary);
  // Una página sin texto puede tener solo viñetas.
  expect(detection([marked, { ...page(2), panels: 1 }])).not.toContain(primary);
  expect(detection([marked])).toContain("Detectar globos");
  expect(detection([marked], { busy: true })).toContain("disabled");
});

const absent: ModelsView = {
  megabytes: 690,
  missing: [{ name: "detector", license: "Apache-2.0", licenseUrl: "https://example.invalid/l" }],
};
const INSTALL = "Instalar los modelos</button>";

it("si faltan los modelos, lo primero es instalarlos", () => {
  const html = detection([page(1)], {}, { missing: true });
  expect(html).toContain("<strong>Faltan modelos por instalar.</strong>");
  expect(html).toContain(`class="button primary">${INSTALL}`);
  // Se puede detectar igual: las viñetas no los necesitan.
  expect(html).toContain('class="button">Detectar globos');
  expect(detection([page(1)])).not.toContain(INSTALL);
  expect(detection([page(1)], { busy: true }, { missing: true })).toMatch(
    /disabled="">Instalar.*disabled="">Detectar/,
  );
});

it("mientras se instalan los modelos no se puede detectar ni instalar otra vez", () => {
  const html = detection([page(1)], {}, { busy: true, missing: true });
  expect(html).toMatch(/disabled="">Instalar.*disabled="">Detectar/);
  expect(detection([page(1)], {}, { busy: true })).toContain('disabled="">Detectar globos');
});

it("un modelo dañado también se ofrece instalar, y lo que no se arregla así, no", () => {
  const problem = (code: "install" | "model") => ({ code, message: "No se abre.", hint: null });
  expect(detection([page(1)], { error: problem("install") })).toContain(INSTALL);
  expect(detection([page(1)], { error: problem("model") })).not.toContain(INSTALL);
  // Así llega cuando se nota al detectar.
  const outcome = (code: "install" | "model"): Detected => ({
    cancelled: false,
    changed: true,
    failed: [],
    tooLarge: [],
    problems: [problem(code)],
  });
  expect(detection([page(1)], { outcome: outcome("install") })).toContain(INSTALL);
  expect(detection([page(1)], { outcome: outcome("model") })).not.toContain(INSTALL);
  const failed = detection([page(1)], {}, { missing: true, error: problem("install") });
  expect(failed).toContain("No se abre.");
  // Basta con un aviso.
  expect(failed).not.toContain("Faltan modelos");
});

it("después de instalar se dice qué hacer", () => {
  expect(detection([page(1)], {}, { outcome: "installed" })).toContain("Ya puedes detectar");
  const cancelled = detection([page(1)], {}, { outcome: "cancelled", missing: true });
  expect(cancelled).toContain("Se canceló la instalación.");
  expect(cancelled).toContain(INSTALL);
});

it("antes de descargar se sabe cuánto ocupa y con qué licencias", () => {
  const ask = (models: ModelsView) =>
    renderToStaticMarkup(createElement(InstallDialog, { models, onAnswer: nothing }));
  const html = ask(absent);
  expect(html).toContain("Se descargan 690 MB de internet, una sola vez.");
  expect(html).toContain("No se envía nada de tus proyectos.");
  expect(html).toContain("<strong>detector</strong> · Apache-2.0");
  expect(html).toContain("https://example.invalid/l");
  expect(ask({ ...absent, megabytes: 0 })).toContain("solo falta prepararlos");
});

it("al instalar se ve cuánto se ha descargado", () => {
  const progress = (change: object) =>
    renderToStaticMarkup(
      createElement(InstallProgress, {
        progress: { settled: 0, total: 0, cancelling: false, ...change },
        onCancel: nothing,
      }),
    );
  expect(progress({})).toContain("Comprobando lo que ya está instalado…");
  expect(progress({ settled: 12, total: 690 })).toContain("12 de 690 MB");
  expect(progress({ cancelling: true })).toContain("Parando la descarga…");
});

it("cuenta cómo fue la detección y qué hacer con lo que falló", () => {
  const problem = { code: "model" as const, message: "Faltan los modelos.", hint: "Instálalos." };
  const pages = [
    { ...page(1), regions: 4, panels: 2 },
    { ...page(2), regions: 1 },
  ];
  const done: Detected = {
    cancelled: false,
    changed: true,
    failed: [],
    tooLarge: [],
    problems: [],
  };
  const told = (change: Partial<Detected>) =>
    detection(pages, { outcome: { ...done, ...change } });
  expect(told({})).toContain("El capítulo tiene ahora 5 regiones y 2 viñetas.");
  expect(detection([{ ...page(1), panels: 1 }], { outcome: done })).toContain(
    "El capítulo tiene ahora 1 viñeta.",
  );
  const nothing = [{ ...page(1), regions: 0, panels: 0 }];
  expect(detection(nothing, { outcome: done })).toContain("No se encontró ningún texto ni viñeta.");
  // Sin los modelos no se sabe: solo se dice que faltan.
  const unknown = detection(nothing, { outcome: { ...done, problems: [problem] } });
  expect(unknown).toContain("Faltan los modelos.");
  expect(unknown).not.toContain("No se encontró");
  expect(told({ changed: false })).toContain("No quedaba nada por detectar.");
  const cancelled = told({ cancelled: true });
  expect(cancelled).toContain("Se canceló.");
  expect(cancelled).not.toContain("tiene ahora");
  const failed = told({ failed: [1, 2], tooLarge: [2], changed: false });
  expect(failed).toContain("<strong>Páginas 1 y 2: algo falló.</strong>");
  expect(failed).toContain("<strong>Página 2: demasiado grande para detectar.</strong>");
  expect(failed).not.toContain("No quedaba nada");
  expect(told({ tooLarge: [1, 2] })).toContain("demasiado grandes para detectar.</strong> Márcalas");
  const missing = told({ problems: [problem], changed: false });
  expect(missing).toContain("<strong>Faltan los modelos.</strong> Instálalos.");
  expect(missing).not.toContain("No quedaba nada");
  expect(detection(pages, { error: problem })).toContain("Faltan los modelos.");
});

it("el avance dice el paso y lo que lleva", () => {
  const progress = (change: object) =>
    renderToStaticMarkup(
      createElement(DetectProgress, {
        progress: { stage: "balloons", settled: 0, total: 0, cancelling: false, ...change },
        onCancel: nothing,
      }),
    );
  const start = progress({});
  expect(start).toContain("Buscando los globos y los textos…");
  expect(start).toContain("Paso 1 de 5.");
  expect(start).not.toContain("value=");
  expect(progress({ settled: 3, total: 12 })).toContain("Buscando los globos y los textos: 3 de 12<");
  const reading = progress({ stage: "texts", settled: 1, total: 1 });
  expect(reading).toContain("Leyendo los textos: 1 de 1<");
  expect(reading).toContain("Paso 5 de 5.");
  const cancelling = progress({ cancelling: true });
  expect(cancelling).toContain("Terminando lo que está en curso…");
  expect(cancelling).toContain("disabled");
});

it("las páginas con algo por decidir se señalan en las miniaturas y al detectar", () => {
  const pages = [
    { ...page(1), regions: 4, conflicts: 2 },
    { ...page(2), regions: 1 },
    { ...page(3), regions: 1, conflicts: 1 },
  ];
  expect(detection(pages)).toContain("<strong>Páginas 1 y 3: hay 3 cosas por decidir.</strong>");
  expect(detection([pages[2]!])).toContain("<strong>Página 3: hay 1 cosa por decidir.</strong>");
  expect(detection([pages[1]!])).not.toContain("por decidir");
  const html = overview(pages, "1");
  expect(html).toContain('aria-label="Página 1, 4 regiones. 2 por decidir"');
  expect(html).toContain('class="state undecided">2 por decidir<');
  expect(html).toContain('class="state">1 región<');
});

it("el inspector lista lo que hay por decidir y lo resuelve en lo elegido", () => {
  const geometry = { bbox: { x: 0, y: 0, width: 10, height: 10 }, contour: null };
  const region = (id: string) => ({
    id,
    kind: "dialogueBubble" as const,
    geometry,
    sourceText: { state: "unset" as const },
  });
  const view: PageView = {
    id: "p",
    number: 1,
    width: 100,
    height: 100,
    image: "",
    regions: [region("a"), region("b")],
    panels: [],
    conflicts: [{ existing: ["b"], proposals: [geometry, geometry] }],
    revisions: { chapter: "1", pages: {} },
    history: { undo: null, redo: null },
  };
  const inspector = (selected: string | null, conflicts = view.conflicts) =>
    renderToStaticMarkup(
      createElement(Inspector, {
        page: { ...view, conflicts },
        locked: false,
        selected,
        language: "ja",
        newKind: "dialogueBubble",
        textField: null,
        stableKey: (id: string) => id,
        onSelect: nothing,
        onNewKind: nothing,
        onKind: nothing,
        onText: nothing,
        onShape: nothing,
        onRemove: nothing,
        onResolve: nothing,
        onOrderRegions: nothing,
        onOrderPanels: nothing,
        onCopyImagePath: nothing,
        onAnnounce: nothing,
      }),
    );
  const listed = inspector("a");
  expect(listed).toContain('<strong>Región 2</strong> <span>2 textos detectados<');
  expect(listed).not.toContain("Usar lo detectado");
  // En el orden de lectura se señala solo la suya.
  expect(listed.split(", por decidir<")).toHaveLength(2);
  const chosen = inspector("b");
  expect(chosen).toContain("El detector encuentra 2 textos donde tienes la región 2.");
  expect(chosen).toContain(">Dejar lo mío</button>");
  expect(chosen).toContain(">Usar lo detectado</button>");
  expect(inspector("b", [])).not.toContain("or decidir");
});

it("Globos también avisa de las páginas que cambiaron al importarse", () => {
  const list = (pages: PageItem[]) =>
    renderToStaticMarkup(
      createElement(PageList, { pages, current: "1", loading: null, hidden: false, onShow: nothing }),
    );
  const noticed = { ...page(1), notice: "Comprueba sus colores." };
  const html = list([noticed, page(2)]);
  expect(html).toContain('aria-label="Página 1, sin marcar. Comprueba sus colores."');
  expect(html).toContain("Una página cambió al importarse.");
  expect(list([page(1)])).not.toContain("al importarse");
});
