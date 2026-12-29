// Geometría de regiones y viñetas en píxeles de la página. Lo que edita el
// usuario se ajusta a píxeles enteros.

import type { Bounds, Geometry, Point, Shape } from "../generated/types";
import type { Size } from "./viewport";

export const HANDLES = ["nw", "n", "ne", "e", "se", "s", "sw", "w"] as const;
export type Handle = (typeof HANDLES)[number];

/** Lado mínimo de una caja, en píxeles de la página. */
export const MIN_SIDE = 4;

const clamp = (value: number, low: number, high: number) => Math.min(Math.max(value, low), high);

/** Píxel de la página más cercano a `point`. */
export function snap(point: Point, page: Size): Point {
  return {
    x: clamp(Math.round(point.x), 0, page.width),
    y: clamp(Math.round(point.y), 0, page.height),
  };
}

export function boundsBetween(from: Point, to: Point): Bounds {
  return {
    x: Math.min(from.x, to.x),
    y: Math.min(from.y, to.y),
    width: Math.abs(to.x - from.x),
    height: Math.abs(to.y - from.y),
  };
}

export function boundsOf(points: readonly Point[]): Bounds {
  const xs = points.map((point) => point.x);
  const ys = points.map((point) => point.y);
  return boundsBetween(
    { x: Math.min(...xs), y: Math.min(...ys) },
    { x: Math.max(...xs), y: Math.max(...ys) },
  );
}

export function handlePoint(bounds: Bounds, handle: Handle): Point {
  const x = handle.includes("w") ? 0 : handle.includes("e") ? 1 : 0.5;
  const y = handle.includes("n") ? 0 : handle.includes("s") ? 1 : 0.5;
  return { x: bounds.x + bounds.width * x, y: bounds.y + bounds.height * y };
}

/** Lleva un asidero a `point`. El lado o la esquina opuestos no se mueven. */
export function resize(bounds: Bounds, handle: Handle, point: Point, page: Size): Bounds {
  const target = snap(point, page);
  // El límite de la página manda sobre el lado mínimo.
  let left = Math.round(bounds.x);
  let top = Math.round(bounds.y);
  let right = Math.round(bounds.x + bounds.width);
  let bottom = Math.round(bounds.y + bounds.height);
  if (handle.includes("w")) left = Math.max(0, Math.min(target.x, right - MIN_SIDE));
  if (handle.includes("e")) right = Math.min(page.width, Math.max(target.x, left + MIN_SIDE));
  if (handle.includes("n")) top = Math.max(0, Math.min(target.y, bottom - MIN_SIDE));
  if (handle.includes("s")) bottom = Math.min(page.height, Math.max(target.y, top + MIN_SIDE));
  return { x: left, y: top, width: right - left, height: bottom - top };
}

/** Desplaza una forma sin deformarla ni sacarla de la página. */
export function translate(geometry: Geometry, dx: number, dy: number, page: Size): Geometry {
  const { bbox, contour } = geometry;
  const shift = {
    x: clamp(Math.round(dx), Math.ceil(-bbox.x), Math.floor(page.width - bbox.x - bbox.width)),
    y: clamp(Math.round(dy), Math.ceil(-bbox.y), Math.floor(page.height - bbox.y - bbox.height)),
  };
  return {
    bbox: { ...bbox, x: bbox.x + shift.x, y: bbox.y + shift.y },
    contour: contour?.map((point) => ({ x: point.x + shift.x, y: point.y + shift.y })) ?? null,
  };
}

export const boxShape = (bbox: Bounds): Shape => ({ type: "box", bbox });

export const contourShape = (points: readonly Point[]): Shape => ({
  type: "contour",
  points: [...points],
});

export function shapeOf(geometry: Geometry): Shape {
  return geometry.contour ? contourShape(geometry.contour) : boxShape(geometry.bbox);
}

/** Geometría que tendrá `shape` al guardarla. */
export function geometryOf(shape: Shape): Geometry {
  return shape.type === "box"
    ? { bbox: shape.bbox, contour: null }
    : { bbox: boundsOf(shape.points), contour: shape.points };
}

export function contains(geometry: Geometry, point: Point): boolean {
  const { bbox, contour } = geometry;
  const inside =
    point.x >= bbox.x &&
    point.x <= bbox.x + bbox.width &&
    point.y >= bbox.y &&
    point.y <= bbox.y + bbox.height;
  if (!inside || !contour) return inside;
  let odd = false;
  for (const [a, b] of sides(contour)) {
    if (a.y > point.y !== b.y > point.y) {
      const x = a.x + ((point.y - a.y) / (b.y - a.y)) * (b.x - a.x);
      if (point.x < x) odd = !odd;
    }
  }
  return odd;
}

/** Elemento más pequeño que contiene `point`: suele ser el que se busca. */
export function pick<T extends { geometry: Geometry }>(items: readonly T[], point: Point): T | null {
  const area = ({ geometry: { bbox } }: T) => bbox.width * bbox.height;
  return items
    .filter((item) => contains(item.geometry, point))
    .reduce<T | null>((best, item) => (best && area(best) <= area(item) ? best : item), null);
}

/** Lados de un contorno cerrado. */
export function sides(points: readonly Point[]): [Point, Point][] {
  return points.map((point, index) => [point, points[(index + 1) % points.length] ?? point]);
}

export type ContourProblem = "few" | "repeated" | "flat" | "crossed";

/**
 * Por qué el dominio rechazaría un contorno, o `null` si lo admite. Solo
 * adelanta el aviso: quien decide es Rust al guardar.
 */
export function contourProblem(points: readonly Point[]): ContourProblem | null {
  if (points.length < 3) return "few";
  const seen = new Set(points.map((point) => `${point.x} ${point.y}`));
  if (seen.size < points.length) return "repeated";
  if (points.every((point) => turn(points[0]!, points[1]!, point) === 0)) return "flat";
  const edges = sides(points);
  for (let first = 0; first < edges.length; first++) {
    for (let second = first + 2; second < edges.length; second++) {
      if (first === 0 && second === edges.length - 1) continue;
      const [a, b] = edges[first]!;
      const [c, d] = edges[second]!;
      if (touch(a, b, c, d)) return "crossed";
    }
  }
  return null;
}

/** Los segmentos `ab` y `cd` se cruzan o se tocan. */
export function touch(a: Point, b: Point, c: Point, d: Point): boolean {
  const [o1, o2] = [turn(a, b, c), turn(a, b, d)];
  const [o3, o4] = [turn(c, d, a), turn(c, d, b)];
  if (o1 * o2 < 0 && o3 * o4 < 0) return true;
  return (
    (o1 === 0 && within(a, b, c)) ||
    (o2 === 0 && within(a, b, d)) ||
    (o3 === 0 && within(c, d, a)) ||
    (o4 === 0 && within(c, d, b))
  );
}

function turn(a: Point, b: Point, c: Point): number {
  return (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
}

function within(a: Point, b: Point, point: Point): boolean {
  return (
    point.x >= Math.min(a.x, b.x) &&
    point.x <= Math.max(a.x, b.x) &&
    point.y >= Math.min(a.y, b.y) &&
    point.y <= Math.max(a.y, b.y)
  );
}
