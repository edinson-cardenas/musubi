import { describe, expect, it } from "vitest";
import {
  boundsBetween,
  contains,
  contourProblem,
  geometryOf,
  contourShape,
  pick,
  resize,
  snap,
  translate,
} from "./geometry";

const page = { width: 400, height: 600 };
const points = (...pairs: [number, number][]) => pairs.map(([x, y]) => ({ x, y }));

describe("cajas", () => {
  it("se dibujan en cualquier dirección y no salen de la página", () => {
    const from = snap({ x: 390.4, y: 80.2 }, page);
    const to = snap({ x: 500, y: -10 }, page);
    expect(boundsBetween(from, to)).toEqual({ x: 390, y: 0, width: 10, height: 80 });
  });

  it("al cambiar de tamaño dejan quieto el lado opuesto y no se invierten", () => {
    const box = { x: 10, y: 20, width: 100, height: 50 };
    expect(resize(box, "se", { x: 60.4, y: 45 }, page)).toEqual({ x: 10, y: 20, width: 50, height: 25 });
    expect(resize(box, "w", { x: 300, y: 0 }, page)).toEqual({ x: 106, y: 20, width: 4, height: 50 });
    expect(resize(box, "n", { x: 0, y: -40 }, page)).toEqual({ x: 10, y: 0, width: 100, height: 70 });
  });

  it("al cambiar de tamaño no salen de la página por ningún lado", () => {
    const box = { x: 10, y: 20, width: 100, height: 50 };
    expect(resize(box, "nw", { x: -30, y: -40 }, page)).toEqual({ x: 0, y: 0, width: 110, height: 70 });
    expect(resize(box, "se", { x: 900, y: 900 }, page)).toEqual({
      x: 10,
      y: 20,
      width: 390,
      height: 580,
    });
    // Tampoco si ya medía menos que el mínimo, junto a un borde.
    const corner = { x: 398, y: 599, width: 2, height: 1 };
    expect(resize(corner, "se", { x: 390, y: 590 }, page)).toEqual(corner);
    const origin = { x: 0, y: 0, width: 1, height: 2 };
    expect(resize(origin, "nw", { x: 30, y: 40 }, page)).toEqual(origin);
  });

  it("se mueven con su contorno y se detienen en el borde", () => {
    const geometry = geometryOf(contourShape(points([10, 10], [50, 10], [30, 40])));
    const moved = translate(geometry, -100, 5.4, page);
    expect(moved.bbox).toEqual({ x: 0, y: 15, width: 40, height: 30 });
    expect(moved.contour).toEqual(points([0, 15], [40, 15], [20, 45]));
  });
});

describe("contornos", () => {
  it("la caja son sus límites", () => {
    const { bbox } = geometryOf(contourShape(points([5, 40], [90, 12], [60, 80])));
    expect(bbox).toEqual({ x: 5, y: 12, width: 85, height: 68 });
  });

  it("avisa de lo que el dominio rechaza", () => {
    expect(contourProblem(points([0, 0], [9, 0]))).toBe("few");
    expect(contourProblem(points([0, 0], [9, 0], [0, 0], [4, 4]))).toBe("repeated");
    expect(contourProblem(points([0, 0], [5, 5], [9, 9]))).toBe("flat");
    // Un lazo simétrico tiene área cero, pero lo que hay que decir es que se cruza.
    expect(contourProblem(points([0, 5], [10, 5], [5, 0], [5, 10]))).toBe("crossed");
    expect(contourProblem(points([0, 0], [50, 50], [50, 0], [0, 40]))).toBe("crossed");
    // Un vértice que toca otro lado también cuenta como cruce.
    expect(contourProblem(points([0, 0], [10, 0], [10, 10], [5, 0], [0, 10]))).toBe("crossed");
    expect(contourProblem(points([0, 0], [10, 0], [10, 10], [5, 3], [0, 10]))).toBeNull();
  });

  it("solo contiene lo que rodea", () => {
    const geometry = geometryOf(contourShape(points([0, 0], [100, 0], [0, 100])));
    expect(contains(geometry, { x: 20, y: 20 })).toBe(true);
    expect(contains(geometry, { x: 90, y: 90 })).toBe(false);
  });
});

it("al pulsar sobre varias formas se elige la más pequeña", () => {
  const item = (id: string, side: number) => ({
    id,
    geometry: { bbox: { x: 0, y: 0, width: side, height: side }, contour: null },
  });
  const items = [item("grande", 100), item("pequeña", 20), item("mediana", 50)];
  expect(pick(items, { x: 10, y: 10 })?.id).toBe("pequeña");
  expect(pick(items, { x: 40, y: 40 })?.id).toBe("mediana");
  expect(pick(items, { x: 200, y: 200 })).toBeNull();
});
