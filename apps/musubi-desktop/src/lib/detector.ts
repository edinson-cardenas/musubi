// Detectar los globos, los textos y las viñetas del proyecto abierto.

import type { DetectStage, DetectStep, DetectView } from "../generated/types";
import type { Backend, Session } from "./session";
import { Work, type WorkState } from "./work";

/** Lo que hay que contar de la última detección. */
export type Detected = Omit<DetectView, "project">;

export type DetectorState = WorkState<DetectStep, Detected>;

/** Etapas que se muestran, en su orden. */
export const STAGES: readonly { stage: DetectStage; label: string }[] = [
  { stage: "balloons", label: "Buscando los globos y los textos" },
  { stage: "outlines", label: "Siguiendo el contorno de los globos" },
  { stage: "panels", label: "Buscando las viñetas y el orden" },
  { stage: "kinds", label: "Proponiendo el tipo de cada texto" },
  { stage: "texts", label: "Leyendo los textos" },
];

const IDLE: DetectorState = { error: null, busy: false, progress: null, outcome: null };

export class Detector extends Work<DetectStep, Detected, DetectorState> {
  readonly #backend: Pick<Backend, "detect" | "cancelWork">;
  readonly #session: Pick<Session, "snapshot" | "update" | "show">;

  constructor(
    backend: Pick<Backend, "detect" | "cancelWork">,
    session: Pick<Session, "snapshot" | "update" | "show">,
  ) {
    super(IDLE, () => backend.cancelWork());
    this.#backend = backend;
    this.#session = session;
  }

  /** Antes hay que haber guardado lo que estuviera a medias en la página. */
  detect(): Promise<void> {
    return this.run(async () => {
      this.set({
        outcome: null,
        progress: { stage: "balloons", settled: 0, total: 0, cancelling: false },
      });
      const { project, ...outcome } = await this.#backend.detect();
      await this.#session.update(project);
      // La página a la vista puede tener ya otras regiones.
      const { page } = this.#session.snapshot();
      if (page) await this.#session.show(page.id);
      this.conclude({ outcome });
    });
  }
}
