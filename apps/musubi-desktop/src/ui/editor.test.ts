import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import type { PageItem } from "../generated/types";
import { missingNote } from "./PageList";
import { StatusBar } from "./StatusBar";
import { TopBar } from "./TopBar";

const nothing = () => {};

const page = (number: number, missing = false): PageItem => ({
  id: String(number),
  number,
  regions: 0,
  panels: 0,
  image: missing ? null : `imagen-${number}`,
  unavailable: missing ? { reason: "Falta por importar.", recovery: "repeat" } : null,
});

const bar = (pages: PageItem[]) =>
  renderToStaticMarkup(
    createElement(TopBar, {
      name: "cap01",
      pages,
      saving: "saved",
      undo: null,
      redo: null,
      onUndo: nothing,
      onRedo: nothing,
      onHome: nothing,
    }),
  );

it("los pasos dicen dónde está el capítulo y no se pueden pulsar", () => {
  const html = bar([page(1), page(2)]);
  const steps = html.slice(html.indexOf("<ol"), html.indexOf("</ol>"));
  const items = steps.split("</li>");
  const [current, ...others] = items.filter((item) => item.includes("aria-current"));
  expect(others).toEqual([]);
  expect(current).toContain(">Globos<");
  expect(current).toContain("Estás aquí");
  expect(items[0]).toContain('class="done"');
  expect(items[0]).toContain("Todas las páginas están importadas");
  expect(steps.match(/>: Todavía no</g)).toHaveLength(4);
  expect(steps).not.toContain("<button");
});

it("el paso Páginas no está hecho si falta alguna", () => {
  const html = bar([page(1), page(2, true)]);
  expect(html).toContain("Falta 1 página");
  expect(html).not.toContain('class="done"');
});

it("explica cómo recuperar las páginas que faltan", () => {
  const damaged = (number: number): PageItem => ({
    ...page(number, true),
    unavailable: { reason: "Dañada.", recovery: "replace" },
  });
  expect(missingNote([page(1)])).toBeNull();
  expect(missingNote([page(1), page(2, true)])).toMatch(/^Falta una página\. .*repite la orden/);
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
