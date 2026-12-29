import { describe, expect, it } from "vitest";
import {
  addPoint,
  closesAt,
  crossesItself,
  draftProblem,
  insertVertex,
  moveVertex,
  removeLast,
  removeVertex,
  type ContourDraft,
} from "./contour";

const empty: ContourDraft = { points: [], region: null };
const draw = (...pairs: [number, number][]) =>
  pairs.reduce((draft, [x, y]) => addPoint(draft, { x, y }), empty);

describe("contorno punto a punto", () => {
  it("se cierra en el primer punto cuando ya hay tres", () => {
    const two = draw([10, 10], [60, 10]);
    expect(closesAt(two, { x: 10, y: 10 }, 5)).toBe(false);
    const three = addPoint(two, { x: 40, y: 50 });
    expect(closesAt(three, { x: 13, y: 12 }, 5)).toBe(true);
    expect(closesAt(three, { x: 20, y: 12 }, 5)).toBe(false);
    expect(draftProblem(three)).toBeNull();
  });

  it("no repite un punto al pulsar dos veces en el mismo sitio", () => {
    expect(draw([10, 10], [10, 10], [20, 10]).points).toHaveLength(2);
  });

  it("quita el último punto y desaparece con el primero", () => {
    const draft = draw([10, 10], [60, 10]);
    const one = removeLast(draft)!;
    expect(one.points).toEqual([{ x: 10, y: 10 }]);
    expect(removeLast(one)).toBeNull();
  });

  it("detecta el cruce sin haberlo cerrado y conserva los puntos", () => {
    const draft = draw([0, 0], [50, 50], [50, 0], [0, 40]);
    expect(crossesItself(draft.points)).toBe(true);
    expect(draftProblem(draft)).toBe("crossed");
    expect(draft.points).toHaveLength(4);
    expect(crossesItself(removeLast(draft)!.points)).toBe(false);
  });
});

describe("vértices", () => {
  const triangle = draw([0, 0], [10, 0], [0, 10]).points;

  it("se añaden en su lado, también en el que cierra", () => {
    expect(insertVertex(triangle, 0, { x: 5, y: 1 })[1]).toEqual({ x: 5, y: 1 });
    expect(insertVertex(triangle, 2, { x: 1, y: 5 }).at(-1)).toEqual({ x: 1, y: 5 });
  });

  it("se mueven y se quitan mientras queden tres", () => {
    const square = insertVertex(triangle, 1, { x: 10, y: 10 });
    expect(moveVertex(square, 2, { x: 9, y: 9 })[2]).toEqual({ x: 9, y: 9 });
    expect(removeVertex(square, 2)).toEqual(triangle);
    expect(removeVertex(triangle, 0)).toBeNull();
  });
});
