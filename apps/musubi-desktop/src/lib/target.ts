// Qué hay bajo el puntero.

import type { Geometry, Point } from "../generated/types";
import { HANDLES, type Handle, handlePoint, pick, sides } from "./geometry";
import { toPage, toScreen, type Viewport } from "./viewport";

export interface Item {
  id: string;
  geometry: Geometry;
}

export type Target =
  | { type: "handle"; handle: Handle }
  | { type: "vertex"; index: number }
  /** Centro de un lado, donde se añade un vértice. */
  | { type: "side"; index: number }
  | { type: "item"; id: string };

/** Distancia a la que se acierta un asidero, en píxeles de CSS. */
export const REACH = 8;
/** Los lados más cortos no muestran dónde añadir un vértice. */
const SHORT_SIDE = 28;

/** Asidero de `item` que está bajo `pointer`, en píxeles de CSS. */
export function gripAt(view: Viewport, pointer: Point, item: Item): Target | null {
  const near = (point: Point) => {
    const screen = toScreen(view, point);
    return Math.max(Math.abs(screen.x - pointer.x), Math.abs(screen.y - pointer.y)) <= REACH;
  };
  const { bbox, contour } = item.geometry;
  if (!contour) {
    const handle = HANDLES.find((name) => near(handlePoint(bbox, name)));
    return handle ? { type: "handle", handle } : null;
  }
  // El último dibujado queda encima.
  const vertex = contour.findLastIndex(near);
  if (vertex >= 0) return { type: "vertex", index: vertex };
  const side = middles(view, contour).find(({ point }) => near(point));
  return side ? { type: "side", index: side.index } : null;
}

/** Centros de los lados en los que cabe un vértice nuevo. */
export function middles(
  view: Viewport,
  contour: readonly Point[],
): { index: number; point: Point }[] {
  return sides(contour).flatMap(([a, b], index) =>
    Math.hypot(b.x - a.x, b.y - a.y) * view.scale < SHORT_SIDE
      ? []
      : [{ index, point: { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 } }],
  );
}

/** Región bajo el puntero o, si no hay, viñeta. */
export function itemAt(
  view: Viewport,
  pointer: Point,
  regions: readonly Item[],
  panels: readonly Item[],
): Target | null {
  const point = toPage(view, pointer);
  const item = pick(regions, point) ?? pick(panels, point);
  return item ? { type: "item", id: item.id } : null;
}
