// Instalar los modelos que faltan para detectar y leer los textos.

import type { InstallStep, ModelsView } from "../generated/types";
import type { Backend } from "./session";
import { toCommandError } from "./session";
import { Work, type WorkState } from "./work";

export interface InstallerState extends WorkState<InstallStep, "installed" | "cancelled"> {
  /** Lo que falta por instalar. `null` si todavía no se sabe. */
  models: ModelsView | null;
}

const IDLE: InstallerState = {
  error: null,
  busy: false,
  progress: null,
  outcome: null,
  models: null,
};

export class Installer extends Work<InstallStep, "installed" | "cancelled", InstallerState> {
  readonly #backend: Pick<Backend, "readModels" | "installModels" | "cancelWork">;

  constructor(backend: Pick<Backend, "readModels" | "installModels" | "cancelWork">) {
    super(IDLE, () => backend.cancelWork());
    this.#backend = backend;
  }

  /** Mira qué falta. Es rápido y no descarga nada. */
  async check(): Promise<void> {
    try {
      const models = await this.#backend.readModels();
      if (!this.snapshot().busy) this.set({ models });
    } catch (cause) {
      if (!this.snapshot().busy) this.set({ error: toCommandError(cause) });
    }
  }

  /** Antes hay que haber preguntado: descarga cientos de megabytes. */
  install(): Promise<void> {
    return this.run(async () => {
      this.set({ outcome: null, progress: { settled: 0, total: 0, cancelling: false } });
      const models = await this.#backend.installModels();
      this.set({ models, outcome: models.missing.length === 0 ? "installed" : "cancelled" });
    });
  }

  /** Lo que falta no depende del proyecto. */
  override dismiss(): void {
    if (!this.snapshot().busy) this.set({ error: null, outcome: null });
  }
}
