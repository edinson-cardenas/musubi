import { expect, it } from "vitest";
import type { PageItem } from "../generated/types";
import { firstScreen } from "./steps";

const page = (change: Partial<PageItem> = {}): PageItem => ({
  id: "1",
  number: 1,
  regions: 0,
  panels: 0,
  conflicts: 0,
  image: "imagen",
  size: { width: 10, height: 10 },
  notice: null,
  unavailable: null,
  ...change,
});
const first = (...pages: PageItem[]) =>
  firstScreen({ name: "cap01", sourceLanguage: "ja", pages, synced: false });

it("se entra en Páginas si falta alguna o no se ha empezado", () => {
  const missing = page({ unavailable: { reason: "Falta", recovery: "repeat" } });
  expect(first()).toBe("pages");
  expect(first(page(), page())).toBe("pages");
  expect(first(page({ regions: 1 }), missing)).toBe("pages");
  expect(first(page(), page({ regions: 1 }))).toBe("balloons");
  expect(first(page({ panels: 1 }))).toBe("balloons");
});
