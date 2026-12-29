// Dibujo de un contorno punto a punto y edición de sus vértices.

import type { Point } from "../generated/types";
import { type ContourProblem, contourProblem, touch } from "./geometry";

/** Contorno a medio dibujar. Todavía no se ha guardado nada. */
export interface ContourDraft {
  points: Point[];
  /** Región que lo recibirá. `null` crea una. */
  region: string | null;
}

export const PROBLEMS: Record<ContourProblem, string> = {
  few: "Un contorno necesita al menos 3 puntos.",
  repeated: "Hay dos puntos en el mismo sitio.",
  flat: "Los puntos están en línea.",
  crossed: "El contorno se cruza.",
};

/** Añade un punto, salvo que repita el último. */
export function addPoint(draft: ContourDraft, point: Point): ContourDraft {
  const last = draft.points.at(-1);
  if (last && last.x === point.x && last.y === point.y) return draft;
  return { ...draft, points: [...draft.points, point] };
}

/** Quita el último punto. Sin puntos no queda contorno. */
export function removeLast(draft: ContourDraft): ContourDraft | null {
  const points = draft.points.slice(0, -1);
  return points.length > 0 ? { ...draft, points } : null;
}

/** El puntero está sobre el primer punto y se puede cerrar ahí. */
export function closesAt(draft: ContourDraft, point: Point, tolerance: number): boolean {
  const first = draft.points[0];
  return (
    first !== undefined &&
    draft.points.length >= 3 &&
    Math.hypot(point.x - first.x, point.y - first.y) <= tolerance
  );
}

/** El trazo abierto se cruza consigo mismo. */
export function crossesItself(points: readonly Point[]): boolean {
  const segments = points.slice(1).map((point, index) => [points[index]!, point] as const);
  return segments.some(([a, b], first) =>
    segments.slice(first + 2).some(([c, d]) => touch(a, b, c, d)),
  );
}

export const draftProblem = (draft: ContourDraft): ContourProblem | null =>
  contourProblem(draft.points);

export function moveVertex(points: readonly Point[], index: number, point: Point): Point[] {
  return points.map((other, position) => (position === index ? point : other));
}

/** Inserta un vértice en el lado que empieza en `side`. */
export function insertVertex(points: readonly Point[], side: number, point: Point): Point[] {
  return points.toSpliced(side + 1, 0, point);
}

/** Quita un vértice, o `null` si no quedarían los necesarios. */
export function removeVertex(points: readonly Point[], index: number): Point[] | null {
  return points.length > 3 ? points.toSpliced(index, 1) : null;
}
