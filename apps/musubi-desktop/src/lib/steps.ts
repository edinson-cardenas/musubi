import type { ProjectView } from "../generated/types";

/** Pantallas de un capítulo que ya existen. */
export type Screen = "pages" | "balloons";

export interface Step {
  name: string;
  /** Lo que ya se puede hacer. Sin él, el paso no existe todavía. */
  now?: string;
  /** Su pantalla, si la tiene. */
  screen?: Screen;
}

/** Los siete pasos de un capítulo (docs/diseno-interfaz.md). */
export const STEPS: readonly Step[] = [
  { name: "Páginas", now: "Creas el proyecto con una carpeta de imágenes", screen: "pages" },
  {
    name: "Globos",
    now: "Se detectan desde la consola y se corrigen aquí",
    screen: "balloons",
  },
  { name: "Guion", now: "Escribes aquí el texto original" },
  { name: "Limpieza" },
  { name: "Traducción" },
  { name: "Rotulación" },
  { name: "Revisión" },
];

/**
 * Pantalla con la que se entra en un proyecto. Páginas, si falta alguna o no se
 * ha marcado nada todavía.
 */
export function firstScreen({ pages }: ProjectView): Screen {
  const complete = pages.every((page) => page.unavailable === null);
  const started = pages.some((page) => page.regions > 0 || page.panels > 0);
  return complete && started ? "balloons" : "pages";
}
