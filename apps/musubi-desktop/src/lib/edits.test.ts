import { describe, expect, it } from "vitest";
import type { PageEdit, PageView, RegionView } from "../generated/types";
import { complete, preview, rename, without } from "./edits";

const geometry = (x: number) => ({ bbox: { x, y: 0, width: 10, height: 10 }, contour: null });
const region = (id: string, x: number): RegionView => ({
  id,
  kind: "dialogueBubble",
  geometry: geometry(x),
  sourceText: { state: "set", text: "hola" },
});
const page: PageView = {
  id: "p",
  number: 1,
  width: 400,
  height: 600,
  image: "",
  regions: [region("a", 0), region("b", 20), region("c", 40)],
  panels: [
    { id: "v", geometry: geometry(0) },
    { id: "w", geometry: geometry(50) },
  ],
  revisions: { chapter: "1", pages: { p: "1" } },
  history: { undo: null, redo: null },
};
const box = { type: "box" as const, bbox: { x: 7, y: 8, width: 9, height: 11 } };
const shown = (edit: PageEdit, provisional: string | null = null) =>
  preview(page, { edit, provisional });

describe("cómo se ve un cambio antes de guardarse", () => {
  it("crear añade al final, con su ID provisional y sin texto", () => {
    const contour = {
      type: "contour" as const,
      points: [
        { x: 5, y: 40 },
        { x: 90, y: 12 },
        { x: 60, y: 80 },
      ],
    };
    const { regions, panels } = shown(
      { type: "createRegion", kind: "sfxFloating", shape: contour },
      "nuevo",
    );
    expect(panels).toEqual(page.panels);
    expect(regions.map(({ id }) => id)).toEqual(["a", "b", "c", "nuevo"]);
    expect(regions[3]).toEqual({
      id: "nuevo",
      kind: "sfxFloating",
      geometry: { bbox: { x: 5, y: 12, width: 85, height: 68 }, contour: contour.points },
      sourceText: { state: "unset" },
    });
    expect(shown({ type: "createPanel", shape: box }, "nuevo").panels[2]).toEqual({
      id: "nuevo",
      geometry: { bbox: { x: 7, y: 8, width: 9, height: 11 }, contour: null },
    });
  });

  it("cambia solo lo que se edita", () => {
    const after = shown({ type: "setRegionShape", region: "b", shape: box });
    expect(after.regions[1]).toEqual({
      id: "b",
      kind: "dialogueBubble",
      geometry: { bbox: { x: 7, y: 8, width: 9, height: 11 }, contour: null },
      sourceText: { state: "set", text: "hola" },
    });
    expect([after.regions[0], after.regions[2]]).toEqual([region("a", 0), region("c", 40)]);
    const kind = shown({ type: "setRegionKind", region: "a", kind: "ignore" });
    expect(kind.regions.map((item) => item.kind)).toEqual([
      "ignore",
      "dialogueBubble",
      "dialogueBubble",
    ]);
    const panel = shown({ type: "setPanelShape", panel: "w", shape: box });
    expect(panel.panels.map((item) => item.geometry.bbox.x)).toEqual([0, 7]);
  });

  it("distingue el texto quitado a propósito del que falta por escribir", () => {
    const text = (value: string | null) =>
      shown({ type: "setSourceText", region: "a", text: value }).regions[0]!.sourceText;
    expect(text("先輩")).toEqual({ state: "set", text: "先輩" });
    expect(text(null)).toEqual({ state: "cleared" });
  });

  it("ordena y quita", () => {
    const ids = (items: { id: string }[]) => items.map(({ id }) => id);
    expect(ids(shown({ type: "orderRegions", regions: ["c", "a", "b"] }).regions)).toEqual([
      "c",
      "a",
      "b",
    ]);
    // Lo que no se nombra queda al final, en su orden.
    expect(ids(shown({ type: "orderRegions", regions: ["c"] }).regions)).toEqual(["c", "a", "b"]);
    expect(ids(shown({ type: "orderPanels", panels: ["w", "v"] }).panels)).toEqual(["w", "v"]);
    expect(ids(shown({ type: "archiveRegion", region: "b" }).regions)).toEqual(["a", "c"]);
    expect(ids(shown({ type: "archivePanel", panel: "v" }).panels)).toEqual(["w"]);
  });
});

it("un orden se manda con todo lo que hay en la página, y nada más", () => {
  expect(complete({ type: "orderRegions", regions: ["c", "x", "a"] }, page)).toEqual({
    type: "orderRegions",
    regions: ["c", "a", "b"],
  });
  expect(complete({ type: "orderPanels", panels: ["w"] }, page)).toEqual({
    type: "orderPanels",
    panels: ["w", "v"],
  });
  const other: PageEdit = { type: "archiveRegion", region: "a" };
  expect(complete(other, page)).toBe(other);
});

it("el ID definitivo sustituye al provisional en todas las ediciones que lo nombran", () => {
  const cases: [PageEdit, PageEdit][] = [
    [
      { type: "orderRegions", regions: ["a", "x", "b"] },
      { type: "orderRegions", regions: ["a", "id", "b"] },
    ],
    [
      { type: "orderPanels", panels: ["x", "v"] },
      { type: "orderPanels", panels: ["id", "v"] },
    ],
    [
      { type: "setRegionShape", region: "x", shape: box },
      { type: "setRegionShape", region: "id", shape: box },
    ],
    [
      { type: "setPanelShape", panel: "x", shape: box },
      { type: "setPanelShape", panel: "id", shape: box },
    ],
    [
      { type: "setSourceText", region: "x", text: "x" },
      { type: "setSourceText", region: "id", text: "x" },
    ],
    [
      { type: "setRegionKind", region: "x", kind: "ignore" },
      { type: "setRegionKind", region: "id", kind: "ignore" },
    ],
    [
      { type: "archiveRegion", region: "x" },
      { type: "archiveRegion", region: "id" },
    ],
    [
      { type: "archivePanel", panel: "x" },
      { type: "archivePanel", panel: "id" },
    ],
    [
      { type: "archiveRegion", region: "a" },
      { type: "archiveRegion", region: "a" },
    ],
  ];
  for (const [before, after] of cases) expect(rename(before, "x", "id")).toEqual(after);
});

it("lo que no llegó a existir desaparece de las demás ediciones", () => {
  expect(without({ type: "orderRegions", regions: ["a", "x", "b"] }, "x")).toEqual({
    type: "orderRegions",
    regions: ["a", "b"],
  });
  expect(without({ type: "orderPanels", panels: ["x", "v"] }, "x")).toEqual({
    type: "orderPanels",
    panels: ["v"],
  });
  expect(without({ type: "setSourceText", region: "x", text: "y" }, "x")).toBeNull();
  expect(without({ type: "archivePanel", panel: "x" }, "x")).toBeNull();
  const other: PageEdit = { type: "archiveRegion", region: "a" };
  expect(without(other, "x")).toEqual(other);
});
