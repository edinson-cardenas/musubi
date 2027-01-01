import { expect, it } from "vitest";
import type { RegionKind, RegionView, SourceText } from "../generated/types";
import { ALL_LAYERS, layersFor, textProgress, visible } from "./layers";

const NONE = { boxes: false, order: false, panels: false };

it("al marcar se ve lo que ya está marcado", () => {
  expect(layersFor("panel", NONE)).toEqual({ ...NONE, panels: true });
  expect(layersFor("region", NONE)).toEqual({ ...NONE, boxes: true });
  expect(layersFor("contour", NONE)).toEqual({ ...NONE, boxes: true });
  expect(layersFor("select", NONE)).toEqual(NONE);
  expect(layersFor("pan", ALL_LAYERS)).toEqual(ALL_LAYERS);
});

it("lo elegido se ve aunque su capa esté oculta", () => {
  const items = [{ id: "a" }, { id: "b" }];
  expect(visible(items, true, null)).toEqual(items);
  expect(visible(items, false, "b")).toEqual([{ id: "b" }]);
  expect(visible(items, false, null)).toEqual([]);
});

it("solo falta lo que se lee y nadie ha escrito", () => {
  const region = (kind: RegionKind, sourceText: SourceText) =>
    ({ id: "", kind, sourceText }) as RegionView;
  const regions = [
    region("dialogueBubble", { state: "set", text: "先輩" }),
    region("sfxFloating", { state: "unset" }),
    // Dejarlo sin texto a propósito también es decidirlo.
    region("backgroundText", { state: "cleared" }),
    region("ignore", { state: "unset" }),
  ];
  expect(textProgress(regions)).toEqual({ total: 3, missing: 1 });
  expect(textProgress([])).toEqual({ total: 0, missing: 0 });
});
