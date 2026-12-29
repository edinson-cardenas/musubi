import { expect, it } from "vitest";
import { dropIndex, move } from "./reorder";

it("mueve hacia los dos lados y no sale de la lista", () => {
  expect(move(["a", "b", "c", "d"], 0, 2)).toEqual(["b", "c", "a", "d"]);
  expect(move(["a", "b", "c", "d"], 3, 1)).toEqual(["a", "d", "b", "c"]);
  expect(move(["a", "b"], 0, 9)).toEqual(["b", "a"]);
  expect(move(["a", "b"], 1, -3)).toEqual(["b", "a"]);
});

it("suelta la fila donde está el puntero", () => {
  const middles = [10, 30, 50, 70];
  expect(dropIndex(middles, 0, 5)).toBe(0);
  expect(dropIndex(middles, 0, 35)).toBe(1);
  expect(dropIndex(middles, 0, 100)).toBe(3);
  expect(dropIndex(middles, 3, 20)).toBe(1);
  expect(dropIndex(middles, 2, 50)).toBe(2);
});
