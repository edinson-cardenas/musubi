import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import type { RecentProject } from "../generated/types";
import { Welcome } from "./Welcome";

const render = (version: string | null, recents: RecentProject[] | null) =>
  renderToStaticMarkup(
    createElement(Welcome, {
      version,
      recents,
      opening: false,
      locked: false,
      error: null,
      onOpen: () => {},
      onCreate: () => {},
      onForget: () => {},
    }),
  );

it("el Inicio muestra la versión que recibe", () => {
  expect(render("0.7.3", [])).toContain(">0.7.3 pre-alfa</span>");
  expect(render(null, null)).not.toContain("pre-alfa");
});

it("el título se llama Musubi aunque sea un dibujo", () => {
  expect(render(null, null)).toMatch(/<h1><svg[^>]* role="img" aria-label="Musubi"/);
});

it("la lista vacía lo dice solo cuando se ha leído", () => {
  expect(render("0.1.0", null)).not.toContain("Aquí aparecerán");
  expect(render("0.1.0", [])).toContain("Aquí aparecerán los proyectos que crees o abras.");
});

it("cada proyecto dice cuál es y tiene un botón para quitarlo", () => {
  const html = render("0.1.0", [
    { id: 1, name: "cap01", folder: "Tren", sourceLanguage: "ja", pages: 25 },
  ]);
  expect(html).toContain("cap01");
  expect(html).toContain("25 páginas, en Tren");
  expect(html).toContain('aria-label="Quitar cap01 de la lista"');
});
