import { expect, it } from "vitest";
import type { RecentProject } from "../generated/types";
import { recentDetail, visibleRecents } from "./recents";

const recent = (id: number, name: string, folder: string): RecentProject => ({
  id,
  name,
  folder,
  sourceLanguage: "ja",
  pages: 25,
});
const RECENTS = [
  recent(1, "cap 10", "El último tren"),
  recent(2, "Órbita", "Manga"),
  recent(3, "cap 2", "El último tren"),
  recent(4, "cap 2", "Torre Cero"),
];
const ids = (search: string, order: "recent" | "name" = "recent") =>
  visibleRecents(RECENTS, search, order).map(({ id }) => id);

it("sin buscar conserva el orden en que se abrieron", () => {
  expect(ids("")).toEqual([1, 2, 3, 4]);
  expect(ids("   ")).toEqual([1, 2, 3, 4]);
});

it("por nombre cuenta los números por su valor y desempata con la carpeta", () => {
  expect(ids("", "name")).toEqual([3, 4, 1, 2]);
  expect(RECENTS.map(({ id }) => id)).toEqual([1, 2, 3, 4]);
});

it("busca todas las palabras en el nombre y la carpeta, sin tildes ni mayúsculas", () => {
  expect(ids("orbita")).toEqual([2]);
  expect(ids("ULTIMO 2")).toEqual([3]);
  expect(ids("cap", "name")).toEqual([3, 4, 1]);
  expect(ids("nada")).toEqual([]);
});

it("el detalle dice las páginas y la carpeta, si la hay", () => {
  expect(recentDetail(recent(1, "cap", "Tren"))).toBe("25 páginas, en Tren");
  expect(recentDetail({ ...recent(1, "cap", ""), pages: 1 })).toBe("1 página");
});
