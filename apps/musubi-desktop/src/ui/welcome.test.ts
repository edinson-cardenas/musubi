import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { Welcome } from "./Welcome";

it("el título de la bienvenida se llama Musubi aunque sea un dibujo", () => {
  const html = renderToStaticMarkup(
    createElement(Welcome, { opening: false, error: null, onOpen: () => {} }),
  );
  expect(html).toMatch(/<h1><svg[^>]* role="img" aria-label="Musubi"/);
});
