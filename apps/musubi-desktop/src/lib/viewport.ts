// Única transformación entre la página y la pantalla. La usan el dibujo y la
// lectura del puntero, así que lo que se ve es lo que se guarda (§4.2).

import type { Point } from "../generated/types";

/** Tamaño en píxeles de CSS o de página, según el caso. */
export interface Size {
  width: number;
  height: number;
}

export interface Viewport {
  /** Píxeles de CSS que ocupa un píxel de la página. */
  scale: number;
  /** Posición de la esquina de la página, en píxeles de CSS del lienzo. */
  x: number;
  y: number;
}

const MARGIN = 12;
/** Píxeles de pantalla por píxel de la página en el mayor aumento. */
const MAX_ZOOM = 32;
/** Parte de la página que siempre queda a la vista, en píxeles de CSS. */
const VISIBLE = 64;

export function toScreen(view: Viewport, point: Point): Point {
  return { x: point.x * view.scale + view.x, y: point.y * view.scale + view.y };
}

export function toPage(view: Viewport, point: Point): Point {
  return { x: (point.x - view.x) / view.scale, y: (point.y - view.y) / view.scale };
}

/** Muestra la página entera, centrada. */
export function fit(page: Size, area: Size): Viewport {
  const available = {
    width: Math.max(area.width - 2 * MARGIN, 1),
    height: Math.max(area.height - 2 * MARGIN, 1),
  };
  const scale = Math.min(available.width / page.width, available.height / page.height);
  return {
    scale,
    x: (area.width - page.width * scale) / 2,
    y: (area.height - page.height * scale) / 2,
  };
}

/**
 * Cambia la escala sin mover el punto de la página que está bajo `anchor`.
 * `ratio` son los píxeles de pantalla por píxel de CSS.
 */
export function zoomTo(
  view: Viewport,
  scale: number,
  anchor: Point,
  page: Size,
  area: Size,
  ratio: number,
): Viewport {
  const smallest = Math.min(fit(page, area).scale / 2, 1 / ratio);
  const next = Math.min(Math.max(scale, smallest), MAX_ZOOM / ratio);
  const fixed = toPage(view, anchor);
  return keepVisible(
    { scale: next, x: anchor.x - fixed.x * next, y: anchor.y - fixed.y * next },
    page,
    area,
  );
}

export function pan(view: Viewport, dx: number, dy: number, page: Size, area: Size): Viewport {
  return keepVisible({ ...view, x: view.x + dx, y: view.y + dy }, page, area);
}

/** Aumento respecto de los píxeles de la pantalla: 1 es el tamaño real. */
export function zoomLevel(view: Viewport, ratio: number): number {
  return view.scale * ratio;
}

/** Escala que muestra cada píxel de la página en `zoom` de la pantalla. */
export function scaleFor(zoom: number, ratio: number): number {
  return zoom / ratio;
}

/** Impide perder de vista la página al desplazarla. */
function keepVisible(view: Viewport, page: Size, area: Size): Viewport {
  const clamp = (offset: number, length: number, available: number) => {
    const visible = Math.min(VISIBLE, length * view.scale, available);
    return Math.min(Math.max(offset, visible - length * view.scale), available - visible);
  };
  return {
    scale: view.scale,
    x: clamp(view.x, page.width, area.width),
    y: clamp(view.y, page.height, area.height),
  };
}
