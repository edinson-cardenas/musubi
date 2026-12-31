import type { RegionView } from "../generated/types";
import type { Tool } from "./shortcuts";

/** Lo que se dibuja sobre la página. Lo elegido se ve siempre. */
export interface Layers {
  boxes: boolean;
  order: boolean;
  panels: boolean;
}

export const ALL_LAYERS: Layers = { boxes: true, order: true, panels: true };

/** Al elegir una herramienta para marcar se muestra lo que ya está marcado. */
export function layersFor(tool: Tool, layers: Layers): Layers {
  if (tool === "panel") return { ...layers, panels: true };
  return tool === "region" || tool === "contour" ? { ...layers, boxes: true } : layers;
}

/** Los elementos de una capa visible, y el elegido aunque no lo sea. */
export function visible<T extends { id: string }>(
  items: readonly T[],
  shown: boolean,
  selected: string | null,
): T[] {
  return items.filter(({ id }) => shown || id === selected);
}

/** Textos que hay que escribir y cuántos faltan. Lo descartado no se lee. */
export function textProgress(regions: readonly RegionView[]): { total: number; missing: number } {
  const texts = regions.filter(({ kind }) => kind !== "ignore");
  return {
    total: texts.length,
    missing: texts.filter(({ sourceText }) => sourceText.state === "unset").length,
  };
}
