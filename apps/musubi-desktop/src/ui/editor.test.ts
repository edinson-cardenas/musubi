import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import type { PageItem } from "../generated/types";
import type { Screen } from "../lib/steps";
import { missingNote, PageList } from "./PageList";
import { Pages, Pending, sizeNote } from "./Pages";
import { StatusBar } from "./StatusBar";
import { TopBar } from "./TopBar";

const nothing = () => {};

const page = (number: number, missing = false): PageItem => ({
  id: String(number),
  number,
  regions: 0,
  panels: 0,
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
const overview = (pages: PageItem[], current: string | null) =>
  renderToStaticMarkup(
    createElement(Pages, {
      pages,
      current,
      importer: idle,
      children: null,
      onOpen: nothing,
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
