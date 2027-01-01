import { expect, it } from "vitest";
import type { ConflictView, PageView, SourceText } from "../generated/types";
import { conflictOf, explain } from "./conflicts";

const geometry = { bbox: { x: 0, y: 0, width: 10, height: 10 }, contour: null };
const region = (id: string, sourceText: SourceText = { state: "unset" }) => ({
  id,
  kind: "dialogueBubble" as const,
  geometry,
  sourceText,
});
const conflict = (existing: string[], proposals: number): ConflictView => ({
  existing,
  proposals: Array.from({ length: proposals }, () => geometry),
});
const page: PageView = {
  id: "p",
  number: 1,
  width: 100,
  height: 100,
  image: "",
  regions: [region("a"), region("b", { state: "set", text: "hola" }), region("c")],
  panels: ["v", "w"].map((id) => ({ id, geometry })),
  conflicts: [conflict(["a"], 0), conflict(["b", "c"], 1)],
  revisions: { chapter: "1", pages: {} },
  history: { undo: null, redo: null },
};

it("cualquiera de sus elementos lleva al conflicto", () => {
  expect(conflictOf(page, "c")).toBe(page.conflicts[1]);
  expect(conflictOf(page, "v")).toBeNull();
  expect(conflictOf(page, null)).toBeNull();
});

it("explica cada caso con los números que se ven", () => {
  const told = (existing: string[], proposals: number) => {
    const { name, finding, explanation } = explain(page, conflict(existing, proposals));
    return [`${name}: ${finding}`, explanation];
  };
  expect(told(["b"], 2)).toEqual([
    "Región 2: 2 textos detectados",
    "El detector encuentra 2 textos donde tienes la región 2.",
  ]);
  expect(told(["a", "b", "c"], 1)).toEqual([
    "Regiones 1, 2 y 3: un texto detectado",
    "El detector encuentra un texto donde tienes las regiones 1, 2 y 3.",
  ]);
  expect(told(["a"], 1)[1]).toBe("El detector encuentra un texto que no encaja con la región 1.");
  expect(told(["a"], 0)).toEqual([
    "Región 1: no detectada",
    "El detector no encuentra la región 1.",
  ]);
  expect(told(["v", "w"], 1)).toEqual([
    "Viñetas 1 y 2: una viñeta detectada",
    "El detector encuentra una viñeta donde tienes las viñetas 1 y 2.",
  ]);
  expect(told(["w"], 3)[0]).toBe("Viñeta 2: 3 viñetas detectadas");
});

it("avisa de lo que se quita, y de su texto si lo tiene", () => {
  const { consequence, keep, accept } = explain(page, conflict(["b"], 2));
  expect(consequence).toBe(
    "Usar lo detectado quita la región 2 con su texto y pone las cajas que ves en ámbar, todavía sin leer. Puedes deshacerlo.",
  );
  expect([keep, accept]).toEqual(["Dejar lo mío", "Usar lo detectado"]);
  const panel = explain(page, conflict(["v"], 1));
  expect(panel.consequence).toBe(
    "Usar lo detectado quita la viñeta 1 y pone la caja que ves en ámbar. Puedes deshacerlo.",
  );
  const lost = explain(page, conflict(["b"], 0));
  expect(lost.consequence).toBe("Quitar la región 2 con su texto se puede deshacer.");
  expect([lost.keep, lost.accept]).toEqual(["Dejarla", "Quitarla"]);
  expect(explain(page, conflict(["a", "c"], 0)).consequence).toBe(
    "Quitar las regiones 1 y 3 se puede deshacer.",
  );
});
