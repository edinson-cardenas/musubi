import { expect, it } from "vitest";
import { gripAt, itemAt, middles } from "./target";

const view = { scale: 0.5, x: 100, y: 20 };
const box = { id: "a", geometry: { bbox: { x: 0, y: 0, width: 200, height: 100 }, contour: null } };
const contour = [
  { x: 0, y: 0 },
  { x: 200, y: 0 },
  { x: 0, y: 100 },
];
const outlined = { id: "b", geometry: { ...box.geometry, contour } };

it("los asideros se aciertan a la misma distancia en pantalla con cualquier zoom", () => {
  expect(gripAt(view, { x: 206, y: 74 }, box)).toEqual({ type: "handle", handle: "se" });
  expect(gripAt(view, { x: 209, y: 74 }, box)).toBeNull();
  const near = { scale: 8, x: 0, y: 0 };
  expect(gripAt(near, { x: 1606, y: 796 }, box)).toEqual({ type: "handle", handle: "se" });
});

it("un contorno ofrece sus vértices y el centro de sus lados", () => {
  expect(gripAt(view, { x: 200, y: 20 }, outlined)).toEqual({ type: "vertex", index: 1 });
  expect(gripAt(view, { x: 150, y: 20 }, outlined)).toEqual({ type: "side", index: 0 });
  expect(middles({ ...view, scale: 0.1 }, contour)).toEqual([]);
});

it("una región tiene preferencia sobre la viñeta que la contiene", () => {
  const panel = {
    id: "p",
    geometry: { bbox: { x: 0, y: 0, width: 400, height: 400 }, contour: null },
  };
  expect(itemAt(view, { x: 110, y: 30 }, [box], [panel])).toEqual({ type: "item", id: "a" });
  expect(itemAt(view, { x: 110, y: 120 }, [box], [panel])).toEqual({ type: "item", id: "p" });
  expect(itemAt(view, { x: 5, y: 5 }, [box], [panel])).toBeNull();
});
