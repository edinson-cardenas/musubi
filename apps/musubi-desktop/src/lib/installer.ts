// Instalar los modelos que hacen falta para detectar y leer los textos.

import type { InstallStep, ModelsView } from "../generated/types";
import type { Backend } from "./session";
import { toCommandError } from "./session";
import { Work, type WorkState } from "./work";

export interface InstallerState extends WorkState<InstallStep, "installed" | "cancelled"> {
  /** Falta alguno, a simple vista. */
  missing: boolean;
  /** Lo que se descargará si se acepta. Mientras no sea `null`, se está preguntando. */
  offer: ModelsView | null;
}

const IDLE: InstallerState = {
  error: null,
  busy: false,
  progress: null,
  outcome: null,
  missing: false,
  offer: null,
};
const CHECKING = { settled: 0, total: 0, cancelling: false };

type Api = Pick<Backend, "readModels" | "planModels" | "installModels" | "cancelWork">;

export class Installer extends Work<InstallStep, "installed" | "cancelled", InstallerState> {
  readonly #backend: Api;

  constructor(backend: Api) {
    super(IDLE, () => backend.cancelWork());
    this.#backend = backend;
  }

  /** Mira si falta algo. Es rápido y no descarga nada. */
  async check(): Promise<void> {
    if (!this.snapshot().busy) await this.#look();
  }

  /** Comprueba qué hay que descargar y pregunta. */
  prepare(): Promise<void> {
    return this.run(async () => {
      this.set({ outcome: null, progress: CHECKING });
      const offer = await this.#backend.planModels();
      if (offer?.missing.length === 0) {
        // Se arregló por otro lado.
        this.set({ outcome: "installed", missing: false });
      } else {
        this.set({ offer });
      }
    });
  }

  /** Contesta a lo que se preguntó. */
  answer(accepted: boolean): Promise<void> {
    if (!this.snapshot().offer) return Promise.resolve();
    this.set({ offer: null });
    if (!accepted) return Promise.resolve();
    return this.run(async () => {
      this.set({ progress: CHECKING });
      let outcome: "installed" | "cancelled" = "cancelled";
      try {
        if (await this.#backend.installModels()) outcome = "installed";
      } finally {
        // Aunque falle, puede haberse instalado una parte.
        await this.#look();
      }
      // Se anuncia al terminar de comprobar: hasta entonces sigue ocupado.
      this.set({ outcome });
    });
  }

  /** Lo que falta no depende del proyecto. */
  override dismiss(): void {
    if (!this.snapshot().busy) this.set({ error: null, outcome: null });
  }

  async #look(): Promise<void> {
    try {
      const { missing } = await this.#backend.readModels();
      this.set({ missing: missing.length > 0 });
    } catch (cause) {
      this.fail(toCommandError(cause));
    }
  }
}
