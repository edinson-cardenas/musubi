import { describe, expect, it } from "vitest";
import { fit, pan, scaleFor, toPage, toScreen, zoomLevel, zoomTo } from "./viewport";

const page = { width: 1500, height: 2100 };
const area = { width: 900, height: 700 };

describe("transformación del lienzo", () => {
  it("ajusta la página entera y la centra", () => {
    const view = fit(page, area);
    const corner = toScreen(view, { x: 0, y: 0 });
    const opposite = toScreen(view, { x: page.width, y: page.height });
    expect(corner.y).toBeCloseTo(12);
    expect(opposite.y).toBeCloseTo(area.height - 12);
    expect(corner.x).toBeCloseTo(area.width - opposite.x);
  });

  it("lee del puntero el mismo punto que pinta, con cualquier zoom y escala de pantalla", () => {
    const point = { x: 733, y: 1201 };
    for (const ratio of [1, 1.25, 1.5, 2]) {
      let view = fit(page, area);
      for (const zoom of [0.1, 0.33, 1, 2.5, 16]) {
        view = zoomTo(view, scaleFor(zoom, ratio), { x: 317, y: 211 }, page, area, ratio);
        const back = toPage(view, toScreen(view, point));
        expect(back.x).toBeCloseTo(point.x, 6);
        expect(back.y).toBeCloseTo(point.y, 6);
      }
    }
  });

  it("acerca hacia el cursor sin mover lo que hay debajo", () => {
    const view = fit(page, area);
    const cursor = { x: 450, y: 300 };
    const under = toPage(view, cursor);
    const zoomed = zoomTo(view, view.scale * 3, cursor, page, area, 1);
    expect(toPage(zoomed, cursor).x).toBeCloseTo(under.x);
    expect(toPage(zoomed, cursor).y).toBeCloseTo(under.y);
  });

  it("al 100 % usa un píxel de pantalla por píxel de página", () => {
    const view = zoomTo(fit(page, area), scaleFor(1, 1.5), { x: 0, y: 0 }, page, area, 1.5);
    expect(zoomLevel(view, 1.5)).toBeCloseTo(1);
    expect(view.scale).toBeCloseTo(1 / 1.5);
  });

  it("limita el zoom por los dos lados", () => {
    const view = fit(page, area);
    const cursor = { x: 1, y: 1 };
    expect(zoomTo(view, 1000, cursor, page, area, 2).scale).toBe(16);
    expect(zoomTo(view, 0, cursor, page, area, 1).scale).toBeCloseTo(view.scale / 2);
  });

  it("no pierde la página de vista al desplazarla", () => {
    const view = fit(page, area);
    const far = pan(view, 1e6, -1e6, page, area);
    expect(far.x).toBe(area.width - 64);
    expect(far.y + page.height * far.scale).toBeCloseTo(64);
  });
});
