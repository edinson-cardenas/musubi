import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { Messages } from "./Messages";

const nothing = () => {};

it("si no se pudo releer, no da por guardado lo que se edite después", () => {
  const html = renderToStaticMarkup(
    createElement(Messages, {
      failure: null,
      notice: null,
      unread: { code: "storage", message: "No se pudo leer el proyecto.", hint: null },
      synced: false,
      tip: null,
      onCopy: async () => {},
      onRetry: nothing,
      onDiscard: nothing,
      onDismiss: nothing,
      onOpenPage: nothing,
      onReload: nothing,
      onSyncedSeen: nothing,
    }),
  );
  expect(html).toContain("Se guardó un cambio, pero no se pudo volver a leer la página.");
  expect(html).not.toContain("El último cambio");
  expect(html).toContain("Volver a leerla");
});

const conflict = (reread: boolean) =>
  renderToStaticMarkup(
    createElement(Messages, {
      failure: {
        error: { code: "stale", message: "La página cambió.", hint: null },
        reread,
        edit: { type: "setSourceText", region: "a", text: "hola" },
      },
      notice: null,
      unread: null,
      synced: false,
      tip: null,
      onCopy: async () => {},
      onRetry: nothing,
      onDiscard: nothing,
      onDismiss: nothing,
      onOpenPage: nothing,
      onReload: nothing,
      onSyncedSeen: nothing,
    }),
  );

it("un conflicto solo dice que la página está al día si se pudo releer", () => {
  expect(conflict(true)).toContain("Ya la ves actualizada");
  expect(conflict(true)).toContain("Guardar mi cambio");
  expect(conflict(false)).not.toContain("Ya la ves actualizada");
  expect(conflict(false)).toContain("Tu cambio sigue aquí");
  expect(conflict(false)).toContain("Reintentar");
});
