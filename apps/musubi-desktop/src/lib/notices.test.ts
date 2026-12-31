import { expect, it } from "vitest";
import type { PageItem } from "../generated/types";
import { groupNotices, pageRanges } from "./notices";

const page = (number: number, notice: string | null): PageItem => ({
  id: String(number),
  number,
  regions: 0,
  panels: 0,
  conflicts: 0,
  image: null,
  size: null,
  notice,
  unavailable: null,
});

it("junta las páginas a las que les pasó lo mismo", () => {
  const pages = [page(1, "a"), page(2, null), page(3, "b"), page(4, "a")];
  expect(groupNotices(pages)).toEqual([
    { notice: "a", pages: [1, 4] },
    { notice: "b", pages: [3] },
  ]);
  expect(groupNotices([page(1, null)])).toEqual([]);
});

it("resume los números seguidos", () => {
  expect(pageRanges([3])).toBe("Página 3");
  expect(pageRanges([3, 4])).toBe("Páginas 3 y 4");
  expect(pageRanges([1, 2, 3, 52, 60])).toBe("Páginas 1 a 3, 52 y 60");
  expect(pageRanges([1, 3, 4, 5])).toBe("Páginas 1 y 3 a 5");
});
