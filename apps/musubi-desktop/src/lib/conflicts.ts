// Conflictos: el detector no coincide con lo que marcó el editor, que decide.

import type { ConflictView, PageView } from "../generated/types";

export interface Dispute {
  /** Lo que ya estaba, con mayúscula: «Regiones 2 y 3». */
  name: string;
  /** Qué encontró el detector, en pocas palabras. */
  finding: string;
  /** Lo mismo, en una frase. */
  explanation: string;
  /** Qué pasa si se le hace caso. */
  consequence: string;
  keep: string;
  accept: string;
}

const LIST = new Intl.ListFormat("es", { type: "conjunction" });

export const conflictOf = (page: PageView, id: string | null): ConflictView | null =>
  page.conflicts.find(({ existing }) => existing.some((other) => other === id)) ?? null;

/** Explica un conflicto con los números que se ven en la página. */
export function explain(page: PageView, conflict: ConflictView): Dispute {
  const { existing, proposals } = conflict;
  const panels = page.panels.some(({ id }) => existing.includes(id));
  const items = panels ? page.panels : page.regions;
  const numbers = items.flatMap(({ id }, index) => (existing.includes(id) ? [index + 1] : []));
  const many = numbers.length > 1;
  const noun = panels ? (many ? "viñetas" : "viñeta") : many ? "regiones" : "región";
  const name = `${noun} ${LIST.format(numbers.map(String))}`;
  const mine = `${many ? "las" : "la"} ${name}`;
  const count = proposals.length;
  const single = count === 1;
  const found = panels
    ? single ? "una viñeta" : `${count} viñetas`
    : single ? "un texto" : `${count} textos`;
  const detected = `detectad${panels ? "a" : "o"}${single ? "" : "s"}`;
  const texts = page.regions.filter(
    ({ id, sourceText }) => existing.includes(id) && sourceText.state === "set",
  ).length;
  const lost = texts === 0 ? "" : texts === 1 ? " con su texto" : " con sus textos";
  const title = name[0]!.toUpperCase() + name.slice(1);
  if (count === 0) {
    return {
      name: title,
      finding: many ? "no detectadas" : "no detectada",
      explanation: `El detector no encuentra ${mine}.`,
      consequence: `Quitar ${mine}${lost} se puede deshacer.`,
      keep: many ? "Dejarlas" : "Dejarla",
      accept: many ? "Quitarlas" : "Quitarla",
    };
  }
  const unread = panels ? "" : ", todavía sin leer";
  return {
    name: title,
    finding: `${found} ${detected}`,
    explanation:
      many || !single
        ? `El detector encuentra ${found} donde tienes ${mine}.`
        : `El detector encuentra ${found} que no encaja con ${mine}.`,
    consequence: `Usar lo detectado quita ${mine}${lost} y pone ${single ? "la caja que ves" : "las cajas que ves"} en ámbar${unread}. Puedes deshacerlo.`,
    keep: "Dejar lo mío",
    accept: "Usar lo detectado",
  };
}

/** Quita `ids` de los conflictos. El que se queda sin nada desaparece. */
export const withoutElements = (
  conflicts: readonly ConflictView[],
  ids: readonly string[],
): ConflictView[] =>
  conflicts
    .map((conflict) => ({
      ...conflict,
      existing: conflict.existing.filter((id) => !ids.includes(id)),
    }))
    .filter(({ existing }) => existing.length > 0);
