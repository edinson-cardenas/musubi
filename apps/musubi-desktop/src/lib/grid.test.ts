import { expect, it } from "vitest";
import { moveInGrid } from "./grid";

it("las flechas recorren la cuadrícula sin salirse", () => {
  // Siete páginas en tres columnas.
  const move = (key: string, index: number) => moveInGrid(key, index, 3, 7);
  expect(move("ArrowRight", 2)).toBe(3);
  expect(move("ArrowLeft", 3)).toBe(2);
  expect(move("ArrowDown", 1)).toBe(4);
  expect(move("ArrowUp", 4)).toBe(1);
  expect(move("Home", 5)).toBe(0);
  expect(move("End", 5)).toBe(6);
  for (const [key, index] of [
    ["ArrowLeft", 0],
    ["ArrowUp", 2],
    ["ArrowRight", 6],
    ["ArrowDown", 5],
    ["Home", 0],
    ["a", 3],
  ] as const) {
    expect(move(key, index)).toBeNull();
  }
});
