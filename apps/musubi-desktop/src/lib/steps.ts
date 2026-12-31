export interface Step {
  name: string;
  /** Lo que ya se puede hacer. Sin él, el paso no existe todavía. */
  now?: string;
}

/** Los siete pasos de un capítulo (docs/diseno-interfaz.md). */
export const STEPS: readonly Step[] = [
  { name: "Páginas", now: "Se importan desde la consola" },
  { name: "Globos", now: "Se detectan desde la consola y se corrigen aquí" },
  { name: "Guion", now: "Escribes aquí el texto original" },
  { name: "Limpieza" },
  { name: "Traducción" },
  { name: "Rotulación" },
  { name: "Revisión" },
];
